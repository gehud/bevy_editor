//! Editor extensions compiled into the sample's binary.

use std::sync::Arc;

use bevy::{
    prelude::*,
    ui_widgets::{Activate, Button},
};
use bevy_editor::extensions::{
    EditorAppExt, FieldEditorContext, InspectorPreview, PreviewTarget, refresh_preview,
};

use crate::{
    Health,
    scene::{Weapon, WeaponStats},
};

/// Editor plugin: a Sample Tools panel, a custom Health editor and a preview of weapons.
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
        .register_preview::<WeaponStats>(WeaponPreview)
        .register_preview::<Weapon>(WeaponPreview)
        .add_systems(Update, (refresh_health, refresh_weapon));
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
            TextFont { font_size: FontSize::Px(12.0) }
            --
            editor
            Button
            @{disabled}
            Node { padding: UiRect::all(px(6)) }
            BackgroundColor(Color::srgb(0.2, 0.2, 0.2))
            on(restore_health)
            Children [
                Node {}
                Text::new("Restore full health")
                TextFont { font_size: FontSize::Px(12.0) }
                Pickable::IGNORE
            ]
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

/// A chart with the damage of each hit, for weapon files and for objects with a weapon.
struct WeaponPreview;

/// Keeps the weapon loaded while its chart is shown.
#[derive(Component, Clone)]
struct WeaponChart(Arc<Handle<WeaponStats>>);

fn weapon_handle(world: &World, target: &PreviewTarget) -> Option<Handle<WeaponStats>> {
    match target {
        PreviewTarget::Asset(path) => Some(world.resource::<AssetServer>().load(path.clone())),
        PreviewTarget::Entity(entity) => Some(world.get::<Weapon>(*entity)?.stats.clone()),
        _ => None,
    }
}

fn weapon<'a>(world: &'a World, target: &PreviewTarget) -> Option<&'a WeaponStats> {
    let handle = weapon_handle(world, target)?;
    world.resource::<Assets<WeaponStats>>().get(&handle)
}

impl InspectorPreview for WeaponPreview {
    fn is_available(&self, world: &World, target: &PreviewTarget) -> bool {
        weapon_handle(world, target).is_some()
    }

    fn title(&self, world: &World, target: &PreviewTarget) -> String {
        weapon(world, target).map_or("Weapon".into(), |weapon| weapon.display_name.clone())
    }

    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        let chart = WeaponChart(Arc::new(weapon_handle(world, target).unwrap_or_default()));
        let mut bars: Vec<Box<dyn Scene>> = Vec::new();
        if let Some(weapon) = weapon(world, target) {
            let hits: Vec<_> = [weapon.damage]
                .iter()
                .chain(&weapon.combo)
                .copied()
                .collect();
            let most = hits.iter().copied().fold(1.0, f32::max);
            for hit in hits {
                let height = percent((hit / most * 80.0).max(1.0));
                let text = hit.to_string();
                bars.push(Box::new(bsn! {
                    Node {
                        height: percent(100), width: px(32), flex_direction: FlexDirection::Column,
                        justify_content: JustifyContent::FlexEnd, align_items: AlignItems::Center,
                    }
                    Children [
                        Node {}
                        Text::new(text)
                        TextFont { font_size: FontSize::Px(11.0) }
                        --
                        Node { width: percent(100), height: height, flex_shrink: 0.0 }
                        BackgroundColor(Color::srgb(0.85, 0.45, 0.25))
                    ]
                }));
            }
        }
        Box::new(bsn! {
            chart
            Node { height: percent(100), column_gap: px(8), padding: UiRect { top: px(12), bottom: px(28) } }
            Children [ {bars} ]
        })
    }

    fn info(&self, world: &World, target: &PreviewTarget) -> String {
        let text = |weapon: &WeaponStats| {
            let total = weapon.damage + weapon.combo.iter().sum::<f32>();
            format!("{total} damage in all · {} m range", weapon.range)
        };
        weapon(world, target).map(text).unwrap_or_default()
    }
}

/// Draws the chart again after the weapon was loaded or edited.
fn refresh_weapon(
    mut events: MessageReader<AssetEvent<WeaponStats>>,
    charts: Query<&WeaponChart>,
    mut commands: Commands,
) {
    let shown = |event: &AssetEvent<WeaponStats>| {
        let mut charts = charts.iter();
        charts.any(|chart| event.is_added(&*chart.0) || event.is_modified(&*chart.0))
    };
    // All events have to be read.
    if events.read().filter(|event| shown(event)).count() > 0 {
        commands.queue(refresh_preview);
    }
}
