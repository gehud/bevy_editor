//! Editor extensions compiled into the sample's binary.

use bevy::{
    prelude::*,
    ui_widgets::{Activate, Button},
};
use bevy_editor::extensions::{EditorAppExt, FieldEditorContext};

use crate::Health;

/// Editor plugin: a Sample Tools panel and a custom Health editor.
pub struct SampleEditor;

impl Plugin for SampleEditor {
    fn build(&self, app: &mut App) {
        app.register_editor_panel("sample-project.tools", "Sample Tools", || {
            bsn! {
                Node { padding: UiRect::all(px(12)) }
                Children [ Node {} Text::new("Select an entity with Health to use its editor.") ]
            }
        })
        .register_field_editor::<Health, _>(|context, _| health_editor(context))
        .add_systems(Update, refresh_health);
    }
}

#[derive(Component, Clone, Copy)]
struct HealthEditor(FieldEditorContext);

fn health_editor(context: FieldEditorContext) -> impl Scene {
    let editor = HealthEditor(context);
    let disabled = (!context.editable).then_some(bsn! { bevy::ui::InteractionDisabled });
    bsn! {
        Node { flex_direction: FlexDirection::Column, row_gap: px(6) }
        Children [
            editor
            Node {}
            Text::default()
            --
            editor
            Button
            @{disabled}
            Node { padding: UiRect::all(px(6)) }
            BackgroundColor(Color::srgb(0.2, 0.2, 0.2))
            on(restore_health)
            Children [ Node {} Text::new("Restore full health") Pickable::IGNORE ]
        ]
    }
}

fn refresh_health(mut labels: Query<(&HealthEditor, &mut Text)>, health: Query<&Health>) {
    for (editor, mut label) in &mut labels {
        if let Ok(health) = health.get(editor.0.entity) {
            let status = if health.regenerating {
                " · regenerating"
            } else {
                ""
            };
            label.set_if_neq(Text::new(format!(
                "{} / {} HP{status}",
                health.current, health.max
            )));
        }
    }
}

fn restore_health(
    event: On<Activate>,
    buttons: Query<&HealthEditor>,
    health: Query<&Health>,
    mut commands: Commands,
) {
    if let Ok(editor) = buttons.get(event.entity)
        && let Ok(health) = health.get(editor.0.entity)
    {
        editor.0.edit(&mut commands, ".current", health.max);
    }
}
