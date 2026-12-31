//! Controls that extensions supply for a type.

use std::any::TypeId;

use bevy::{input_focus::InputFocus, prelude::*};
use bevy_editor_runtime::field::same;

use super::{Caption, FieldBinding, captioned, write_field};
use crate::{
    extensions::Extensions,
    scene_edit::{FieldPreview, SceneField},
    ui::style::{Weight, ink, text},
};

/// Tells the controls of a value what they show, and changes the value.
///
/// It can be a component of the controls, so that their observers find it.
#[derive(Component, Clone)]
pub struct ValueEditorContext {
    binding: FieldBinding,
    editable: bool,
    mixed: bool,
}

impl ValueEditorContext {
    /// Whether the value can change. Otherwise, [`edit`](Self::edit) does nothing.
    pub fn is_editable(&self) -> bool {
        self.editable
    }

    /// Whether several entities are selected that have different values. The controls show the one
    /// that was selected last.
    pub fn is_mixed(&self) -> bool {
        self.mixed
    }

    /// Changes the value on all selected entities.
    ///
    /// `control` is the entity of the control that is used. While `is_final` is false, as during a
    /// drag, the new value is only shown. The final one becomes an undo step. Both are what the
    /// `ValueChange` events of Bevy's controls contain.
    pub fn edit(
        &self,
        commands: &mut Commands,
        control: Entity,
        value: impl Reflect,
        is_final: bool,
    ) {
        if !self.editable {
            return;
        }
        let binding = self.binding.clone();
        commands.queue(move |world: &mut World| {
            // Previews belong to the field, because a control may be replaced.
            let mut parents = world.query::<&ChildOf>();
            let source = parents
                .query(world)
                .iter_ancestors(control)
                .find(|&parent| world.get::<CustomField>(parent).is_some())
                .unwrap_or(control);
            write_field(
                &mut world.commands(),
                &binding,
                source,
                is_final,
                move |target| {
                    if let (Some(target), Ok(value)) =
                        (target.try_as_reflect_mut(), value.reflect_clone())
                    {
                        let _ = target.set(value);
                    }
                },
            );
            world.flush();
        });
    }

    fn field(&self, entity: Entity) -> SceneField {
        SceneField {
            entity,
            component: self.binding.component,
            path: self.binding.path.clone(),
            map_keys: self.binding.map_keys.clone(),
        }
    }
}

/// The place of the controls. Its children are made by [`update`].
#[derive(Component, Clone)]
pub(super) struct CustomField(TypeId);

/// The value that the controls were made for.
#[derive(Component)]
pub(in crate::ui) struct ShownValue(Box<dyn Reflect>);

pub(super) fn field(
    caption: Option<Caption>,
    kind: TypeId,
    binding: FieldBinding,
    editable: bool,
) -> Box<dyn Scene> {
    let custom = CustomField(kind);
    let context = ValueEditorContext {
        binding: binding.clone(),
        editable,
        mixed: false,
    };
    captioned(
        caption,
        Box::new(bsn! {
            Node { flex_direction: FlexDirection::Column, width: percent(100) }
            custom
            context
            binding
        }),
    )
}

/// Makes the controls again after their value changed.
pub(in crate::ui) fn update(world: &mut World) {
    let fields: Vec<_> = world
        .query::<(Entity, &CustomField, &ValueEditorContext)>()
        .iter(world)
        .map(|(entity, custom, context)| (entity, custom.0, context.clone()))
        .collect();
    for (entity, kind, mut context) in fields {
        let shown = world.get::<ShownValue>(entity);
        if shown.is_some() && is_used(world, entity) {
            continue;
        }
        let Some(value) = context.field(context.binding.entity).read_unchecked(world) else {
            continue;
        };
        let mixed = context.binding.peers.iter().any(|&peer| {
            (context.field(peer).read_unchecked(world)).is_none_or(|other| !same(&*other, &*value))
        });
        if shown.is_some_and(|shown| same(&*shown.0, &*value)) && context.mixed == mixed {
            continue;
        }
        context.mixed = mixed;
        let Some(draw) = world.resource::<Extensions>().value(kind).cloned() else {
            continue;
        };
        let mut controls = vec![draw(&context, value.as_partial_reflect())];
        if mixed {
            controls.push(Box::new(bsn! {
                @text("Mixed values", 10.0, Weight::Regular, ink::DIM)
            }));
        }
        world
            .commands()
            .entity(entity)
            .despawn_related::<Children>()
            .insert((ShownValue(value), context))
            .apply_scene(bsn! { Children [ {controls} ] });
        world.flush();
    }
}

