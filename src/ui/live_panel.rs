//! The Game panel: the entities and resources of the running game with their components. Values can
//! be changed in the game and copied to the scene.

use std::ops::Range;

use bevy::{
    ecs::resource::IsResource,
    feathers::controls::{FeathersTextInput, FeathersTextInputContainer},
    input::keyboard::{Key, KeyboardInput},
    input_focus::{FocusLost, FocusedInput, InputFocus},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
};
use bevy_editor_runtime::{
    live::{LiveComponent, LiveEntity},
    session::Request,
};

use crate::{
    editing::Selection,
    game_session::{self, GameSession},
    scene_file,
};

use super::{
    icons,
    style::{HoverBackground, Weight, colors, icon_sq, ink, label, text},
    widgets::{place_rows, rows_in_view, search_field, tool_button},
};

const ROW_HEIGHT: f32 = 20.0;
const INDENT: f32 = 12.0;
const SPEEDS: [f32; 5] = [1.0, 0.5, 0.25, 0.1, 2.0];

#[derive(Resource, Default)]
pub(super) struct LiveView {
    resources: bool,
    filter: String,
    selected: Option<u64>,
    /// Cards that the user opened or closed, by component type.
    toggled: HashSet<String>,
    rows: Vec<Row>,
    /// What `rows` was made from.
    version: Option<u32>,
    range: Range<usize>,
    /// Scroll to the selected entity.
    reveal: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct Row {
    id: u64,
    depth: usize,
    name: String,
}

#[derive(Component, Clone, Default)]
pub(super) struct LiveSearch;

#[derive(Component, Clone, Default)]
pub(super) struct LiveEntities;

#[derive(Component, Clone, Default)]
pub(super) struct LiveComponents;

#[derive(Component, Clone, Copy, Default)]
pub(super) enum LiveLabel {
    #[default]
    Status,
    Speed,
    Kind,
    Game,
}

#[derive(Component, Clone, Copy)]
struct LiveRow(u64);

/// A value in the shown components.
#[derive(Component, Clone)]
pub(super) struct LiveValue {
    component: usize,
    field: usize,
    /// The text that was put into the input.
    shown: String,
}

#[derive(Component, Clone, Copy)]
struct CardButton(usize);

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
                @tool_button("Pause") on(|_: On<Activate>, mut commands: Commands| {
                    commands.queue(game_session::toggle_pause);
                })
                --
                @tool_button("Step") on(|_: On<Activate>, mut commands: Commands| {
                    commands.queue(game_session::step);
                })
                --
                @labeled_button(LiveLabel::Speed) on(change_speed)
                --
                @labeled_button(LiveLabel::Game) on(|_: On<Activate>, mut commands: Commands| {
                    commands.queue(game_session::inspect_next);
                })
                --
                @label("", ink::DIM) LiveLabel::Status
            ]
            --
            Node { flex_grow: 1.0, min_height: px(0), column_gap: px(6) }
            Children [
                Node {
                    width: percent(36), min_width: px(0), flex_shrink: 0.0,
                    flex_direction: FlexDirection::Column, row_gap: px(6),
                }
                Children [
                    Node { height: px(24), flex_shrink: 0.0, column_gap: px(6) }
                    Children [
                        @search_field("Search...", icons::SEARCH, 14.0, ink::B1B1)
                        Node { flex_grow: 1.0, min_width: px(0) }
                        LiveSearch
                        --
                        @labeled_button(LiveLabel::Kind) on(switch_kind)
                    ]
                    --
                    Node {
                        flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
                        overflow: Overflow::scroll_y(),
                    }
                    ScrollArea
                    LiveEntities
                ]
                --
                Node {
                    flex_grow: 1.0, flex_basis: px(0), min_width: px(0), min_height: px(0),
                    flex_direction: FlexDirection::Column, row_gap: px(4),
                    overflow: Overflow::scroll_y(),
                }
                ScrollArea
                LiveComponents
            ]
        ]
    }
}

