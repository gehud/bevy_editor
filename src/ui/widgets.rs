//! Pieces shared by several panels: search fields, wide buttons, dividers.

use std::ops::Range;

use bevy::{
    feathers::{
        controls::{
            FeathersMenuPopup, FeathersTextInput, FeathersTextInputContainer,
            text_input_placeholder,
        },
        theme::{InheritableThemeTextColor, ThemeBackgroundColor},
        tokens as feathers_tokens,
    },
    input::keyboard::{Key, KeyboardInput},
    input_focus::{
        AutoFocus, FocusGained, FocusLost, FocusedInput, InputFocus,
        tab_navigation::{NavAction, TabIndex},
    },
    picking::events::{PointerClick, PointerDragStart},
    prelude::*,
    text::{EditableText, TextEdit},
    ui::UiGlobalTransform,
    ui_widgets::{
        Button, MenuAction, MenuEvent, MenuFocusState, ScrollArea, ScrollIntoView,
        popover::{Popover, PopoverAlign, PopoverPlacement, PopoverSide},
    },
};

use crate::ui::icons;

use super::{
    style::{HoverBackground, Weight, colors, icon_sq, ink, text},
    tokens,
};

/// An editable search / filter field with a placeholder and a trailing icon.
pub fn search_field(
    placeholder: &'static str,
    icon_path: &'static str,
    icon_size: f32,
    icon_color: Color,
) -> impl Scene {
    bsn! {
        @FeathersTextInputContainer
        Node {
            height: px(24),
            // The feathers container grows by default; that would stretch it in column layouts.
            flex_grow: 0.0,
            padding: UiRect { left: px(8), right: px(8) },
            border_radius: BorderRadius::all(px(4)),
            justify_content: JustifyContent::SpaceBetween,
        }
        BackgroundColor(colors::ITEM_BG)
        Children [
            @FeathersTextInput
            --
            @text_input_placeholder(placeholder)
            Node { left: px(8) }
            InheritableThemeTextColor(tokens::PLACEHOLDER)
            --
            @icon_sq(icon_path, icon_size, icon_color)
        ]
    }
}

/// Filter field with a funnel icon (Scene Tree, Inspector).
pub fn filter_bar() -> impl Scene {
    bsn! {
        Node {
            height: px(24),
            width: percent(100),
            align_items: AlignItems::Center,
        }
        Children [
            @search_field("Filter...", icons::FUNNEL, 24.0, ink::B1B1)
            Node { flex_grow: 1.0, padding: UiRect { left: px(8), right: px(2) } }
        ]
    }
}

/// Full-width button with an icon and a medium-weight caption ("Add Entity", "Add Component").
pub fn wide_button(icon_path: &'static str, caption: &'static str) -> impl Scene {
    bsn! {
        Button
        Node {
            height: px(24),
            width: percent(100),
            padding: UiRect::axes(px(10), px(5)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            column_gap: px(5),
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [
            @icon_sq(icon_path, 15.0, ink::E6)
            --
            @text(caption, 12.0, Weight::Medium, ink::E6)
        ]
    }
}

/// While an entity with this exists, keys are not shortcuts.
#[derive(Component, Clone, Default)]
pub(crate) struct BlocksShortcuts;

/// A dimmed layer over the whole editor that keeps input away from it.
pub(crate) fn dialog_layer(content: Vec<Box<dyn Scene>>) -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            width: percent(100),
            height: percent(100),
            justify_content: JustifyContent::Center,
            align_items: AlignItems::Center,
        }
        GlobalZIndex(200)
        BlocksShortcuts
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.58))
        Children [ {content} ]
    }
}

/// The position of a button in its dialog.
#[derive(Component, Clone, Copy, Default)]
pub(crate) struct DialogButton(pub usize);

pub(crate) fn dialog_button(title: String) -> impl Scene {
    bsn! {
        Button
        TabIndex(0)
        Node { padding: UiRect::axes(px(12), px(6)), border_radius: BorderRadius::all(px(4)) }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @text(title, 12.0, Weight::Medium, ink::E6) Pickable::IGNORE ]
    }
}

pub(crate) fn dialog_title(title: String) -> impl Scene {
    text(title, 16.0, Weight::Medium, ink::E6)
}

/// Text that wraps.
pub(crate) fn dialog_text(value: String) -> impl Scene {
    bsn! {
        @text(value, 12.0, Weight::Regular, ink::DADA)
        TextLayout { linebreak: LineBreak::WordOrCharacter }
    }
}

/// A 1px vertical separator spanning its parent's height.
pub fn vertical_divider() -> impl Scene {
    bsn! {
        Node { width: px(1), align_self: AlignSelf::Stretch, flex_shrink: 0.0 }
        BackgroundColor(colors::DIVIDER)
    }
}

