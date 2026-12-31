//! Custom window title bar: logo, menus, document tabs, play controls and caption buttons.
//!
//! The OS title bar is disabled (`Window::decorations = false`), so this bar also moves the
//! window when dragged and provides minimize / maximize / close.

use std::time::{Duration, Instant};

use bevy::{
    feathers::controls::{
        ButtonVariant, FeathersMenu, FeathersMenuButton, FeathersMenuItem, FeathersMenuPopup,
    },
    input::mouse::MouseScrollPixelsPerLine,
    input_focus::tab_navigation::TabIndex,
    picking::events::{PointerClick, PointerPress, PointerScroll},
    prelude::*,
    ui_widgets::{Activate, Button},
    window::{PrimaryWindow, WindowCloseRequested, WindowPosition},
};

use bevy_ui_svg::SvgIcon;

use crate::extensions::Extensions;
use crate::scene_file::{FileAction, SceneDocuments, close_tab, select_tab};
use crate::ui::icons;
use crate::workspace::Workspace;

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
            Node { column_gap: px(15), align_items: AlignItems::Center, min_width: px(0), flex_grow: 1.0 }
            DragsWindow
            Children [
                @logo()
                --
                @menus()
                --
                @document_tabs()
            ]
            --
            // Right: play controls, caption buttons.
            Node { column_gap: px(10), align_items: AlignItems::Center, flex_shrink: 0.0 }
            DragsWindow
            Children [
                Node { column_gap: px(5), align_items: AlignItems::Center }
                Children [
                    @play_controls()
                ]
                --
                @caption_buttons()
            ]
        ]
    }
}

/// A bar with only the logo and the caption buttons, for the start screen.
pub(super) fn plain_title_bar() -> impl Scene {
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
        Children [ @logo() -- @caption_buttons() ]
    }
}

fn logo() -> impl Scene {
    bsn! {
        Node { column_gap: px(6), align_items: AlignItems::Center, flex_shrink: 0.0, padding: UiRect::left(px(12)) }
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

/// Holds the menus, see [`sync_menus`].
#[derive(Component, Clone, Default)]
pub(super) struct MenuBar;

fn menus() -> impl Scene {
    bsn! {
        Node { align_items: AlignItems::Center, flex_shrink: 0.0 }
        MenuBar
    }
}

const MENUS: [&str; 7] = ["File", "Edit", "View", "Entity", "Project", "Debug", "Help"];

/// Fills the menus with the commands. Menus of extensions come before Help.
pub(super) fn sync_menus(
    extensions: Res<Extensions>,
    workspace: Res<Workspace>,
    bar: Single<Entity, With<MenuBar>>,
    mut shown: Local<Option<Vec<(&'static str, String)>>>,
    mut commands: Commands,
) {
    if !extensions.is_changed() && !workspace.is_changed() && shown.is_some() {
        return;
    }
    let listed: Vec<_> = extensions
        .commands
        .iter()
        .map(|command| {
            let chord = command.chord(&workspace).map(|chord| chord.to_string());
            (command.id, chord.unwrap_or_default())
        })
        .collect();
    if shown.as_ref() == Some(&listed) {
        return;
    }
    let mut names = MENUS.to_vec();
    for menu in extensions
        .commands
        .iter()
        .filter_map(|command| command.menu)
    {
        if !names.contains(&menu) {
            names.insert(names.len() - 1, menu);
        }
    }
    let menus: Vec<_> = names
        .into_iter()
        .map(|name| {
            let items = extensions
                .commands
                .iter()
                .zip(&listed)
                .filter(|(command, _)| command.menu == Some(name))
                .map(|(command, (_, chord))| {
                    command_item(command.title.clone(), chord.clone(), command.run)
                })
                .collect();
            command_menu(name, items)
        })
        .collect();
    commands
        .entity(*bar)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {menus} ] });
    *shown = Some(listed);
}

/// A menu item with the command's shortcut at the right.
pub(super) fn command_item(title: String, chord: String, run: fn(&mut World)) -> Box<dyn Scene> {
    let action = CommandButton(run);
    Box::new(bsn! {
        @FeathersMenuItem {
            @caption: bsn! {
                Node { flex_grow: 1.0, column_gap: px(24), align_items: AlignItems::Center, justify_content: JustifyContent::SpaceBetween }
                Pickable::IGNORE
                Children [
                    @label(title, ink::E6) Pickable::IGNORE
                    --
                    @label(chord, ink::DIM) Pickable::IGNORE
                ]
            }
        }
        Node { flex_shrink: 0.0 }
        action
        on(run_command)
    })
}

