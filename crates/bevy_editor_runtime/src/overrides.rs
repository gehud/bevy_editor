//! Field overrides on authored roots of project scene instances.

use std::{any::TypeId, collections::HashMap};

use bevy::{
    asset::{
        EphemeralHandleBehavior, HandleDeserializeProcessor, HandleSerializeProcessor,
        LoadFromPath, ReflectHandle,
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
    project::PROJECT_ASSET_SOURCE,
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
    pub source: u64,
    pub component: String,
    pub field: String,
    value_type: String,
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub struct InstanceMember {
    pub root: Entity,
    pub source: Option<u64>,
}

#[derive(Component, Default, PartialEq, Eq)]
pub struct OverrideProblems(pub Vec<OverrideTarget>);

#[derive(Resource, Default)]
struct AppliedOverrides(HashMap<(Entity, OverrideTarget), (Entity, String, bool)>);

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

pub fn is_project_link(root: &DynamicWorldRoot) -> bool {
    root.0
        .path()
        .is_some_and(|path| path.source().as_str() == Some(PROJECT_ASSET_SOURCE))
}

/// The override that gives a field this value.
pub fn make_override(
    world: &World,
    member: InstanceMember,
    entity: Entity,
    component: TypeId,
    (map_keys, path): (&[MapKey], &str),
    value: &dyn Reflect,
) -> Option<FieldOverride> {
    let source = member.source?;
    let whole = read_field(world, entity, component, &[], "")?;
    let registry = world.resource::<AppTypeRegistry>().read();
    let start = map_keys.first().map_or(path, |key| key.path.as_str());
    let field = override_path(whole.as_partial_reflect(), start);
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
    let component = registry.get(component)?.type_info().type_path().to_owned();
    Some(FieldOverride {
        target: OverrideTarget {
            source,
            component,
            field: field.to_owned(),
            value_type: value.get_represented_type_info()?.type_path().to_owned(),
        },
        source_name: world
            .get::<Name>(entity)
            .map(|name| name.as_str().to_owned()),
        value: write_value(value.as_partial_reflect(), &registry)?,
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
    /// Whether this value is the other one or a part of it.
    pub fn is_inside(&self, other: &Self) -> bool {
        self.source == other.source
            && self.component == other.component
            && self
                .field
                .strip_prefix(&other.field)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    }
}

fn live_target(world: &World, root: Entity, source: u64) -> Option<Entity> {
    let instance = world.get::<WorldInstance>(root)?;
    let source = Entity::try_from_bits(source)?;
    world
        .resource::<WorldInstanceSpawner>()
        .iter_instance_entity_mappings(**instance)
        .find_map(|(key, entity)| {
            (key == source && world.get_entity(entity).is_ok()).then_some(entity)
        })
}

fn source_value(world: &World, root: Entity, target: &OverrideTarget) -> Option<Box<dyn Reflect>> {
    let asset = world.get::<DynamicWorldRoot>(root)?;
    let scene = world.resource::<Assets<DynamicWorld>>().get(asset.id())?;
    let entity = scene
        .entities
        .iter()
        .find(|entry| entry.entity.to_bits() == target.source)?;
    let component = entity
        .components
        .iter()
        .find(|value| value.reflect_type_path() == target.component)?;
    let value = field_value(component.as_partial_reflect(), &[], &target.field)?;
    if value.get_represented_type_info()?.type_path() != target.value_type {
        return None;
    }
    clone_value(value, &world.resource::<AppTypeRegistry>().read())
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
    if world.get::<DynamicWorldRoot>(root).is_none() {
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
        // Overrides of this value or of a part of it have to be applied again.
        if let Some(mut applied) = world.get_resource_mut::<AppliedOverrides>() {
            applied.0.retain(|(other, target), _| {
                *other != root
                    || !(target.is_inside(&entry.target) || entry.target.is_inside(target))
            });
        }
        if let Some(entity) = live_target(world, root, entry.target.source)
            && let Some(base) = source_value(world, root, &entry.target)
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
    true
}

pub fn sync_overrides(world: &mut World) {
    use bevy::ecs::{entity_disabling::Disabled, query::Allow};
    let roots: Vec<_> = world
        .query_filtered::<(Entity, &InstanceOverrides), Allow<Disabled>>()
        .iter(world)
        .map(|(root, data)| (root, data.clone()))
        .collect();
    let mut cache = world
        .remove_resource::<AppliedOverrides>()
        .unwrap_or_default();
    let mut next = AppliedOverrides::default();
    for (root, data) in roots {
        let mut problems = Vec::new();
        let spawned = world.get::<WorldInstance>(root).is_some();
        for entry in data.0 {
            let Some(entity) = live_target(world, root, entry.target.source) else {
                if spawned {
                    problems.push(entry.target);
                }
                continue;
            };
            let key = (root, entry.target.clone());
            let applied = match cache.0.remove(&key) {
                Some((old, value, applied)) if old == entity && value == entry.value => applied,
                _ => entry.apply(world, entity),
            };
            if !applied {
                problems.push(entry.target);
            }
            next.0.insert(key, (entity, entry.value, applied));
        }
        if world
            .get::<OverrideProblems>(root)
            .is_none_or(|old| old.0 != problems)
        {
            world.entity_mut(root).insert(OverrideProblems(problems));
        }
    }
    world.insert_resource(next);
}
