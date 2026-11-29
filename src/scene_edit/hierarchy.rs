use bevy::{
    platform::collections::{HashMap, HashSet},
    prelude::*,
};

use crate::editing::{SceneContent, SceneFilter};

use super::is_active;

#[derive(Resource, Default)]
pub(crate) struct RootOrder {
    pub entities: Vec<Entity>,
    spawn_order: HashMap<Entity, u64>,
    next_spawn: u64,
}

impl RootOrder {
    pub fn record_spawn(event: On<Add<Transform>>, mut order: ResMut<Self>) {
        order.remember_spawn(event.entity);
    }

    pub fn record_scene_content(event: On<Add<SceneContent>>, mut order: ResMut<Self>) {
        order.remember_spawn(event.entity);
    }

    fn remember_spawn(&mut self, entity: Entity) {
        self.spawn_order.entry(entity).or_insert(self.next_spawn);
        self.next_spawn += 1;
    }

    pub fn forget_scene_content(event: On<Remove<SceneContent>>, mut order: ResMut<Self>) {
        order.spawn_order.remove(&event.entity);
    }

    pub fn forget_spawn(event: On<Remove<Transform>>, mut order: ResMut<Self>) {
        order.spawn_order.remove(&event.entity);
    }

    pub fn sync(roots: Query<Entity, (SceneFilter, Without<ChildOf>)>, mut order: ResMut<Self>) {
        order.update(roots.iter());
    }

    pub fn refresh(world: &mut World) {
        let mut roots = world.query_filtered::<Entity, (SceneFilter, Without<ChildOf>)>();
        let current = roots.iter(world).collect::<Vec<_>>();
        world.resource_mut::<Self>().update(current);
    }