#[derive(Component)]
pub(super) struct PopupMenu;

pub(super) fn show_popup_menu(
    name: &'static str,
    anchor: Rect,
    (root, node, transform): (Entity, &ComputedNode, &UiGlobalTransform),
    menus: &Query<Entity, With<PopupMenu>>,
    items: Vec<Box<dyn Scene>>,
    commands: &mut Commands,
) -> Entity {
    for menu in menus {
        commands.entity(menu).try_despawn();
    }

    // Keep the popup outside the clipped panel or tab strip.
    let origin = (transform.translation - node.size() * 0.5) * node.inverse_scale_factor;
    let position = anchor.min - origin;
    let placements = [
        (PopoverSide::Bottom, PopoverAlign::Start),
        (PopoverSide::Bottom, PopoverAlign::End),
        (PopoverSide::Top, PopoverAlign::Start),
        (PopoverSide::Top, PopoverAlign::End),
    ]
    .map(|(side, align)| PopoverPlacement {
        side,
        align,
        gap: 2.0,
    })
    .to_vec();
    commands
        .spawn((
            Name::new(name),
            PopupMenu,
            Node {
                position_type: PositionType::Absolute,
                left: px(position.x),
                top: px(position.y),
                width: px(anchor.width()),
                height: px(anchor.height()),
                ..default()
            },
            ChildOf(root),
            Pickable::IGNORE,
        ))
        .observe(dismiss)
        .apply_scene(bsn! {
            Children [
                @FeathersMenuPopup
                Node {
                    min_width: px(100),
                    max_height: Val::Vh(42.0),
                    overflow: Overflow::scroll_y(),
                }
                Popover { positions: placements }
                ScrollArea
                Visibility::Visible
                MenuFocusState::Opening(NavAction::First)
                Children [ {items} ]
            ]
        })
        .id()
}

fn dismiss(mut event: On<MenuEvent>, mut commands: Commands) {
    if matches!(event.action, MenuAction::CloseAll) {
        event.propagate(false);
        commands.entity(event.source).try_despawn();
    }
}

pub(super) fn scroll_to_focused_item(event: On<FocusGained>, mut commands: Commands) {
    commands.trigger(ScrollIntoView {
        entity: event.entity,
    });
}

/// Rows created above and below the visible ones.
const OVERSCAN: usize = 10;

/// The rows of equal height that need nodes in a scrolling panel. `None` while it is hidden.
pub(super) fn rows_in_view(
    node: &ComputedNode,
    scroll: f32,
    count: usize,
    row_height: f32,
) -> Option<Range<usize>> {
    let height = node.size().y * node.inverse_scale_factor;
    if height <= 0.0 {
        return None;
    }
    let end = (count as f32 * row_height - height).max(0.0);
    let first = (scroll.clamp(0.0, end) / row_height) as usize / OVERSCAN * OVERSCAN;
    let shown = (height / row_height).ceil() as usize + 3 * OVERSCAN;
    Some(first.saturating_sub(OVERSCAN)..(first + shown).min(count))
}

/// Replaces the rows of a panel, with empty space for the ones that are not in `range`.
pub(super) fn place_rows(
    commands: &mut Commands,
    panel: Entity,
    range: Range<usize>,
    count: usize,
    row_height: f32,
    rows: Vec<Box<dyn Scene>>,
) {
    let above = px(range.start as f32 * row_height);
    let below = px((count - range.end) as f32 * row_height);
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

/// A button of a panel's toolbar.
pub(super) fn tool_button(title: impl Into<String>) -> impl Scene {
    let title = title.into();
    bsn! {
        Button
        Node {
            height: percent(100), padding: UiRect::horizontal(px(9)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @text(title, 12.0, Weight::Regular, ink::E6) Pickable::IGNORE ]
    }
}

/// A colored area at a place of its parent.
pub(super) fn block(rect: Rect, color: Color, radius: f32) -> Box<dyn Scene> {
    Box::new(bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(rect.min.x), top: px(rect.min.y),
            width: px(rect.width()), height: px(rect.height()),
            border_radius: BorderRadius::all(px(radius)),
        }
        BackgroundColor(color)
        Pickable::IGNORE
    })
}

/// A small text at a place of its parent.
pub(super) fn caption(at: Vec2, value: String, color: Color) -> Box<dyn Scene> {
    Box::new(bsn! {
        @text(value, 10.0, Weight::Regular, color)
        Node { position_type: PositionType::Absolute, left: px(at.x), top: px(at.y) }
        Pickable::IGNORE
    })
}

/// The text field for a new name. It ends with a [`FieldRenamed`].
#[derive(Component, Clone, Default)]
pub(super) struct RenameField {
    initial: String,
    /// How many letters are selected at the start.
    selected: usize,
    done: bool,
}