/// Whether the user types or drags in these controls.
fn is_used(world: &World, field: Entity) -> bool {
    if (world.get_resource::<FieldPreview>()).is_some_and(|preview| preview.source == field) {
        return true;
    }
    let mut focused = world.get_resource::<InputFocus>().and_then(InputFocus::get);
    let typing =
        focused.is_some_and(|entity| world.get::<bevy::text::EditableText>(entity).is_some());
    while let Some(entity) = focused.filter(|_| typing) {
        if entity == field {
            return true;
        }
        focused = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    false
}

#[cfg(test)]
mod tests {
    use bevy::asset::AssetPlugin;

    use super::*;
    use crate::{
        editing::Selection, extensions::EditorAppExt, scene_edit::step_history,
        scene_file::SceneDocuments, ui::inspector::FieldKind,
    };

    #[derive(Component, Reflect, Clone)]
    #[reflect(Component)]
    struct Speed {
        value: Percent,
    }

    #[derive(Reflect, Clone, Copy, PartialEq, Debug)]
    struct Percent(f32);

    fn shown(app: &mut App) -> Vec<String> {
        let mut texts = app.world_mut().query::<&Text>();
        texts.iter(app.world()).map(|text| text.0.clone()).collect()
    }

    #[test]
    fn controls_follow_the_value_and_change_all_selected_entities() {
        let mut app = App::new();
        app.add_plugins((
            bevy::app::TaskPoolPlugin::default(),
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_asset::<Image>()
        .register_type::<Speed>()
        .init_resource::<SceneDocuments>()
        .init_resource::<Selection>()
        .register_value_editor::<Percent, _>(|context, value| {
            let text = format!("{}%", value.0);
            bsn! { Node {} Text::new(text) context }
        });
        let speed = |value| {
            (
                Speed {
                    value: Percent(value),
                },
                Transform::IDENTITY,
            )
        };
        let world = app.world_mut();
        let [first, second] = [world.spawn(speed(1.0)).id(), world.spawn(speed(1.0)).id()];
        let mut binding = FieldBinding::new(
            first,
            TypeId::of::<Speed>(),
            ".value".into(),
            FieldKind::Custom,
        );
        binding.peers.push(second);
        let context = ValueEditorContext {
            binding: binding.clone(),
            editable: true,
            mixed: false,
        };
        let field = world
            .spawn((
                CustomField(TypeId::of::<Percent>()),
                context.clone(),
                binding,
            ))
            .id();
        update(world);
        assert_eq!(shown(&mut app), ["1%"]);

        let world = app.world_mut();
        context.edit(&mut world.commands(), field, Percent(5.0), true);
        world.flush();
        for entity in [first, second] {
            assert_eq!(world.get::<Speed>(entity).unwrap().value, Percent(5.0));
        }
        update(world);
        assert_eq!(shown(&mut app), ["5%"]);

        let world = app.world_mut();
        step_history(world, false);
        assert_eq!(world.get::<Speed>(second).unwrap().value, Percent(1.0));
        world.get_mut::<Speed>(second).unwrap().value.0 = 3.0;
        update(world);
        assert!(world.get::<ValueEditorContext>(field).unwrap().is_mixed());
        assert_eq!(shown(&mut app), ["1%", "Mixed values"]);
    }
}
