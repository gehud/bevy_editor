//! Copy authored scene subtrees without copying linked assets' generated children.

use bevy::{
    ecs::entity::{EntityHashMap, EntityHashSet},
    prelude::*,
    world_serialization::{DynamicEntity, WorldInstance},
};

use crate::{
    editing::{SceneContent, Selection},
    scene_file::SceneDocuments,
};

use super::{Deletion, HistoryEntry, RootOrder, cancel_previews, is_active, record};

#[derive(Resource)]
pub(crate) struct SceneClipboard {
    scene: DynamicWorld,
    roots: Vec<(Entity, Option<Entity>)>,
}

impl SceneClipboard {
    pub(crate) fn copy(world: &mut World) {
        if let Some(snapshot) = Self::capture(world) {
            world.insert_resource(snapshot);
        }
    }

    pub(crate) fn paste(world: &mut World) {
        if let Some(snapshot) = world.remove_resource::<Self>() {
            snapshot.insert(world, false);
            world.insert_resource(snapshot);
        }
    }

    pub(crate) fn duplicate(world: &mut World) {
        if let Some(snapshot) = Self::capture(world) {
            snapshot.insert(world, true);
        }
    }

    fn capture(world: &mut World) -> Option<Self> {
        cancel_previews(world);
        let generated = generated_entities(world);
        let roots = selected_roots(world, &generated);
        if roots.is_empty() {
            return None;
        }
        Some(Self::capture_trees(world, roots, &generated))
    }

    /// Copies the entities with their children, except the ones in `excluded`.
    pub(super) fn capture_trees(
        world: &World,
        roots: Vec<(Entity, Option<Entity>)>,
        excluded: &EntityHashSet,
    ) -> Self {
        let entities = subtree(world, roots.iter().map(|&(entity, _)| entity), excluded);
        let registry = world.resource::<AppTypeRegistry>().read();
        let mut scene = crate::scene_file::discard_derived_scene_components(
            DynamicWorldBuilder::from_world(world, &registry),
        )
        .deny_component::<Children>()
        .deny_component::<ChildOf>()
        .deny_component::<WorldInstance>()
        .extract_entities(entities.iter().copied())
        .build();
        crate::scene_file::strip_generated_2d_render_data(world, &mut scene);

        for entity in &mut scene.entities {
            if let Some(parent) = world.get::<ChildOf>(entity.entity)
                && entities.contains(&parent.parent())
            {
                entity.components.push(Box::new(parent.clone()));
            }
            if let Some(children) = world.get::<Children>(entity.entity) {
                let children: Vec<_> = children
                    .iter()
                    .filter(|child| entities.contains(child))
                    .collect();
                if !children.is_empty() {
                    use bevy::ecs::relationship::RelationshipTarget;
                    entity
                        .components
                        .push(Box::new(Children::from_collection_risky(children)));
                }
            }
        }
        Self { scene, roots }
    }

    /// Adds the copies to the scene. Returns the new entities by the original ones.
    pub(super) fn insert(
        &self,
        world: &mut World,
        keep_parents: bool,
    ) -> Option<EntityHashMap<Entity>> {
        cancel_previews(world);
        let previous_selection = world.resource::<Selection>().clone();
        let mut entities = world.query_filtered::<Entity, crate::editing::SceneFilter>();
        // Existing references outside the copied subtree remain valid within the active tab.
        let mut map: EntityHashMap<_> = entities
            .iter(world)
            .filter(|&entity| is_active(world, entity))
            .map(|entity| (entity, entity))
            .collect();
        for entry in &self.scene.entities {
            map.insert(entry.entity, world.spawn(SceneContent).id());
        }
        if let Err(error) = self.scene.write_to_world(world, &mut map) {
            warn!("Could not paste scene entities: {error}");
            self.remove_new_entities(world, &map);
            return None;
        }

        let roots: Vec<_> = self
            .roots
            .iter()
            .map(|&(original, parent)| {
                let entity = map[&original];
                if keep_parents
                    && let Some(parent) = parent.filter(|&parent| is_active(world, parent))
                {
                    world.entity_mut(entity).insert(ChildOf(parent));
                }
                entity
            })
            .collect();
        let mut selection = world.resource_mut::<Selection>();
        selection.clear();
        for &root in &roots {
            selection.add(root);
        }
        RootOrder::refresh(world);
        let documents = world.resource::<SceneDocuments>();
        let document = documents.tabs[documents.active].id;
        if let Some(edit) = Deletion::prepare(world, &roots, document) {
            record(
                world,
                HistoryEntry::Creation {
                    edit,
                    previous_selection,
                },
            );
        } else {
            self.remove_new_entities(world, &map);
            RootOrder::refresh(world);
            *world.resource_mut::<Selection>() = previous_selection;
            return None;
        }
        let copies = self.scene.entities.iter();
        Some(
            copies
                .map(|entry| (entry.entity, map[&entry.entity]))
                .collect(),
        )
    }

