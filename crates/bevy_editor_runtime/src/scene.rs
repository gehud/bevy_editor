//! Reads scene files: Bevy's `.scn.ron` format, with editor data in comments at the top.

use std::{collections::HashMap, fs, path::Path};

use bevy::{
    asset::LoadFromPath,
    ecs::{entity::EntityHashMap, reflect::ReflectComponentFns},
    prelude::*,
    reflect::{FromReflect, TypeRegistry},
    ui::UiTargetCamera,
    world_serialization::serde::WorldDeserializer,
};
use serde::de::DeserializeSeed;

use crate::overrides::InstanceOverrides;

pub fn load_game_scene(world: &mut World, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let bytes = fs::read(path)?;
    let mut scene = decode(world, &bytes)?;
    attach_overrides(
        &mut scene,
        &bytes,
        &world.resource::<AppTypeRegistry>().read(),
    )
    .map_err(|error| error.to_string())?;
    let references = instance_references(&bytes)?;
    let mut map = EntityHashMap::default();
    scene.write_to_world(world, &mut map)?;
    if std::env::var_os(crate::session::SESSION_ENV).is_some() {
        let ids = map.iter().map(|(file, game)| (*game, file.to_bits()));
        world.insert_resource(crate::live::SceneIds(ids.collect()));
    }
    crate::instance::restore_instance_references(world, &map, references);
    Ok(())
}

pub fn register_scene_loader(app: &mut App) {
    app.register_type::<InstanceOverrides>()
        .register_type::<crate::compat::MissingComponents>();
    // This loader replaces Bevy's on purpose: the last one registered for a type and extension
    // wins. Silence the duplicate-loader warning for this registration only.
    bevy::log::tracing::subscriber::with_default(
        bevy::log::tracing::subscriber::NoSubscriber::default(),
        || app.init_asset_loader::<crate::loader::EditorSceneLoader>(),
    );
    crate::material::register(app);
    crate::model_materials::register(app);
    app.register_type::<crate::environment::SceneEnvironment>();
    // The color grading of every 3D camera has one, and Bevy cannot save it.
    app.register_type::<std::ops::Range<f32>>()
        .register_type_data::<std::ops::Range<f32>, ReflectSerialize>()
        .register_type_data::<std::ops::Range<f32>, ReflectDeserialize>();
    crate::clip::register(app);
    crate::animator::register(app);
    crate::sprites::register(app);
    crate::tilemap::register(app);
    register_ui_camera_mapping(app);
}

/// Registers the component types of Bevy that `DefaultPlugins` would register, for tests.
#[doc(hidden)]
pub fn register_scene_types(app: &mut App) {
    app.world()
        .resource::<AppTypeRegistry>()
        .write()
        .register_derived_types();
}

pub fn register_ui_camera_mapping(app: &mut App) {
    // Bevy 0.20 reflects UiTargetCamera but its component does not map entity references.
    let mut fns = ReflectComponentFns::new::<UiTargetCamera>();
    fns.map_entities = |value, mapper| {
        if let Some(target) = value.downcast_mut::<UiTargetCamera>() {
            target.0 = mapper.get_mapped(target.0);
        }
    };
    fns.apply_or_insert_mapped = |entity, value, _, mapper, mode| {
        if let Some(target) = UiTargetCamera::from_reflect(value) {
            entity.insert_with_relationship_hook_mode(
                UiTargetCamera(mapper.get_mapped(target.0)),
                mode,
            );
        }
    };
    app.register_type::<UiTargetCamera>();
    app.world()
        .resource::<AppTypeRegistry>()
        .write()
        .get_mut(std::any::TypeId::of::<UiTargetCamera>())
        .unwrap()
        .insert(ReflectComponent::new(fns));
}

