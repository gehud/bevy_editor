//! Custom window title bar: logo, menus, document tabs, play controls and caption buttons.
//!
//! The OS title bar is disabled (`Window::decorations = false`), so this bar also moves the
//! window when dragged and provides minimize / maximize / close.

use std::time::{Duration, Instant};

use bevy::{
    app::AppExit,
    feathers::{
        controls::{FeathersMenu, FeathersMenuButton, FeathersMenuItem, FeathersMenuPopup},
        display::caption,
    },
    picking::events::{PointerClick, PointerPress},
    prelude::*,
    ui_widgets::{Activate, Button},
    window::WindowPosition,
};

use bevy_ui_svg::SvgIcon;

use crate::scene_file::{FileAction, SceneDocument};
use crate::ui::icons;

use super::{
    style::{HoverBackground, Weight, colors, icon, icon_sq, ink, label, text},
    window_frame::WindowMaximized,
};

/// Marks title-bar areas that start a window drag when pressed.
#[derive(Component, Clone, Default)]
pub struct DragsWindow;

#[derive(Component, Clone, Copy, Default, PartialEq)]
pub(super) enum CaptionButton {
    #[default]
    Minimize,
    Maximize,
    Close,
}

pub fn title_bar() -> impl Scene {
    bsn! {
        Node {
            height: px(34),
            width: percent(100),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
        }
        DragsWindow
        on(start_window_drag)
        Children [
            // Left: logo, menus, document tabs.
            Node { column_gap: px(15), align_items: AlignItems::Center }
            DragsWindow
            Children [
                @logo()
                --
                @menus()
                --
                @document_tabs()
            ]
            --
            // Right: view selector, play controls, caption buttons.
            Node { column_gap: px(10), align_items: AlignItems::Center }
            DragsWindow
            Children [
                Node { column_gap: px(5), align_items: AlignItems::Center }
                Children [
                    @view_select()
                    --
                    @play_controls()
                ]
                --
                @caption_buttons()
            ]
        ]
    }
}

fn logo() -> impl Scene {
    bsn! {
        Node { column_gap: px(6), align_items: AlignItems::Center, padding: UiRect::left(px(12)) }
        DragsWindow
        Children [
            // The logo artwork sits inside a 19.43 x 20 frame with a small inset.
            Node { width: px(19.427), height: px(20), flex_shrink: 0.0 }
            Children [
                Node {
                    position_type: PositionType::Absolute,
                    left: percent(3.15),
                    top: percent(15.38),
                    width: percent(93.71),
                    height: percent(69.23),
                }
                // Bevy's own logo (assets/branding/bevy_bird_dark.svg), trimmed to the birds.
                SvgIcon { svg: icons::BEVY_LOGO, mask: false, trim: true }
            ]
            --
            @text("Bevy", 13.5, Weight::Bold, ink::ECEC)
        ]
    }
}

fn menus() -> impl Scene {
    let items = ["Edit", "Debug", "Project", "Help"]
        .into_iter()
        .map(|title| bsn! { @menu_title(title) })
        .collect::<Vec<_>>();
    bsn! {
        Node { column_gap: px(16), align_items: AlignItems::Center }
        Children [ @file_menu() -- {items} ]
    }
}

fn file_menu() -> impl Scene {
    let items = [
        (FileAction::New, "New Scene"),
        (FileAction::Open, "Open Scene…"),
        (FileAction::Save, "Save Scene"),
        (FileAction::SaveAs, "Save Scene As…"),
    ]
    .into_iter()
    .map(|(action, title)| {
        bsn! {
            @FeathersMenuItem { @caption: bsn! { @caption(title) Pickable::IGNORE } }
            action
            on(file_action)
        }
    })
    .collect::<Vec<_>>();
    bsn! {
        @FeathersMenu
        Children [
            @FeathersMenuButton { @caption: bsn! { @menu_title("File") Pickable::IGNORE }, @arrow: false }
            --
            @FeathersMenuPopup
            Children [ {items} ]
        ]
    }
}

fn file_action(event: On<Activate>, actions: Query<&FileAction>, mut commands: Commands) {
    if let Ok(&action) = actions.get(event.entity) {
        commands.queue(move |world: &mut World| action.run(world));
    }
}

