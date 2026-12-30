use std::any::TypeId;

use bevy::{
    camera::{primitives::Aabb, visibility::VisibilityClass},
    ecs::component::{ComponentId, Components},
    prelude::*,
    reflect::{ReflectFromReflect, TypeRegistration, std_traits::ReflectDefault},
    world_serialization::WorldInstance,
};

use crate::{
    editing::{EditorOnly, SceneContent},
    scene_instance::{
        InstanceMember, InstanceOverrides, OverrideKind, add_component, make_override,
        remove_from_instance,
    },
};

use super::{HistoryEntry, cancel_previews, is_active, record};

#[derive(Clone, Copy)]
pub(crate) enum ComponentAction {
    Add,
    Remove,
    Reset,
}

impl ComponentAction {
    pub fn available(
        self,
        entity: EntityRef,
        components: &Components,
        registration: &TypeRegistration,
    ) -> bool {
        let type_id = registration.type_id();
        if editor_managed(type_id) {
            return false;
        }
        let Some(component) = registration.data::<ReflectComponent>() else {
            return false;
        };
        let present = component.contains(entity);
        let default = registration.data::<ReflectDefault>().is_some();
        match self {
            Self::Add => {
                default
                    && !present
                    && components
                        .get_id(type_id)
                        .is_none_or(|id| valid_requirements(components, id))
            }
            Self::Remove => {
                present
                    && type_id != TypeId::of::<Transform>()
                    && components
                        .get_id(type_id)
                        .is_some_and(|id| removable(entity, components, &[id]))
                    && clone_component(registration, component, entity).is_some()
            }
            Self::Reset => {
                default && present && clone_component(registration, component, entity).is_some()
            }
        }
    }

    /// Applies the action to every entity it is available for, as one undo step.
    pub fn commit(self, world: &mut World, entities: &[Entity], type_id: TypeId) -> bool {
        cancel_previews(world);
        let (members, entities): (Vec<Entity>, Vec<Entity>) = entities
            .iter()
            .partition(|&&entity| world.get::<InstanceMember>(entity).is_some());
        let edit = |world: &mut World| {
            let edits: Vec<_> = entities
                .iter()
                .filter_map(|&entity| self.prepare(world, entity, type_id, None))
                .collect();
            finish(world, edits)
        };
        if members.is_empty() {
            return edit(world);
        }
        super::grouped(world, "Change components", |world| -> Result<bool, ()> {
            let mut changed = false;
            for entity in members {
                changed |= self.commit_override(world, entity, type_id).is_some();
            }
            Ok(edit(world) || changed)
        }) == Ok(true)
    }

    /// Changes a component of an entity in a linked scene, for this link only.
    fn commit_override(self, world: &mut World, entity: Entity, type_id: TypeId) -> Option<()> {
        let owner = world.get::<InstanceMember>(entity)?.owner?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let registration = registry.get(type_id)?;
        if !self.available(world.entity(entity), world.components(), registration) {
            return None;
        }
        let name = registration.type_info().type_path();
        let gone = remove_from_instance(world, entity, Some(name))?;
        // The opposite of an earlier change only takes that one back.
        let opposite = match self {
            Self::Add => Some(OverrideKind::RemovedComponent),
            Self::Remove => Some(OverrideKind::AddedComponent),
            Self::Reset => None,
        };
        let taken_back = world.get::<InstanceOverrides>(owner).is_some_and(|data| {
            let mut targets = data.0.iter().map(|old| &old.target);
            targets.any(|old| old.is_inside(&gone.target) && Some(old.kind) == opposite)
        });
        if taken_back {
            super::change_overrides(world, owner, |data| {
                data.0.retain(|old| !old.target.is_inside(&gone.target));
            });
            return Some(());
        }
        let entry = if matches!(self, Self::Remove) {
            gone
        } else {
            let value = registration.data::<ReflectDefault>()?.default();
            if matches!(self, Self::Add) {
                add_component(world, entity, value.as_partial_reflect())?
            } else {
                make_override(world, entity, type_id, (&[], ""), value.as_ref())?
            }
        };
        super::set_override(world, owner, entry);
        Some(())
    }

    fn prepare(
        self,
        world: &mut World,
        entity: Entity,
        type_id: TypeId,
        value: Option<&dyn Reflect>,
    ) -> Option<ComponentChange> {
        if !super::is_authored(world, entity) {
            return None;
        }
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let registration = registry.get(type_id)?;
        let target = world.entity(entity);
        if value.is_none() && !self.available(target, world.components(), registration) {
            return None;
        }
        let component = registration.data::<ReflectComponent>()?;
        let before = clone_component(registration, component, target);
        let after = match self {
            Self::Remove => None,
            Self::Add | Self::Reset => Some(match value {
                Some(value) => value.reflect_clone().ok()?,
                None => registration.data::<ReflectDefault>()?.default(),
            }),
        };
        if let (Some(before), Some(after)) = (&before, &after)
            && before.reflect_partial_eq(after.as_partial_reflect()) == Some(true)
        {
            return None;
        }
        let id = component.register_component(world);
        if matches!(self, Self::Add) && !valid_requirements(world.components(), id) {
            return None;
        }
        let mut added = vec![id];
        if matches!(self, Self::Add) {
            let target = world.entity(entity);
            let info = world.components().get_info(id)?;
            added.extend(
                info.required_components()
                    .iter_ids()
                    .filter(|&id| !target.contains_id(id)),
            );
        }
        Some(ComponentChange {
            entity,
            type_id,
            before,
            after,
            added,
        })
    }
}