/// The version of the format. Files without it are from before versions, and still supported.
pub const SCENE_VERSION: u32 = 1;
pub const SCENE_VERSION_HEADER: &str = "// bevy_editor_scene_version ";
pub const INSTANCE_REFERENCES_HEADER: &str = "// bevy_editor_instance_references_v1 ";
pub const INSTANCE_OVERRIDES_HEADER: &str = "// bevy_editor_instance_overrides_v1 ";
pub const SCENE_KEY_CURSOR_HEADER: &str = "// bevy_editor_scene_key_cursor_v1 ";

pub fn scene_header<'a>(bytes: &'a [u8], prefix: &str) -> Option<&'a [u8]> {
    bytes
        .split(|&byte| byte == b'\n')
        .take_while(|line| line.starts_with(b"//"))
        .find_map(|line| line.strip_prefix(prefix.as_bytes()))
}

pub fn saved_key_cursor(bytes: &[u8]) -> Result<Option<u64>, ron::error::SpannedError> {
    scene_header(bytes, SCENE_KEY_CURSOR_HEADER)
        .map(ron::de::from_bytes)
        .transpose()
}

pub fn instance_references(
    bytes: &[u8],
) -> Result<Vec<crate::instance::SavedInstanceReference>, Box<dyn std::error::Error>> {
    if let Some(data) = scene_header(bytes, INSTANCE_REFERENCES_HEADER) {
        Ok(ron::de::from_bytes(data)?)
    } else {
        Ok(Vec::new())
    }
}

pub type SavedOverrides = Vec<(u64, InstanceOverrides)>;

pub fn overrides_header(bytes: &[u8]) -> Result<Option<SavedOverrides>, ron::error::SpannedError> {
    scene_header(bytes, INSTANCE_OVERRIDES_HEADER)
        .map(ron::de::from_bytes)
        .transpose()
}

pub fn attach_overrides(
    scene: &mut DynamicWorld,
    bytes: &[u8],
    registry: &TypeRegistry,
) -> Result<(), BevyError> {
    let Some(entries) = overrides_header(bytes)? else {
        return Ok(());
    };
    let count = entries.len();
    let mut entries: HashMap<_, _> = entries.into_iter().collect();
    if entries.len() != count {
        return Err("Duplicate scene override root".into());
    }
    for entity in &mut scene.entities {
        if let Some(mut data) = entries.remove(&entity.entity.to_bits()) {
            for entry in &mut data.0 {
                let target = &mut entry.target;
                crate::compat::update_field_path(
                    registry,
                    &mut target.component,
                    &mut target.field,
                );
            }
            if !entity.components.iter().any(|component| {
                component.represents::<DynamicWorldRoot>()
                    || component.represents::<WorldAssetRoot>()
            }) {
                return Err("Scene overrides require a linked scene root".into());
            }
            entity.components.push(Box::new(data));
        }
    }
    if !entries.is_empty() {
        return Err("Scene override root does not exist".into());
    }
    Ok(())
}

pub fn decode(world: &World, bytes: &[u8]) -> Result<DynamicWorld, Box<dyn std::error::Error>> {
    let mut server = world.resource::<AssetServer>().clone();
    decode_with(world.resource::<AppTypeRegistry>(), bytes, &mut server)
}

pub fn decode_with(
    registry: &AppTypeRegistry,
    bytes: &[u8],
    loader: &mut dyn LoadFromPath,
) -> Result<DynamicWorld, Box<dyn std::error::Error>> {
    let registry = registry.read();
    let mut scene = read_world(&registry, bytes, loader).map_err(|error| error.to_string())?;
    for entry in &mut scene.entities {
        // Insert the built-in camera bundle first so Camera's hook sees its render graph.
        if let Some(index) = entry.components.iter().position(|component| {
            component.represents::<Camera2d>() || component.represents::<Camera3d>()
        }) {
            let camera = entry.components.remove(index);
            entry.components.insert(0, camera);
        }
    }
    if !scene.resources.is_empty() {
        return Err("Editor scenes cannot replace application resources".into());
    }
    // The asynchronous instance spawner expects every entry to be insertable and
    // panics on non-component types. Reject these before handing it the file.
    for component in scene.entities.iter().flat_map(|entity| &entity.components) {
        if !component.get_represented_type_info().is_some_and(|info| {
            registry
                .get_type_data::<ReflectComponent>(info.type_id())
                .is_some()
        }) {
            return Err(format!(
                "{} is not a registered scene component",
                component.reflect_type_path()
            )
            .into());
        }
    }
    validate_hierarchy(&scene)?;
    Ok(scene)
}