fn labeled_button(kind: LiveLabel) -> impl Scene {
    bsn! {
        Button
        Node {
            height: percent(100), padding: UiRect::horizontal(px(9)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @label("", ink::E6) kind Pickable::IGNORE ]
    }
}

fn change_speed(_: On<Activate>, session: Res<GameSession>, mut commands: Commands) {
    let current = SPEEDS.iter().position(|speed| *speed == session.speed);
    let next = SPEEDS[current.map_or(0, |index| (index + 1) % SPEEDS.len())];
    commands.queue(move |world: &mut World| game_session::set_speed(world, next));
}

fn switch_kind(_: On<Activate>, mut view: ResMut<LiveView>) {
    view.resources = !view.resources;
}

pub(super) fn read_filter(
    inputs: Query<(Entity, &EditableText), Changed<EditableText>>,
    searches: Query<(), With<LiveSearch>>,
    parents: Query<&ChildOf>,
    mut view: ResMut<LiveView>,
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

/// Selecting an entity of the scene also selects it in the game.
pub(super) fn follow_selection(
    selection: Res<Selection>,
    session: Res<GameSession>,
    entities: Query<EntityRef, Without<IsResource>>,
    mut view: ResMut<LiveView>,
) {
    let wanted = selection.is_changed() || view.selected.is_none();
    if !wanted || session.live.entities.is_empty() {
        return;
    }
    let id = selection
        .primary()
        .and_then(|entity| scene_file::file_id(entities.get(entity).ok()?));
    let found = id.and_then(|id| {
        let mut entities = session.live.entities.iter();
        entities.find(|entity| entity.scene_id == Some(id))
    });
    if let Some(found) = found
        && view.selected != Some(found.id)
    {
        view.selected = Some(found.id);
        view.resources = false;
        view.reveal = true;
    }
}

pub(super) fn update_toolbar(
    session: Res<GameSession>,
    view: Res<LiveView>,
    mut labels: Query<(Ref<LiveLabel>, &mut Text)>,
    parents: Query<&ChildOf>,
    mut nodes: Query<&mut Node>,
    entities: Query<Entity, With<LiveLabel>>,
) {
    if !session.is_changed()
        && !view.is_changed()
        && !labels.iter().any(|(label, _)| label.is_added())
    {
        return;
    }
    let (position, count) = session.inspected();
    for entity in &entities {
        let Ok((label, mut text)) = labels.get_mut(entity) else {
            continue;
        };
        let value = match *label {
            LiveLabel::Speed => format!("Speed {}×", session.speed.max(0.0)),
            LiveLabel::Kind => if view.resources {
                "Resources"
            } else {
                "Entities"
            }
            .into(),
            LiveLabel::Game => {
                // Only useful with several games.
                let display = if count > 1 {
                    Display::Flex
                } else {
                    Display::None
                };
                if let Ok(parent) = parents.get(entity)
                    && let Ok(mut node) = nodes.get_mut(parent.parent())
                    && node.display != display
                {
                    node.display = display;
                }
                format!("Game {} of {count}", position + 1)
            }
            LiveLabel::Status => match &session.live.state {
                Some(state) => format!(
                    "{} · {:.0} frames per second · {:.1} ms, longest {:.1} ms · {} entities",
                    session.label(),
                    1000.0 / state.frame_time.max(0.001),
                    state.frame_time,
                    state.longest_frame,
                    state.entities,
                ),
                None if session.is_running() => session.label().into(),
                None if !session.live.entities.is_empty() => {
                    "The game ended. These are its last values.".into()
                }
                None => "Press Play to see the entities of the game.".into(),
            },
        };
        text.set_if_neq(Text::new(value));
    }
}

/// The rows for a list of entities: as a tree, or only the matches of a filter.
fn rows(entities: &[LiveEntity], resources: bool, filter: &str) -> Vec<Row> {
    let row = |entity: &LiveEntity, depth| Row {
        id: entity.id,
        depth,
        name: entity.name.clone().unwrap_or_else(|| {
            Entity::try_from_bits(entity.id)
                .map_or_else(String::new, |entity| format!("Entity {entity}"))
        }),
    };
    let listed = entities
        .iter()
        .filter(|entity| entity.resource == resources);
    if resources || !filter.is_empty() {
        let mut rows: Vec<_> = listed
            .map(|entity| row(entity, 0))
            .filter(|row| row.name.to_lowercase().contains(filter))
            .collect();
        if resources {
            rows.sort_by(|a, b| a.name.cmp(&b.name));
        }
        return rows;
    }
    let ids: HashSet<u64> = listed.clone().map(|entity| entity.id).collect();
    let mut children: HashMap<Option<u64>, Vec<&LiveEntity>> = default();
    for entity in listed {
        let parent = entity.parent.filter(|parent| ids.contains(parent));
        children.entry(parent).or_default().push(entity);
    }
    let mut rows = Vec::with_capacity(ids.len());
    let mut stack: Vec<_> = (children.remove(&None).unwrap_or_default().into_iter())
        .rev()
        .map(|entity| (entity, 0))
        .collect();
    while let Some((entity, depth)) = stack.pop() {
        rows.push(row(entity, depth));
        let inner = children.remove(&Some(entity.id)).unwrap_or_default();
        stack.extend(inner.into_iter().rev().map(|entity| (entity, depth + 1)));
    }
    rows
}

pub(super) fn update_entities(
    mut session: ResMut<GameSession>,
    mut view: ResMut<LiveView>,
    panel: Single<(
        Ref<LiveEntities>,
        Entity,
        &ComputedNode,
        &mut ScrollPosition,
    )>,
    mut commands: Commands,
) {
    let (added, panel, node, mut scroll) = panel.into_inner();
    let entities = &session.live.entities;
    let exists = |id| entities.iter().any(|entity| entity.id == id);
    if session.is_running() && view.selected.is_some_and(|id| !exists(id)) {
        view.selected = None;
    }
    let visible = node.size().y > 0.0;
    session
        .bypass_change_detection()
        .watch(visible, view.selected.filter(|_| visible));
    if !visible {
        return;
    }
    let version = Some(session.live.version);
    let mut place = view.is_changed() || added.is_added();
    let view = view.bypass_change_detection();
    if place || view.version != version {
        let rows = rows(&session.live.entities, view.resources, &view.filter);
        place |= rows != view.rows;
        view.rows = rows;
        view.version = version;
    }
    let count = view.rows.len();
    if std::mem::take(&mut view.reveal)
        && let Some(index) = view
            .rows
            .iter()
            .position(|row| Some(row.id) == view.selected)
    {
        let top = index as f32 * ROW_HEIGHT;
        let height = node.size().y * node.inverse_scale_factor;
        let lowest = (top + ROW_HEIGHT - height).clamp(0.0, top);
        scroll.y = scroll.y.clamp(lowest, top);
    }
    let Some(range) = rows_in_view(node, scroll.y, count, ROW_HEIGHT) else {
        return;
    };
    if !place && range == view.range {
        return;
    }
    view.range = range.clone();
    let rows = view.rows[range.clone()]
        .iter()
        .map(|row| entity_row(row, view.selected == Some(row.id)))
        .collect();
    place_rows(&mut commands, panel, range, count, ROW_HEIGHT, rows);
}

fn entity_row(row: &Row, selected: bool) -> Box<dyn Scene> {
    let (target, name) = (LiveRow(row.id), row.name.clone());
    let indent = px(6.0 + row.depth as f32 * INDENT);
    let background = if selected {
        colors::ITEM_BG_ACTIVE
    } else {
        Color::NONE
    };
    Box::new(bsn! {
        Button
        target
        Node {
            height: px(ROW_HEIGHT), flex_shrink: 0.0, padding: UiRect::left(indent),
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
            overflow: Overflow::clip(),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG }
        on(select_row)
        Children [ @label(name, ink::DADA) Pickable::IGNORE ]
    })
}

fn select_row(event: On<Activate>, rows: Query<&LiveRow>, mut view: ResMut<LiveView>) {
    if let Ok(row) = rows.get(event.entity) {
        view.selected = Some(row.0);
    }
}

/// What the cards look like, apart from the values.
#[derive(PartialEq)]
pub(super) struct Shape {
    entity: Option<u64>,
    in_scene: bool,
    cards: Vec<CardShape>,
}

#[derive(PartialEq)]
struct CardShape {
    type_path: String,
    open: bool,
    /// The paths of the shown fields, and whether they are editable.
    fields: Vec<(String, bool)>,
}

/// Whether a card is open before the user toggles it. Most of Bevy's components are rarely needed.
fn open_by_default(type_path: &str) -> bool {
    !type_path.starts_with("bevy_") || type_path.ends_with("::Transform")
}

/// The components of the selected entity, if the game has sent them.
fn selected_components<'a>(
    session: &'a GameSession,
    view: &LiveView,
) -> Option<&'a Vec<LiveComponent>> {
    let (entity, components) = session.live.components.as_ref()?;
    components
        .as_ref()
        .filter(|_| view.selected == Some(*entity))
}

