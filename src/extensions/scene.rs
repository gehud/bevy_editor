//! Changes to the open scene that the user can undo.

use std::any::TypeId;

use bevy::prelude::*;

use super::edit_field;
use crate::{
    scene_edit::{ComponentAction, HierarchyDrop, SceneEdit, grouped, set_component},
    scene_instance::InstanceMember,
};

/// Sets a field of a component. `path` uses Bevy's reflection syntax, such as `.speed`, and the
/// value has the type of the field. An empty path stands for the whole component.
///
/// Does nothing if the component is immutable or the entity comes from a linked scene.
pub fn edit_scene_field<C: Component + Reflect>(
    world: &mut World,
    entity: Entity,
    path: impl Into<String>,
    value: impl Reflect,
) {
    edit_field(world, entity, TypeId::of::<C>(), path.into(), value);
}

/// Adds an entity to the open scene and selects it. It needs a [`Transform`] or a UI [`Node`] to be
/// listed in the Scene Tree.
///
/// Fails if the parent is not in the open scene.
pub fn spawn_scene_entity(
    world: &mut World,
    parent: Option<Entity>,
    bundle: impl Bundle,
) -> Result<Entity, &'static str> {
    SceneEdit::spawn(world, parent, bundle)
}

/// Deletes entities and everything below them. In linked scenes, only this link loses them.
/// Returns whether that was possible.
pub fn delete_scene_entities(world: &mut World, entities: &[Entity]) -> bool {
    !entities.is_empty() && SceneEdit::Delete(entities.to_vec()).commit(world)
}

/// Makes entities the last children of `parent`, or the last roots of the scene. They stay where
/// they are in the world. Returns whether that was possible.
pub fn move_scene_entities(world: &mut World, entities: &[Entity], parent: Option<Entity>) -> bool {
    let target = parent.map_or(HierarchyDrop::RootEnd, |parent| HierarchyDrop::Into {
        parent,
        first: false,
    });
    !entities.is_empty() && SceneEdit::MoveHierarchy(entities.to_vec(), target).commit(world)
}

/// Gives an entity a component, or replaces the one it has. The component has to be registered,
/// and to reflect `Component` and `Default`. Returns whether anything changed.
pub fn set_scene_component<C: Component + Reflect>(
    world: &mut World,
    entity: Entity,
    value: C,
) -> bool {
    world.get::<InstanceMember>(entity).is_none() && set_component(world, entity, &value)
}

/// Removes a component from all entities that have it and do not need it for another one.
/// Returns whether anything changed.
pub fn remove_scene_component<C: Component + Reflect>(
    world: &mut World,
    entities: &[Entity],
) -> bool {
    ComponentAction::Remove.commit(world, entities, TypeId::of::<C>())
}

/// Makes everything that `edits` changes with the functions of this module one step in the
/// history. If it returns an error, the changes are taken back.
///
/// ```no_run,standalone_crate
/// # use bevy::prelude::*;
/// # use bevy_editor::extensions::*;
/// fn add_lamp(world: &mut World) -> Result<(), &'static str> {
///     one_undo_step(world, "Add lamp", |world| {
///         let lamp = spawn_scene_entity(world, None, (Name::new("Lamp"), Transform::default()))?;
///         spawn_scene_entity(world, Some(lamp), (Name::new("Light"), PointLight::default()))?;
///         Ok(())
///     })
/// }
/// ```
pub fn one_undo_step<T, E>(
    world: &mut World,
    title: &'static str,
    edits: impl FnOnce(&mut World) -> Result<T, E>,
) -> Result<T, E> {
    grouped(world, title, edits)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editing::Selection,
        scene_edit::{DeletedScene, RootOrder, is_active, step_history},
        scene_file::SceneDocuments,
    };

    #[test]
    fn grouped_changes_are_undone_together() {
        let mut app = App::new();
        app.register_type::<Transform>()
            .register_type::<Visibility>()
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>()
            .init_resource::<RootOrder>();
        let world = app.world_mut();
        world.register_disabling_component::<DeletedScene>();
        let parts = |world: &mut World| {
            let mut names = world.query::<(Entity, &Name, Option<&ChildOf>, Has<Visibility>)>();
            // Undo hides entities, so that redo can bring them back.
            let mut names: Vec<_> = names
                .iter(world)
                .filter(|(entity, ..)| is_active(world, *entity))
                .map(|(_, name, parent, visible)| (name.to_string(), parent.is_some(), visible))
                .collect();
            names.sort();
            names
        };
        let root = spawn_scene_entity(world, None, (Name::new("a"), Transform::default())).unwrap();
        let built = one_undo_step(world, "Build", |world| {
            let child = (Name::new("b"), Transform::default());
            let child = spawn_scene_entity(world, Some(root), child)?;
            assert!(set_scene_component(world, child, Visibility::Hidden));
            assert!(move_scene_entities(world, &[child], None));
            Ok::<_, &str>(child)
        });
        let child = built.unwrap();
        let done = [
            ("a".to_owned(), false, false),
            ("b".to_owned(), false, true),
        ];
        assert_eq!(parts(world), done);
        step_history(world, false);
        assert_eq!(parts(world), done[..1]);
        step_history(world, true);
        assert_eq!(parts(world), done);
        assert!(remove_scene_component::<Visibility>(world, &[child]));
        assert!(delete_scene_entities(world, &[child]));
        assert_eq!(parts(world), done[..1]);

        let failed = one_undo_step(world, "Fail", |world| {
            delete_scene_entities(world, &[root]);
            Err::<(), _>("no")
        });
        assert!(failed.is_err());
        assert_eq!(parts(world), done[..1]);
    }
}
