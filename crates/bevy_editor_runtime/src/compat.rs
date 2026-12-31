//! Keeps scene files usable while the game's Rust code changes.
//!
//! - Renamed components and fields are found under their former names, see
//!   [`SceneCompatibilityExt`].
//! - A component that cannot be read is kept as text in [`MissingComponents`] and saved unchanged.

use std::fmt::Write;

use bevy::{
    asset::{AssetPath, HandleDeserializeProcessor, LoadFromPath, UntypedHandle, uuid::Uuid},
    prelude::*,
    reflect::{
        GetTypeRegistration, TypeRegistration, TypeRegistry, Typed, serde::TypedReflectDeserializer,
    },
};
use ron::value::RawValue;
use serde::{
    Deserialize, Deserializer, Serialize,
    de::{DeserializeSeed, MapAccess, Visitor},
};

/// Components of a scene entity that the current program cannot read.
#[derive(Component, Reflect, Clone, PartialEq, Serialize, Deserialize)]
#[reflect(Component, Serialize, Deserialize, Clone, PartialEq)]
#[reflect(opaque)]
#[type_path = "bevy_editor_runtime"]
pub struct MissingComponents(pub Vec<MissingComponent>);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MissingComponent {
    /// The name in the scene file.
    pub type_path: String,
    /// The value as it is written in the scene file.
    pub value: String,
    /// Why it could not be read.
    pub problem: String,
}

/// Former names of a type, stored in the type registry.
#[derive(Clone, Default)]
pub(crate) struct FormerNames {
    pub(crate) types: Vec<&'static str>,
    pub(crate) fields: Vec<(&'static str, &'static str)>,
}

/// Lets old scene files refer to renamed components. Call these from the project's shared plugin,
/// so that they apply in the editor and in the game. Scenes use the new names when they are saved.
pub trait SceneCompatibilityExt {
    /// `C` was called `old` before, for example `my_game::units::Soldier`.
    fn register_former_name<C: GetTypeRegistration + Typed>(
        &mut self,
        old: &'static str,
    ) -> &mut Self;

    /// The field `new` of `C` was called `old` before.
    fn register_former_field<C: GetTypeRegistration + Typed>(
        &mut self,
        old: &'static str,
        new: &'static str,
    ) -> &mut Self;
}

impl SceneCompatibilityExt for App {
    fn register_former_name<C: GetTypeRegistration + Typed>(
        &mut self,
        old: &'static str,
    ) -> &mut Self {
        change_former_names::<C>(self, |names| names.types.push(old));
        self
    }

    fn register_former_field<C: GetTypeRegistration + Typed>(
        &mut self,
        old: &'static str,
        new: &'static str,
    ) -> &mut Self {
        change_former_names::<C>(self, |names| names.fields.push((old, new)));
        self
    }
}

fn change_former_names<C: GetTypeRegistration + Typed>(
    app: &mut App,
    change: impl FnOnce(&mut FormerNames),
) {
    app.register_type::<C>();
    let mut registry = app.world().resource::<AppTypeRegistry>().write();
    let registration = registry.get_mut(std::any::TypeId::of::<C>()).unwrap();
    let mut names = registration
        .data::<FormerNames>()
        .cloned()
        .unwrap_or_default();
    change(&mut names);
    registration.insert(names);
}

/// Finds a type by its current or a former name.
fn resolve<'a>(registry: &'a TypeRegistry, path: &str) -> Option<&'a TypeRegistration> {
    registry.get_with_type_path(path).or_else(|| {
        registry.iter().find(|registration| {
            registration
                .data::<FormerNames>()
                .is_some_and(|names| names.types.contains(&path))
        })
    })
}

/// Updates a component name and a reflection path such as `.speed.x` to the current names.
pub(crate) fn update_field_path(
    registry: &TypeRegistry,
    component: &mut String,
    field: &mut String,
) {
    let Some(registration) = resolve(registry, component) else {
        return;
    };
    let current = registration.type_info().type_path();
    if component != current {
        current.clone_into(component);
    }
    let Some(names) = registration.data::<FormerNames>() else {
        return;
    };
    let start = usize::from(field.starts_with('.'));
    let end = field[start..]
        .find(['.', '['])
        .map_or(field.len(), |end| start + end);
    if let Some((_, new)) = names
        .fields
        .iter()
        .find(|(old, _)| *old == &field[start..end])
    {
        field.replace_range(start..end, new);
    }
}