/// The user is done with a [`rename_field`].
#[derive(EntityEvent, Clone)]
#[entity_event(propagate, auto_propagate)]
pub(super) struct FieldRenamed {
    entity: Entity,
    /// `None` if the name stays as it was.
    pub name: Option<String>,
}

/// A text field that starts with a name, of which the first letters are selected. Enter and a click
/// elsewhere apply what is typed, and Escape does not.
pub(super) fn rename_field(initial: String, selected: usize) -> impl Scene {
    let field = RenameField {
        initial,
        selected,
        done: false,
    };
    bsn! {
        @FeathersTextInputContainer
        Node {
            height: px(18),
            flex_grow: 1.0,
            min_width: px(0),
            padding: UiRect::horizontal(px(4)),
            border_radius: BorderRadius::all(px(3)),
        }
        // The theme owns the container's background, so the darker color is set as a token.
        ThemeBackgroundColor(feathers_tokens::WINDOW_BG)
        Children [
            @FeathersTextInput
            field
            AutoFocus
            on(rename_keys)
            on(rename_focus_lost)
            on(keep_click)
            on(keep_drag_start)
        ]
    }
}

/// Fills new rename fields with the current name.
pub(super) fn init_rename_fields(
    mut fields: Query<(&RenameField, &mut EditableText), Added<RenameField>>,
) {
    for (field, mut text) in &mut fields {
        text.editor_mut().set_text(&field.initial);
        if field.selected >= field.initial.chars().count() {
            text.queue_edit(TextEdit::SelectAll);
            continue;
        }
        text.queue_edit(TextEdit::TextStart(false));
        for _ in 0..field.selected {
            text.queue_edit(TextEdit::Right(true));
        }
    }
}

fn finish_rename(
    entity: Entity,
    apply: bool,
    fields: &mut Query<(&mut RenameField, &EditableText)>,
    focus: &mut InputFocus,
    commands: &mut Commands,
) {
    let Ok((mut field, text)) = fields.get_mut(entity) else {
        return;
    };
    // Enter and the focus loss it causes both end up here; only the first one counts.
    if std::mem::replace(&mut field.done, true) {
        return;
    }
    if focus.get() == Some(entity) {
        focus.clear();
    }
    let typed = text.value().to_string();
    let name = typed.trim();
    let name = (apply && !name.is_empty() && name != field.initial).then(|| name.to_owned());
    commands.trigger(FieldRenamed { entity, name });
}

fn rename_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    mut fields: Query<(&mut RenameField, &EditableText)>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    if !key.input.state.is_pressed() {
        return;
    }
    let apply = match key.input.logical_key {
        Key::Enter => true,
        Key::Escape => false,
        _ => return,
    };
    key.propagate(false);
    let entity = key.focused_entity;
    finish_rename(entity, apply, &mut fields, &mut focus, &mut commands);
}

fn rename_focus_lost(
    lost: On<FocusLost>,
    mut fields: Query<(&mut RenameField, &EditableText)>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    finish_rename(lost.entity, true, &mut fields, &mut focus, &mut commands);
}

/// Clicks in the field must not reach what it is in, which would change the selection.
fn keep_click(mut click: On<PointerClick>) {
    click.propagate(false);
}

/// Selecting text in the field must not drag what it is in.
fn keep_drag_start(mut drag: On<PointerDragStart>) {
    drag.propagate(false);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_typed_name_reaches_what_the_field_is_in() {
        #[derive(Resource, Default)]
        struct Names(Vec<Option<String>>);

        let mut world = World::new();
        world.init_resource::<Names>();
        world.init_resource::<InputFocus>();
        let row = world
            .spawn_empty()
            .observe(|renamed: On<FieldRenamed>, mut names: ResMut<Names>| {
                names.0.push(renamed.name.clone());
            })
            .id();
        let container = world.spawn(ChildOf(row)).id();
        let field = RenameField {
            initial: "old".into(),
            selected: 3,
            done: false,
        };
        let text = EditableText::new("new");
        let field = world.spawn((field, text, ChildOf(container))).id();
        world.entity_mut(field).observe(rename_keys);
        for _ in 0..2 {
            let input = KeyboardInput {
                key_code: KeyCode::Enter,
                logical_key: Key::Enter,
                state: bevy::input::ButtonState::Pressed,
                text: None,
                repeat: false,
                window: Entity::PLACEHOLDER,
            };
            world.trigger(FocusedInput::new(field, input, Entity::PLACEHOLDER));
            world.flush();
        }
        // The second time has no effect.
        assert_eq!(world.resource::<Names>().0, [Some("new".to_owned())]);
    }
}
