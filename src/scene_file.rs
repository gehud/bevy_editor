//! File operations for the single scene being edited.

use std::{
    collections::HashMap,
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{EphemeralHandleBehavior, HandleSerializeProcessor},
    camera::{
        primitives::CascadesFrusta,
        visibility::{CascadesVisibleEntities, VisibilityClass},
    },
    ecs::{
        entity::{EntityHashMap, EntityHashSet},
        entity_disabling::Disabled,
        query::Allow,
        relationship::RelationshipTarget,
    },
    light::Cascades,
    prelude::*,
    reflect::serde::TypedReflectSerializer,
    world_serialization::{WorldInstance, serde::WorldDeserializer},
};
use rfd::{FileDialog, MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
use serde::de::DeserializeSeed;

use crate::{
    ProjectRoot,
    editing::{SceneFilter, Selection},
    ui::SceneTreeState,
};

pub struct SceneFilePlugin;

impl Plugin for SceneFilePlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<SceneDocument>();
        app.add_systems(
            SpawnScene,
            crate::scene_instance::stop_recursive_instances
                .before(bevy::app::SceneSpawnerSystems::WorldInstanceSpawn),
        );
    }
}

#[derive(Resource, Default)]
pub(crate) struct SceneDocument(pub Option<PathBuf>);

#[derive(Component, Copy, Clone)]
pub(crate) enum FileAction {
    New,
    Open,
    Save,
    SaveAs,
}

impl FileAction {
    pub fn run(self, world: &mut World) {
        if let Err(err) = self.apply(world) {
            MessageDialog::new()
                .set_level(MessageLevel::Error)
                .set_title("Scene file error")
                .set_description(err.to_string())
                .show();
        }
    }

    fn apply(self, world: &mut World) -> Result<(), Box<dyn std::error::Error>> {
        let current = world.resource::<SceneDocument>().0.clone();
        let mut dialog = FileDialog::new().add_filter("Bevy scene", &["scn.ron", "ron"]);
        if let Some(dir) = current
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .or_else(|| world.get_resource::<ProjectRoot>().map(|p| p.0.clone()))
        {
            dialog = dialog.set_directory(dir);
        }
        let entities = scene_entities(world);
        let next = match self {
            Self::New | Self::Open => {
                let path = if matches!(self, Self::Open) {
                    let Some(path) = dialog.pick_file() else {
                        return Ok(());
                    };
                    Some(path)
                } else {
                    None
                };
                if (current.is_some() || !entities.is_empty())
                    && MessageDialog::new()
                        .set_title("Replace current scene?")
                        .set_description("Any unsaved changes to the current scene will be lost.")
                        .set_buttons(MessageButtons::OkCancel)
                        .show()
                        != MessageDialogResult::Ok
                {
                    return Ok(());
                }
                if let Some(path) = &path {
                    open(world, path)?;
                }
                remove_entities(world, &entities);
                world.resource_mut::<Selection>().clear();
                path
            }
            Self::Save | Self::SaveAs => {
                let target = if matches!(self, Self::Save) {
                    current.clone()
                } else {
                    None
                };
                let Some(path) = target.or_else(|| {
                    let name = current
                        .as_deref()
                        .and_then(Path::file_name)
                        .and_then(|s| s.to_str())
                        .unwrap_or("Untitled.scn.ron");
                    dialog.set_file_name(name).save_file()
                }) else {
                    return Ok(());
                };
                let data = serialize(world, &entities, &path)?;
                let mut temp =
                    tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
                temp.write_all(data.as_bytes())?;
                temp.as_file().sync_all()?;
                temp.persist(&path)?;
                Some(path)
            }
        };
        world.resource_mut::<SceneDocument>().0 = next;
        Ok(())
    }
}

fn scene_entities(world: &mut World) -> EntityHashSet {
    world
        .query_filtered::<Entity, (SceneFilter, Allow<Disabled>)>()
        .iter(world)
        .collect()
}

