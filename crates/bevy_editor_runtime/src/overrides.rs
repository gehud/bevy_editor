//! Field overrides on authored roots of project scene instances.

use std::{any::TypeId, collections::HashMap};

use bevy::{
    asset::{
        EphemeralHandleBehavior, HandleDeserializeProcessor, HandleSerializeProcessor,
        LoadFromPath, ReflectHandle, io::embedded::EMBEDDED,
    },
    prelude::*,
    reflect::{
        ReflectRef, TypeRegistry,
        serde::{TypedReflectDeserializer, TypedReflectSerializer},
    },
    world_serialization::WorldInstance,
};
use serde::{Deserialize, Serialize, de::DeserializeSeed};

use crate::{
    field::{MapKey, clone_value, field_value, read_field, set_value, write_field},
    instance::SourceEntity,
};

#[derive(Component, Reflect, Clone, Default, PartialEq, Serialize, Deserialize)]
#[reflect(Component, Serialize, Deserialize)]
#[reflect(opaque)]
pub struct InstanceOverrides(pub Vec<FieldOverride>);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct FieldOverride {
    pub target: OverrideTarget,
    #[serde(default)]
    pub source_name: Option<String>,
    value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct OverrideTarget {
    /// The ID of the entity in the file of the linked scene, or 0 if `inside` has the whole path.
    #[serde(default)]
    source: u64,
    /// Where the entity is in the links and models inside the scene, from the outside in.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    inside: Vec<SourceEntity>,
    pub component: String,
    pub field: String,
    value_type: String,
    #[serde(default, skip_serializing_if = "OverrideKind::is_value")]
    pub kind: OverrideKind,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OverrideKind {
    /// A field has another value.
    #[default]
    Value,
    /// The entity has a component that it does not have in the file.
    AddedComponent,
    RemovedComponent,
    /// The entity and everything below it is gone.
    RemovedEntity,
}

impl OverrideKind {
    fn is_value(&self) -> bool {
        *self == Self::Value
    }
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub struct InstanceMember {
    /// The link or model that generated the entity.
    pub root: Entity,
    /// What the entity is called in that file, if that stays the same when it loads again.
    pub source: Option<SourceEntity>,
    /// The outermost link, which stores the overrides. `None` if overrides are not possible.
    pub owner: Option<Entity>,
}

#[derive(Component, Default, PartialEq, Eq)]
pub struct OverrideProblems(pub Vec<OverrideTarget>);

#[derive(Resource, Default)]
struct AppliedOverrides {
    targets: HashMap<(Entity, Vec<SourceEntity>), Entity>,
    /// By the entity and the type path of its component.
    components: HashMap<(Entity, String), AppliedComponent>,
}

/// All overrides of a component. When one changes, all are applied again, so that those of outer
/// scenes win.
#[derive(Default)]
struct AppliedComponent {
    overrides: Vec<(Entity, FieldOverride)>,
    applied: Vec<bool>,
}

/// Whether a value can be saved in an override. References to entities cannot, because the IDs of a
/// linked scene have no meaning outside of it.
pub fn supports_override(value: &dyn PartialReflect, registry: &TypeRegistry) -> bool {
    let entity = TypeId::of::<Entity>();
    let Some(info) = value.get_represented_type_info() else {
        return false;
    };
    if info.type_id() == entity {
        return false;
    }
    let handle = registry.get_type_data::<ReflectHandle>(info.type_id());
    if handle.is_some() {
        return true;
    }
    let supported = |value: &dyn PartialReflect| supports_override(value, registry);
    match value.reflect_ref() {
        ReflectRef::Struct(value) => value.iter_fields().all(|(_, value)| supported(value)),
        ReflectRef::TupleStruct(value) => value.iter_fields().all(supported),
        ReflectRef::Tuple(value) => value.iter_fields().all(supported),
        ReflectRef::Array(value) => value.iter().all(supported),
        ReflectRef::Enum(value) => value.iter_fields().all(|field| supported(field.value())),
        // An empty collection of entities could get entities later.
        ReflectRef::List(value) => {
            info.as_list()
                .is_ok_and(|info| info.item_ty().id() != entity)
                && value.iter().all(supported)
        }
        ReflectRef::Map(value) => {
            info.as_map()
                .is_ok_and(|info| info.key_ty().id() != entity && info.value_ty().id() != entity)
                && value
                    .iter()
                    .all(|(key, value)| supported(key) && supported(value))
        }
        ReflectRef::Set(value) => {
            info.as_set()
                .is_ok_and(|info| info.value_ty().id() != entity)
                && value.iter().all(supported)
        }
        _ => {
            registry
                .get_type_data::<ReflectSerialize>(info.type_id())
                .is_some()
                && registry
                    .get_type_data::<ReflectDeserialize>(info.type_id())
                    .is_some()
        }
    }
}

/// The part of `path` that an override replaces as a whole. Items of collections and the values of
/// enum variants only have a meaning together, so the path ends at the outermost one of them.
fn override_path<'a>(component: &dyn PartialReflect, path: &'a str) -> &'a str {
    let ends = path
        .char_indices()
        .filter(|(_, ch)| matches!(ch, '.' | '['));
    for (end, _) in ends {
        let whole = field_value(component, &[], &path[..end]).is_some_and(|value| {
            matches!(
                value.reflect_ref(),
                ReflectRef::Enum(_)
                    | ReflectRef::List(_)
                    | ReflectRef::Array(_)
                    | ReflectRef::Map(_)
                    | ReflectRef::Set(_)
            )
        });
        if whole {
            return &path[..end];
        }
    }
    path
}

/// Whether overrides can be stored on this link.
pub fn can_override(entity: EntityRef) -> bool {
    entity
        .get::<DynamicWorldRoot>()
        .is_some_and(is_project_link)
        || entity
            .get::<WorldAssetRoot>()
            .is_some_and(|root| root.0.path().is_some())
}

/// The path of an entity from the outermost link to it.
pub fn source_path(
    get: impl Fn(Entity) -> Option<InstanceMember>,
    entity: Entity,
) -> Option<Vec<SourceEntity>> {
    let mut path = Vec::new();
    let mut entity = entity;
    while let Some(member) = get(entity) {
        path.push(member.source?);
        entity = member.root;
    }
    path.reverse();
    Some(path)
}

/// Whether the linked scene is a file in one of the project's asset folders.
pub fn is_project_link(root: &DynamicWorldRoot) -> bool {
    root.0
        .path()
        .and_then(|path| path.source().as_str())
        .is_some_and(|source| source != EMBEDDED)
}

/// The override that gives a field this value.
pub fn make_override(
    world: &World,
    entity: Entity,
    component: TypeId,
    (map_keys, path): (&[MapKey], &str),
    value: &dyn Reflect,
) -> Option<FieldOverride> {
    let path_to = source_path(|entity| world.get(entity).copied(), entity)?;
    let in_model = !matches!(path_to.last()?, SourceEntity::File(_));
    // `ModelMaterials` does this for models.
    if in_model && component == TypeId::of::<MeshMaterial3d<StandardMaterial>>() {
        return None;
    }
    let whole = read_field(world, entity, component, &[], "")?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let component_path = registry.get(component)?.type_info().type_path().to_owned();
    // The file has no values for a component that was added here, so all of them are saved.
    let added = world
        .get::<InstanceMember>(entity)
        .and_then(|member| world.get::<InstanceOverrides>(member.owner?))
        .is_some_and(|data| {
            data.0.iter().any(|entry| {
                entry.target.kind == OverrideKind::AddedComponent
                    && entry.target.component == component_path
                    && entry.target.path() == path_to
            })
        });
    let start = map_keys.first().map_or(path, |key| key.path.as_str());
    let field = if added {
        ""
    } else {
        override_path(whole.as_partial_reflect(), start)
    };
    let container;
    let value = if map_keys.is_empty() && field.len() == path.len() {
        value
    } else {
        let current = field_value(whole.as_partial_reflect(), &[], field)?;
        let mut changed = clone_value(current, &registry)?;
        let mut keys = map_keys.to_vec();
        let path = match keys.first_mut() {
            Some(key) => {
                key.path = key.path[field.len()..].to_owned();
                path
            }
            None => &path[field.len()..],
        };
        if !set_value(
            changed.as_partial_reflect_mut(),
            &keys,
            path,
            value,
            &registry,
        ) {
            return None;
        }
        container = changed;
        container.as_ref()
    };
    if !supports_override(value.as_partial_reflect(), &registry) {
        return None;
    }
    Some(FieldOverride {
        target: OverrideTarget {
            component: component_path,
            field: field.to_owned(),
            value_type: value.get_represented_type_info()?.type_path().to_owned(),
            kind: if added {
                OverrideKind::AddedComponent
            } else {
                OverrideKind::Value
            },
            ..OverrideTarget::at(path_to)
        },
        source_name: name_of(world, entity),
        value: write_value(value.as_partial_reflect(), &registry)?,
    })
}

fn name_of(world: &World, entity: Entity) -> Option<String> {
    let name = world.get::<Name>(entity)?;
    Some(name.as_str().to_owned())
}

/// The override that adds a component with this value.
pub fn add_component(
    world: &World,
    entity: Entity,
    value: &dyn PartialReflect,
) -> Option<FieldOverride> {
    let path = source_path(|entity| world.get(entity).copied(), entity)?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let ty = value.get_represented_type_info()?.type_path();
    supports_override(value, &registry).then_some(())?;
    Some(FieldOverride {
        target: OverrideTarget {
            component: ty.to_owned(),
            value_type: ty.to_owned(),
            kind: OverrideKind::AddedComponent,
            ..OverrideTarget::at(path)
        },
        source_name: name_of(world, entity),
        value: write_value(value, &registry)?,
    })
}

/// The override that removes a component with this type path, or the whole entity.
pub fn remove_from_instance(
    world: &World,
    entity: Entity,
    component: Option<&str>,
) -> Option<FieldOverride> {
    let path = source_path(|entity| world.get(entity).copied(), entity)?;
    Some(FieldOverride {
        target: OverrideTarget {
            component: component.unwrap_or_default().to_owned(),
            kind: match component {
                Some(_) => OverrideKind::RemovedComponent,
                None => OverrideKind::RemovedEntity,
            },
            ..OverrideTarget::at(path)
        },
        source_name: name_of(world, entity),
        value: String::new(),
    })
}

/// `None` if it refers to an asset without a file, which cannot be saved.
fn write_value(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<String> {
    let handles = HandleSerializeProcessor {
        ephemeral_handle_behavior: EphemeralHandleBehavior::Error,
    };
    let value = TypedReflectSerializer::with_processor(value, registry, &handles);
    ron::to_string(&value).ok()
}

impl OverrideTarget {
    fn at(mut path: Vec<SourceEntity>) -> Self {
        let source = match path.first() {
            Some(SourceEntity::File(id)) => *id,
            _ => 0,
        };
        if source != 0 {
            path.remove(0);
        }
        Self {
            source,
            inside: path,
            component: String::new(),
            field: String::new(),
            value_type: String::new(),
            kind: OverrideKind::Value,
        }
    }

    /// The path to the entity, from the outside in.
    pub fn path(&self) -> Vec<SourceEntity> {
        let first = (self.source != 0).then_some(SourceEntity::File(self.source));
        first.into_iter().chain(self.inside.clone()).collect()
    }

    /// The ID in the file of the outermost link, unless that is a model.
    pub fn file_id(&self) -> Option<u64> {
        (self.source != 0).then_some(self.source)
    }

    /// The same target for the link inside the outermost one. `None` if there is no other link.
    pub fn from_inner_link(&self) -> Option<Self> {
        (self.source != 0 && !self.inside.is_empty()).then(|| Self {
            component: self.component.clone(),
            field: self.field.clone(),
            value_type: self.value_type.clone(),
            kind: self.kind,
            ..Self::at(self.inside.clone())
        })
    }

    /// Whether this value is the other one or a part of it.
    pub fn is_inside(&self, other: &Self) -> bool {
        if other.kind == OverrideKind::RemovedEntity {
            return self.path().starts_with(&other.path());
        }
        self.source == other.source
            && self.inside == other.inside
            && self.component == other.component
            && self
                .field
                .strip_prefix(&other.field)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    }
}

/// The entity at this path. `Err(true)` if it may still appear, because not everything is loaded.
fn live_target(world: &World, root: Entity, path: &[SourceEntity]) -> Result<Entity, bool> {
    let spawner = world.resource::<WorldInstanceSpawner>();
    let mut entity = root;
    for wanted in path {
        let instance = **world.get::<WorldInstance>(entity).ok_or(true)?;
        entity = spawner
            .iter_instance_entity_mappings(instance)
            .filter(|&(_, entity)| world.get_entity(entity).is_ok())
            .find(|&(source, entity)| SourceEntity::of(world, source, entity) == *wanted)
            .map(|(_, entity)| entity)
            .ok_or_else(|| !spawner.instance_is_ready(instance))?;
    }
    Ok(entity)
}

/// The value in the file that the entity comes from.
fn source_value(world: &World, root: Entity, target: &OverrideTarget) -> Option<Box<dyn Reflect>> {
    let path = target.path();
    let (last, links) = path.split_last()?;
    let link = live_target(world, root, links).ok()?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let read = |component: &dyn PartialReflect| {
        let value = field_value(component, &[], &target.field)?;
        let info = value.get_represented_type_info()?;
        (info.type_path() == target.value_type)
            .then(|| clone_value(value, &registry))
            .flatten()
    };
    if let Some(asset) = world.get::<DynamicWorldRoot>(link) {
        let scene = world.resource::<Assets<DynamicWorld>>().get(asset.id())?;
        let entity = scene
            .entities
            .iter()
            .find(|entry| SourceEntity::File(entry.entity.to_bits()) == *last)?;
        let mut components = entity.components.iter();
        let component = components.find(|value| value.reflect_type_path() == target.component)?;
        read(component.as_partial_reflect())
    } else {
        let asset = world.get::<WorldAssetRoot>(link)?;
        let model = &world
            .resource::<Assets<WorldAsset>>()
            .get(asset.id())?
            .world;
        let component = registry
            .get_with_type_path(&target.component)?
            .data::<ReflectComponent>()?;
        let entity = model
            .iter_entities()
            .find(|entity| SourceEntity::of(model, entity.id(), entity.id()) == *last)?;
        read(component.reflect(entity)?.as_partial_reflect())
    }
}

impl FieldOverride {
    /// The type of the component this override changes.
    pub fn component(&self, world: &World) -> Option<TypeId> {
        let registry = world.resource::<AppTypeRegistry>().read();
        Some(
            registry
                .get_with_type_path(&self.target.component)?
                .type_id(),
        )
    }

    /// Reads the value. `loader` gets the paths of the assets it refers to.
    pub fn read(
        &self,
        registry: &TypeRegistry,
        loader: &mut dyn LoadFromPath,
    ) -> Option<Box<dyn Reflect>> {
        let registration = registry.get_with_type_path(&self.target.value_type)?;
        let mut de = ron::de::Deserializer::from_str(&self.value).ok()?;
        let mut processor = HandleDeserializeProcessor {
            load_from_path: loader,
        };
        let value =
            TypedReflectDeserializer::with_processor(registration, registry, &mut processor)
                .deserialize(&mut de)
                .ok()?;
        de.end().ok()?;
        clone_value(value.as_ref(), registry)
    }

    /// Changes the text of the value.
    pub fn map_text<E>(&mut self, map: impl FnOnce(String) -> Result<String, E>) -> Result<(), E> {
        self.value = map(std::mem::take(&mut self.value))?;
        Ok(())
    }

    /// Writes a value that was read, with the assets it refers to now.
    pub fn set_value(&mut self, registry: &TypeRegistry, value: &dyn Reflect) -> bool {
        let text = write_value(value.as_partial_reflect(), registry);
        text.map(|text| self.value = text).is_some()
    }

    pub fn value(&self, world: &World) -> Option<Box<dyn Reflect>> {
        let mut server = world.resource::<AssetServer>().clone();
        self.read(&world.resource::<AppTypeRegistry>().read(), &mut server)
    }

    fn apply(&self, world: &mut World, entity: Entity) -> bool {
        match self.target.kind {
            OverrideKind::Value => self.apply_value(world, entity),
            OverrideKind::AddedComponent => {
                let (Some(component), Some(value)) = (self.component(world), self.value(world))
                else {
                    return false;
                };
                let registry = world.resource::<AppTypeRegistry>().clone();
                let registry = registry.read();
                let Some(component) = registry.get_type_data::<ReflectComponent>(component) else {
                    return false;
                };
                let mut entity = world.entity_mut(entity);
                component.insert(&mut entity, value.as_partial_reflect(), &registry);
                true
            }
            OverrideKind::RemovedComponent => {
                let id = self
                    .component(world)
                    .and_then(|component| world.components().get_id(component));
                if let Some(id) = id {
                    world.entity_mut(entity).remove_by_id(id);
                }
                id.is_some()
            }
            OverrideKind::RemovedEntity => {
                world.entity_mut(entity).despawn();
                true
            }
        }
    }

    fn apply_value(&self, world: &mut World, entity: Entity) -> bool {
        let (Some(component), Some(value)) = (self.component(world), self.value(world)) else {
            return false;
        };
        let path = &self.target.field;
        let Some(current) = read_field(world, entity, component, &[], path) else {
            return false;
        };
        current.as_any().type_id() == value.as_any().type_id()
            && (current.reflect_partial_eq(value.as_partial_reflect()) == Some(true)
                || write_field(world, entity, component, &[], path, value.as_ref()))
    }
}

pub fn replace_overrides(world: &mut World, root: Entity, value: &InstanceOverrides) -> bool {
    if !world
        .get_entity(root)
        .is_ok_and(|root| root.contains::<DynamicWorldRoot>() || root.contains::<WorldAssetRoot>())
    {
        return false;
    }
    let previous = world
        .get::<InstanceOverrides>(root)
        .cloned()
        .unwrap_or_default();
    for entry in previous.0 {
        if value.0.iter().any(|other| other.target == entry.target) {
            continue;
        }
        let path = entry.target.path();
        if entry.target.kind != OverrideKind::Value {
            // Only the file has what was there before.
            if let Some((_, links)) = path.split_last()
                && let Ok(link) = live_target(world, root, links)
            {
                spawn_again(world, link);
            }
            continue;
        }
        let Ok(entity) = live_target(world, root, &path) else {
            continue;
        };
        // The other overrides of the component are applied again to the value of the file.
        if let Some(mut applied) = world.get_resource_mut::<AppliedOverrides>() {
            let key = (entity, entry.target.component.clone());
            applied.components.remove(&key);
        }
        if let Some(base) = source_value(world, root, &entry.target)
            && let Some(component) = entry.component(world)
        {
            write_field(
                world,
                entity,
                component,
                &[],
                &entry.target.field,
                base.as_ref(),
            );
        }
    }
    if value.0.is_empty() {
        world
            .entity_mut(root)
            .remove::<(InstanceOverrides, OverrideProblems)>();
    } else {
        world.entity_mut(root).insert(value.clone());
    }
    sync_overrides(world);
    true
}

/// Makes Bevy replace the contents of a link. Its overrides then apply to the new entities.
fn spawn_again(world: &mut World, link: Entity) {
    if let Some(mut root) = world.get_mut::<DynamicWorldRoot>(link) {
        root.set_changed();
    }
    if let Some(mut root) = world.get_mut::<WorldAssetRoot>(link) {
        root.set_changed();
    }
}

pub fn sync_overrides(world: &mut World) {
    use bevy::ecs::{entity_disabling::Disabled, query::Allow};
    let mut roots: Vec<_> = world
        .query_filtered::<(Entity, &InstanceOverrides), Allow<Disabled>>()
        .iter(world)
        .map(|(root, data)| {
            let mut depth = 0;
            let mut link = root;
            while let Some(member) = world.get::<InstanceMember>(link) {
                link = member.root;
                depth += 1;
            }
            (depth, root, data.clone())
        })
        .collect();
    // Those of outer links come last and win.
    roots.sort_by_key(|&(depth, root, _)| (std::cmp::Reverse(depth), root));
    let mut cache = world
        .remove_resource::<AppliedOverrides>()
        .unwrap_or_default();
    let mut next = AppliedOverrides::default();
    let mut problems: Vec<(Entity, Vec<OverrideTarget>)> = Vec::new();
    for (_, root, data) in roots {
        let mut missing = Vec::new();
        for entry in data.0 {
            let key = (root, entry.target.path());
            let known = next.targets.get(&key).or_else(|| cache.targets.get(&key));
            let target = match known {
                Some(&entity) if world.get_entity(entity).is_ok() => Ok(entity),
                _ => live_target(world, root, &key.1),
            };
            match target {
                Ok(entity) => {
                    next.targets.insert(key, entity);
                    next.components
                        .entry((entity, entry.target.component.clone()))
                        .or_default()
                        .overrides
                        .push((root, entry));
                }
                Err(true) => {}
                // It is gone, as it should be.
                Err(false) if entry.target.kind == OverrideKind::RemovedEntity => {}
                Err(false) => missing.push(entry.target),
            }
        }
        problems.push((root, missing));
    }
    for (key, component) in &mut next.components {
        component.applied = match cache.components.remove(key) {
            Some(old) if old.overrides == component.overrides => old.applied,
            _ => {
                let overrides = component.overrides.iter();
                overrides
                    .map(|(_, entry)| world.get_entity(key.0).is_ok() && entry.apply(world, key.0))
                    .collect()
            }
        };
        for ((root, entry), applied) in component.overrides.iter().zip(&component.applied) {
            if !applied && let Some((_, list)) = problems.iter_mut().find(|(r, _)| r == root) {
                list.push(entry.target.clone());
            }
        }
    }
    for (root, mut problems) in problems {
        problems.sort_by(|a, b| (&a.component, &a.field).cmp(&(&b.component, &b.field)));
        if world
            .get::<OverrideProblems>(root)
            .is_none_or(|old| old.0 != problems)
        {
            world.entity_mut(root).insert(OverrideProblems(problems));
        }
    }
    world.insert_resource(next);
}
