use std::any::TypeId;

use bevy::{prelude::*, reflect::ReflectPath};

use super::{HistoryEntry, TransformPreview, is_active, record};

#[derive(PartialEq, Eq)]
pub(crate) struct SceneField {
    pub entity: Entity,
    pub component: TypeId,
    pub path: String,
}

impl SceneField {
    fn read(&self, world: &World) -> Option<Box<dyn Reflect>> {
        if !is_active(world, self.entity) {
            return None;
        }
        let registry = world.resource::<AppTypeRegistry>().read();
        let component = registry.get_type_data::<ReflectComponent>(self.component)?;
        let root = component.reflect(world.get_entity(self.entity).ok()?)?;
        let value = if self.path.is_empty() {
            root.as_partial_reflect()
        } else {
            self.path
                .as_str()
                .reflect_element(root.as_partial_reflect())
                .ok()?
        };
        value.reflect_clone().ok()
    }

    fn write(&self, world: &mut World, new: &dyn Reflect) -> bool {
        let registry = world.resource::<AppTypeRegistry>().clone();
        let registry = registry.read();
        let Some(component) = registry.get_type_data::<ReflectComponent>(self.component) else {
            return false;
        };
        let Ok(mut entity) = world.get_entity_mut(self.entity) else {
            return false;
        };
        let Some(mut root) = component.reflect_mut(&mut entity) else {
            return false;
        };
        let root = root.as_partial_reflect_mut();
        let target = if self.path.is_empty() {
            Some(root)
        } else {
            self.path.as_str().reflect_element_mut(root).ok()
        };
        target.is_some_and(|target| target.try_apply(new.as_partial_reflect()).is_ok())
    }

    pub fn edit(
        self,
        world: &mut World,
        source: Entity,
        final_value: bool,
        update: impl FnOnce(&mut dyn PartialReflect),
    ) {
        if world
            .get_resource::<CanceledScrub>()
            .is_some_and(|cancel| cancel.0 == source)
        {
            return;
        }
        TransformPreview::finish(world, false);
        let mut pending = world.remove_resource::<FieldPreview>();
        if pending
            .as_ref()
            .is_some_and(|preview| preview.source != source || preview.edit.field != self)
            && let Some(preview) = pending.take()
        {
            preview.restore(world);
        }

        let Some(current) = self.read(world) else {
            return;
        };
        if pending
            .as_ref()
            .is_some_and(|preview| !same(&*current, &*preview.edit.after))
        {
            return;
        }
        let Ok(mut next) = current.reflect_clone() else {
            return;
        };
        update(next.as_partial_reflect_mut());
        if !same(&*current, &*next) && !self.write(world, &*next) {
            return;
        }

        let before = pending.map_or(current, |preview| preview.edit.before);
        let edit = FieldChange {
            field: self,
            before,
            after: next,
        };
        if final_value {
            if !same(&*edit.before, &*edit.after) {
                record(world, HistoryEntry::Field(edit));
            }
        } else {
            world.insert_resource(FieldPreview { source, edit });
        }
    }
}

pub(super) struct FieldChange {
    field: SceneField,
    before: Box<dyn Reflect>,
    after: Box<dyn Reflect>,
}

impl FieldChange {
    pub fn apply(&self, world: &mut World, forward: bool) -> bool {
        let (expected, next) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        self.field
            .read(world)
            .is_some_and(|current| same(&*current, &**expected))
            && self.field.write(world, &**next)
    }
}

fn same(a: &dyn Reflect, b: &dyn Reflect) -> bool {
    if let (Some(a), Some(b)) = (a.downcast_ref::<f32>(), b.downcast_ref::<f32>()) {
        return a.to_bits() == b.to_bits();
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<f64>(), b.downcast_ref::<f64>()) {
        return a.to_bits() == b.to_bits();
    }
    if let (Some(a), Some(b)) = (a.downcast_ref::<Quat>(), b.downcast_ref::<Quat>()) {
        return a.to_array().map(f32::to_bits) == b.to_array().map(f32::to_bits);
    }
    a.reflect_partial_eq(b.as_partial_reflect()) == Some(true)
}

#[derive(Resource)]
pub(crate) struct FieldPreview {
    pub source: Entity,
    edit: FieldChange,
}

#[derive(Resource)]
pub(crate) struct CanceledScrub(Entity);

impl FieldPreview {
    pub fn cancel(world: &mut World) {
        if let Some(preview) = world.remove_resource::<Self>() {
            let source = preview.source;
            preview.restore(world);
            world.insert_resource(CanceledScrub(source));
        }
    }

    pub fn clear_canceled(world: &mut World) {
        world.remove_resource::<CanceledScrub>();
    }

    fn restore(self, world: &mut World) {
        if !same(&*self.edit.before, &*self.edit.after) {
            self.edit.apply(world, false);
        }
    }
}

pub(crate) fn cancel_previews(world: &mut World) {
    TransformPreview::finish(world, false);
    FieldPreview::cancel(world);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::{SceneDocuments, step_history};

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Settings {
        speed: f32,
        enabled: bool,
        label: String,
        rotation: Quat,
    }

    #[test]
    fn reflected_fields_can_be_undone_without_restoring_the_whole_component() {
        let mut app = App::new();
        app.register_type::<Settings>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((
                Transform::IDENTITY,
                Settings {
                    speed: 1.,
                    enabled: false,
                    label: "Before".into(),
                    rotation: Quat::IDENTITY,
                },
            ))
            .id();
        let field = |path: &str| SceneField {
            entity,
            component: TypeId::of::<Settings>(),
            path: path.into(),
        };
        let source = world.spawn_empty().id();

        for (speed, final_value) in [(2., false), (3., false), (4., true)] {
            field(".speed").edit(world, source, final_value, |target| {
                *target.try_downcast_mut::<f32>().unwrap() = speed;
            });
        }
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);
        world.get_mut::<Settings>(entity).unwrap().enabled = true;
        step_history(world, false);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 1.);
        assert!(world.get::<Settings>(entity).unwrap().enabled);
        step_history(world, true);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);

        field(".label").edit(world, source, true, |target| {
            *target.try_downcast_mut::<String>().unwrap() = "After".into();
        });
        field(".rotation").edit(world, source, true, |target| {
            *target.try_downcast_mut::<Quat>().unwrap() = Quat::from_rotation_x(0.5);
        });
        assert_eq!(world.get::<Settings>(entity).unwrap().label, "After");
        assert_eq!(
            world.get::<Settings>(entity).unwrap().rotation,
            Quat::from_rotation_x(0.5)
        );
        step_history(world, false);
        step_history(world, false);
        assert_eq!(
            world.get::<Settings>(entity).unwrap().rotation,
            Quat::IDENTITY
        );
        assert_eq!(world.get::<Settings>(entity).unwrap().label, "Before");

        field(".speed").edit(world, source, false, |target| {
            *target.try_downcast_mut::<f32>().unwrap() = 7.;
        });
        FieldPreview::cancel(world);
        field(".speed").edit(world, source, true, |target| {
            *target.try_downcast_mut::<f32>().unwrap() = 8.;
        });
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);
        step_history(world, false);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 1.);
    }
}
