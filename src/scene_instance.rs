//! Linked scene instances and cycle checks shared by drag-and-drop and scene files.

mod overrides;
pub(crate) use overrides::{
    FieldOverride, InstanceMember, InstanceOverrides, OverrideProblems, OverrideTarget,
    is_project_link, make_override, replace_overrides, supports_override, sync_overrides,
};

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, UntypedAssetId, io::file::FileAssetReader},
    ecs::{
        entity::{EntityHashMap, EntityMapper},
        entity_disabling::Disabled,
        query::Allow,
    },
    prelude::*,
    tasks::block_on,
    world_serialization::WorldInstance,
};

use crate::{
    ProjectRoot,
    project::PROJECT_ASSET_SOURCE,
    scene_edit::SceneEdit,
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
            Self::World(path) => {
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

#[derive(Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub(crate) enum SourceEntity {
    File(u64),
    GltfScene(usize),
    GltfNode(usize),
    GltfPrimitive(usize, usize),
    GltfLight(usize),
}

impl SourceEntity {
    fn of(world: &World, source: Entity, entity: Entity) -> Self {
        use bevy::gltf::GltfSceneEntityKey;
        match world.get::<GltfSceneEntityKey>(entity) {
            Some(GltfSceneEntityKey::Scene(index)) => Self::GltfScene(*index),
            Some(GltfSceneEntityKey::Node(index)) => Self::GltfNode(*index),
            Some(GltfSceneEntityKey::Primitive { node, primitive }) => {
                Self::GltfPrimitive(*node, *primitive)
            }
            Some(GltfSceneEntityKey::Light(index)) => Self::GltfLight(*index),
            None => Self::File(source.to_bits()),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum SourceAsset {
    Path(String),
    Transient(UntypedAssetId),
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct InstanceEntityKey {
    root: Entity,
    sources: Vec<(SourceAsset, SourceEntity)>,
}

#[derive(Resource, Default)]
struct InstanceEntityKeys {
    live: HashMap<InstanceEntityKey, Entity>,
    pending: EntityHashMap<InstanceEntityKey>,
}

#[derive(serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedInstanceReference {
    pub reference: u64,
    pub root: u64,
    pub sources: Vec<(String, SourceEntity)>,
}

pub(crate) fn save_instance_references(
    world: &World,
    authored: &bevy::ecs::entity::EntityHashSet,
    keys: &EntityHashMap<Entity>,
) -> Vec<SavedInstanceReference> {
    let Some(instances) = world.get_resource::<InstanceEntityKeys>() else {
        return Vec::new();
    };
    let mut references: Vec<_> = instances
        .live
        .iter()
        .map(|(key, &entity)| (entity, key))
        .chain(instances.pending.iter().map(|(&entity, key)| (entity, key)))
        .filter_map(|(entity, key)| {
            if !authored.contains(&key.root) {
                return None;
            }
            let reference = keys.get(&entity)?.to_bits();
            let root = keys.get(&key.root)?.to_bits();
            let sources = key
                .sources
                .iter()
                .map(|(asset, source)| match asset {
                    SourceAsset::Path(path) => Some((path.clone(), *source)),
                    SourceAsset::Transient(_) => None,
                })
                .collect::<Option<Vec<_>>>()?;
            Some(SavedInstanceReference {
                reference,
                root,
                sources,
            })
        })
        .collect();
    references.sort_by_key(|entry| entry.reference);
    references.dedup_by_key(|entry| entry.reference);
    references
}

pub(crate) fn restore_instance_references(
    world: &mut World,
    map: &EntityHashMap<Entity>,
    entries: Vec<SavedInstanceReference>,
) {
    if entries.is_empty() {
        return;
    }
    let mut instances = world.get_resource_or_insert_with(InstanceEntityKeys::default);
    for entry in entries {
        let (Some(reference), Some(root)) = (
            Entity::try_from_bits(entry.reference),
            Entity::try_from_bits(entry.root),
        ) else {
            continue;
        };
        if let (Some(&reference), Some(&root)) = (map.get(&reference), map.get(&root)) {
            let sources = entry
                .sources
                .into_iter()
                .map(|(path, source)| (SourceAsset::Path(path), source))
                .collect();
            instances
                .pending
                .insert(reference, InstanceEntityKey { root, sources });
        }
    }
}

/// Use source IDs scoped to the linked root and its nested assets. Runtime IDs
/// may change when Bevy reconstructs an instance.
pub(crate) fn remap_reloaded_instances(world: &mut World) {
    let roots: Vec<_> = world
        .query_filtered::<(
            Entity,
            &WorldInstance,
            Option<&DynamicWorldRoot>,
            Option<&WorldAssetRoot>,
        ), Allow<Disabled>>()
        .iter(world)
        .filter_map(|(root, instance, dynamic, asset)| {
            let (id, path) = if let Some(root) = dynamic {
                (root.id().untyped(), root.0.path())
            } else {
                let root = asset?;
                (root.id().untyped(), root.0.path())
            };
            let asset = path.map_or(SourceAsset::Transient(id), |path| {
                SourceAsset::Path(path.to_string())
            });
            Some((root, **instance, asset))
        })
        .collect();
    let scene_world = &*world;
    let spawner = scene_world.resource::<WorldInstanceSpawner>();
    let members: EntityHashMap<_> = roots
        .into_iter()
        .flat_map(|(root, instance, asset)| {
            spawner
                .iter_instance_entity_mappings(instance)
                .filter(move |&(_, entity)| scene_world.get_entity(entity).is_ok())
                .map(move |(source, entity)| {
                    (
                        entity,
                        (
                            root,
                            (asset.clone(), SourceEntity::of(scene_world, source, entity)),
                        ),
                    )
                })
        })
        .collect();

    for (&entity, (root, (_, source))) in &members {
        let source = match source {
            SourceEntity::File(source)
                if !members.contains_key(root)
                    && world
                        .get::<DynamicWorldRoot>(*root)
                        .is_some_and(is_project_link) =>
            {
                Some(*source)
            }
            _ => None,
        };
        let member = InstanceMember {
            root: *root,
            source,
        };
        if world.get::<InstanceMember>(entity) != Some(&member) {
            world.entity_mut(entity).insert(member);
        }
    }

    let mut previous = world
        .remove_resource::<InstanceEntityKeys>()
        .unwrap_or_default();
    previous
        .live
        .retain(|key, _| world.get_entity(key.root).is_ok());
    let mut replacements = EntityHashMap::default();
    for (&entity, (root, source)) in &members {
        let mut root = *root;
        let mut sources = vec![source.clone()];
        while let Some((parent, source)) = members.get(&root) {
            root = *parent;
            sources.push(source.clone());
        }
        sources.reverse();
        let key = InstanceEntityKey { root, sources };
        if let Some(old) = previous.live.insert(key, entity)
            && old != entity
            && world.get_entity(old).is_err()
        {
            replacements.insert(old, entity);
        }
    }
    previous.pending.retain(|&old, key| {
        if let Some(&entity) = previous.live.get(key)
            && world.get_entity(entity).is_ok()
        {
            replacements.insert(old, entity);
            return false;
        }
        world.get_entity(key.root).is_ok()
    });
    world.insert_resource(previous);
    if replacements.is_empty() {
        return;
    }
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

struct ReferenceRemapper<'a> {
    replacements: &'a EntityHashMap<Entity>,
    changed: bool,
}

impl EntityMapper for ReferenceRemapper<'_> {
    fn get_mapped(&mut self, entity: Entity) -> Entity {
        if let Some(&replacement) = self.replacements.get(&entity) {
            self.changed = true;
            replacement
        } else {
            entity
        }
    }

    fn set_mapped(&mut self, _: Entity, _: Entity) {}
}

fn remap_references(world: &mut World, replacements: &EntityHashMap<Entity>) {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let entities: Vec<_> = world
        .query_filtered::<Entity, Allow<Disabled>>()
        .iter(world)
        .collect();
    for entity in entities {
        let mut entity = world.entity_mut(entity);
        let components: Vec<_> = entity
            .archetype()
            .components()
            .iter()
            .filter_map(|&id| {
                let info = entity.world().components().get_info(id)?;
                // The spawner owns the generated hierarchy and its relationship hooks.
                if Some(id) == entity.world().component_id::<ChildOf>()
                    || Some(id) == entity.world().component_id::<Children>()
                {
                    return None;
                }
                Some((
                    registry.get_type_data::<ReflectComponent>(info.type_id()?)?,
                    info.mutable(),
                ))
            })
            .collect();
        for (component, mutable) in components {
            let mut mapper = ReferenceRemapper {
                replacements,
                changed: false,
            };
            if mutable {
                if let Some(mut value) = component.reflect_mut(&mut entity) {
                    component.map_entities(value.bypass_change_detection(), &mut mapper);
                    if mapper.changed {
                        value.set_changed();
                    }
                }
            } else if let Some(value) = component.reflect(&entity)
                && let Some(mut copy) =
                    crate::scene_edit::clone_value(value.as_partial_reflect(), &registry)
            {
                component.map_entities(copy.as_mut(), &mut mapper);
                if mapper.changed {
                    component.insert(&mut entity, copy.as_ref().as_partial_reflect(), &registry);
                }
            }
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
        Some(source) => world.get_resource::<ProjectRoot>().and_then(|project| {
            let settings = world.get_resource::<crate::project::ProjectSettings>();
            if source == PROJECT_ASSET_SOURCE {
                Some(project.assets(settings))
            } else {
                let relative = settings?.asset_roots.get(source)?;
                Some(project.0.join(relative))
            }
        }),
        None => Some(FileAssetReader::get_base_path().join("assets")),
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
