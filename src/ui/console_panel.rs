//! The Console panel: one row per line of output, with filters. Nodes exist only for the rows in
//! view. The panel follows new output while it is scrolled to the end.

use std::ops::Range;

use bevy::{
    clipboard::Clipboard,
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{
    ProjectRoot,
    console::{ConsoleLog, Level, Line},
    source_code::{self, Location},
};

use super::{
    icons,
    style::{HoverBackground, colors, hex, ink, label},
    widgets::search_field,
};

const ROW_HEIGHT: f32 = 17.0;
/// Rows created above and below the visible ones.
const OVERSCAN: usize = 10;

const ERROR: Color = hex(0xF07070);
const WARNING: Color = hex(0xE5C07B);
/// Lines that open a source file.
const LINK: Color = hex(0x6FB0F5);

#[derive(Resource, Default)]
pub(super) struct ConsoleView {
    /// Lowercase text that shown lines contain.
    filter: String,
    /// Levels that are not shown.
    hidden: Vec<Level>,
    /// Indices of the lines that pass the filters.
    matches: Vec<usize>,
    range: Range<usize>,
    /// The scroll position of the end when the rows were last placed.
    end: f32,
}

impl ConsoleView {
    fn shows(&self, line: &Line) -> bool {
        !self.hidden.contains(&line.level)
            && (self.filter.is_empty() || line.text.to_lowercase().contains(&self.filter))
    }
}

#[derive(Component, Clone, Default)]
pub(super) struct ConsoleRows;

#[derive(Component, Clone, Default)]
pub(super) struct ConsoleSearch;

/// Shows or hides the lines of one level.
#[derive(Component, Clone, Copy)]
pub(super) struct LevelButton(Level);

#[derive(Component, Clone, Copy)]
pub(super) struct LevelCount(Level);

#[derive(Component, Clone)]
struct SourceLink(Location);

pub(super) fn content() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
            row_gap: px(6), padding: UiRect::all(px(6)),
        }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node { height: px(24), flex_shrink: 0.0, column_gap: px(6), align_items: AlignItems::Center }
            Children [
                @level_button(Level::Error)
                --
                @level_button(Level::Warning)
                --
                @level_button(Level::Info)
                --
                @search_field("Search...", icons::SEARCH, 14.0, ink::B1B1)
                Node { flex_grow: 1.0, min_width: px(0) }
                ConsoleSearch
                --
                @button("Copy") on(copy)
                --
                @button("Clear") on(clear)
            ]
            --
            Node {
                flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll(),
            }
            ScrollArea
            ConsoleRows
        ]
    }
}

