use bevy::{
    ecs::{entity::EntityHashSet, query::Allow},
    prelude::*,
};

use crate::editing::Selection;

use super::{
    hierarchy::{SiblingChange, parent_of, siblings},
    is_active,
};

/// Disabled for ordinary ECS queries while a deleted subtree belongs to undo history.
#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(crate) struct DeletedScene(pub u64);

/// GPU mesh extraction relies on removal events to evict cached mesh instances.
#[derive(Component)]
struct DeletedMesh(Mesh3d);

fn park(world: &mut World, entity: Entity, marker: DeletedScene) {
    let mut entity = world.entity_mut(entity);
    entity.insert(marker);
    if let Some(mesh) = entity.take::<Mesh3d>() {
        entity.insert(DeletedMesh(mesh));
    }
}

pub(super) struct Deletion {
    marker: DeletedScene,
    roots: Vec<Entity>,
    lists: Vec<SiblingChange>,
    selection: Selection,
}

impl Deletion {
    pub fn remap_entities(&mut self, replacements: &mut bevy::ecs::entity::EntityHashMap<Entity>) {
        use bevy::ecs::entity::MapEntities;
        self.roots.map_entities(replacements);
        for list in &mut self.lists {
            list.remap_entities(replacements);
        }
        self.selection.remap(replacements);
    }

    pub fn prepare(world: &World, entities: &[Entity], document: u64) -> Option<Self> {
        let selected: EntityHashSet = entities.iter().copied().collect();
        if selected.is_empty() || !selected.iter().all(|&entity| is_active(world, entity)) {
            return None;
        }
        let mut roots = Vec::new();
        for &entity in &selected {
            let mut ancestor = parent_of(world, entity);
            let mut seen = EntityHashSet::from_iter([entity]);
            while let Some(parent) = ancestor {
                if !seen.insert(parent) {
                    return None;
                }
                ancestor = parent_of(world, parent);
            }
            seen.remove(&entity);
            if seen.is_disjoint(&selected) {
                roots.push(entity);
            }
        }
        let mut lists: Vec<SiblingChange> = Vec::new();
        for &root in &roots {
            let parent = parent_of(world, root);
            if !lists.iter().any(|list| list.parent == parent) {
                lists.push(SiblingChange::capture(world, parent));
            }
            if !siblings(world, parent).contains(&root) {
                return None;
            }
        }
        for list in &mut lists {
            list.after.retain(|entity| !selected.contains(entity));
        }
        Some(Self {
            marker: DeletedScene(document),
            roots,
            lists,
            selection: world.resource::<Selection>().clone(),
        })
    }

    pub fn apply(&self, world: &mut World, delete: bool) -> bool {
        if !self.roots.iter().all(|&root| {
            if delete {
                is_active(world, root)
            } else {
                world.get::<DeletedScene>(root) == Some(&self.marker)
                    && parent_of(world, root).is_none()
            }
        }) || !self.lists.iter().all(|list| {
            list.parent
                .is_none_or(|parent| world.get_entity(parent).is_ok())
                && siblings(world, list.parent) == if delete { &list.before } else { &list.after }
        }) {
            return false;
        }

        let subtree = self.subtree(world);
        if !subtree.iter().all(|&entity| {
            world.get_entity(entity).is_ok()
                && world
                    .get::<crate::scene_file::InactiveScene>(entity)
                    .is_none()
                && if delete {
                    world.get::<DeletedScene>(entity).is_none()
                } else {
                    world.get::<DeletedScene>(entity) == Some(&self.marker)
                }
        }) {
            return false;
        }
        if delete {
            for &entity in &subtree {
                park(world, entity, self.marker);
            }
            for &root in &self.roots {
                world.entity_mut(root).remove::<ChildOf>();
            }
        } else {
            // The stored order also reattaches the detached roots to their former parents.
            for &entity in &subtree {
                let mut entity = world.entity_mut(entity);
                entity.remove::<DeletedScene>();
                if let Some(DeletedMesh(mesh)) = entity.take::<DeletedMesh>() {
                    entity.insert(mesh);
                }
                crate::scene_file::refresh_reactivated_entity(&mut entity);
            }
        }
        for list in &self.lists {
            list.restore_order(world, delete);
        }

        if delete {
            let desired = world.resource::<Selection>().clone();
            restore_selection(world, &desired);
        } else {
            restore_selection(world, &self.selection);
        }
        true
    }

    /// The number of objects, not counting their children.
    pub fn count(&self) -> usize {
        self.roots.len()
    }

    pub fn discard_parked(&self, world: &mut World) {
        let mut entities = self.subtree(world);
        entities.retain(|&entity| world.get::<DeletedScene>(entity) == Some(&self.marker));
        crate::scene_file::remove_entities(world, &entities);
    }

    fn subtree(&self, world: &World) -> EntityHashSet {
        let mut pending = self.roots.clone();
        let mut subtree = EntityHashSet::default();
        while let Some(entity) = pending.pop() {
            if subtree.insert(entity)
                && let Some(children) = world.get::<Children>(entity)
            {
                pending.extend(children.iter());
            }
        }
        subtree
    }
}

pub(super) fn restore_selection(world: &mut World, desired: &Selection) {
    let mut selection = Selection::default();
    for &entity in desired.entities() {
        if is_active(world, entity) {
            selection.add(entity);
        }
    }
    *world.resource_mut::<Selection>() = selection;
}

/// Asset reloads can add generated children to a deleted instance before it is undone.
pub(crate) fn quarantine_deleted_children(world: &mut World) {
    let mut changed = world.query_filtered::<(&DeletedScene, &Children), Allow<DeletedScene>>();
    let mut pending: Vec<_> = changed
        .iter(world)
        .flat_map(|(&marker, children)| children.iter().map(move |child| (child, marker)))
        .filter(|(child, _)| world.get::<DeletedScene>(*child).is_none())
        .collect();
    while let Some((child, marker)) = pending.pop() {
        if world.get::<DeletedScene>(child).is_some() {
            continue;
        }
        if let Some(children) = world.get::<Children>(child) {
            pending.extend(children.iter().map(|entity| (entity, marker)));
        }
        park(world, child, marker);
    }
}
