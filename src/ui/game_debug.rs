//! Read-only schedules and resource inventories for the editor and connected game.

use std::time::{Duration, Instant};

use bevy::{prelude::*, ui_widgets::ScrollArea};

use crate::{
    game_runtime::session::{Inspection, inspect},
    game_session::GameSession,
};

use super::style::{colors, ink, label};

#[derive(Component, Clone, Copy)]
pub(super) enum Data {
    Resources,
    Systems,
}

#[derive(Component, Clone, Default)]
struct SourceLabel;

pub(super) fn content(data: Data) -> impl Scene {
    bsn! {
        Node { flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node { padding: UiRect::all(px(8)) }
            Children [ @label("Editor world", ink::DADA) SourceLabel ]
            --
            Node {
                flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll(), padding: UiRect::all(px(8)),
            }
            ScrollArea
            Children [
                @label("", ink::DADA)
                TextLayout { linebreak: LineBreak::NoWrap }
                data
            ]
        ]
    }
}

pub(super) fn refresh(world: &mut World, mut editor: Local<(Option<Instant>, Inspection)>) {
    let now = Instant::now();
    if world.resource::<GameSession>().live.inspection.is_none()
        && editor.0.is_none_or(|deadline| now >= deadline)
    {
        editor.1 = inspect(world);
        editor.0 = Some(now + Duration::from_secs(1));
    }
    world.resource_scope(|world, game: Mut<GameSession>| {
        let (source, data) = game
            .live
            .inspection
            .as_ref()
            .map_or(("Editor world", &editor.1), |inspection| {
                ("Game session", inspection)
            });
        for mut text in world
            .query_filtered::<&mut Text, With<SourceLabel>>()
            .iter_mut(world)
        {
            if text.0 != source {
                text.0 = source.into();
            }
        }
        for (mut text, kind) in world.query::<(&mut Text, &Data)>().iter_mut(world) {
            let value = match kind {
                Data::Resources => &data.resources,
                Data::Systems => &data.systems,
            };
            if text.0 != *value {
                text.0.clone_from(value);
            }
        }
    });
}
