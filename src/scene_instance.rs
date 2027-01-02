//! Placing linked scenes, cycle checks, and what the editor adds when an instance reloads.

pub(crate) use bevy_editor_runtime::{
    instance::{restore_instance_references, save_instance_references, stop_recursive_instances},
    overrides::{
        FieldOverride, InstanceMember, InstanceOverrides, OverrideKind, OverrideProblems,
        OverrideTarget, add_component, can_override, is_project_link, make_override,
        remove_from_instance, replace_overrides, source_path, supports_override, sync_overrides,
    },
};

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::Mutex,
    time::SystemTime,
};

use bevy::{
    asset::{AssetPath, io::file::FileAssetReader},
    prelude::*,
    tasks::block_on,
};
use bevy_editor_runtime::instance::{find_reloaded_entities, owning_instance, remap_references};

use crate::{
    ProjectRoot,
    editing::EditorOnly,
    project::PROJECT_ASSET_SOURCE,
    scene_edit::SceneEdit,
    scene_file::{SceneDocuments, decode},
};

type Error = Box<dyn std::error::Error>;

#[derive(Component, Clone)]
pub(crate) enum SceneAsset {
    Dynamic(AssetPath<'static>),
    World(AssetPath<'static>),
    /// The main scene of a model file, named after the file.
    Model(AssetPath<'static>),
}

/// Shows where a scene that is dragged into a viewport will go. It is a link like the one that a drop
/// makes, but does not belong to the edited scene.
#[derive(Component)]
pub(crate) struct ScenePreview;

/// Keeps what a preview has loaded out of the edited scene.
pub(crate) fn mark_previews(
    previews: Query<Entity, With<ScenePreview>>,
    children: Query<&Children>,
    marked: Query<(), With<EditorOnly>>,
    mut commands: Commands,
) {
    for preview in &previews {
        for entity in children.iter_descendants(preview) {
            if !marked.contains(entity) {
                commands.entity(entity).insert(EditorOnly);
            }
        }
    }
}

impl SceneAsset {
    pub(crate) fn name(&self) -> &str {
        let path = match self {
            Self::Dynamic(path) | Self::World(path) => path,
            Self::Model(path) => {
                let name = path.path().file_stem().and_then(|name| name.to_str());
                return name.unwrap_or("Model");
            }
        };
        path.label()
            .or_else(|| path.path().file_name()?.to_str())
            .unwrap_or("Scene")
    }

    /// Whether the scene can be in the edited one.
    fn check(&self, world: &World) -> Result<(), Error> {
        let Self::Dynamic(path) = self else {
            return Ok(());
        };
        let document = world.resource::<SceneDocuments>().current_path();
        validate_links(world, document, vec![path.clone()])
    }

    /// Spawns a preview, which stays empty if the scene cannot be placed.
    pub(crate) fn preview(&self, world: &mut World, transform: Transform) -> Entity {
        let fits = self.check(world).is_ok();
        let server = world.resource::<AssetServer>().clone();
        let mut preview = world.spawn((
            Name::new("Scene Preview"),
            ScenePreview,
            EditorOnly,
            transform,
            Visibility::default(),
        ));
        if fits {
            match self {
                Self::Dynamic(path) => preview.insert(DynamicWorldRoot(server.load(path.clone()))),
                Self::World(path) | Self::Model(path) => {
                    preview.insert(WorldAssetRoot(server.load(path.clone())))
                }
            };
        }
        preview.id()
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
        self.check(world)?;
        let server = world.resource::<AssetServer>().clone();
        let name = Name::new(self.name().to_owned());
        let transform = Transform::from_translation(position);
        match self {
            Self::Dynamic(path) => {
                SceneEdit::spawn(
                    world,
                    parent,
                    (name, transform, DynamicWorldRoot(server.load(path.clone()))),
                )?;
            }
            Self::World(path) | Self::Model(path) => {
                SceneEdit::spawn(
                    world,
                    parent,
                    (name, transform, WorldAssetRoot(server.load(path.clone()))),
                )?;
            }
        }
        Ok(())
    }
}

/// Keeps references, the selection and undo history valid when a linked scene reloads.
pub(crate) fn remap_reloaded_instances(world: &mut World) {
    let Some(replacements) = find_reloaded_entities(world) else {
        return;
    };
    if world.contains_resource::<SceneDocuments>() {
        crate::scene_edit::cancel_previews(world);
    }
    remap_references(world, &replacements);
    if let Some(mut selection) = world.get_resource_mut::<crate::editing::Selection>() {
        selection.remap(&replacements);
    }
    let registry = world.resource::<AppTypeRegistry>().clone();
    if let Some(mut documents) = world.get_resource_mut::<SceneDocuments>() {
        documents.remap_instance_history(&replacements, &registry.read());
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
    let project = world.get_resource::<ProjectRoot>();
    let settings = world.get_resource::<crate::project::ProjectSettings>();
    let root = match path.source().as_str() {
        // The default source is the project's asset folder.
        None | Some(PROJECT_ASSET_SOURCE) => match project {
            Some(project) => Some(project.assets(settings)),
            None if path.source().as_str().is_none() => {
                Some(FileAssetReader::get_base_path().join("assets"))
            }
            None => None,
        },
        Some(source) => project
            .zip(settings.and_then(|settings| settings.asset_roots.get(source)))
            .map(|(project, root)| project.0.join(&root.path)),
    };
    root.map(|root| root.join(path.path()))
}

fn key(world: &World, path: &AssetPath<'static>) -> SceneKey {
    scene_asset_file(world, path)
        .map_or_else(|| SceneKey::Asset(path.clone()), |file| file_key(&file))
}

type Stamp = (SystemTime, u64);
type LinkCache = HashMap<PathBuf, (Stamp, Vec<AssetPath<'static>>)>;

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
    /// The links of each scene file, valid while its time and size stay the same.
    static LINKS: Mutex<Option<LinkCache>> = Mutex::new(None);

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
                let stamp = match &key {
                    SceneKey::File(file) => std::fs::metadata(file)
                        .and_then(|data| Ok((data.modified()?, data.len())))
                        .ok()
                        .map(|stamp| (file.clone(), stamp)),
                    SceneKey::Asset(_) => None,
                };
                if let Some((file, stamp)) = &stamp
                    && let Some((cached, links)) =
                        LINKS.lock().unwrap().get_or_insert_default().get(file)
                    && cached == stamp
                {
                    pending.push(Visit::Leave(key));
                    pending.extend(links.iter().cloned().map(Visit::Enter));
                    continue;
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
                let links = links(&scene);
                if let Some((file, stamp)) = stamp {
                    LINKS
                        .lock()
                        .unwrap()
                        .get_or_insert_default()
                        .insert(file, (stamp, links.clone()));
                }
                pending.extend(links.into_iter().map(Visit::Enter));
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
    use bevy::ecs::entity_disabling::Disabled;
    use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

    #[test]
    fn reload_remaps_reflected_references_and_selection_by_source_and_instance() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Reference(#[entities] Entity);

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ))
        .register_type::<Reference>()
        .init_resource::<crate::editing::Selection>();
        let world = app.world_mut();
        let source = Entity::from_bits(1);
        let scene = || DynamicWorld {
            entities: vec![DynamicEntity {
                entity: source,
                components: vec![Box::new(Transform::default())],
            }],
            resources: vec![],
        };
        let handle = world.resource_mut::<Assets<DynamicWorld>>().add(scene());
        let first = world.spawn(DynamicWorldRoot(handle.clone())).id();
        let second = world.spawn(DynamicWorldRoot(handle.clone())).id();
        for _ in 0..4 {
            app.update();
        }
        let world = app.world_mut();
        let first_child = world.get::<Children>(first).unwrap()[0];
        let second_child = world.get::<Children>(second).unwrap()[0];
        let first_ref = world
            .spawn((Transform::default(), Reference(second_child)))
            .id();
        let field = crate::scene_edit::SceneField {
            entity: first_ref,
            component: std::any::TypeId::of::<Reference>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        };
        field.edit(world, Entity::PLACEHOLDER, true, |value| {
            *value.try_downcast_mut::<Entity>().unwrap() = first_child;
        });
        let second_ref = world.spawn((Reference(second_child), Disabled)).id();
        world
            .resource_mut::<crate::editing::Selection>()
            .select(first_child);
        world.resource_scope(|world, mut spawner: Mut<WorldInstanceSpawner>| {
            spawner
                .update_spawned_dynamic_worlds(world, &[handle.id()])
                .unwrap();
        });
        remap_reloaded_instances(world);
        let new_first = world.get::<Children>(first).unwrap()[0];
        let new_second = world.get::<Children>(second).unwrap()[0];
        assert_ne!(first_child, new_first);
        assert_ne!(second_child, new_second);
        assert_eq!(world.get::<Reference>(first_ref).unwrap().0, new_first);
        assert_eq!(world.get::<Reference>(second_ref).unwrap().0, new_second);
        assert_eq!(
            world.resource::<crate::editing::Selection>().primary(),
            Some(new_first)
        );
        crate::scene_edit::step_history(world, false);
        assert_eq!(world.get::<Reference>(first_ref).unwrap().0, new_second);
        crate::scene_edit::step_history(world, true);
        assert_eq!(world.get::<Reference>(first_ref).unwrap().0, new_first);
    }

    #[test]
    fn gltf_identity_ignores_source_world_entity_allocation() {
        use bevy::gltf::GltfSceneEntityKey;

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ))
        .register_type::<GltfSceneEntityKey>()
        .init_resource::<crate::editing::Selection>();
        let mut source = World::new();
        let key = GltfSceneEntityKey::Node(2);
        let original_source = source.spawn((Transform::default(), key)).id();
        let handle = app
            .world_mut()
            .resource_mut::<Assets<WorldAsset>>()
            .add(WorldAsset::new(source));
        let root = app.world_mut().spawn(WorldAssetRoot(handle.clone())).id();
        for _ in 0..4 {
            app.update();
        }
        let world = app.world_mut();
        let child = world.get::<Children>(root).unwrap()[0];
        world
            .resource_mut::<crate::editing::Selection>()
            .select(child);

        let mut replacement = World::new();
        replacement.spawn(Transform::default());
        let new_source = replacement.spawn((Transform::default(), key)).id();
        assert_ne!(original_source, new_source);
        world
            .resource_mut::<Assets<WorldAsset>>()
            .insert(handle.id(), WorldAsset::new(replacement))
            .unwrap();
        world.resource_scope(|world, mut spawner: Mut<WorldInstanceSpawner>| {
            spawner
                .update_spawned_instances(world, &[handle.id()])
                .unwrap();
        });
        remap_reloaded_instances(world);
        let selected = world
            .resource::<crate::editing::Selection>()
            .primary()
            .unwrap();
        assert_ne!(selected, child);
        assert_eq!(world.get::<GltfSceneEntityKey>(selected), Some(&key));
    }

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
