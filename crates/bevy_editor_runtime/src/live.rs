//! Lists the entities of a running game and reads and writes their components as text, so that the
//! editor can show them.

use std::any::TypeId;

use bevy::{
    asset::ReflectHandle,
    ecs::{
        entity::EntityHashMap, observer::Observer, resource::IsResource, system::SystemIdMarker,
    },
    prelude::*,
    reflect::{
        ReflectRef, TypeRegistry,
        enums::VariantType,
        serde::{TypedReflectDeserializer, TypedReflectSerializer},
    },
};
use serde::{Deserialize, Serialize, de::DeserializeSeed};

use crate::field::{clone_value, field_value, write_field};

/// Items of a list and fields of a component that are read. The rest is only counted.
const ITEMS: usize = 32;
const FIELDS: usize = 256;
const DEPTH: usize = 8;
const TEXT: usize = 500;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveEntity {
    pub id: u64,
    pub name: Option<String>,
    pub parent: Option<u64>,
    /// The entity's ID in the scene file that the game loaded.
    pub scene_id: Option<u64>,
    /// Holds a resource, which is the component with this name.
    pub resource: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveComponent {
    pub type_path: String,
    pub name: String,
    /// `None` when the type is not registered for reflection.
    pub fields: Option<Vec<LiveField>>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LiveField {
    /// The reflection path inside the component. Empty for the component itself.
    pub path: String,
    /// The value in RON if it is editable, and a description otherwise.
    pub value: String,
    pub editable: bool,
}

/// The game's entities that came from its scene file, with their IDs in the file.
#[derive(Resource, Default)]
pub struct SceneIds(pub EntityHashMap<u64>);

/// The entities of the game, without the ones that hold observers and systems.
pub fn entities(world: &World) -> Vec<LiveEntity> {
    let ids = world.get_resource::<SceneIds>();
    let mut entities: Vec<_> = world
        .archetypes()
        .iter()
        .flat_map(|archetype| archetype.entities())
        .filter_map(|entry| world.get_entity(entry.id()).ok())
        .filter(|entity| !entity.contains::<Observer>() && !entity.contains::<SystemIdMarker>())
        .map(|entity| {
            let resource = entity
                .get::<IsResource>()
                .and_then(|resource| {
                    world
                        .components()
                        .get_info(resource.resource_component_id())
                })
                .map(|info| info.name().shortname().to_string());
            LiveEntity {
                id: entity.id().to_bits(),
                parent: entity
                    .get::<ChildOf>()
                    .map(|parent| parent.parent().to_bits()),
                scene_id: ids.and_then(|ids| ids.0.get(&entity.id()).copied()),
                resource: resource.is_some(),
                name: resource
                    .or_else(|| entity.get::<Name>().map(|name| name.as_str().to_owned())),
            }
        })
        .collect();
    entities.sort_unstable_by_key(|entity| Entity::from_bits(entity.id).index());
    entities
}

/// The components of an entity, by name. `None` when the entity does not exist.
pub fn components(world: &World, id: u64) -> Option<Vec<LiveComponent>> {
    let entity = world.get_entity(Entity::try_from_bits(id)?).ok()?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut components: Vec<_> = entity
        .archetype()
        .components()
        .iter()
        .filter_map(|&id| world.components().get_info(id))
        .map(|info| {
            let registration = info.type_id().and_then(|id| registry.get(id));
            let value = registration
                .and_then(|registration| registration.data::<ReflectComponent>())
                .and_then(|component| component.reflect(entity));
            LiveComponent {
                type_path: registration.map_or_else(
                    || info.name().to_string(),
                    |registration| registration.type_info().type_path().to_owned(),
                ),
                name: registration.map_or_else(
                    || info.name().shortname().to_string(),
                    |registration| {
                        let paths = registration.type_info().type_path_table();
                        paths.short_path().to_owned()
                    },
                ),
                fields: value.map(|value| {
                    let mut reader = Reader {
                        registry: &registry,
                        mutable: info.mutable(),
                        fields: Vec::new(),
                    };
                    reader.read(value.as_partial_reflect(), String::new(), 0);
                    reader.fields
                }),
            }
        })
        .collect();
    components.sort_by(|a, b| a.name.cmp(&b.name));
    Some(components)
}

struct Reader<'a> {
    registry: &'a TypeRegistry,
    mutable: bool,
    fields: Vec<LiveField>,
}

impl Reader<'_> {
    fn add(&mut self, path: String, mut value: String, editable: bool) {
        // A value that is cut off must not be written back.
        let whole = value.len() <= TEXT;
        if !whole {
            value.truncate(value.floor_char_boundary(TEXT));
            value.push('…');
        }
        self.fields.push(LiveField {
            path,
            value,
            editable: editable && whole && self.mutable,
        });
    }

    fn read(&mut self, value: &dyn PartialReflect, path: String, depth: usize) {
        if self.fields.len() >= FIELDS {
            return;
        }
        if let Some(asset) = self.asset(value) {
            return self.add(path, asset, false);
        }
        if let Some(entity) = value.try_downcast_ref::<Entity>() {
            return self.add(path, format!("Entity {entity}"), false);
        }
        if value.try_downcast_ref::<Name>().is_some()
            && let Some(text) = self.text(value)
        {
            return self.add(path, text, true);
        }
        if depth > DEPTH {
            return self.add(path, "…".into(), false);
        }
        match value.reflect_ref() {
            ReflectRef::Struct(value) => {
                for (index, field) in value.iter_fields().enumerate() {
                    let name = value.name_at(index).unwrap_or_default();
                    self.read(field.1, format!("{path}.{name}"), depth + 1);
                }
            }
            ReflectRef::TupleStruct(value) => {
                for (index, field) in value.iter_fields().enumerate() {
                    self.read(field, format!("{path}.{index}"), depth + 1);
                }
            }
            ReflectRef::Tuple(value) => {
                for (index, field) in value.iter_fields().enumerate() {
                    self.read(field, format!("{path}.{index}"), depth + 1);
                }
            }
            ReflectRef::List(value) => self.items(value.iter(), value.len(), &path, depth),
            ReflectRef::Array(value) => self.items(value.iter(), value.len(), &path, depth),
            ReflectRef::Map(value) => self.add(path, format!("{} entries", value.len()), false),
            ReflectRef::Set(value) => self.add(path, format!("{} values", value.len()), false),
            ReflectRef::Enum(value) => {
                let simple = value.variant_type() == VariantType::Unit;
                self.add(path.clone(), value.variant_name().to_owned(), simple);
                for (index, field) in value.iter_fields().enumerate() {
                    let name = field
                        .name()
                        .map_or_else(|| index.to_string(), ToOwned::to_owned);
                    self.read(field.value(), format!("{path}.{name}"), depth + 1);
                }
            }
            _ => match self.text(value) {
                Some(text) => self.add(path, text, true),
                None => self.add(path, format!("{value:?}"), false),
            },
        }
    }

    fn items<'a>(
        &mut self,
        items: impl Iterator<Item = &'a dyn PartialReflect>,
        count: usize,
        path: &str,
        depth: usize,
    ) {
        for (index, item) in items.take(ITEMS).enumerate() {
            self.read(item, format!("{path}[{index}]"), depth + 1);
        }
        if count == 0 || count > ITEMS {
            self.add(path.to_owned(), format!("{count} items"), false);
        }
    }

    /// The value in RON if it can also be read back.
    fn text(&self, value: &dyn PartialReflect) -> Option<String> {
        let id = value.get_represented_type_info()?.type_id();
        self.registry.get_type_data::<ReflectDeserialize>(id)?;
        ron::to_string(&TypedReflectSerializer::new(value, self.registry)).ok()
    }

    fn asset(&self, value: &dyn PartialReflect) -> Option<String> {
        let value = value.try_as_reflect()?.as_any();
        let handle = self
            .registry
            .get_type_data::<ReflectHandle>(value.type_id())?
            .downcast_handle_untyped(value)?;
        Some(
            handle
                .path()
                .map_or_else(|| "Asset without a file".into(), ToString::to_string),
        )
    }
}