pub(super) fn update_components(
    session: Res<GameSession>,
    view: Res<LiveView>,
    panel: Single<(Ref<LiveComponents>, Entity)>,
    mut shown: Local<Option<Shape>>,
    mut commands: Commands,
) {
    let (added, panel) = panel.into_inner();
    if !session.is_changed() && !view.is_changed() && !added.is_added() {
        return;
    }
    let components = selected_components(&session, &view);
    let in_scene = view.selected.is_some_and(|id| {
        (session.live.entities.iter()).any(|entity| entity.id == id && entity.scene_id.is_some())
    });
    let shape = Shape {
        entity: view.selected.filter(|_| components.is_some()),
        in_scene,
        cards: components
            .into_iter()
            .flatten()
            .map(|component| {
                let path = &component.type_path;
                let open = open_by_default(path) != view.toggled.contains(path);
                let fields = component.fields.iter().flatten();
                CardShape {
                    type_path: path.clone(),
                    open,
                    fields: fields
                        .filter(|_| open)
                        .map(|field| (field.path.clone(), field.editable))
                        .collect(),
                }
            })
            .collect(),
    };
    if !added.is_added() && shown.as_ref() == Some(&shape) {
        return;
    }
    let mut order: Vec<_> = (0..shape.cards.len()).collect();
    // The components of the game come first.
    order.sort_by_key(|&index| !open_by_default(&shape.cards[index].type_path));
    let mut cards: Vec<Box<dyn Scene>> = order
        .into_iter()
        .map(|index| {
            let component = &components.unwrap()[index];
            card(index, component, shape.cards[index].open, in_scene)
        })
        .collect();
    if components.is_none() {
        let message = if session.is_running() && view.selected.is_none() {
            "Select an entity."
        } else {
            ""
        };
        cards.push(Box::new(bsn! { @label(message, ink::DIM) }));
    }
    commands
        .entity(panel)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {cards} ] });
    *shown = Some(shape);
}