#[derive(Component, Default, Clone)]
pub(super) struct DocumentTitle;

pub(super) fn update_document_title(
    document: Res<SceneDocument>,
    mut titles: Query<&mut Text, With<DocumentTitle>>,
) {
    if document.is_changed() {
        let title = document
            .0
            .as_deref()
            .and_then(|path| path.file_name())
            .map(|name| name.to_string_lossy());
        for mut text in &mut titles {
            text.0 = title.as_deref().unwrap_or("Untitled").to_owned();
        }
    }
}

fn menu_title(title: &'static str) -> impl Scene {
    bsn! {
        @text(title, 13.0, Weight::Regular, ink::ECEC)
        TextShadow { offset: Vec2::new(0.0, 1.0), color: ink::SHADOW }
    }
}

fn document_tabs() -> impl Scene {
    bsn! {
        Node { height: px(26), column_gap: px(4), align_items: AlignItems::Center }
        Children [
            // Inactive tab.
            Node {
                width: px(175),
                height: percent(100),
                padding: UiRect::axes(px(7), px(4)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                border_radius: BorderRadius::all(px(4)),
            }
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG }
            BackgroundColor(Color::NONE)
            Children [
                Node { column_gap: px(5), align_items: AlignItems::Center }
                Children [
                    @tab_marker(colors::TAB_MARKER_YELLOW)
                    --
                    @icon_sq(icons::CALENDAR_SEARCH, 12.0, ink::DIM)
                    --
                    @label("Schedule Explorer", ink::DIM)
                ]
                --
                Node { width: px(10), height: px(10), align_items: AlignItems::Center, justify_content: JustifyContent::Center }
                Children [ @icon_sq(icons::X_SMALL, 5.833, ink::E6) ]
            ]
            --
            // Active scene document.
            Node {
                width: px(165),
                overflow: Overflow::clip(),
                height: percent(100),
                padding: UiRect::axes(px(7), px(4)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                border: UiRect::all(px(1)),
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor(colors::ITEM_BG_ACTIVE)
            BorderColor { top: colors::TAB_BORDER, bottom: colors::TAB_BORDER, left: colors::TAB_BORDER, right: colors::TAB_BORDER }
            Children [
                Node { column_gap: px(5), align_items: AlignItems::Center }
                Children [
                    @tab_marker(colors::ACCENT)
                    --
                    @icon_sq(icons::FILE_SMALL, 12.0, ink::E6)
                    --
                    @text("Untitled", 12.0, Weight::Medium, ink::DBDB)
                    DocumentTitle
                ]
            ]
            --
            @icon_sq(icons::PLUS, 18.0, ink::E6)
        ]
    }
}

fn tab_marker(color: Color) -> impl Scene {
    bsn! {
        Node { width: px(2.5), height: px(12), border_radius: BorderRadius::all(px(5)) }
        BackgroundColor(color)
    }
}

fn view_select() -> impl Scene {
    bsn! {
        Button
        Node {
            width: px(130),
            height: px(22),
            padding: UiRect { left: px(9), right: px(7), top: px(4), bottom: px(4) },
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor(colors::ITEM_BG)
        BorderColor { top: colors::ITEM_BORDER, bottom: colors::ITEM_BORDER, left: colors::ITEM_BORDER, right: colors::ITEM_BORDER }
        Children [
            @label("Scene View", ink::DADA)
            --
            @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::E6)
        ]
    }
}

fn play_controls() -> impl Scene {
    bsn! {
        Node {
            height: px(22),
            padding: UiRect::horizontal(px(6.667)),
            column_gap: px(8.889),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor(colors::ITEM_BG)
        BorderColor { top: colors::ITEM_BORDER, bottom: colors::ITEM_BORDER, left: colors::ITEM_BORDER, right: colors::ITEM_BORDER }
        Children [
            Button
            Node
            Children [ @icon_sq(icons::PLAY, 13.333, ink::E6) ]
            --
            Button
            Node { width: px(13.333), height: px(13.333), align_items: AlignItems::Center, justify_content: JustifyContent::Center }
            Children [ @icon(icons::PAUSE, 8.578, 11.174, ink::E6) ]
        ]
    }
}

fn caption_buttons() -> impl Scene {
    bsn! {
        Node { width: px(138), height: px(32), border_radius: BorderRadius::top_right(px(7)) }
        Children [
            @caption_button(CaptionButton::Minimize, icons::MINUS, 1.0, colors::CAPTION_HOVER)
            --
            @caption_button(CaptionButton::Maximize, icons::SQUARE, 10.0, colors::CAPTION_HOVER)
            --
            @caption_button(CaptionButton::Close, icons::X, 10.0, colors::CAPTION_CLOSE_HOVER)
            Node { border_radius: BorderRadius::top_right(px(7)) }
        ]
    }
}

/// A caption button using SVG artwork rather than platform-specific icon fonts.
fn caption_button(
    kind: CaptionButton,
    path: &'static str,
    height: f32,
    hover: Color,
) -> impl Scene {
    bsn! {
        Button
        Node {
            width: px(46),
            height: percent(100),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        BackgroundColor(Color::NONE)
        HoverBackground { normal: Color::NONE, hover: hover }
        kind
        on(caption_button_click)
        Children [
            @icon(path, 10.0, height, ink::E6)
        ]
    }
}

fn caption_button_click(
    click: On<PointerClick>,
    buttons: Query<&CaptionButton>,
    mut window: Single<&mut Window>,
    maximized: Res<WindowMaximized>,
    mut exit: MessageWriter<AppExit>,
) {
    let Ok(button) = buttons.get(click.entity) else {
        return;
    };
    match button {
        CaptionButton::Minimize => window.set_minimized(true),
        CaptionButton::Maximize => window.set_maximized(!maximized.0),
        CaptionButton::Close => {
            exit.write(AppExit::Success);
        }
    }
}

/// Switches the maximize button between its maximize and restore SVGs.
pub(super) fn update_maximize_icon(
    maximized: Res<WindowMaximized>,
    buttons: Query<(&CaptionButton, &Children)>,
    mut icons: Query<&mut SvgIcon>,
    assets: Res<AssetServer>,
) {
    let path = if maximized.0 {
        icons::SQUARES_OVERLAPPING
    } else {
        icons::SQUARE
    };
    let svg = assets.load(path);
    for (button, children) in &buttons {
        if *button != CaptionButton::Maximize {
            continue;
        }
        for &child in children {
            if let Ok(mut icon) = icons.get_mut(child)
                && icon.svg != svg
            {
                icon.svg = svg.clone();
            }
        }
    }
}

/// Longest gap between the two presses of a title-bar double-click (the Windows default).
const DOUBLE_CLICK_TIME: Duration = Duration::from_millis(500);
/// How far the pointer may move between the two presses of a double-click, in logical pixels.
const DOUBLE_CLICK_SLOP: f32 = 4.0;

/// The previous press on the title bar, for double-click detection.
struct TitleBarPress {
    at: Instant,
    pointer: Vec2,
    window_position: WindowPosition,
}

/// On an empty part of the title bar: drag moves the window, double-click maximizes or
/// restores it.
///
/// Double-clicks are detected here rather than with [`PointerPress::count`]: that count uses
/// frame time, which stands still while the OS runs its window-move loop, so the first press
/// after any drag would look like a double-click. Here, a second press only counts if it
/// comes soon enough by the wall clock and the window did not move in between.
fn start_window_drag(
    press: On<PointerPress>,
    drag_areas: Query<(), With<DragsWindow>>,
    mut window: Single<&mut Window>,
    maximized: Res<WindowMaximized>,
    mut previous: Local<Option<TitleBarPress>>,
) {
    if press.button != PointerButton::Primary || !drag_areas.contains(press.original_event_target())
    {
        return;
    }
    let now = Instant::now();
    let pointer = press.pointer.position;
    let is_double_click = previous.take().is_some_and(|first| {
        now.duration_since(first.at) <= DOUBLE_CLICK_TIME
            && first.pointer.distance(pointer) <= DOUBLE_CLICK_SLOP
            && first.window_position == window.position
    });

    if is_double_click {
        window.set_maximized(!maximized.0);
    } else {
        *previous = Some(TitleBarPress {
            at: now,
            pointer,
            window_position: window.position,
        });
        window.start_drag_move();
    }
}