/// A map in the order of the file. RON reads structs with named fields as maps too.
struct Ordered<K>(Vec<(K, Box<RawValue>)>);

impl<'de, K: Deserialize<'de>> Deserialize<'de> for Ordered<K> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Entries<K>(std::marker::PhantomData<K>);
        impl<'de, K: Deserialize<'de>> Visitor<'de> for Entries<K> {
            type Value = Ordered<K>;

            fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
                formatter.write_str("a map")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut entries = Vec::new();
                while let Some(entry) = map.next_entry()? {
                    entries.push(entry);
                }
                Ok(Ordered(entries))
            }
        }
        deserializer.deserialize_any(Entries(std::marker::PhantomData))
    }
}

#[derive(Deserialize)]
struct RawScene {
    #[serde(default = "empty")]
    resources: Box<RawValue>,
    entities: Ordered<u64>,
}

#[derive(Deserialize)]
struct RawEntity {
    components: Ordered<String>,
}

fn empty() -> Box<RawValue> {
    RawValue::from_ron("{}").unwrap().to_owned()
}

/// A scene as text pieces, without interpreting component values.
pub struct SceneText {
    resources: String,
    /// For each entity, the names and values of its components.
    pub entities: Vec<(u64, Vec<(String, String)>)>,
}

impl SceneText {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        let scene: RawScene = ron::de::from_bytes(bytes).ok()?;
        let entities = scene
            .entities
            .0
            .into_iter()
            .map(|(id, entity)| {
                let entity: RawEntity = ron::from_str(entity.get_ron()).ok()?;
                let components = entity
                    .components
                    .0
                    .into_iter()
                    .map(|(name, value)| (name, value.get_ron().trim().to_owned()))
                    .collect();
                Some((id, components))
            })
            .collect::<Option<_>>()?;
        Some(Self {
            resources: scene.resources.get_ron().trim().to_owned(),
            entities,
        })
    }

    /// Writes the layout that Bevy uses, so that unchanged parts of a file stay the same.
    pub fn write(&self) -> String {
        let mut text = format!("(\n  resources: {},\n  entities: {{", self.resources);
        for (id, components) in &self.entities {
            write!(text, "\n    {id}: (\n      components: {{").unwrap();
            for (name, value) in components {
                let name = ron::to_string(name).unwrap();
                write!(text, "\n        {name}: {value},").unwrap();
            }
            text.push_str(if components.is_empty() {
                "},\n    ),"
            } else {
                "\n      },\n    ),"
            });
        }
        text.push_str(if self.entities.is_empty() {
            "},\n)"
        } else {
            "\n  },\n)"
        });
        text
    }
}

/// Gives handles to paths without loading anything, and remembers the paths.
#[derive(Default)]
pub struct PathCollector(pub Vec<AssetPath<'static>>, Vec<Uuid>);

impl PathCollector {
    /// The UUIDs of the returned handles, in order.
    pub fn ids(&self) -> &[Uuid] {
        &self.1
    }

    /// The paths by the UUID of the handle that was returned for each.
    pub fn placeholders(self) -> std::collections::HashMap<Uuid, AssetPath<'static>> {
        self.1.into_iter().zip(self.0).collect()
    }
}

impl LoadFromPath for PathCollector {
    fn load_from_path_erased(
        &mut self,
        type_id: std::any::TypeId,
        path: AssetPath<'static>,
    ) -> UntypedHandle {
        let uuid = Uuid::new_v4();
        self.0.push(path);
        self.1.push(uuid);
        UntypedHandle::Uuid { type_id, uuid }
    }
}