fn finish(world: &mut World, edits: Vec<ComponentChange>) -> bool {
    if edits.is_empty() || !apply_components(world, &edits, true) {
        return false;
    }
    for edit in &edits {
        if world.get::<Node>(edit.entity).is_some() {
            world.entity_mut(edit.entity).insert(SceneContent);
        }
    }
    record(world, HistoryEntry::Components(edits));
    true
}

/// Gives the entity a component with this value, as one undo step.
pub(crate) fn set_component(world: &mut World, entity: Entity, value: &dyn Reflect) -> bool {
    cancel_previews(world);
    let type_id = value.as_any().type_id();
    let edit = [ComponentAction::Reset, ComponentAction::Add]
        .into_iter()
        .find_map(|action| {
            action
                .prepare(world, entity, type_id, Some(value))
                .filter(|edit| edit.before.is_some() == matches!(action, ComponentAction::Reset))
        });
    finish(world, edit.into_iter().collect())
}

/// Gives the component this value on every entity that has it, as one undo step.
pub(crate) fn replace_component(
    world: &mut World,
    entities: &[Entity],
    type_id: TypeId,
    value: &dyn Reflect,
) -> bool {
    cancel_previews(world);
    let edits: Vec<_> = entities
        .iter()
        .filter_map(|&entity| {
            ComponentAction::Reset
                .prepare(world, entity, type_id, Some(value))
                .filter(|edit| edit.before.is_some())
        })
        .collect();
    finish(world, edits)
}

/// Applies every change, or none of them.
pub(super) fn apply_components(
    world: &mut World,
    edits: &[ComponentChange],
    forward: bool,
) -> bool {
    for (index, edit) in edits.iter().enumerate() {
        if !edit.apply(world, forward) {
            for applied in edits[..index].iter().rev() {
                applied.apply(world, !forward);
            }
            return false;
        }
    }
    true
}

pub(super) struct ComponentChange {
    entity: Entity,
    type_id: TypeId,
    before: Option<Box<dyn Reflect>>,
    after: Option<Box<dyn Reflect>>,
    /// The edited component and, for Add, requirements inserted alongside it.
    added: Vec<ComponentId>,
}

impl ComponentChange {
    pub fn title(&self) -> String {
        let name = |value: &dyn Reflect| value.reflect_short_type_path().to_owned();
        match (&self.before, &self.after) {
            (None, Some(value)) => format!("Add {}", name(&**value)),
            (Some(value), None) => format!("Remove {}", name(&**value)),
            (Some(value), Some(_)) => format!("Set {}", name(&**value)),
            (None, None) => String::new(),
        }
    }

    pub fn remap_entities(
        &mut self,
        replacements: &mut bevy::ecs::entity::EntityHashMap<Entity>,
        registry: &bevy::reflect::TypeRegistry,
    ) {
        use bevy::ecs::entity::MapEntities;
        self.entity.map_entities(replacements);
        if let Some(component) = registry.get_type_data::<ReflectComponent>(self.type_id) {
            for value in [&mut self.before, &mut self.after].into_iter().flatten() {
                component.map_entities(value.as_mut(), replacements);
            }
        }
    }

    pub fn apply(&self, world: &mut World, forward: bool) -> bool {
        if !is_active(world, self.entity) {
            return false;
        }
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let Some(component) = registry.get_type_data::<ReflectComponent>(self.type_id) else {
            return false;
        };
        let (expected, next) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let target = world.entity(self.entity);
        match (expected, component.reflect(target)) {
            (None, None) => {}
            (Some(expected), Some(current))
                if current.reflect_partial_eq(expected.as_partial_reflect()) != Some(false) => {}
            _ => return false,
        }
        if let Some(value) = next {
            // Replaying an insertion must preserve any requirements the entity already had.
            if expected.is_none() {
                let info = world.components().get_info(self.added[0]).unwrap();
                if info
                    .required_components()
                    .iter_ids()
                    .any(|id| target.contains_id(id) == self.added.contains(&id))
                {
                    return false;
                }
            }
            component.insert(
                &mut world.entity_mut(self.entity),
                value.as_partial_reflect(),
                &registry,
            );
        } else {
            if !removable(target, world.components(), &self.added) {
                return false;
            }
            world.entity_mut(self.entity).remove_by_ids(&self.added);
        }
        true
    }
}

fn clone_component(
    registration: &TypeRegistration,
    component: &ReflectComponent,
    entity: EntityRef,
) -> Option<Box<dyn Reflect>> {
    let value = component.reflect(entity)?;
    value.reflect_clone().ok().or_else(|| {
        registration
            .data::<ReflectFromReflect>()?
            .from_reflect(value.as_partial_reflect())
    })
}