fn card(index: usize, component: &LiveComponent, open: bool, in_scene: bool) -> Box<dyn Scene> {
    let title = component.name.clone();
    let chevron = if open {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let toggle = CardButton(index);
    let fields = component.fields.as_ref();
    let can_copy =
        in_scene && open && fields.is_some_and(|fields| fields.iter().any(|field| field.editable));
    let copy: Vec<Box<dyn Scene>> = can_copy
        .then(|| {
            let target = CardButton(index);
            Box::new(bsn! {
                @tool_button("Copy to Scene")
                target
                on(copy_component)
            }) as Box<dyn Scene>
        })
        .into_iter()
        .collect();
    let mut rows: Vec<Box<dyn Scene>> = Vec::new();
    if open {
        match fields {
            None => rows.push(Box::new(bsn! { @label("Not reflected", ink::DIM) })),
            Some(fields) => rows.extend(fields.iter().enumerate().map(|(field, value)| {
                let binding = LiveValue {
                    component: index,
                    field,
                    shown: String::new(),
                };
                value_row(
                    value.path.trim_start_matches('.').to_owned(),
                    binding,
                    value.editable,
                )
            })),
        }
    }
    Box::new(bsn! {
        Node {
            width: percent(100), flex_shrink: 0.0, flex_direction: FlexDirection::Column,
            row_gap: px(3),
        }
        Children [
            Node {
                height: px(24), width: percent(100), column_gap: px(4),
                align_items: AlignItems::Center,
            }
            Children [
                Button
                toggle
                Node {
                    height: percent(100), flex_grow: 1.0, min_width: px(0), column_gap: px(5),
                    padding: UiRect::horizontal(px(6)), align_items: AlignItems::Center,
                    border_radius: BorderRadius::all(px(4)), overflow: Overflow::clip(),
                }
                BackgroundColor(colors::ITEM_BG)
                HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
                on(toggle_card)
                Children [
                    @icon_sq(chevron, 15.0, ink::C4C4) Pickable::IGNORE
                    --
                    @text(title, 12.0, Weight::Medium, ink::DCDC) Pickable::IGNORE
                ]
                --
                {copy}
            ]
            --
            {rows}
        ]
    })
}

fn value_row(caption: String, binding: LiveValue, editable: bool) -> Box<dyn Scene> {
    let value: Box<dyn Scene> = if editable {
        Box::new(bsn! {
            @FeathersTextInputContainer
            Node { height: px(20), min_width: px(0), padding: UiRect::horizontal(px(6)) }
            Children [
                @FeathersTextInput
                binding
                on(value_keys)
                on(value_focus_lost)
            ]
        })
    } else {
        Box::new(bsn! { @label("", ink::A4A4) binding })
    };
    Box::new(bsn! {
        Node {
            min_height: px(20), flex_shrink: 0.0, column_gap: px(8),
            padding: UiRect::left(px(10)), align_items: AlignItems::Center,
        }
        Children [
            Node { width: percent(40), flex_shrink: 0.0, overflow: Overflow::clip() }
            Children [ @label(caption, ink::A4A4) ]
            --
            @{value}
        ]
    })
}

/// Puts the game's values into the cards, except where the user is typing.
pub(super) fn refresh_values(
    session: Res<GameSession>,
    view: Res<LiveView>,
    mut values: Query<(
        Entity,
        &mut LiveValue,
        Option<&mut EditableText>,
        Option<&mut Text>,
    )>,
    focus: Res<InputFocus>,
) {
    if !session.is_changed()
        && !values
            .iter()
            .any(|(_, binding, ..)| binding.shown.is_empty())
    {
        return;
    }
    let Some(components) = selected_components(&session, &view) else {
        return;
    };
    for (entity, mut binding, input, label) in &mut values {
        let Some(field) = (components.get(binding.component))
            .and_then(|component| component.fields.as_ref()?.get(binding.field))
        else {
            continue;
        };
        if binding.shown == field.value || focus.get() == Some(entity) {
            continue;
        }
        binding.shown.clone_from(&field.value);
        if let Some(mut input) = input {
            input.editor_mut().set_text(&field.value);
        } else if let Some(mut label) = label {
            label.0.clone_from(&field.value);
        }
    }
}

fn toggle_card(
    event: On<Activate>,
    buttons: Query<&CardButton>,
    session: Res<GameSession>,
    mut view: ResMut<LiveView>,
) {
    let Ok(&CardButton(index)) = buttons.get(event.entity) else {
        return;
    };
    let Some(component) = selected_components(&session, &view).and_then(|all| all.get(index))
    else {
        return;
    };
    let path = component.type_path.clone();
    if !view.toggled.remove(&path) {
        view.toggled.insert(path);
    }
}

fn copy_component(event: On<Activate>, buttons: Query<&CardButton>, mut commands: Commands) {
    let Ok(&CardButton(index)) = buttons.get(event.entity) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let session = world.resource::<GameSession>();
        let view = world.resource::<LiveView>();
        let component = selected_components(session, view).and_then(|all| all.get(index));
        let scene_id = (session.live.entities.iter())
            .find(|entity| view.selected == Some(entity.id))
            .and_then(|entity| entity.scene_id);
        let (Some(component), Some(scene_id)) = (component.cloned(), scene_id) else {
            return;
        };
        if let Err(error) = game_session::copy_to_scene(world, scene_id, &component) {
            crate::dialog::message(world, "Cannot copy to the scene", error);
        }
    });
}