/// Reads the entities of a scene file. Components that cannot be read end up in
/// [`MissingComponents`](crate::compat::MissingComponents).
pub fn read_world(
    registry: &TypeRegistry,
    bytes: &[u8],
    loader: &mut dyn LoadFromPath,
) -> Result<DynamicWorld, BevyError> {
    let version: u32 = scene_header(bytes, SCENE_VERSION_HEADER)
        .map(ron::de::from_bytes)
        .transpose()?
        .unwrap_or(0);
    if version > SCENE_VERSION {
        return Err("This scene was saved by a newer version of the editor".into());
    }
    let first = read_known(registry, bytes, loader);
    let readable = first.as_ref().is_ok_and(|scene| {
        scene
            .entities
            .iter()
            .flat_map(|entity| &entity.components)
            .all(|component| {
                component.get_represented_type_info().is_some_and(|info| {
                    registry
                        .get_type_data::<ReflectComponent>(info.type_id())
                        .is_some()
                })
            })
    });
    if readable {
        return Ok(first?);
    }
    let Some((text, missing)) = crate::compat::repair(registry, bytes) else {
        return Ok(first?);
    };
    let mut scene = read_known(registry, text.as_bytes(), loader)?;
    for (id, missing) in missing {
        for component in &missing.0 {
            warn!(
                "Entity {id}: cannot read {}: {}",
                component.type_path, component.problem
            );
        }
        if let Some(entity) = scene
            .entities
            .iter_mut()
            .find(|entity| entity.entity.to_bits() == id)
        {
            entity.components.push(Box::new(missing));
        }
    }
    Ok(scene)
}

fn read_known(
    registry: &TypeRegistry,
    bytes: &[u8],
    loader: &mut dyn LoadFromPath,
) -> Result<DynamicWorld, ron::error::SpannedError> {
    let mut de = ron::de::Deserializer::from_bytes(bytes)?;
    let scene = WorldDeserializer {
        type_registry: registry,
        load_from_path: loader,
    }
    .deserialize(&mut de)
    .map_err(|error| de.span_error(error))?;
    de.end().map_err(|error| de.span_error(error))?;
    Ok(scene)
}

/// Bevy restores both sides of relationships without running hierarchy hooks. Reject
/// inconsistent links before spawning anything or passing them to the Scene Tree.
pub fn validate_hierarchy(scene: &DynamicWorld) -> Result<(), &'static str> {
    let mut parents = EntityHashMap::default();
    let mut listed = EntityHashMap::default();
    let mut descendants = EntityHashMap::default();
    let mut roots = Vec::new();
    for entity in &scene.entities {
        let mut children = Vec::new();
        for component in &entity.components {
            if let Some(link) = component.try_downcast_ref::<ChildOf>() {
                parents.insert(entity.entity, link.parent());
            }
            if let Some(links) = component.try_downcast_ref::<Children>() {
                for child in links.iter() {
                    if listed.insert(child, entity.entity).is_some() {
                        return Err("Duplicate child in scene hierarchy");
                    }
                    children.push(child);
                }
            }
        }
        if !parents.contains_key(&entity.entity) {
            roots.push(entity.entity);
        }
        if descendants.insert(entity.entity, children).is_some() {
            return Err("Duplicate entity in scene");
        }
    }
    if parents != listed {
        return Err("Inconsistent parent and child links in scene");
    }
    while let Some(entity) = roots.pop() {
        roots.extend(
            descendants
                .remove(&entity)
                .ok_or("Invalid scene hierarchy")?,
        );
    }
    if !descendants.is_empty() {
        return Err("Cycle in scene hierarchy");
    }
    Ok(())
}