/// Rewrites a scene so that it can be read: applies former names, and takes out the components
/// that still cannot be read. Returns `None` if there is nothing to change.
pub(crate) fn repair(
    registry: &TypeRegistry,
    bytes: &[u8],
) -> Option<(String, Vec<(u64, MissingComponents)>)> {
    let mut scene = SceneText::parse(bytes)?;
    let mut changed = false;
    let mut missing = Vec::new();
    for (id, components) in &mut scene.entities {
        let mut lost = Vec::new();
        components.retain_mut(|(name, value)| {
            let result = resolve(registry, name)
                .filter(|registration| registration.data::<ReflectComponent>().is_some())
                .ok_or_else(|| "The program has no component with this name".to_owned())
                .and_then(|registration| {
                    let current = registration.type_info().type_path();
                    let updated = registration
                        .data::<FormerNames>()
                        .and_then(|names| rename_fields(value, &names.fields));
                    try_read(registration, registry, updated.as_deref().unwrap_or(value))?;
                    if current != name {
                        current.clone_into(name);
                        changed = true;
                    }
                    if let Some(updated) = updated {
                        *value = updated;
                        changed = true;
                    }
                    Ok(())
                });
            if let Err(problem) = result {
                lost.push(MissingComponent {
                    type_path: std::mem::take(name),
                    value: std::mem::take(value),
                    problem,
                });
                return false;
            }
            true
        });
        if !lost.is_empty() {
            changed = true;
            missing.push((*id, MissingComponents(lost)));
        }
    }
    changed.then(|| (scene.write(), missing))
}