/// Sends an edited value to the game.
fn commit(
    field: Entity,
    fields: &mut Query<(&mut LiveValue, &EditableText)>,
    view: &LiveView,
    session: &mut GameSession,
) {
    let Ok((mut binding, input)) = fields.get_mut(field) else {
        return;
    };
    let text = input.value().to_string();
    if text == binding.shown {
        return;
    }
    let Some(component) =
        selected_components(session, view).and_then(|all| all.get(binding.component))
    else {
        return;
    };
    let Some(target) = component
        .fields
        .as_ref()
        .and_then(|fields| fields.get(binding.field))
    else {
        return;
    };
    let request = Request::Set {
        entity: view.selected.unwrap_or_default(),
        component: component.type_path.clone(),
        path: target.path.clone(),
        value: text,
    };
    // If the game refuses the value, its report shows the old one again.
    binding.shown.clear();
    session.send(&request);
}

fn value_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    mut fields: Query<(&mut LiveValue, &EditableText)>,
    view: Res<LiveView>,
    mut session: ResMut<GameSession>,
    mut focus: ResMut<InputFocus>,
) {
    if key.input.state.is_pressed() && key.input.logical_key == Key::Enter {
        key.propagate(false);
        commit(key.focused_entity, &mut fields, &view, &mut session);
        focus.clear();
    }
}

