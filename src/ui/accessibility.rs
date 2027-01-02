//! Use of the editor without a mouse, and names for screen readers.
//!
//! Every button of the editor can be reached with Tab. Ctrl+F6 goes to the next panel. A panel with
//! many rows, such as the Scene Tree, is one stop, and the arrow keys move in it.

use std::time::Duration;

use accesskit::{Action, NodeId, Role};
use bevy::{
    a11y::{AccessibilityNode, AccessibilityRequested, ActionRequest},
    camera::NormalizedRenderTarget,
    feathers::focus::FocusIndicator,
    input::{ButtonState, keyboard::KeyboardInput},
    input_focus::{
        FocusCause, FocusedInput, InputFocus, InputFocusVisible, tab_navigation::TabIndex,
    },
    picking::{
        backend::HitData,
        events::{Pointer, PointerClick},
        pointer::{Location, PointerId},
    },
    prelude::*,
    ui::UiGlobalTransform,
    ui_widgets::{Activate, Button},
    window::PrimaryWindow,
};
use bevy_ui_svg::SvgIcon;

use super::{
    asset_browser::AssetColumn,
    asset_files::{BrowserItem, MarkedAssets},
    dock::{DockLayout, DockLeafArea, DockTab, DragsPanel, PanelId},
    hierarchy::{RowEntity, SceneTreeRows, TreeRow},
    icons,
    title_bar::MenuBar,
};
use crate::{editing::SceneContent, scene_instance::InstanceMember};

pub(super) struct AccessibilityPlugin;

impl Plugin for AccessibilityPlugin {
    fn build(&self, app: &mut App) {
        // Bevy adds these only with a window.
        app.add_message::<ActionRequest>()
            .add_observer(press_key)
            .add_systems(
                Update,
                (
                    prepare_buttons,
                    do_requested_actions,
                    (name_controls, point_at_active_row, keep_focus_readable)
                        .run_if(|requested: Res<AccessibilityRequested>| requested.get()),
                ),
            );
    }
}

/// A button whose click handler is not an `Activate` observer. Enter and Space click it.
#[derive(Component, Clone, Default)]
pub(super) struct KeyClicks;

