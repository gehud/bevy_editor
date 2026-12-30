//! Linked scene instances: recursion guard, stable identities of generated entities, and saved
//! references to them.

use std::collections::HashMap;

use bevy::{
    asset::UntypedAssetId,
    ecs::{
        entity::{EntityHashMap, EntityMapper},
        entity_disabling::Disabled,
        query::Allow,
    },
    prelude::*,
    world_serialization::WorldInstance,
};

use crate::{
    field::clone_value,
    overrides::{InstanceMember, can_override},
};

/// The parent instance that actually generated this entity. An authored child of
/// an instance wrapper is independent, even if it happens to reference the same asset.
pub fn owning_instance(world: &World, entity: Entity) -> Option<Entity> {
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
pub fn stop_recursive_instances(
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum SourceEntity {
    File(u64),
    GltfScene(usize),
    GltfNode(usize),
    GltfPrimitive(usize, usize),
    GltfLight(usize),
}

impl SourceEntity {
    pub(crate) fn of(world: &World, source: Entity, entity: Entity) -> Self {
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
pub struct SavedInstanceReference {
    pub reference: u64,
    pub root: u64,
    pub sources: Vec<(String, SourceEntity)>,
}

pub fn save_instance_references(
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

pub fn restore_instance_references(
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
///
/// Records the generated entities, and returns the ones that replace an earlier entity.
pub fn find_reloaded_entities(world: &mut World) -> Option<EntityHashMap<Entity>> {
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

    // The entity IDs of a world asset are not those of a file.
    let stable = |root: Entity, source: SourceEntity| {
        !matches!(source, SourceEntity::File(_)) || world.get::<DynamicWorldRoot>(root).is_some()
    };
    let changed: Vec<_> = members
        .iter()
        .filter_map(|(&entity, &(root, (_, source)))| {
            let mut known = stable(root, source);
            let mut owner = root;
            while let Some(&(parent, (_, source))) = members.get(&owner) {
                known &= stable(parent, source);
                owner = parent;
            }
            known &= world.get_entity(owner).is_ok_and(can_override);
            let member = InstanceMember {
                root,
                source: stable(root, source).then_some(source),
                owner: known.then_some(owner),
            };
            (world.get::<InstanceMember>(entity) != Some(&member)).then_some((entity, member))
        })
        .collect();
    for (entity, member) in changed {
        world.entity_mut(entity).insert(member);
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
        return None;
    }
    Some(replacements)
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

/// Points every reflected entity reference at the replacements.
pub fn remap_references(world: &mut World, replacements: &EntityHashMap<Entity>) {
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
                && let Some(mut copy) = clone_value(value.as_partial_reflect(), &registry)
            {
                component.map_entities(copy.as_mut(), &mut mapper);
                if mapper.changed {
                    component.insert(&mut entity, copy.as_ref().as_partial_reflect(), &registry);
                }
            }
        }
    }
}

/// Keeps references valid when a linked scene reloads.
pub(crate) fn remap_instances(world: &mut World) {
    if let Some(replacements) = find_reloaded_entities(world) {
        remap_references(world, &replacements);
    }
}