/// Reads a field's value from RON.
pub fn parse_value(
    registry: &TypeRegistry,
    component: &dyn PartialReflect,
    path: &str,
    text: &str,
) -> Result<Box<dyn Reflect>, String> {
    let current = field_value(component, &[], path).ok_or("The field does not exist")?;
    let info = current
        .get_represented_type_info()
        .ok_or("The field has no known type")?;
    let registration = registry
        .get(info.type_id())
        .ok_or("The type of the field is not registered")?;
    let mut deserializer = ron::de::Deserializer::from_str(text).map_err(|e| e.to_string())?;
    let value = TypedReflectDeserializer::new(registration, registry)
        .deserialize(&mut deserializer)
        .map_err(|error| error.to_string())?;
    deserializer.end().map_err(|error| error.to_string())?;
    clone_value(value.as_ref(), registry).ok_or_else(|| "The value is incomplete".into())
}

/// Writes a value in RON to a field of a component.
pub fn set_field(
    world: &mut World,
    id: u64,
    type_path: &str,
    path: &str,
    text: &str,
) -> Result<(), String> {
    let entity = Entity::try_from_bits(id).ok_or("The entity is not valid")?;
    let (component, value) = {
        let registry = world.resource::<AppTypeRegistry>().read();
        let registration = registry
            .get_with_type_path(type_path)
            .ok_or("The component is not registered")?;
        let component: TypeId = registration.type_id();
        let mutable = world
            .components()
            .get_id(component)
            .and_then(|id| world.components().get_info(id))
            .is_some_and(|info| info.mutable());
        if !mutable {
            return Err("The component cannot be changed".into());
        }
        let target = world
            .get_entity(entity)
            .map_err(|_| "The entity no longer exists")?;
        let current = registration
            .data::<ReflectComponent>()
            .and_then(|reflect| reflect.reflect(target))
            .ok_or("The entity no longer has the component")?;
        (
            component,
            parse_value(&registry, current.as_partial_reflect(), path, text)?,
        )
    };
    if write_field(world, entity, component, &[], path, &*value) {
        Ok(())
    } else {
        Err("The value does not fit the field".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Reflect, Default, PartialEq, Debug)]
    enum Mood {
        #[default]
        Calm,
        Angry,
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component, Default)]
    struct Enemy {
        health: f32,
        title: String,
        mood: Mood,
        path: Vec<Vec3>,
        target: Option<u32>,
    }

    #[derive(Component)]
    struct Secret;

    #[test]
    fn reads_and_writes_components_as_text() {
        let mut app = App::new();
        app.register_type::<Enemy>().register_type::<Name>();
        let world = app.world_mut();
        let parent = world.spawn(Name::new("Camp")).id();
        let enemy = world
            .spawn((
                Enemy {
                    path: vec![Vec3::X],
                    target: Some(4),
                    ..default()
                },
                Secret,
                ChildOf(parent),
            ))
            .id();
        world.insert_resource(SceneIds([(parent, 7)].into_iter().collect()));

        let listed = entities(world);
        let find = |id: Entity| listed.iter().find(|entity| entity.id == id.to_bits());
        assert_eq!(find(parent).unwrap().scene_id, Some(7));
        assert_eq!(find(enemy).unwrap().parent, Some(parent.to_bits()));
        assert!(listed.iter().any(|entity| entity.resource));

        set_field(world, parent.to_bits(), Name::type_path(), "", "\"Base\"").unwrap();
        assert_eq!(world.get::<Name>(parent).unwrap().as_str(), "Base");
        let name = components(world, parent.to_bits()).unwrap();
        assert!(name.iter().any(|found| {
            let fields = found.fields.as_ref().unwrap();
            found.name == "Name" && fields[0].value == "\"Base\""
        }));

        let id = enemy.to_bits();
        let enemy_type = Enemy::type_path();
        let set = |world: &mut World, path, value| set_field(world, id, enemy_type, path, value);
        set(world, ".health", "2.5").unwrap();
        set(world, ".title", "\"Boss\"").unwrap();
        set(world, ".mood", "Angry").unwrap();
        set(world, ".path[0].y", "3.0").unwrap();
        set(world, ".target.0", "9").unwrap();
        assert!(set(world, ".health", "many").is_err());
        assert!(set(world, ".missing", "1").is_err());
        let value = world.get::<Enemy>(enemy).unwrap();
        assert_eq!((value.health, value.title.as_str()), (2.5, "Boss"));
        assert_eq!((&value.mood, value.target), (&Mood::Angry, Some(9)));
        assert_eq!(value.path, [Vec3::new(1.0, 3.0, 0.0)]);

        let found = components(world, id).unwrap();
        let fields = |name: &str| {
            let component = found.iter().find(|found| found.name == name).unwrap();
            component.fields.clone()
        };
        assert!(found.iter().any(|component| component.fields.is_none()));
        assert!(!fields("ChildOf").unwrap()[0].editable);
        let shown: Vec<_> = fields("Enemy")
            .unwrap()
            .into_iter()
            .map(|field| format!("{}={}", field.path, field.value))
            .collect();
        assert_eq!(
            shown.join(" "),
            ".health=2.5 .title=\"Boss\" .mood=Angry .path[0].x=1.0 .path[0].y=3.0 \
             .path[0].z=0.0 .target=Some .target.0=9"
        );
        world.despawn(enemy);
        assert_eq!(components(world, id), None);
    }
}