/// What screen readers call a control that has no text and no caption of its own.
#[derive(Component, Clone, Default)]
pub(super) struct ControlName(pub &'static str);

/// Makes the buttons of the editor reachable with Tab, but not those of the edited scene.
#[expect(clippy::type_complexity, reason = "a filter")]
fn prepare_buttons(
    buttons: Query<
        (Entity, Has<TabIndex>, Has<RowEntity>, Has<BrowserItem>),
        (
            Added<Button>,
            Without<SceneContent>,
            Without<InstanceMember>,
        ),
    >,
    mut commands: Commands,
) {
    for (button, has_index, in_row, is_asset) in &buttons {
        // The keys of the Scene Tree do what the buttons in its rows do. So do those of the Assets
        // panel.
        if in_row || is_asset {
            continue;
        }
        let mut button = commands.entity(button);
        button.try_insert(FocusIndicator);
        if !has_index {
            button.try_insert(TabIndex(0));
        }
    }
}

fn press_key(
    event: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<KeyCode>>,
    clickable: Query<(), With<KeyClicks>>,
    mut commands: Commands,
) {
    let entity = event.focused_entity;
    if event.input.state != ButtonState::Pressed || event.input.repeat {
        return;
    }
    // The event goes up to the window, but the focused control is meant.
    if event.event_target() != entity {
        return;
    }
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let button = match event.input.key_code {
        KeyCode::Enter | KeyCode::Space if clickable.contains(entity) => PointerButton::Primary,
        KeyCode::ContextMenu => PointerButton::Secondary,
        KeyCode::F10 if shift => PointerButton::Secondary,
        _ => return,
    };
    commands.queue(move |world: &mut World| click(world, entity, button));
}

/// Does what a click in the middle of a node does.
fn click(world: &mut World, entity: Entity, button: PointerButton) {
    // The menu of the Scene Tree belongs to the selected row.
    let place = if world.get::<SceneTreeRows>(entity).is_some() {
        let selected = world.resource::<crate::editing::Selection>().primary();
        let mut rows = world.query_filtered::<(Entity, &RowEntity), With<TreeRow>>();
        rows.iter(world)
            .find(|(_, row)| Some(row.0) == selected)
            .map_or(entity, |(node, _)| node)
    } else if let Some(&column) = world.get::<AssetColumn>(entity) {
        // The same is true for the Assets panel.
        let current = world.resource::<MarkedAssets>().current().cloned();
        let mut items = world.query::<(Entity, &BrowserItem)>();
        items
            .iter(world)
            .find(|(_, item)| item.column == column && Some(&item.key) == current.as_ref())
            .map_or(entity, |(node, _)| node)
    } else {
        entity
    };
    let mut windows = world.query_filtered::<(Entity, &Window), With<PrimaryWindow>>();
    let Ok((window, size)) = windows.single(world) else {
        return;
    };
    let target = NormalizedRenderTarget::Window(
        bevy::window::WindowRef::Entity(window)
            .normalize(None)
            .expect("the window is given"),
    );
    let size = size.size();
    let (Some(node), Some(transform)) = (
        world.get::<ComputedNode>(place),
        world.get::<UiGlobalTransform>(place),
    ) else {
        return;
    };
    let position = (transform.translation * node.inverse_scale_factor).clamp(Vec2::ZERO, size);
    world.trigger(PointerClick {
        entity: place,
        pointer: Pointer::new(PointerId::Mouse, Location { target, position }),
        button,
        hit: HitData::new(Entity::PLACEHOLDER, 0.0, None, None),
        duration: Duration::ZERO,
        // Enter opens what a double-click opens.
        count: 2,
    });
}

/// The panel whose tab gets the focus as soon as it is shown.
#[derive(Resource, Default)]
pub(super) struct PanelToFocus(pub Option<PanelId>);

pub(super) fn focus_panel(
    mut panel: ResMut<PanelToFocus>,
    tabs: Query<(Entity, &DragsPanel), With<DockTab>>,
    mut focus: ResMut<InputFocus>,
    mut visible: ResMut<InputFocusVisible>,
) {
    if let Some(wanted) = panel.0
        && let Some((tab, _)) = tabs.iter().find(|(_, tab)| tab.0 == wanted)
        && focus.get() != Some(tab)
    {
        focus.set(tab, FocusCause::Navigated);
        visible.0 = true;
        panel.0 = None;
    }
}

/// Moves the focus to the next or the previous panel in view, in reading order.
pub(crate) fn focus_next_panel(world: &mut World, step: isize) {
    let focused = world.resource::<InputFocus>().get();
    let mut current = None;
    let mut parent = focused;
    while let Some(entity) = parent {
        if let Some(leaf) = world.get::<DockLeafArea>(entity) {
            current = Some(leaf.0);
            break;
        }
        parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    let layout = world.resource::<DockLayout>();
    let leaves = layout.leaves();
    if leaves.is_empty() {
        return;
    }
    let count = leaves.len() as isize;
    let next = match current.and_then(|leaf| leaves.iter().position(|other| *other == leaf)) {
        Some(index) => (index as isize + step).rem_euclid(count),
        None if step > 0 => 0,
        None => count - 1,
    };
    let panel = layout.active_panel(leaves[next as usize]);
    world.resource_mut::<PanelToFocus>().0 = panel;
}

/// Moves the focus to the first title bar menu.
pub(crate) fn focus_menu_bar(world: &mut World) {
    let mut bars = world.query_filtered::<Entity, With<MenuBar>>();
    let Ok(bar) = bars.single(world) else {
        return;
    };
    let mut children = world.query::<&Children>();
    let Some(menu) = children
        .query(world)
        .iter_descendants_depth_first(bar)
        .find(|&entity| world.get::<TabIndex>(entity).is_some())
    else {
        return;
    };
    world
        .resource_mut::<InputFocus>()
        .set(menu, FocusCause::Navigated);
    world.resource_mut::<InputFocusVisible>().0 = true;
}

/// Screen readers and voice control focus and press controls themselves.
fn do_requested_actions(
    mut requests: MessageReader<ActionRequest>,
    buttons: Query<Has<KeyClicks>, With<Button>>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    for ActionRequest(request) in requests.read() {
        let Some(entity) = Entity::try_from_bits(request.target_node.0) else {
            continue;
        };
        match request.action {
            Action::Focus => focus.set(entity, FocusCause::Navigated),
            Action::Click => match buttons.get(entity) {
                Ok(true) => commands
                    .queue(move |world: &mut World| click(world, entity, PointerButton::Primary)),
                Ok(false) => commands.trigger(Activate { entity }),
                Err(_) => {}
            },
            _ => {}
        }
    }
}

/// Bevy tells screen readers nothing at all while something without an accessibility node has the
/// focus. At the start, that is the window.
fn keep_focus_readable(
    mut focus: ResMut<InputFocus>,
    nodes: Query<Has<Window>, Without<AccessibilityNode>>,
    mut commands: Commands,
) {
    let Some(entity) = focus.get() else {
        return;
    };
    match nodes.get(entity) {
        // Keys go to the window anyway.
        Ok(true) => focus.clear(),
        Ok(false) => {
            let node = AccessibilityNode(accesskit::Node::new(Role::Group));
            commands.entity(entity).try_insert(node);
        }
        Err(_) => {}
    }
}

/// The Scene Tree has the focus as a whole, so screen readers need to know which row is meant.
fn point_at_active_row(
    mut trees: Query<&mut AccessibilityNode, With<SceneTreeRows>>,
    rows: Query<(Entity, &RowEntity), With<TreeRow>>,
    selection: Option<Res<crate::editing::Selection>>,
) {
    let selected = selection.and_then(|selection| selection.primary());
    let row = rows.iter().find(|(_, row)| Some(row.0) == selected);
    let row = row.map(|(node, _)| NodeId(node.to_bits()));
    for mut tree in &mut trees {
        if tree.active_descendant() == row {
            continue;
        }
        match row {
            Some(row) => tree.set_active_descendant(row),
            None => tree.clear_active_descendant(),
        }
    }
}

/// Names controls by their text, their icon, or the caption next to them.
fn name_controls(
    mut controls: Query<(Entity, &mut AccessibilityNode, Option<&ComputedNode>), Without<TreeRow>>,
    children: Query<&Children>,
    parents: Query<&ChildOf>,
    texts: Query<&Text>,
    icons: Query<&SvgIcon>,
    names: Query<&ControlName>,
    mut frame: Local<u32>,
) {
    *frame += 1;
    if !frame.is_multiple_of(15) {
        return;
    }
    for (entity, mut node, layout) in &mut controls {
        // Panels behind other tabs keep their nodes.
        let hidden = layout.is_some_and(|layout| layout.size().min_element() <= 0.0);
        if hidden != node.is_hidden() {
            if hidden {
                node.set_hidden();
            } else {
                node.clear_hidden();
            }
        }
        if hidden {
            continue;
        }
        let label = if let Ok(name) = names.get(entity) {
            Some(name.0.to_owned())
        } else if captioned(node.role()) {
            caption(entity, &parents, &children, &texts)
        } else if node.role() == Role::Button || node.role() == Role::MenuItem {
            own_text(entity, &children, &texts).or_else(|| {
                std::iter::once(entity)
                    .chain(children.iter_descendants(entity))
                    .find_map(|entity| icon_name(&icons.get(entity).ok()?.svg.path()?.to_string()))
            })
        } else {
            continue;
        };
        if let Some(label) = label
            && node.label() != Some(label.as_str())
        {
            node.set_label(label);
        }
    }
}

/// Whether controls of this kind have their name beside them.
fn captioned(role: Role) -> bool {
    matches!(
        role,
        Role::TextInput | Role::CheckBox | Role::Slider | Role::Switch | Role::SpinButton
    )
}

fn own_text(entity: Entity, children: &Query<&Children>, texts: &Query<&Text>) -> Option<String> {
    let words: Vec<_> = std::iter::once(entity)
        .chain(children.iter_descendants_depth_first(entity))
        .filter_map(|entity| texts.get(entity).ok())
        .map(|text| text.0.trim())
        .filter(|text| !text.is_empty())
        .collect();
    (!words.is_empty()).then(|| words.join(" "))
}

/// The nearest text before a control: `Translation X` for the first field of a position.
fn caption(
    control: Entity,
    parents: &Query<&ChildOf>,
    children: &Query<&Children>,
    texts: &Query<&Text>,
) -> Option<String> {
    const LEVELS: usize = 5;
    let mut name: Option<String> = None;
    let mut inside = control;
    for parent in parents.iter_ancestors(control).take(LEVELS) {
        let siblings = children.get(parent).ok()?;
        let place = siblings.iter().position(|sibling| sibling == inside)?;
        inside = parent;
        let text = |sibling: &Entity| own_text(*sibling, children, texts);
        let mut before = siblings[..place].iter().rev().filter_map(text);
        let found = if name.is_some() {
            // Not the axes of the other fields.
            before.find(|text| text.chars().count() > 1)
        } else {
            // A checkbox has its text after it.
            before
                .next()
                .or_else(|| siblings[place + 1..].iter().find_map(text))
        };
        let Some(found) = found else {
            continue;
        };
        match name {
            Some(axis) => return Some(format!("{found} {axis}")),
            None if found.chars().count() > 1 => return Some(found),
            None => name = Some(found),
        }
    }
    name
}

/// What a button with only an icon does.
fn icon_name(path: &str) -> Option<String> {
    let name = match path {
        icons::CHEVRON_DOWN => "Collapse",
        icons::CHEVRON_RIGHT => "Expand",
        icons::ELLIPSIS => "More actions",
        icons::EYE => "Hide",
        icons::EYE_OFF => "Show",
        icons::FUNNEL => "Filter",
        icons::GRIP_VERTICAL => "Options",
        icons::LOCK => "Unlock",
        icons::LOCK_OPEN => "Lock",
        icons::MAGNET => "Snapping",
        icons::MINUS => "Minimize",
        icons::MOVE_3D => "Move tool",
        icons::PLUS => "Add",
        icons::ROTATE_3D => "Rotate tool",
        icons::SCALE_3D => "Scale tool",
        icons::SELECT_TOOL => "Select tool",
        icons::SQUARE | icons::SQUARES_OVERLAPPING => "Maximize",
        icons::X | icons::X_SMALL => "Close",
        path => {
            let file = path.rsplit('/').next()?.strip_suffix(".svg")?;
            return Some(file.replace('-', " "));
        }
    };
    Some(name.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn name(world: &World, entity: Entity) -> Option<String> {
        world
            .get::<AccessibilityNode>(entity)?
            .label()
            .map(str::to_owned)
    }

    #[test]
    fn controls_are_named_by_text_icon_or_caption() {
        let mut world = World::new();
        let control = |world: &mut World, role, parent| {
            let node = AccessibilityNode(accesskit::Node::new(role));
            world.spawn((node, ChildOf(parent))).id()
        };
        let group = world.spawn_empty().id();
        world.spawn((Text::new("Translation"), ChildOf(group)));
        let axes = world.spawn(ChildOf(group)).id();
        let mut fields = Vec::new();
        for axis in ["X", "Y"] {
            let column = world.spawn(ChildOf(axes)).id();
            world.spawn((Text::new(axis), ChildOf(column)));
            fields.push(control(&mut world, Role::TextInput, column));
        }
        let button = control(&mut world, Role::Button, group);
        world.spawn((Text::new("Add"), ChildOf(button)));
        let system = world.register_system(name_controls);
        for _ in 0..15 {
            world.run_system(system).unwrap();
        }
        assert_eq!(name(&world, fields[0]).unwrap(), "Translation X");
        assert_eq!(name(&world, fields[1]).unwrap(), "Translation Y");
        assert_eq!(name(&world, button).unwrap(), "Add");
        assert_eq!(icon_name(icons::X).unwrap(), "Close");
        assert_eq!(icon_name(icons::CIRCLE_X).unwrap(), "circle x");
    }
}
