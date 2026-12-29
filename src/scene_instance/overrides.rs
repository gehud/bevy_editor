//! Field overrides on authored roots of project scene instances.

use std::{any::TypeId, collections::HashMap};

use bevy::{
    prelude::*,
    reflect::serde::{TypedReflectDeserializer, TypedReflectSerializer},
    world_serialization::WorldInstance,
};
use serde::{Deserialize, Serialize, de::DeserializeSeed};

use crate::{
    project::PROJECT_ASSET_SOURCE,
    scene_edit::{SceneField, clone_value, field_value},
};

#[derive(Component, Reflect, Clone, Default, PartialEq, Serialize, Deserialize)]
#[reflect(Component, Serialize, Deserialize)]
#[reflect(opaque)]
pub(crate) struct InstanceOverrides(pub(crate) Vec<FieldOverride>);

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct FieldOverride {
    pub(crate) target: OverrideTarget,
    #[serde(default)]
    pub(crate) source_name: Option<String>,
    value: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub(crate) struct OverrideTarget {
    pub(crate) source: u64,
    pub(crate) component: String,
    pub(crate) field: String,
    value_type: String,
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) struct InstanceMember {
    pub(crate) root: Entity,
    pub(crate) source: Option<u64>,
}

#[derive(Component, Default, PartialEq, Eq)]
pub(crate) struct OverrideProblems(pub(crate) Vec<OverrideTarget>);

#[derive(Resource, Default)]
struct AppliedOverrides(HashMap<(Entity, OverrideTarget), (Entity, String, bool)>);

pub(crate) fn supports_override(value: &dyn PartialReflect, path: &str) -> bool {
    !path.contains('[')
        && value.get_represented_type_info().is_some_and(|info| {
            let allowed = [
                TypeId::of::<Name>(),
                TypeId::of::<String>(),
                TypeId::of::<bool>(),
                TypeId::of::<f32>(),
                TypeId::of::<f64>(),
                TypeId::of::<Quat>(),
                TypeId::of::<i8>(),
                TypeId::of::<i16>(),
                TypeId::of::<i32>(),
                TypeId::of::<i64>(),
                TypeId::of::<u8>(),
                TypeId::of::<u16>(),
                TypeId::of::<u32>(),
                TypeId::of::<u64>(),
                TypeId::of::<isize>(),
                TypeId::of::<usize>(),
            ];
            allowed.contains(&info.type_id())
        })
}

pub(crate) fn is_project_link(root: &DynamicWorldRoot) -> bool {
    root.0
        .path()
        .is_some_and(|path| path.source().as_str() == Some(PROJECT_ASSET_SOURCE))
}

pub(crate) fn make_override(
    world: &World,
    member: InstanceMember,
    field: &SceneField,
    value: &dyn Reflect,
) -> Option<FieldOverride> {
    if !field.map_keys.is_empty() || !supports_override(value.as_partial_reflect(), &field.path) {
        return None;
    }
    let registry = world.resource::<AppTypeRegistry>().read();
    let component = registry
        .get(field.component)?
        .type_info()
        .type_path()
        .to_owned();
    let value_type = value.get_represented_type_info()?.type_path().to_owned();
    let value = ron::to_string(&TypedReflectSerializer::new(value, &registry)).ok()?;
    Some(FieldOverride {
        target: OverrideTarget {
            source: member.source?,
            component,
            field: field.path.clone(),
            value_type,
        },
        source_name: world
            .get::<Name>(field.entity)
            .map(|name| name.as_str().to_owned()),
        value,
    })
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
    pub(crate) fn field(&self, world: &World, entity: Entity) -> Option<SceneField> {
        let registry = world.resource::<AppTypeRegistry>().read();
        let component = registry
            .get_with_type_path(&self.target.component)?
            .type_id();
        Some(SceneField {
            entity,
            component,
            path: self.target.field.clone(),
            map_keys: Vec::new(),
        })
    }

    pub(crate) fn value(&self, world: &World) -> Option<Box<dyn Reflect>> {
        let registry = world.resource::<AppTypeRegistry>().read();
        let registration = registry.get_with_type_path(&self.target.value_type)?;
        let mut de = ron::de::Deserializer::from_str(&self.value).ok()?;
        let value = TypedReflectDeserializer::new(registration, &registry)
            .deserialize(&mut de)
            .ok()?;
        de.end().ok()?;
        if !supports_override(value.as_ref(), &self.target.field) {
            return None;
        }
        clone_value(value.as_ref(), &registry)
    }

    fn apply(&self, world: &mut World, entity: Entity) -> bool {
        let (Some(field), Some(value)) = (self.field(world, entity), self.value(world)) else {
            return false;
        };
        let Some(current) = field.read_unchecked(world) else {
            return false;
        };
        current.as_any().type_id() == value.as_any().type_id()
            && (current.reflect_partial_eq(value.as_partial_reflect()) == Some(true)
                || field.write(world, value.as_ref()))
    }
}

pub(crate) fn replace_overrides(
    world: &mut World,
    root: Entity,
    value: &InstanceOverrides,
) -> bool {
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
        if let Some(entity) = live_target(world, root, entry.target.source)
            && let Some(base) = source_value(world, root, &entry.target)
            && let Some(field) = entry.field(world, entity)
        {
            field.write(world, base.as_ref());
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

pub(crate) fn sync_overrides(world: &mut World) {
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