fn button(title: &'static str) -> impl Scene {
    bsn! {
        Button
        Node {
            height: percent(100), padding: UiRect::horizontal(px(9)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @label(title, ink::E6) Pickable::IGNORE ]
    }
}

fn level_button(level: Level) -> impl Scene {
    let (button, count) = (LevelButton(level), LevelCount(level));
    bsn! {
        Button
        button
        Node {
            height: percent(100), padding: UiRect::horizontal(px(9)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG_ACTIVE)
        HoverBackground { normal: colors::ITEM_BG_ACTIVE, hover: colors::ITEM_BG_ACTIVE }
        on(toggle_level)
        Children [ @label("", color(level)) count Pickable::IGNORE ]
    }
}

fn color(level: Level) -> Color {
    match level {
        Level::Error => ERROR,
        Level::Warning => WARNING,
        Level::Info => ink::DADA,
    }
}

fn toggle_level(
    event: On<Activate>,
    mut buttons: Query<(&LevelButton, &mut HoverBackground, &mut BackgroundColor)>,
    mut view: ResMut<ConsoleView>,
) {
    let Ok((&LevelButton(level), mut hover, mut background)) = buttons.get_mut(event.entity) else {
        return;
    };
    let hide = !view.hidden.contains(&level);
    if hide {
        view.hidden.push(level);
    } else {
        view.hidden.retain(|hidden| *hidden != level);
    }
    hover.normal = if hide {
        Color::NONE
    } else {
        colors::ITEM_BG_ACTIVE
    };
    background.0 = hover.normal;
}

/// Copies the lines that pass the filters.
fn copy(
    _: On<Activate>,
    log: Res<ConsoleLog>,
    view: Res<ConsoleView>,
    mut clipboard: ResMut<Clipboard>,
) {
    let text: String = view
        .matches
        .iter()
        .filter_map(|&index| log.lines().get(index))
        .flat_map(|line| [line.text.as_str(), "\n"])
        .collect();
    if let Err(error) = clipboard.set_text(text) {
        warn!("Could not copy the Console: {error}");
    }
}

fn clear(_: On<Activate>, mut log: ResMut<ConsoleLog>) {
    log.clear();
}

pub(super) fn read_filter(
    inputs: Query<(Entity, &EditableText), Changed<EditableText>>,
    searches: Query<(), With<ConsoleSearch>>,
    parents: Query<&ChildOf>,
    mut view: ResMut<ConsoleView>,
) {
    for (input, text) in &inputs {
        if parents
            .iter_ancestors(input)
            .any(|ancestor| searches.contains(ancestor))
        {
            let filter = text.value().to_string().trim().to_lowercase();
            if view.filter != filter {
                view.filter = filter;
            }
        }
    }
}

pub(super) fn update(
    log: Res<ConsoleLog>,
    mut view: ResMut<ConsoleView>,
    project: Option<Res<ProjectRoot>>,
    panel: Single<(Ref<ConsoleRows>, Entity, &ComputedNode, &mut ScrollPosition)>,
    mut counts: Query<(&LevelCount, &mut Text)>,
    mut commands: Commands,
) {
    let (added, panel, node, mut scroll) = panel.into_inner();
    let refilter = log.is_changed() || view.is_changed() || added.is_added();
    let view = view.bypass_change_detection();
    if refilter {
        view.matches = (log.lines().iter().enumerate())
            .filter(|(_, line)| view.shows(line))
            .map(|(index, _)| index)
            .collect();
        let (errors, warnings) = log.problems();
        for (count, mut text) in &mut counts {
            text.set_if_neq(Text::new(match count.0 {
                Level::Error => format!("Errors {errors}"),
                Level::Warning => format!("Warnings {warnings}"),
                Level::Info => "Other".into(),
            }));
        }
    }
    let height = node.size().y * node.inverse_scale_factor;
    if height <= 0.0 {
        return;
    }
    let end = (view.matches.len() as f32 * ROW_HEIGHT - height).max(0.0);
    let follows = scroll.y >= view.end - ROW_HEIGHT;
    if view.end != end {
        if follows && scroll.y != end {
            scroll.y = end;
        }
        view.end = end;
    }
    let first = (scroll.y.clamp(0.0, end) / ROW_HEIGHT) as usize / OVERSCAN * OVERSCAN;
    let shown = (height / ROW_HEIGHT).ceil() as usize + 3 * OVERSCAN;
    let range = first.saturating_sub(OVERSCAN)..first.saturating_add(shown).min(view.matches.len());
    if !refilter && range == view.range {
        return;
    }
    view.range = range.clone();
    let root = project.as_ref().map(|project| project.0.as_path());
    let rows: Vec<_> = view.matches[range.clone()]
        .iter()
        .map(|&index| {
            let line = &log.lines()[index];
            row(
                line,
                root.and_then(|root| source_code::find(&line.text, root)),
            )
        })
        .collect();
    let above = px(range.start as f32 * ROW_HEIGHT);
    let below = px((view.matches.len() - range.end) as f32 * ROW_HEIGHT);
    commands
        .entity(panel)
        .despawn_related::<Children>()
        .apply_scene(bsn! {
            Children [
                Node { height: above, flex_shrink: 0.0 }
                --
                {rows}
                --
                Node { height: below, flex_shrink: 0.0 }
            ]
        });
}

fn row(line: &Line, source: Option<Location>) -> Box<dyn Scene> {
    let text = line.text.replace('\t', "    ");
    if let Some(source) = source {
        let link = SourceLink(source);
        return Box::new(bsn! {
            Button
            link
            Node { height: px(ROW_HEIGHT), flex_shrink: 0.0, align_items: AlignItems::Center }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG }
            on(open_source)
            Children [ @label(text, LINK) Pickable::IGNORE ]
        });
    }
    Box::new(bsn! {
        Node { height: px(ROW_HEIGHT), flex_shrink: 0.0, align_items: AlignItems::Center }
        Children [ @label(text, color(line.level)) Pickable::IGNORE ]
    })
}

fn open_source(event: On<Activate>, links: Query<&SourceLink>, mut commands: Commands) {
    if let Ok(SourceLink(location)) = links.get(event.entity)
        && let Err(error) = source_code::open(location)
    {
        commands.queue(move |world: &mut World| {
            crate::dialog::message(world, "Cannot open the source file", error);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_lines_by_level_and_text() {
        let mut world = World::new();
        world.init_resource::<ConsoleLog>();
        for line in ["INFO loaded Dragon", "ERROR no dragon", "WARN slow"] {
            crate::console::append_log(&mut world, line);
        }
        let log = world.resource::<ConsoleLog>();
        let shown = |view: &ConsoleView| -> Vec<usize> {
            (0..3).filter(|&i| view.shows(&log.lines()[i])).collect()
        };
        let mut view = ConsoleView::default();
        assert_eq!(shown(&view), [0, 1, 2]);
        view.filter = "dragon".into();
        assert_eq!(shown(&view), [0, 1]);
        view.hidden.push(Level::Info);
        assert_eq!(shown(&view), [1]);
    }
}
