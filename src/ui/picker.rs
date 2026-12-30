//! A search box over a list, for choosing a command, component or entity.

use bevy::{
    feathers::{
        controls::{FeathersTextInput, FeathersTextInputContainer, text_input_placeholder},
        theme::InheritableThemeTextColor,
    },
    input::keyboard::{Key, KeyboardInput},
    input_focus::{AutoFocus, FocusedInput, InputFocus},
    picking::events::PointerClick,
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button},
};

use super::{
    project_menu::EditorRoot,
    style::{HoverBackground, Weight, colors, ink, label, text},
    tokens,
    widgets::BlocksShortcuts,
};

/// Rows shown at once.
const ROWS: usize = 14;

pub(crate) struct Item {
    title: String,
    /// Dim text at the right, which is searched too.
    detail: String,
}

impl Item {
    pub fn new(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            detail: detail.into(),
        }
    }
}

type Pick = Box<dyn FnOnce(&mut World, usize) + Send + Sync>;

#[derive(Resource)]
pub(crate) struct Picker {
    layer: Entity,
    items: Vec<Item>,
    /// Indices of the matching items, best first.
    matches: Vec<usize>,
    cursor: usize,
    query: String,
    pick: Pick,
}

#[derive(Component, Clone, Default)]
pub(super) struct PickerInput;

#[derive(Component, Clone, Default)]
pub(super) struct PickerRows;

#[derive(Component, Clone, Copy, Default)]
struct PickerRow(usize);

#[derive(Component, Clone, Default)]
struct PickerLayer;

/// Shows the list. `pick` gets the index of the chosen item, and is dropped if the user cancels.
pub(crate) fn open(
    world: &mut World,
    placeholder: &'static str,
    items: Vec<Item>,
    pick: impl FnOnce(&mut World, usize) + Send + Sync + 'static,
) {
    close(world);
    let Ok(root) = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)
    else {
        return;
    };
    let layer = world
        .commands()
        .spawn(ChildOf(root))
        .apply_scene(bsn! {
            PickerLayer
            BlocksShortcuts
            GlobalZIndex(150)
            Node {
                position_type: PositionType::Absolute,
                width: percent(100),
                height: percent(100),
                justify_content: JustifyContent::Center,
                align_items: AlignItems::FlexStart,
                padding: UiRect::top(percent(9)),
            }
            on(click_outside)
            Children [
                Node {
                    width: px(520),
                    max_width: percent(90),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(6),
                    padding: UiRect::all(px(8)),
                    border: UiRect::all(px(1)),
                    border_radius: BorderRadius::all(px(8)),
                }
                BackgroundColor(colors::PANE_BG)
                BorderColor::all(colors::ITEM_BORDER)
                BoxShadow::new(Color::BLACK, px(0), px(6), px(0), px(24))
                on(keep_click)
                Children [
                    @FeathersTextInputContainer
                    Node { height: px(28), padding: UiRect::horizontal(px(8)), flex_grow: 0.0 }
                    Children [
                        @FeathersTextInput
                        PickerInput
                        AutoFocus
                        on(picker_keys)
                        --
                        @text_input_placeholder(placeholder)
                        Node { left: px(8) }
                        InheritableThemeTextColor(tokens::PLACEHOLDER)
                    ]
                    --
                    PickerRows
                    Node { flex_direction: FlexDirection::Column, row_gap: px(1) }
                ]
            ]
        })
        .id();
    world.flush();
    let matches = search(&items, "");
    world.insert_resource(Picker {
        layer,
        items,
        matches,
        cursor: 0,
        query: String::new(),
        pick: Box::new(pick),
    });
}

fn close(world: &mut World) -> Option<Picker> {
    let picker = world.remove_resource::<Picker>()?;
    world.despawn(picker.layer);
    if let Some(mut focus) = world.get_resource_mut::<InputFocus>() {
        focus.clear();
    }
    Some(picker)
}

fn choose(world: &mut World, position: usize) {
    if let Some(picker) = close(world)
        && let Some(&index) = picker.matches.get(position)
    {
        (picker.pick)(world, index);
    }
}