fn remove_entities(world: &mut World, entities: &EntityHashSet) {
    // A scene parent may have an editor-owned child; detach it before recursive despawn.
    let retained: Vec<_> = entities
        .iter()
        .filter_map(|e| world.get::<Children>(*e))
        .flat_map(|children| children.iter())
        .filter(|e| !entities.contains(e))
        .collect();
    for child in retained {
        world.entity_mut(child).remove::<ChildOf>();
    }
    for &entity in entities {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

fn serialize(
    world: &World,
    entities: &EntityHashSet,
    destination: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    let registry = world.resource::<AppTypeRegistry>();
    // Instance content is spawned again from the asset when the root is loaded.
    let instances = world.resource::<WorldInstanceSpawner>();
    let generated: EntityHashSet = entities
        .iter()
        .filter_map(|entity| world.get::<WorldInstance>(*entity))
        .flat_map(|instance| instances.iter_instance_entities(**instance))
        .collect();
    let authored: EntityHashSet = entities.difference(&generated).copied().collect();
    let mut scene = DynamicWorldBuilder::from_world(world, &registry.read())
        .deny_component::<Children>()
        .deny_component::<ChildOf>()
        .deny_component::<GlobalTransform>()
        .deny_component::<InheritedVisibility>()
        .deny_component::<ViewVisibility>()
        .deny_component::<VisibilityClass>()
        .deny_component::<Cascades>()
        .deny_component::<CascadesFrusta>()
        .deny_component::<CascadesVisibleEntities>()
        .extract_entities(authored.iter().copied())
        .build();
    crate::scene_instance::validate_links(
        world,
        Some(destination),
        crate::scene_instance::links(&scene),
    )?;
    let registry = registry.read();
    let order: HashMap<_, _> = world
        .resource::<SceneTreeState>()
        .root_order
        .iter()
        .enumerate()
        .map(|(i, e)| (*e, i))
        .collect();
    scene
        .entities
        .sort_by_key(|e| order.get(&e.entity).copied().unwrap_or(usize::MAX));
    // Bevy otherwise silently replaces procedural asset handles with default handles.
    let processor = HandleSerializeProcessor {
        ephemeral_handle_behavior: EphemeralHandleBehavior::Error,
    };
    for entity in &mut scene.entities {
        if let Some(parent) = world.get::<ChildOf>(entity.entity)
            && authored.contains(&parent.parent())
        {
            entity.components.push(Box::new(parent.clone()));
        }
        if let Some(children) = world.get::<Children>(entity.entity) {
            let children: Vec<_> = children.iter().filter(|e| authored.contains(e)).collect();
            if !children.is_empty() {
                entity
                    .components
                    .push(Box::new(Children::from_collection_risky(children)));
            }
        }
        for component in &entity.components {
            ron::to_string(&TypedReflectSerializer::with_processor(
                component.as_partial_reflect(),
                &registry,
                &processor,
            ))
            .map_err(|err| {
                format!(
                    "Cannot save {} on {:?}: {err}",
                    component.reflect_type_path(),
                    entity.entity
                )
            })?;
        }
    }
    Ok(scene.serialize(&registry)?)
}

pub(crate) fn decode(
    world: &World,
    bytes: &[u8],
) -> Result<DynamicWorld, Box<dyn std::error::Error>> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let mut server = world.resource::<AssetServer>().clone();
    let mut de = ron::de::Deserializer::from_bytes(bytes)?;
    let scene = WorldDeserializer {
        type_registry: &registry,
        load_from_path: &mut server,
    }
    .deserialize(&mut de)
    .map_err(|e| de.span_error(e))?;
    de.end()?;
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

fn open(world: &mut World, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let scene = decode(world, &fs::read(path)?)?;
    crate::scene_instance::validate_links(world, Some(path), crate::scene_instance::links(&scene))?;
    let mut map = EntityHashMap::default();
    if let Err(err) = scene.write_to_world(world, &mut map) {
        remove_entities(world, &map.values().copied().collect());
        return Err(err.into());
    }
    Ok(())
}

/// Bevy restores both sides of relationships without running hierarchy hooks. Reject
/// inconsistent links before spawning anything or passing them to the Scene Tree.
fn validate_hierarchy(scene: &DynamicWorld) -> Result<(), &'static str> {
    let mut parents = EntityHashMap::default();
    let mut listed = EntityHashMap::default();
    let mut descendants = EntityHashMap::default();
    let mut roots = Vec::new();
    for entity in &scene.entities {
        let mut children = Vec::new();
        if !entity
            .components
            .iter()
            .any(|c| c.represents::<Transform>())
            || entity.components.iter().any(|c| c.represents::<Node>())
        {
            return Err("Only scene entities with a Transform can be opened");
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::EditorOnly;

    #[test]
    fn linked_scenes_allow_shared_children_and_reject_cycles_before_replacing_a_document() {
        use crate::{project::register_asset_source, scene_instance::SceneAsset};
        use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("assets");
        fs::create_dir(&folder).unwrap();
        let mut app = App::new();
        register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
        ))
        .init_resource::<SceneDocument>()
        .init_resource::<SceneTreeState>()
        .init_resource::<Selection>()
        .insert_resource(ProjectRoot(project.path().into()));
        let world = app.world_mut();
        let write = |filename: &str, dependencies: &[&str]| {
            let mut scene = DynamicWorld::default();
            for (i, path) in dependencies.iter().enumerate() {
                let handle = world
                    .resource::<AssetServer>()
                    .load(format!("project://{path}"));
                scene.entities.push(DynamicEntity {
                    entity: Entity::from_bits(i as u64 + 1),
                    components: vec![
                        Box::new(Transform::default()),
                        Box::new(DynamicWorldRoot(handle)),
                    ],
                });
            }
            let data = scene
                .serialize(&world.resource::<AppTypeRegistry>().read())
                .unwrap();
            fs::write(folder.join(filename), data).unwrap();
        };
        write("leaf.scn.ron", &[]);
        write("branch.scn.ron", &["leaf.scn.ron", "leaf.scn.ron"]);
        write("cycle.scn.ron", &["branch.scn.ron"]);
        let asset = SceneAsset::Dynamic("project://branch.scn.ron".into());
        let parent = world.spawn(Transform::default()).id();
        let position = Vec3::new(1., 2., 3.);
        asset.instantiate(world, Some(parent), position).unwrap();
        let instance = world.resource::<Selection>().primary().unwrap();
        assert_eq!(world.get::<ChildOf>(instance).unwrap().parent(), parent);
        assert_eq!(
            world.get::<Transform>(instance).unwrap().translation,
            position
        );
        let entities = scene_entities(world);
        let leaf = folder.join("leaf.scn.ron");
        assert!(
            serialize(world, &entities, &leaf)
                .unwrap_err()
                .to_string()
                .contains("Recursive")
        );
        world.resource_mut::<SceneDocument>().0 = Some(leaf.clone());
        assert!(asset.instantiate(world, None, position).is_err());
        assert!(
            SceneAsset::Dynamic("project://leaf.scn.ron".into())
                .instantiate(world, None, position)
                .is_err()
        );
        assert_eq!(world.resource::<Selection>().primary(), Some(instance));
        // Now create an already-cyclic graph on disk: branch -> leaf -> branch.
        fs::copy(folder.join("cycle.scn.ron"), leaf).unwrap();
        let cycle = folder.join("cycle.scn.ron");
        assert!(
            open(world, &cycle)
                .unwrap_err()
                .to_string()
                .contains("Recursive")
        );
        assert_eq!(scene_entities(world), entities);
    }

    #[test]
    fn scene_round_trip_remaps_children_and_keeps_editor_entities() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<SceneTreeState>();
        let world = app.world_mut();
        let root = world.spawn((Name::new("Root"), Transform::default())).id();
        let transform = Transform::from_xyz(3., 4., 5.);
        world.spawn((Name::new("Child"), transform, ChildOf(root)));
        let editor = world
            .spawn((EditorOnly, Transform::default(), ChildOf(root)))
            .id();
        let ui = world.spawn(Node::default()).id();
        let old = scene_entities(world);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.scn.ron");
        let data = serialize(world, &old, &path).unwrap();
        fs::write(&path, b"incomplete file").unwrap();
        assert!(open(world, &path).is_err());
        assert!(world.get_entity(root).is_ok());
        fs::write(&path, data).unwrap();
        open(world, &path).unwrap();
        remove_entities(world, &old);
        assert!(world.get_entity(ui).is_ok());
        assert!(world.get_entity(editor).is_ok());
        assert!(world.get::<ChildOf>(editor).is_none());
        assert_eq!(scene_entities(world).len(), 2);
        let (parent, name, actual) = world
            .query::<(&ChildOf, &Name, &Transform)>()
            .single(world)
            .unwrap();
        assert_eq!(name.as_str(), "Child");
        assert_eq!(*actual, transform);
        assert_eq!(world.get::<Name>(parent.parent()).unwrap().as_str(), "Root");
    }
}