fn try_read(
    registration: &TypeRegistration,
    registry: &TypeRegistry,
    value: &str,
) -> Result<(), String> {
    let mut paths = PathCollector::default();
    let mut processor = HandleDeserializeProcessor {
        load_from_path: &mut paths,
    };
    let mut deserializer = ron::de::Deserializer::from_str(value).map_err(|e| e.to_string())?;
    TypedReflectDeserializer::with_processor(registration, registry, &mut processor)
        .deserialize(&mut deserializer)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

/// The names and values of the fields of a struct. `None` for other values.
pub fn split_fields(value: &str) -> Option<Vec<(String, String)>> {
    if !value.starts_with('(') {
        return None;
    }
    let fields: Ordered<String> = ron::from_str(value).ok()?;
    let fields = fields.0.into_iter();
    Some(
        fields
            .map(|(name, value)| (name, value.get_ron().trim().to_owned()))
            .collect(),
    )
}

pub(crate) fn rename_fields(value: &str, names: &[(&str, &str)]) -> Option<String> {
    if names.is_empty() || !value.starts_with('(') {
        return None;
    }
    let mut fields: Ordered<String> = ron::from_str(value).ok()?;
    let mut changed = false;
    for index in 0..fields.0.len() {
        if let Some((_, new)) = names.iter().find(|(old, _)| *old == fields.0[index].0)
            && fields.0.iter().all(|(name, _)| name != new)
        {
            (*new).clone_into(&mut fields.0[index].0);
            changed = true;
        }
    }
    changed.then(|| {
        let fields: Vec<_> = fields
            .0
            .iter()
            .map(|(name, value)| format!("{name}: {}", value.get_ron().trim()))
            .collect();
        format!("({})", fields.join(", "))
    })
}

/// Serializes a scene and puts the components that could not be read back in their places.
pub fn serialize(mut scene: DynamicWorld, registry: &TypeRegistry) -> Result<String, ron::Error> {
    let mut missing = Vec::new();
    for entity in &mut scene.entities {
        entity.components.retain(|component| {
            let Some(lost) = component.try_downcast_ref::<MissingComponents>() else {
                return true;
            };
            missing.push((entity.entity.to_bits(), lost.0.clone()));
            false
        });
    }
    let text = scene.serialize(registry)?;
    if missing.is_empty() {
        return Ok(text);
    }
    let mut text = SceneText::parse(text.as_bytes())
        .ok_or_else(|| ron::Error::Message("Could not keep missing components".into()))?;
    for (id, lost) in missing {
        if let Some((_, components)) = text.entities.iter_mut().find(|(entity, _)| *entity == id) {
            for component in lost {
                if components
                    .iter()
                    .all(|(name, _)| *name != component.type_path)
                {
                    components.push((component.type_path, component.value));
                }
            }
            components.sort_by(|a, b| a.0.cmp(&b.0));
        }
    }
    Ok(text.write())
}

#[cfg(test)]
mod tests {
    use bevy::world_serialization::DynamicEntity;

    use super::*;
    use crate::scene::decode_with;

    #[derive(Component, Reflect, Default, PartialEq, Debug)]
    #[reflect(Component, Default)]
    struct Soldier {
        speed: f32,
        name: String,
    }

    const SOLDIER: &str = "bevy_editor_runtime::compat::tests::Soldier";

    fn scene(components: &str) -> String {
        format!(
            "(\n  resources: {{}},\n  entities: {{\n    7: (\n      components: {{\n{components}      \
             }},\n    ),\n  }},\n)"
        )
    }

    fn read(app: &App, text: &str) -> Result<DynamicWorld, String> {
        let registry = app.world().resource::<AppTypeRegistry>();
        decode_with(registry, text.as_bytes(), &mut PathCollector::default())
            .map_err(|error| error.to_string())
    }

    fn write(app: &App, scene: DynamicWorld) -> String {
        serialize(scene, &app.world().resource::<AppTypeRegistry>().read()).unwrap()
    }

    #[test]
    fn unreadable_components_survive_loading_and_saving_unchanged() {
        let mut app = App::new();
        app.register_type::<Soldier>().register_type::<Name>();
        let text = scene(&format!(
            "        \"a_game::Gone\": (\n          list: [\n            1,\n            \"}}\",\n          ],\n          \
             target: 7,\n        ),\n        \"bevy_ecs::name::Name\": \"Kept\",\n        \
             \"{SOLDIER}\": (\n          speed: \"fast\",\n          name: \"x\",\n        ),\n"
        ));
        let decoded = read(&app, &text).unwrap();
        let [entity] = &decoded.entities[..] else {
            panic!("one entity")
        };
        assert_eq!(entity.entity.to_bits(), 7);
        let missing = entity
            .components
            .iter()
            .find_map(|value| value.try_downcast_ref::<MissingComponents>())
            .unwrap();
        let names: Vec<_> = missing.0.iter().map(|m| m.type_path.as_str()).collect();
        assert_eq!(names, ["a_game::Gone", SOLDIER]);
        assert_eq!(write(&app, decoded), text);
    }

    #[test]
    fn former_names_are_read_and_saved_as_the_current_ones() {
        let mut app = App::new();
        app.register_former_name::<Soldier>("old_game::Unit")
            .register_former_field::<Soldier>("velocity", "speed");
        let text = scene(
            "        \"old_game::Unit\": (\n          velocity: 2.5,\n          name: \"a\",\n        ),\n",
        );
        let decoded = read(&app, &text).unwrap();
        let saved = write(&app, decoded);
        assert!(saved.contains(SOLDIER) && saved.contains("speed: 2.5"));
        assert!(!saved.contains("velocity"));

        let registry = app.world().resource::<AppTypeRegistry>().read();
        let (mut component, mut field) = ("old_game::Unit".to_owned(), ".velocity".to_owned());
        update_field_path(&registry, &mut component, &mut field);
        assert_eq!((component.as_str(), field.as_str()), (SOLDIER, ".speed"));
    }

    #[test]
    fn rewritten_text_has_the_layout_of_bevy() {
        let mut app = App::new();
        app.register_type::<Soldier>().register_type::<Transform>();
        let entity = |id, components| DynamicEntity {
            entity: Entity::from_bits(id),
            components,
        };
        let scene = DynamicWorld {
            resources: Vec::new(),
            entities: vec![
                entity(
                    1,
                    vec![Box::new(Transform::default()), Box::new(Soldier::default())],
                ),
                entity(2, Vec::new()),
            ],
        };
        let registry = app.world().resource::<AppTypeRegistry>().read();
        for scene in [scene, DynamicWorld::default()] {
            let text = scene.serialize(&registry).unwrap();
            assert_eq!(SceneText::parse(text.as_bytes()).unwrap().write(), text);
        }
    }

    #[test]
    fn scenes_from_a_newer_editor_are_refused() {
        let app = App::new();
        let text = format!("// bevy_editor_scene_version 999\n{}", scene(""));
        assert!(read(&app, &text).err().unwrap().contains("newer"));
    }
}