/// The items that contain all words of the query, best matches first.
fn search(items: &[Item], query: &str) -> Vec<usize> {
    let query = query.trim().to_lowercase();
    let words: Vec<_> = query.split_whitespace().collect();
    let mut found: Vec<_> = items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| {
            let title = item.title.to_lowercase();
            let detail = item.detail.to_lowercase();
            if !words
                .iter()
                .all(|word| title.contains(word) || detail.contains(word))
            {
                return None;
            }
            let rank = if title == query {
                0
            } else if title.starts_with(&query) {
                1
            } else if words
                .iter()
                .all(|word| title.split(' ').any(|part| part.starts_with(word)))
            {
                2
            } else if words.iter().all(|word| title.contains(word)) {
                3
            } else {
                4
            };
            Some((rank, index))
        })
        .collect();
    if !query.is_empty() {
        found.sort();
    }
    found.into_iter().map(|(_, index)| index).collect()
}

pub(super) fn update(
    picker: Option<ResMut<Picker>>,
    inputs: Query<Ref<EditableText>, With<PickerInput>>,
    rows: Query<(Entity, Option<&Children>), With<PickerRows>>,
    mut commands: Commands,
) {
    let Some(mut picker) = picker else {
        return;
    };
    for input in &inputs {
        if input.is_changed() {
            let query = input.value().to_string();
            if query != picker.query {
                picker.matches = search(&picker.items, &query);
                picker.cursor = 0;
                picker.query = query;
            }
        }
    }
    let Ok((container, children)) = rows.single() else {
        return;
    };
    if !picker.is_changed() && children.is_some() {
        return;
    }
    // Keep the chosen row in view.
    let first = (picker.cursor + 1).saturating_sub(ROWS);
    let mut scenes: Vec<Box<dyn Scene>> = Vec::new();
    for (position, &index) in picker.matches.iter().enumerate().skip(first).take(ROWS) {
        let item = &picker.items[index];
        let (title, detail) = (item.title.clone(), item.detail.clone());
        let row = PickerRow(position);
        let background = if position == picker.cursor {
            colors::ITEM_BG_ACTIVE
        } else {
            Color::NONE
        };
        scenes.push(Box::new(bsn! {
            Button
            row
            Node {
                height: px(24),
                flex_shrink: 0.0,
                padding: UiRect::horizontal(px(8)),
                column_gap: px(12),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::clip(),
            }
            BackgroundColor(background)
            HoverBackground { normal: background, hover: colors::ITEM_BG }
            on(pick_row)
            Children [
                @text(title, 12.0, Weight::Medium, ink::E6) Pickable::IGNORE
                --
                @label(detail, ink::DIM) Pickable::IGNORE
            ]
        }));
    }
    if picker.matches.is_empty() {
        scenes.push(Box::new(bsn! {
            @label("Nothing found", ink::DIM)
            Node { margin: UiRect::axes(px(8), px(4)) }
        }));
    }
    commands
        .entity(container)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {scenes} ] });
}

fn picker_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    mut picker: Option<ResMut<Picker>>,
    mut commands: Commands,
) {
    let Some(picker) = picker.as_mut().filter(|_| key.input.state.is_pressed()) else {
        return;
    };
    let count = picker.matches.len();
    match key.input.logical_key {
        Key::Escape => commands.queue(|world: &mut World| {
            close(world);
        }),
        Key::Enter => {
            let cursor = picker.cursor;
            commands.queue(move |world: &mut World| choose(world, cursor));
        }
        Key::ArrowDown if count > 0 => picker.cursor = (picker.cursor + 1) % count,
        Key::ArrowUp if count > 0 => picker.cursor = (picker.cursor + count - 1) % count,
        _ => return,
    }
    key.propagate(false);
}

fn pick_row(event: On<Activate>, rows: Query<&PickerRow>, mut commands: Commands) {
    if let Ok(&PickerRow(position)) = rows.get(event.entity) {
        commands.queue(move |world: &mut World| choose(world, position));
    }
}

fn click_outside(_: On<PointerClick>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        close(world);
    });
}

fn keep_click(mut click: On<PointerClick>) {
    click.propagate(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_ranks_titles_before_details() {
        let items = [
            Item::new("Point Light", "bevy_light"),
            Item::new("Transform", "bevy_transform"),
            Item::new("Global Transform", "bevy_transform"),
            Item::new("Lightmap", "bevy_pbr"),
            Item::new("Fog", "volumetric light"),
        ];
        assert_eq!(search(&items, ""), [0, 1, 2, 3, 4]);
        assert_eq!(search(&items, "transform"), [1, 2]);
        assert_eq!(search(&items, "Light"), [3, 0, 4]);
        assert_eq!(search(&items, "bevy_light point"), [0]);
        assert!(search(&items, "nothing").is_empty());
    }
}
