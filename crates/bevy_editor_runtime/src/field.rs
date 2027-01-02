//! Reads and writes single values inside reflected components.

use std::{any::TypeId, sync::Arc};

use bevy::{
    asset::ReflectHandle,
    prelude::*,
    reflect::{ReflectFromReflect, ReflectPath, ReflectRef, TypeRegistry},
};

/// Type data of enums whose variants start with other values than the defaults of their fields:
/// the value with the variant at an index.
#[derive(Clone)]
pub struct ReflectVariantDefaults(pub fn(usize) -> Option<Box<dyn Reflect>>);

/// A reflected lookup by the key itself, independent of the map's iteration order.
#[derive(Clone)]
pub struct MapKey {
    pub path: String,
    pub key: Arc<dyn Reflect>,
}

impl PartialEq for MapKey {
    fn eq(&self, other: &Self) -> bool {
        self.path == other.path
            && (Arc::ptr_eq(&self.key, &other.key) || same(&*self.key, &*other.key))
    }
}

pub fn read_field(
    world: &World,
    entity: Entity,
    component: TypeId,
    map_keys: &[MapKey],
    path: &str,
) -> Option<Box<dyn Reflect>> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let component = registry.get_type_data::<ReflectComponent>(component)?;
    let root = component.reflect(world.get_entity(entity).ok()?)?;
    clone_value(
        field_value(root.as_partial_reflect(), map_keys, path)?,
        &registry,
    )
}

pub fn write_field(
    world: &mut World,
    entity: Entity,
    component: TypeId,
    map_keys: &[MapKey],
    path: &str,
    new: &dyn Reflect,
) -> bool {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(component) = registry.get_type_data::<ReflectComponent>(component) else {
        return false;
    };
    let Ok(mut entity) = world.get_entity_mut(entity) else {
        return false;
    };
    let Some(mut root) = component.reflect_mut(&mut entity) else {
        return false;
    };
    set_value(
        root.as_partial_reflect_mut(),
        map_keys,
        path,
        new,
        &registry,
    )
}

/// Writes one value inside a component's value.
pub fn set_value(
    root: &mut dyn PartialReflect,
    map_keys: &[MapKey],
    path: &str,
    new: &dyn Reflect,
    registry: &TypeRegistry,
) -> bool {
    let Some(target) = field_value_mut(root, map_keys, path) else {
        return false;
    };
    if matches!(
        new.reflect_ref(),
        ReflectRef::List(_) | ReflectRef::Map(_) | ReflectRef::Set(_) | ReflectRef::Enum(_)
    ) || registry
        .get_type_data::<ReflectHandle>(new.as_any().type_id())
        .is_some()
    {
        // Applying reflected collections merges entries. Replace the whole value to replay removals.
        let Some(replacement) = clone_value(new.as_partial_reflect(), registry) else {
            return false;
        };
        return target
            .try_as_reflect_mut()
            .is_some_and(|target| target.set(replacement).is_ok());
    }
    target.try_apply(new.as_partial_reflect()).is_ok()
}

pub fn field_value<'a>(
    mut root: &'a dyn PartialReflect,
    map_keys: &[MapKey],
    path: &str,
) -> Option<&'a dyn PartialReflect> {
    for entry in map_keys {
        if !entry.path.is_empty() {
            root = entry.path.as_str().reflect_element(root).ok()?;
        }
        root = root
            .reflect_ref()
            .as_map()
            .ok()?
            .get(entry.key.as_ref().as_partial_reflect())?;
    }
    if path.is_empty() {
        Some(root)
    } else {
        path.reflect_element(root).ok()
    }
}

fn field_value_mut<'a>(
    mut root: &'a mut dyn PartialReflect,
    map_keys: &[MapKey],
    path: &str,
) -> Option<&'a mut dyn PartialReflect> {
    for entry in map_keys {
        if !entry.path.is_empty() {
            root = entry.path.as_str().reflect_element_mut(root).ok()?;
        }
        root = root
            .reflect_mut()
            .as_map()
            .ok()?
            .get_mut(entry.key.as_ref().as_partial_reflect())?;
    }
    if path.is_empty() {
        Some(root)
    } else {
        path.reflect_element_mut(root).ok()
    }
}

pub fn clone_value(
    value: &dyn PartialReflect,
    registry: &TypeRegistry,
) -> Option<Box<dyn Reflect>> {
    value.reflect_clone().ok().or_else(|| {
        let id = value.get_represented_type_info()?.type_id();
        registry
            .get_type_data::<ReflectFromReflect>(id)?
            .from_reflect(value)
    })
}

pub fn same(a: &dyn Reflect, b: &dyn Reflect) -> bool {
    if let (Some(a), Some(b)) = (a.downcast_ref::<f32>(), b.downcast_ref::<f32>()) {
        return a.to_bits() == b.to_bits();
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<f64>(), b.downcast_ref::<f64>()) {
        return a.to_bits() == b.to_bits();
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<Quat>(), b.downcast_ref::<Quat>()) {
        return a.to_array().map(f32::to_bits) == b.to_array().map(f32::to_bits);
    }
    a.reflect_partial_eq(b.as_partial_reflect()) == Some(true)
}