fn removable(entity: EntityRef, components: &Components, removing: &[ComponentId]) -> bool {
    entity.archetype().components().iter().all(|id| {
        removing.contains(id)
            || components.get_info(*id).is_some_and(|info| {
                info.required_components()
                    .iter_ids()
                    .all(|required| !removing.contains(&required))
            })
    })
}

fn valid_requirements(components: &Components, id: ComponentId) -> bool {
    let excluded = [
        TypeId::of::<EditorOnly>(),
        TypeId::of::<bevy::ecs::entity_disabling::Disabled>(),
    ];
    components.get_info(id).is_none_or(|info| {
        info.required_components().iter_ids().all(|id| {
            components
                .get_info(id)
                .and_then(|info| info.type_id())
                .is_none_or(|type_id| !excluded.contains(&type_id))
        })
    })
}

pub(crate) fn editor_managed(type_id: TypeId) -> bool {
    [
        TypeId::of::<Aabb>(),
        TypeId::of::<ChildOf>(),
        TypeId::of::<Children>(),
        TypeId::of::<DynamicWorldRoot>(),
        TypeId::of::<EditorOnly>(),
        TypeId::of::<GlobalTransform>(),
        TypeId::of::<bevy::gltf::GltfSceneEntityKey>(),
        TypeId::of::<InheritedVisibility>(),
        TypeId::of::<ViewVisibility>(),
        TypeId::of::<VisibilityClass>(),
        TypeId::of::<WorldAssetRoot>(),
        TypeId::of::<WorldInstance>(),
        TypeId::of::<bevy::ecs::entity_disabling::Disabled>(),
    ]
    .contains(&type_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::{SceneDocuments, step_history};

    #[derive(Component, Default)]
    struct Requirement;

    #[derive(Component, Reflect, Default, PartialEq)]
    #[reflect(Component, Default, PartialEq)]
    #[require(Requirement)]
    struct TestComponent {
        value: i32,
    }

    #[test]
    fn add_reset_and_remove_replay_with_requirements() {
        let mut app = App::new();
        app.register_type::<TestComponent>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world.spawn(Transform::IDENTITY).id();
        let id = TypeId::of::<TestComponent>();
        assert!(ComponentAction::Add.commit(world, &[entity], id));
        assert!(world.get::<Requirement>(entity).is_some());
        step_history(world, false);
        assert!(world.get::<TestComponent>(entity).is_none());
        assert!(world.get::<Requirement>(entity).is_none());
        step_history(world, true);
        assert!(world.get::<TestComponent>(entity).is_some());
        assert!(world.get::<Requirement>(entity).is_some());

        world.get_mut::<TestComponent>(entity).unwrap().value = 25;
        assert!(ComponentAction::Reset.commit(world, &[entity], id));
        assert_eq!(world.get::<TestComponent>(entity).unwrap().value, 0);
        step_history(world, false);
        assert_eq!(world.get::<TestComponent>(entity).unwrap().value, 25);

        assert!(ComponentAction::Remove.commit(world, &[entity], id));
        assert!(world.get::<TestComponent>(entity).is_none());
        assert!(world.get::<Requirement>(entity).is_some());
        step_history(world, false);
        assert_eq!(world.get::<TestComponent>(entity).unwrap().value, 25);
    }

    #[test]
    fn undo_add_keeps_an_existing_required_component() {
        let mut app = App::new();
        app.register_type::<TestComponent>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world.spawn((Transform::IDENTITY, Requirement)).id();
        assert!(ComponentAction::Add.commit(world, &[entity], TypeId::of::<TestComponent>()));
        step_history(world, false);
        assert!(world.get::<TestComponent>(entity).is_none());
        assert!(world.get::<Requirement>(entity).is_some());
    }

    #[test]
    fn component_actions_cover_the_selection_in_one_undo_step() {
        let mut app = App::new();
        app.register_type::<TestComponent>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let first = world.spawn(Transform::IDENTITY).id();
        let second = world
            .spawn((Transform::IDENTITY, TestComponent { value: 5 }))
            .id();
        let third = world.spawn(Transform::IDENTITY).id();
        let all = [first, second, third];
        let id = TypeId::of::<TestComponent>();
        let values = |world: &World| all.map(|e| world.get::<TestComponent>(e).map(|c| c.value));

        assert!(ComponentAction::Add.commit(world, &all, id));
        assert_eq!(values(world), [Some(0), Some(5), Some(0)]);
        assert!(ComponentAction::Reset.commit(world, &all, id));
        assert!(ComponentAction::Remove.commit(world, &all, id));
        assert_eq!(values(world), [None; 3]);
        step_history(world, false);
        step_history(world, false);
        assert_eq!(values(world), [Some(0), Some(5), Some(0)]);
        let copied = TestComponent { value: 9 };
        assert!(replace_component(world, &all, id, &copied));
        assert_eq!(values(world), [Some(9); 3]);
        step_history(world, false);
        assert_eq!(values(world), [Some(0), Some(5), Some(0)]);
        step_history(world, false);
        assert_eq!(values(world), [None, Some(5), None]);
    }
}