    pub fn update(&mut self, roots: impl IntoIterator<Item = Entity>) {
        let mut current: HashSet<_> = roots.into_iter().collect();
        self.entities.retain(|entity| current.remove(entity));
        let mut new: Vec<_> = current.into_iter().collect();
        new.sort_unstable_by_key(|entity| {
            (
                self.spawn_order.get(entity).copied().unwrap_or(u64::MAX),
                *entity,
            )
        });
        self.entities.extend(new);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum HierarchyDrop {
    Before(Entity),
    After(Entity),
    Into { parent: Entity, first: bool },
    RootEnd,
}

impl HierarchyDrop {
    pub fn parent(self, world: &World) -> Option<Entity> {
        match self {
            Self::Before(entity) | Self::After(entity) => parent_of(world, entity),
            Self::Into { parent, .. } => Some(parent),
            Self::RootEnd => None,
        }
    }
}

pub(super) struct HierarchyMove {
    lists: Vec<SiblingChange>,
    transforms: Vec<(Entity, Transform, Transform)>,
}

pub(super) struct SiblingChange {
    pub parent: Option<Entity>,
    pub before: Vec<Entity>,
    pub after: Vec<Entity>,
}

impl SiblingChange {
    pub fn remap_entities(&mut self, mapper: &mut impl bevy::ecs::entity::EntityMapper) {
        use bevy::ecs::entity::MapEntities;
        self.parent.map_entities(mapper);
        self.before.map_entities(mapper);
        self.after.map_entities(mapper);
    }
}

impl HierarchyMove {
    pub fn remap_entities(&mut self, mapper: &mut impl bevy::ecs::entity::EntityMapper) {
        use bevy::ecs::entity::MapEntities;
        for list in &mut self.lists {
            list.remap_entities(mapper);
        }
        for (entity, _, _) in &mut self.transforms {
            entity.map_entities(mapper);
        }
    }

    pub fn prepare(world: &World, entities: &[Entity], target: HierarchyDrop) -> Option<Self> {
        let moved: HashSet<_> = entities.iter().copied().collect();
        if moved.is_empty()
            || moved.len() != entities.len()
            || !entities.iter().all(|&e| is_active(world, e))
        {
            return None;
        }
        let anchor = match target {
            HierarchyDrop::Before(entity) | HierarchyDrop::After(entity) => Some(entity),
            HierarchyDrop::Into { parent, .. } => Some(parent),
            HierarchyDrop::RootEnd => None,
        };
        if let Some(anchor) = anchor
            && (!super::is_authored(world, anchor)
                || !outside_selection(world, Some(anchor), &moved))
        {
            return None;
        }
        let destination = target.parent(world);
        let mut lists = vec![SiblingChange::capture(world, destination)];
        let mut transforms = Vec::new();
        for &entity in entities {
            let source = parent_of(world, entity);
            if !outside_selection(world, source, &moved) {
                return None;
            }
            if !lists.iter().any(|list| list.parent == source) {
                lists.push(SiblingChange::capture(world, source));
            }
            if !siblings(world, source).contains(&entity) {
                return None;
            }
            if source != destination && world.get::<Transform>(entity).is_some() {
                let before = *world.get::<Transform>(entity)?;
                let global = current_global(world, entity)?;
                let after = match destination {
                    Some(parent) => global.reparented_to(&current_global(world, parent)?),
                    None => global.compute_transform(),
                };
                if !after.translation.is_finite()
                    || !after.rotation.is_finite()
                    || !after.scale.is_finite()
                {
                    return None;
                }
                transforms.push((entity, before, after));
            }
        }
        for list in &mut lists {
            list.after.retain(|entity| !moved.contains(entity));
        }
        let destination = &mut lists[0].after;
        let index = match target {
            HierarchyDrop::Before(entity) | HierarchyDrop::After(entity) => {
                destination.iter().position(|&sibling| sibling == entity)?
                    + usize::from(matches!(target, HierarchyDrop::After(_)))
            }
            HierarchyDrop::Into { first: true, .. } => 0,
            HierarchyDrop::Into { first: false, .. } | HierarchyDrop::RootEnd => destination.len(),
        };
        destination.splice(index..index, entities.iter().copied());
        lists.retain(|list| list.before != list.after);
        (!lists.is_empty()).then_some(Self { lists, transforms })
    }

    pub fn apply(&self, world: &mut World, forward: bool) -> bool {
        if !self.lists.iter().all(|list| {
            list.parent
                .is_none_or(|entity| world.get_entity(entity).is_ok())
                && siblings(world, list.parent) == if forward { &list.before } else { &list.after }
        }) || !self.transforms.iter().all(|&(entity, before, after)| {
            is_active(world, entity)
                && world.get::<Transform>(entity) == Some(if forward { &before } else { &after })
        }) {
            return false;
        }
        let reparented: HashSet<_> = self.transforms.iter().map(|&(entity, ..)| entity).collect();
        if !self
            .lists
            .iter()
            .all(|list| outside_selection(world, list.parent, &reparented))
        {
            return false;
        }
        // Assign the moved relationships before restoring exact sibling order. Replacing each
        // list directly can otherwise detach a moved entity while processing its old parent.
        for list in &self.lists {
            let (from, to) = if forward {
                (&list.before, &list.after)
            } else {
                (&list.after, &list.before)
            };
            for &entity in to.iter().filter(|entity| !from.contains(entity)) {
                let mut entity = world.entity_mut(entity);
                if let Some(parent) = list.parent {
                    entity.insert(ChildOf(parent));
                } else {
                    entity.remove::<ChildOf>();
                }
            }
        }
        for list in &self.lists {
            list.restore_order(world, forward);
        }
        for &(entity, before, after) in &self.transforms {
            world
                .get_mut::<Transform>(entity)
                .unwrap()
                .set_if_neq(if forward { after } else { before });
        }
        true
    }
}

impl SiblingChange {
    pub fn restore_order(&self, world: &mut World, forward: bool) {
        let order = if forward { &self.after } else { &self.before };
        if let Some(parent) = self.parent {
            world.entity_mut(parent).replace_children(order);
        } else {
            world.resource_mut::<RootOrder>().entities.clone_from(order);
        }
    }

    pub fn capture(world: &World, parent: Option<Entity>) -> Self {
        let before = siblings(world, parent).to_vec();
        Self {
            parent,
            after: before.clone(),
            before,
        }
    }
}

pub(super) fn siblings(world: &World, parent: Option<Entity>) -> &[Entity] {
    match parent {
        Some(parent) => world
            .get::<Children>(parent)
            .map_or(&[], |children| children.as_ref()),
        None => &world.resource::<RootOrder>().entities,
    }
}

pub(super) fn parent_of(world: &World, entity: Entity) -> Option<Entity> {
    world.get::<ChildOf>(entity).map(ChildOf::parent)
}

fn outside_selection(world: &World, mut entity: Option<Entity>, moved: &HashSet<Entity>) -> bool {
    let mut seen = HashSet::new();
    while let Some(ancestor) = entity {
        if moved.contains(&ancestor)
            || !seen.insert(ancestor)
            || world.get_entity(ancestor).is_err()
        {
            return false;
        }
        entity = parent_of(world, ancestor);
    }
    true
}

fn current_global(world: &World, mut entity: Entity) -> Option<GlobalTransform> {
    let mut chain = vec![*world.get::<Transform>(entity)?];
    while let Some(parent) = parent_of(world, entity) {
        chain.extend(world.get::<Transform>(parent).copied());
        entity = parent;
    }
    Some(
        chain
            .into_iter()
            .rev()
            .fold(GlobalTransform::IDENTITY, |global, local| {
                global.mul_transform(local)
            }),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::Selection;
    use crate::scene_edit::{
        DeletedScene, SceneDocuments, SceneEdit, TransformPreview, step_history,
    };

    #[test]
    fn hierarchy_move_drag_and_deletion_replay_in_order() {
        let mut world = World::new();
        world.register_disabling_component::<DeletedScene>();
        world.init_resource::<Selection>();
        world.init_resource::<SceneDocuments>();
        world.init_resource::<RootOrder>();
        let old_parent = world.spawn(Transform::from_xyz(10., 0., 0.)).id();
        let new_parent = world.spawn(Transform::from_xyz(20., 0., 0.)).id();
        let child = |world: &mut World, parent| {
            world
                .spawn((Transform::from_xyz(1., 0., 0.), ChildOf(parent)))
                .id()
        };
        let before = child(&mut world, old_parent);
        let moved_child = child(&mut world, old_parent);
        let after = child(&mut world, old_parent);
        let anchor = child(&mut world, new_parent);
        let moved_root = world.spawn(Transform::from_xyz(30., 0., 0.)).id();
        world.resource_mut::<RootOrder>().entities = vec![moved_root, old_parent, new_parent];
        let initial = *world.get::<Transform>(moved_child).unwrap();
        let global = current_global(&world, moved_child).unwrap();

        assert!(
            SceneEdit::MoveHierarchy(vec![moved_root, moved_child], HierarchyDrop::Before(anchor),)
                .commit(&mut world)
        );
        assert_eq!(siblings(&world, Some(old_parent)), &[before, after]);
        assert_eq!(
            siblings(&world, Some(new_parent)),
            &[moved_root, moved_child, anchor]
        );
        assert_eq!(siblings(&world, None), &[old_parent, new_parent]);
        assert_eq!(current_global(&world, moved_child), Some(global));

        let reparented = *world.get::<Transform>(moved_child).unwrap();
        let dragged = reparented.with_translation(Vec3::Y);
        TransformPreview::begin(&mut world, moved_child, reparented, Some(new_parent));
        TransformPreview::update(&mut world, moved_child, dragged);
        TransformPreview::finish(&mut world, true);

        #[derive(Component)]
        struct Reference(Entity);
        world.entity_mut(old_parent).insert(Reference(moved_child));
        world.resource_mut::<Selection>().select(new_parent);
        world.resource_mut::<Selection>().add(moved_child);
        assert!(SceneEdit::Delete(vec![new_parent, moved_child]).commit(&mut world));
        let mut active = world.query_filtered::<Entity, SceneFilter>();
        assert!(active.get(&world, moved_child).is_err());
        assert!(world.resource::<Selection>().entities().is_empty());

        step_history(&mut world, false);
        assert!(active.get(&world, moved_child).is_ok());
        assert_eq!(world.get::<Reference>(old_parent).unwrap().0, moved_child);
        assert_eq!(
            world.resource::<Selection>().entities(),
            &[new_parent, moved_child]
        );
        assert_eq!(
            siblings(&world, Some(new_parent)),
            &[moved_root, moved_child, anchor]
        );
        assert_eq!(world.get::<Transform>(moved_child), Some(&dragged));

        step_history(&mut world, false);
        assert_eq!(world.get::<Transform>(moved_child), Some(&reparented));
        step_history(&mut world, false);
        assert_eq!(
            siblings(&world, Some(old_parent)),
            &[before, moved_child, after]
        );
        assert_eq!(siblings(&world, Some(new_parent)), &[anchor]);
        assert_eq!(
            siblings(&world, None),
            &[moved_root, old_parent, new_parent]
        );
        assert_eq!(world.get::<Transform>(moved_child), Some(&initial));

        step_history(&mut world, true);
        step_history(&mut world, true);
        assert_eq!(
            siblings(&world, Some(new_parent)),
            &[moved_root, moved_child, anchor]
        );
        assert_eq!(world.get::<Transform>(moved_child), Some(&dragged));
    }

    #[test]
    fn invalid_move_leaves_every_selected_entity_in_place() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        world.init_resource::<RootOrder>();
        let root = world.spawn(Transform::IDENTITY).id();
        let other = world.spawn(Transform::IDENTITY).id();
        let child = world.spawn((Transform::IDENTITY, ChildOf(root))).id();

        assert!(
            !SceneEdit::MoveHierarchy(
                vec![other, root],
                HierarchyDrop::Into {
                    parent: child,
                    first: false,
                }
            )
            .commit(&mut world)
        );
        assert_eq!(parent_of(&world, child), Some(root));
        assert_eq!(parent_of(&world, other), None);
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
    }
}
