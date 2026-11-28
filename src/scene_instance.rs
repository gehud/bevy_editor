//! Linked scene instances and cycle checks shared by drag-and-drop and scene files.

use std::{
    collections::HashSet,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, io::file::FileAssetReader},
    prelude::*,
    tasks::block_on,
    world_serialization::WorldInstance,
};

use crate::{
    ProjectRoot,
    editing::Selection,
    project::PROJECT_ASSET_SOURCE,
    scene_file::{SceneDocuments, decode},
};

type Error = Box<dyn std::error::Error>;

#[derive(Component, Clone)]
pub(crate) enum SceneAsset {
    Dynamic(AssetPath<'static>),
    World(AssetPath<'static>),
}

impl SceneAsset {
    pub(crate) fn name(&self) -> &str {
        let path = match self {
            Self::Dynamic(path) | Self::World(path) => path,
        };
        path.label()
            .or_else(|| path.path().file_name()?.to_str())
            .unwrap_or("Scene")
    }
    pub(crate) fn instantiate(
        &self,
        world: &mut World,
        parent: Option<Entity>,
        position: Vec3,
    ) -> Result<(), Error> {
        if let Some(parent) = parent {
            if world.get_entity(parent).is_err() {
                return Err("Drop target no longer exists".into());
            }
            if owning_instance(world, parent).is_some() {
                return Err("Drop onto the instance root instead of its generated contents".into());
            }
        }
        if let Self::Dynamic(path) = self {
            validate_links(
                world,
                world.resource::<SceneDocuments>().current_path(),
                vec![path.clone()],
            )?;
        }
        let server = world.resource::<AssetServer>().clone();
        let mut entity = world.spawn((
            Name::new(self.name().to_owned()),
            Transform::from_translation(position),
        ));
        match self {
            Self::Dynamic(path) => {
                entity.insert(DynamicWorldRoot(server.load(path.clone())));
            }
            Self::World(path) => {
                entity.insert(WorldAssetRoot(server.load(path.clone())));
            }
        }
        if let Some(parent) = parent {
            entity.insert(ChildOf(parent));
        }
        let id = entity.id();
        world.resource_mut::<Selection>().select(id);
        world
            .resource_mut::<SceneDocuments>()
            .active_history_mut()
            .mark_untracked_edit();
        Ok(())
    }
}

/// The parent instance that actually generated this entity. An authored child of
/// an instance wrapper is independent, even if it happens to reference the same asset.
fn owning_instance(world: &World, entity: Entity) -> Option<Entity> {
    let spawner = world.resource::<WorldInstanceSpawner>();
    let mut ancestor = entity;
    while let Some(parent) = world.get::<ChildOf>(ancestor) {
        ancestor = parent.parent();
        if let Some(instance) = world.get::<WorldInstance>(ancestor)
            && spawner
                .iter_instance_entities(**instance)
                .any(|e| e == entity)
        {
            return Some(ancestor);
        }
    }
    None
}

type ChangedInstanceRoot = Or<(Changed<DynamicWorldRoot>, Changed<WorldAssetRoot>)>;

/// Also guard at spawn time: custom loaders and asset reloads can introduce links
/// that were not present in the files checked by the editor.
pub(crate) fn stop_recursive_instances(
    changed: Query<Entity, ChangedInstanceRoot>,
    world: &World,
    mut commands: Commands,
) {
    let asset_id = |entity| {
        world
            .get::<DynamicWorldRoot>(entity)
            .map(|root| root.id().untyped())
            .or_else(|| {
                world
                    .get::<WorldAssetRoot>(entity)
                    .map(|root| root.id().untyped())
            })
    };
    for entity in &changed {
        let id = asset_id(entity);
        let mut ancestor = owning_instance(world, entity);
        while let Some(owner) = ancestor {
            if asset_id(owner) == id {
                warn!("Stopped recursive scene instance {entity} before spawning its children");
                commands
                    .entity(entity)
                    .remove::<(DynamicWorldRoot, WorldAssetRoot)>();
                break;
            }
            ancestor = owning_instance(world, owner);
        }
    }
}

pub(crate) fn links(scene: &DynamicWorld) -> Vec<AssetPath<'static>> {
    scene
        .entities
        .iter()
        .flat_map(|entity| &entity.components)
        .filter_map(|component| {
            component
                .try_downcast_ref::<DynamicWorldRoot>()?
                .0
                .path()
                .cloned()
        })
        .collect()
}

#[derive(Hash, Eq, PartialEq, Clone)]
enum SceneKey {
    File(PathBuf),
    Asset(AssetPath<'static>),
}

fn file_key(path: &Path) -> SceneKey {
    SceneKey::File(path.canonicalize().unwrap_or_else(|_| path.to_owned()))
}

pub(crate) fn scene_asset_file(world: &World, path: &AssetPath<'_>) -> Option<PathBuf> {
    let root = match path.source().as_str() {
        Some(PROJECT_ASSET_SOURCE) => world
            .get_resource::<ProjectRoot>()
            .map(|p| p.0.join("assets")),
        None => Some(FileAssetReader::get_base_path().join("assets")),
        _ => None,
    };
    root.map(|root| root.join(path.path()))
}

fn key(world: &World, path: &AssetPath<'static>) -> SceneKey {
    scene_asset_file(world, path)
        .map_or_else(|| SceneKey::Asset(path.clone()), |file| file_key(&file))
}

/// Visit each file once. Only a link back into the current branch (or to the
/// document being written) is a cycle; siblings may share an asset.
pub(crate) fn validate_links(
    world: &World,
    document: Option<&Path>,
    roots: Vec<AssetPath<'static>>,
) -> Result<(), Error> {
    enum Visit {
        Enter(AssetPath<'static>),
        Leave(SceneKey),
    }
    let mut active = HashSet::new();
    if let Some(document) = document {
        active.insert(file_key(document));
    }
    let mut complete = HashSet::new();
    let mut pending: Vec<_> = roots.into_iter().map(Visit::Enter).collect();
    while let Some(visit) = pending.pop() {
        match visit {
            Visit::Enter(path) => {
                if path.is_unapproved() {
                    return Err(format!("Scene path is outside its asset source: {path}").into());
                }
                let key = key(world, &path);
                if complete.contains(&key) {
                    continue;
                }
                if !active.insert(key.clone()) {
                    return Err(format!("Recursive scene reference to {path}").into());
                }
                let source = world.resource::<AssetServer>().get_source(path.source())?;
                let bytes = block_on(async {
                    let mut bytes = Vec::new();
                    source
                        .reader()
                        .read(path.path())
                        .await?
                        .read_to_end(&mut bytes)
                        .await?;
                    Ok::<_, Error>(bytes)
                })
                .map_err(|e| format!("Cannot read scene {path}: {e}"))?;
                let scene =
                    decode(world, &bytes).map_err(|e| format!("Cannot instantiate {path}: {e}"))?;
                pending.push(Visit::Leave(key));
                pending.extend(links(&scene).into_iter().map(Visit::Enter));
            }
            Visit::Leave(key) => {
                active.remove(&key);
                complete.insert(key);
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

    #[test]
    fn runtime_guard_stops_generated_cycles_but_allows_sibling_instances() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ));
        let handle: Handle<DynamicWorld> =
            bevy::asset::uuid_handle!("72abf517-07af-413c-8509-acdef9177ab5");
        let scene = DynamicWorld {
            entities: vec![DynamicEntity {
                entity: Entity::from_bits(1),
                components: vec![Box::new(DynamicWorldRoot(handle.clone()))],
            }],
            resources: vec![],
        };
        app.world_mut()
            .resource_mut::<Assets<DynamicWorld>>()
            .insert(handle.id(), scene)
            .unwrap();
        let first = app.world_mut().spawn(DynamicWorldRoot(handle.clone())).id();
        let second = app.world_mut().spawn(DynamicWorldRoot(handle)).id();
        for _ in 0..8 {
            app.update();
        }
        let world = app.world_mut();
        assert_eq!(world.query::<&DynamicWorldRoot>().iter(world).count(), 2);
        for root in [first, second] {
            let children = world.get::<Children>(root).unwrap();
            assert_eq!(children.len(), 1);
            assert!(world.get::<Children>(children[0]).is_none());
        }
    }
}