fn value_focus_lost(
    lost: On<FocusLost>,
    mut fields: Query<(&mut LiveValue, &EditableText)>,
    view: Res<LiveView>,
    mut session: ResMut<GameSession>,
) {
    commit(lost.entity, &mut fields, &view, &mut session);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_are_listed_as_a_tree_or_filtered() {
        let entity = |id: u32, name: &str, parent: Option<u32>, resource| {
            let bits = |id: u32| Entity::from_raw_u32(id).unwrap().to_bits();
            LiveEntity {
                id: bits(id),
                name: Some(name.into()),
                parent: parent.map(bits),
                scene_id: None,
                resource,
            }
        };
        let entities = [
            entity(1, "Wheel", Some(3), false),
            entity(2, "Score", None, true),
            entity(3, "Car", None, false),
            entity(4, "Orphan", Some(9), false),
        ];
        let listed = |resources, filter| -> Vec<_> {
            rows(&entities, resources, filter)
                .into_iter()
                .map(|row| (row.name, row.depth))
                .collect()
        };
        let expected = [("Car", 0), ("Wheel", 1), ("Orphan", 0)];
        assert_eq!(listed(false, ""), expected.map(|(n, d)| (n.to_owned(), d)));
        assert_eq!(listed(false, "whe"), [("Wheel".to_owned(), 0)]);
        assert_eq!(listed(true, ""), [("Score".to_owned(), 0)]);
    }

    #[cfg(unix)]
    #[test]
    fn typed_values_are_sent_to_the_game() {
        use crate::{console::ConsoleLog, game_session::tests};
        use bevy_editor_runtime::live::LiveField;

        let mut world = World::new();
        let mut session = tests::session(&["read a; echo \"$a\"; read b"]);
        let component = LiveComponent {
            type_path: "game::Health".into(),
            name: "Health".into(),
            fields: Some(vec![LiveField {
                path: ".current".into(),
                value: "100".into(),
                editable: true,
            }]),
        };
        session.live.components = Some((7, Some(vec![component])));
        world.insert_resource(session);
        world.init_resource::<ConsoleLog>();
        world.init_resource::<InputFocus>();
        world.insert_resource(LiveView {
            selected: Some(7),
            ..default()
        });
        let value = LiveValue {
            component: 0,
            field: 0,
            shown: String::new(),
        };
        let field = world
            .spawn((value, EditableText::default()))
            .observe(value_focus_lost)
            .id();
        world.run_system_cached(refresh_values).unwrap();
        let text = |world: &World| {
            let input = world.get::<EditableText>(field).unwrap();
            input.value().to_string()
        };
        assert_eq!(text(&world), "100");

        // Leaving the field without a change sends nothing.
        world.trigger(FocusLost { entity: field });
        let mut input = world.get_mut::<EditableText>(field).unwrap();
        input.editor_mut().set_text("5");
        world.trigger(FocusLost { entity: field });
        tests::poll_until(&mut world, |world| {
            !world.resource::<ConsoleLog>().text().is_empty()
        });
        assert_eq!(
            world.resource::<ConsoleLog>().text(),
            "{\"Set\":{\"entity\":7,\"component\":\"game::Health\",\"path\":\".current\",\"value\":\"5\"}}\n"
        );
    }
}