    /// The copied values of an entity.
    pub(super) fn entities_mut(&mut self) -> &mut Vec<DynamicEntity> {
        &mut self.scene.entities
    }

    fn remove_new_entities(&self, world: &mut World, map: &EntityHashMap<Entity>) {
        for entry in &self.scene.entities {
            if let Ok(entity) = world.get_entity_mut(map[&entry.entity]) {
                entity.despawn();
            }
        }
    }
}

/// The entities that come from linked scenes and models.
pub(super) fn generated_entities(world: &mut World) -> EntityHashSet {
    let mut instances = world.query::<&WorldInstance>();
    let Some(spawner) = world.get_resource::<WorldInstanceSpawner>() else {
        return EntityHashSet::default();
    };
    instances
        .iter(world)
        .flat_map(|instance| spawner.iter_instance_entities(**instance))
        .collect()
}

/// The selected entities that are not below another selected one, with their parents.
pub(super) fn selected_roots(
    world: &World,
    generated: &EntityHashSet,
) -> Vec<(Entity, Option<Entity>)> {
    let selection = world.resource::<Selection>().entities();
    let selected: EntityHashSet = selection
        .iter()
        .copied()
        .filter(|&entity| is_active(world, entity) && !generated.contains(&entity))
        .collect();
    selection
        .iter()
        .copied()
        .filter(|entity| selected.contains(entity))
        .filter_map(|entity| {
            let parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
            let mut ancestor = parent;
            while let Some(entity) = ancestor {
                if selected.contains(&entity) {
                    return None;
                }
                ancestor = world.get::<ChildOf>(entity).map(ChildOf::parent);
            }
            Some((entity, parent))
        })
        .collect()
}

/// The entities with everything below them, except the ones in `excluded`.
pub(super) fn subtree(
    world: &World,
    roots: impl IntoIterator<Item = Entity>,
    excluded: &EntityHashSet,
) -> EntityHashSet {
    let mut pending: Vec<_> = roots.into_iter().collect();
    let mut entities = EntityHashSet::default();
    while let Some(entity) = pending.pop() {
        if is_active(world, entity)
            && !excluded.contains(&entity)
            && entities.insert(entity)
            && let Some(children) = world.get::<Children>(entity)
        {
            pending.extend(children.iter());
        }
    }
    entities
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::step_history;

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct ClipboardTarget(#[entities] Entity);

    #[test]
    fn duplicate_and_paste_remap_internal_references_and_replay_creation() {
        let mut app = App::new();
        app.init_resource::<Selection>()
            .init_resource::<RootOrder>()
            .init_resource::<SceneDocuments>()
            .register_type::<ClipboardTarget>();
        let world = app.world_mut();
        world.register_disabling_component::<crate::scene_edit::DeletedScene>();
        let root = world
            .spawn((Name::new("Original"), Transform::default()))
            .id();
        let first = world.spawn((Transform::default(), ChildOf(root))).id();
        let second = world.spawn((Transform::default(), ChildOf(root))).id();
        world.entity_mut(first).insert(ClipboardTarget(second));
        world.resource_mut::<Selection>().select(root);

        SceneClipboard::copy(world);
        SceneClipboard::duplicate(world);
        let duplicate = world.resource::<Selection>().primary().unwrap();
        let copied = world.get::<Children>(duplicate).unwrap();
        assert_eq!(copied.len(), 2);
        assert_eq!(
            world.get::<ClipboardTarget>(copied[0]).unwrap().0,
            copied[1]
        );
        assert_ne!(copied[1], second);
        step_history(world, false);
        assert!(
            world
                .get::<crate::scene_edit::DeletedScene>(duplicate)
                .is_some()
        );
        assert_eq!(world.resource::<Selection>().primary(), Some(root));
        step_history(world, true);
        assert!(
            world
                .get::<crate::scene_edit::DeletedScene>(duplicate)
                .is_none()
        );

        world.entity_mut(root).insert(Name::new("Changed"));
        SceneClipboard::paste(world);
        let pasted = world.resource::<Selection>().primary().unwrap();
        assert_eq!(world.get::<Name>(pasted).unwrap().as_str(), "Original");
        let copied = world.get::<Children>(pasted).unwrap();
        assert_eq!(
            world.get::<ClipboardTarget>(copied[0]).unwrap().0,
            copied[1]
        );
    }
}