fn command_menu(title: &'static str, items: Vec<Box<dyn Scene>>) -> impl Scene {
    bsn! {
        @FeathersMenu
        Children [
            @FeathersMenuButton { @caption: bsn! { @menu_title(title) Pickable::IGNORE }, @arrow: false }
            ButtonVariant::Plain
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

fn menu_title(title: &'static str) -> impl Scene {
    bsn! {
        @text(title, 13.0, Weight::Regular, ink::ECEC)
        TextShadow { offset: Vec2::new(0.0, 1.0), color: ink::SHADOW }
    }
}

#[derive(Component, Default, Clone)]
pub(super) struct SceneTabs;

#[derive(Component, Clone, Copy)]
struct SceneTab(u64);

const TAB_WIDTH: f32 = 165.0;
const TAB_GAP: f32 = 4.0;

fn document_tabs() -> impl Scene {
    let new_scene = FileAction::New;
    bsn! {
        Node { height: px(26), min_width: px(0), column_gap: px(TAB_GAP), align_items: AlignItems::Center }
        Children [
            Node {
                height: percent(100),
                min_width: px(0),
                column_gap: px(TAB_GAP),
                overflow: Overflow::scroll_x(),
            }
            SceneTabs
            ScrollPosition::default()
            on(scroll_scene_tabs)
            --
            Button
            TabIndex(0)
            new_scene
            Node { width: px(22), height: percent(100), flex_shrink: 0.0, align_items: AlignItems::Center, justify_content: JustifyContent::Center }
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG }
            BackgroundColor(Color::NONE)
            on(file_action)
            Children [ @icon_sq(icons::PLUS, 18.0, ink::E6) Pickable::IGNORE ]
        ]
    }
}

pub(super) fn update_scene_tabs(
    mut commands: Commands,
    documents: Res<SceneDocuments>,
    strip: Single<(Entity, &ComputedNode, &mut ScrollPosition), With<SceneTabs>>,
    mut last_active: Local<Option<u64>>,
) {
    if !documents.is_changed() {
        return;
    }
    let (strip, node, mut scroll) = strip.into_inner();
    let active = documents.tabs[documents.active].id;
    if last_active.replace(active) != Some(active) {
        let width = node.size().x * node.inverse_scale_factor;
        let start = documents.active as f32 * (TAB_WIDTH + TAB_GAP);
        scroll.x = scroll
            .x
            .clamp((start + TAB_WIDTH - width).clamp(0.0, start), start);
    }
    let tabs = documents
        .tabs
        .iter()
        .map(|tab| {
            let mut title = tab.title();
            if tab.history.is_dirty() {
                title.insert_str(0, "* ");
            }
            scene_tab(SceneTab(tab.id), title, tab.id == active)
        })
        .collect::<Vec<_>>();
    commands
        .entity(strip)
        .despawn_children()
        .apply_scene(bsn! { Children [ {tabs} ] });
}

fn scroll_scene_tabs(
    mut event: On<PointerScroll>,
    conversion: Res<MouseScrollPixelsPerLine>,
    mut strips: Query<(&ComputedNode, &mut ScrollPosition), With<SceneTabs>>,
) {
    let Ok((node, mut scroll)) = strips.get_mut(event.entity) else {
        return;
    };
    let max = (node.content_size().x - node.size().x).max(0.0) * node.inverse_scale_factor;
    let delta = event.to_pixels(&conversion);
    let delta = if delta.x != 0.0 { delta.x } else { delta.y };
    scroll.x = (scroll.x.min(max) - delta).clamp(0.0, max);
    event.propagate(false);
}

fn scene_tab(tab: SceneTab, title: String, active: bool) -> impl Scene {
    let background = if active {
        colors::ITEM_BG_ACTIVE
    } else {
        Color::NONE
    };
    let border = if active {
        colors::TAB_BORDER
    } else {
        Color::NONE
    };
    let foreground = if active { ink::DBDB } else { ink::DIM };
    let marker = if active { colors::ACCENT } else { Color::NONE };
    let hover = if active { background } else { colors::ITEM_BG };
    bsn! {
        Node {
            width: px(TAB_WIDTH),
            height: percent(100),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            border: UiRect::all(px(1)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(background)
        BorderColor::all(border)
        HoverBackground { normal: background, hover: hover }
        Children [
            Button
            TabIndex(0)
            tab
            Node {
                flex_grow: 1.0,
                min_width: px(0),
                height: percent(100),
                column_gap: px(5),
                padding: UiRect::left(px(6)),
                align_items: AlignItems::Center,
                overflow: Overflow::clip(),
            }
            on(activate_scene_tab)
            Children [
                @tab_marker(marker) Node { flex_shrink: 0.0 } Pickable::IGNORE
                --
                @icon_sq(icons::FILE_SMALL, 12.0, foreground) Node { flex_shrink: 0.0 } Pickable::IGNORE
                --
                @text(title, 12.0, Weight::Medium, foreground)
                TextLayout { linebreak: LineBreak::NoWrap }
                Pickable::IGNORE
            ]
            --
            Button
            TabIndex(0)
            tab
            Node { width: px(20), height: px(20), flex_shrink: 0.0, align_items: AlignItems::Center, justify_content: JustifyContent::Center }
            HoverBackground { normal: Color::NONE, hover: colors::TOGGLE_ACTIVE_BG }
            BackgroundColor(Color::NONE)
            on(close_scene_tab)
            Children [ @icon_sq(icons::X_SMALL, 7.0, ink::E6) Pickable::IGNORE ]
        ]
    }
}

fn activate_scene_tab(event: On<Activate>, tabs: Query<&SceneTab>, mut commands: Commands) {
    if let Ok(&SceneTab(id)) = tabs.get(event.entity) {
        commands.queue(move |world: &mut World| select_tab(world, id));
    }
}

fn close_scene_tab(event: On<Activate>, tabs: Query<&SceneTab>, mut commands: Commands) {
    if let Ok(&SceneTab(id)) = tabs.get(event.entity) {
        commands.queue(move |world: &mut World| close_tab(world, id));
    }
}

fn tab_marker(color: Color) -> impl Scene {
    bsn! {
        Node { width: px(2.5), height: px(12), border_radius: BorderRadius::all(px(5)) }
        BackgroundColor(color)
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
            @game_button("Play", crate::game_session::play)
            --
            @game_button("Pause", crate::game_session::toggle_pause)
            --
            @game_button("Stop", crate::game_session::stop)
            --
            @label("Editor", ink::DIM) GameStatusText Pickable::IGNORE
        ]
    }
}

#[derive(Component, Clone)]
pub(super) struct CommandButton(pub fn(&mut World));

#[derive(Component, Clone, Default)]
pub(super) struct GameStatusText;

pub(super) fn update_game_controls(
    session: Res<crate::game_session::GameSession>,
    build: Option<Res<crate::rebuild::Build>>,
    export: Option<Res<super::export::Export>>,
    mut status: Query<&mut Text, With<GameStatusText>>,
) {
    for mut text in &mut status {
        let label = if build.is_some() {
            "Building…"
        } else if export.is_some() && !session.is_running() {
            "Exporting…"
        } else {
            session.label()
        };
        if text.0 != label {
            text.0 = label.into();
        }
    }
}

fn game_button(title: &'static str, action: fn(&mut World)) -> impl Scene {
    let action = CommandButton(action);
    let path = match title {
        "Play" => Some(icons::PLAY),
        "Pause" => Some(icons::PAUSE),
        _ => None,
    };
    let artwork = path
        .map(|path| bsn! { @icon(path, 11.0, 11.0, ink::E6) Pickable::IGNORE })
        .into_iter()
        .collect::<Vec<_>>();
    bsn! {
        Button
        TabIndex(0)
        Node { height: percent(100), padding: UiRect::horizontal(px(3)), column_gap: px(4), align_items: AlignItems::Center }
        HoverBackground { normal: Color::NONE, hover: colors::TOGGLE_ACTIVE_BG }
        action
        on(run_command)
        Children [ {artwork} -- @label(title, ink::E6) Pickable::IGNORE ]
    }
}

pub(super) fn run_command(
    event: On<Activate>,
    actions: Query<&CommandButton>,
    mut commands: Commands,
) {
    if let Ok(&CommandButton(action)) = actions.get(event.entity) {
        commands.queue(move |world: &mut World| crate::commands::run(world, action));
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
        crate::ui::accessibility::KeyClicks
        on(caption_button_click)
        Children [
            @icon(path, 10.0, height, ink::E6)
        ]
    }
}

fn caption_button_click(
    click: On<PointerClick>,
    buttons: Query<&CaptionButton>,
    window: Single<(Entity, &mut Window), With<PrimaryWindow>>,
    maximized: Res<WindowMaximized>,
    mut close: MessageWriter<WindowCloseRequested>,
) {
    let Ok(button) = buttons.get(click.entity) else {
        return;
    };
    let (entity, mut window) = window.into_inner();
    match button {
        CaptionButton::Minimize => window.set_minimized(true),
        CaptionButton::Maximize => window.set_maximized(!maximized.0),
        CaptionButton::Close => {
            close.write(WindowCloseRequested { window: entity });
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
