//! The Undo History panel: every step of the active scene. Clicking one goes back or forward to it.

use bevy::{
    prelude::*,
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{scene_edit::step_history, scene_file::SceneDocuments};

use super::style::{HoverBackground, colors, ink, label};

/// Steps shown around the current one.
const SHOWN: usize = 60;

#[derive(Component, Clone, Default)]
pub(super) struct HistoryRows;

/// The number of steps that are done after a click on this row.
#[derive(Component, Clone, Copy)]
struct HistoryRow(usize);

pub(super) fn content() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
            overflow: Overflow::scroll_y(), padding: UiRect::all(px(6)), row_gap: px(1),
        }
        BackgroundColor(colors::PANE_BG)
        ScrollArea
        HistoryRows
    }
}

pub(super) fn update(
    documents: Res<SceneDocuments>,
    panel: Single<(Entity, &ComputedNode), With<HistoryRows>>,
    mut shown: Local<Option<(u64, u64, usize)>>,
    mut commands: Commands,
) {
    let (panel, node) = panel.into_inner();
    if node.size.y <= 0.0 {
        return;
    }
    let tab = &documents.tabs[documents.active];
    let (steps, done) = tab.history.steps();
    let state = (tab.id, tab.history.generation(), steps.len());
    if shown.replace(state) == Some(state) {
        return;
    }
    let first = done.saturating_sub(SHOWN / 2);
    let mut rows: Vec<Box<dyn Scene>> = Vec::new();
    if first == 0 {
        rows.push(row(0, "Scene opened".into(), done == 0, true));
    }
    for (index, step) in steps.into_iter().enumerate().skip(first).take(SHOWN) {
        rows.push(row(index + 1, step, index + 1 == done, index < done));
    }
    commands
        .entity(panel)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {rows} ] });
}

fn row(target: usize, title: String, current: bool, done: bool) -> Box<dyn Scene> {
    let action = HistoryRow(target);
    let background = if current {
        colors::ITEM_BG_ACTIVE
    } else {
        Color::NONE
    };
    let color = if done { ink::E6 } else { ink::DIM };
    Box::new(bsn! {
        Button
        action
        Node {
            height: px(22), flex_shrink: 0.0, padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG }
        on(go_to)
        Children [ @label(title, color) Pickable::IGNORE ]
    })
}

fn go_to(event: On<Activate>, rows: Query<&HistoryRow>, mut commands: Commands) {
    if let Ok(&HistoryRow(target)) = rows.get(event.entity) {
        commands.queue(move |world: &mut World| {
            loop {
                let documents = world.resource::<SceneDocuments>();
                let done = documents.tabs[documents.active].history.steps().1;
                if done == target {
                    break;
                }
                step_history(world, done < target);
                let documents = world.resource::<SceneDocuments>();
                if documents.tabs[documents.active].history.steps().1 == done {
                    // The step could not be replayed.
                    break;
                }
            }
        });
    }
}
