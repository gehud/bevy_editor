//! **Help → Keyboard Shortcuts**: shows and changes the keys of all commands.

use bevy::{
    input_focus::tab_navigation::TabGroup,
    prelude::*,
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{
    commands::Chord,
    extensions::Extensions,
    workspace::{Workspace, save_now},
};

use super::{
    project_menu::EditorRoot,
    style::{HoverBackground, Weight, colors, ink, label, text},
    widgets::BlocksShortcuts,
};

#[derive(Component, Clone, Default)]
pub(super) struct ShortcutsWindow;

#[derive(Component, Clone, Copy)]
struct ShortcutButton(&'static str);

/// The command whose next key press becomes its shortcut.
#[derive(Resource)]
pub(super) struct Recording(&'static str);

pub(crate) fn open(world: &mut World) {
    close(world);
    let Ok(root) = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)
    else {
        return;
    };
    let workspace = world.resource::<Workspace>();
    let recording = world.get_resource::<Recording>().map(|command| command.0);
    let mut rows: Vec<Box<dyn Scene>> = Vec::new();
    for command in &world.resource::<Extensions>().commands {
        let title = command.menu.map_or_else(
            || command.title.clone(),
            |menu| format!("{menu} → {}", command.title),
        );
        let active = recording == Some(command.id);
        let keys = if active {
            "Press keys…".into()
        } else {
            command
                .chord(workspace)
                .map_or_else(|| "None".into(), |chord| chord.to_string())
        };
        rows.push(shortcut_row(title, keys, active, command.id));
    }
    for (title, keys) in [
        ("Viewport → Fly", "Right mouse button + W A S D Q E"),
        ("Viewport → Orbit", "Alt + left mouse button"),
        ("Viewport → Pan", "Middle mouse button"),
        ("Viewport → Zoom", "Mouse wheel"),
        (
            "Viewport → Select an area",
            "Drag with the left mouse button",
        ),
    ] {
        rows.push(Box::new(bsn! {
            @row_layout()
            Children [ @label(title, ink::C8C8) -- @label(keys, ink::DIM) ]
        }));
    }
    world.commands().spawn(ChildOf(root)).apply_scene(bsn! {
        ShortcutsWindow
        BlocksShortcuts
        GlobalZIndex(100)
        Node {
            position_type: PositionType::Absolute, width: percent(100), height: percent(100),
            justify_content: JustifyContent::Center, align_items: AlignItems::Center,
        }
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.58))
        Children [
            TabGroup { modal: true }
            Node {
                width: px(560), max_width: percent(95), height: percent(80),
                flex_direction: FlexDirection::Column, row_gap: px(10),
                padding: UiRect::all(px(18)), border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor(colors::PANE_BG)
            Children [
                @text("Keyboard Shortcuts", 16.0, Weight::Medium, ink::E6)
                --
                @label("Click a shortcut, then press the new keys. Backspace removes it, Escape cancels.", ink::DIM)
                --
                Node {
                    flex_grow: 1.0, min_height: px(0), row_gap: px(2),
                    flex_direction: FlexDirection::Column, overflow: Overflow::scroll_y(),
                }
                ScrollArea
                Children [ {rows} ]
                --
                Node { column_gap: px(8), justify_content: JustifyContent::End, flex_shrink: 0.0 }
                Children [
                    @super::project_menu::settings_button("Use Defaults") on(reset)
                    --
                    @super::project_menu::settings_button("Close") on(close_window)
                ]
            ]
        ]
    });
    world.flush();
}

fn row_layout() -> impl Scene {
    bsn! {
        Node {
            height: px(26), flex_shrink: 0.0, padding: UiRect::horizontal(px(6)),
            align_items: AlignItems::Center, justify_content: JustifyContent::SpaceBetween,
        }
    }
}

fn shortcut_row(title: String, keys: String, active: bool, id: &'static str) -> Box<dyn Scene> {
    let button = ShortcutButton(id);
    let background = if active {
        colors::ACCENT
    } else {
        colors::ITEM_BG
    };
    Box::new(bsn! {
        @row_layout()
        Children [
            @label(title, ink::DADA)
            --
            Button
            button
            Node {
                min_width: px(120), height: px(22), padding: UiRect::horizontal(px(8)),
                align_items: AlignItems::Center, justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor(background)
            HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE }
            on(record)
            Children [ @label(keys, ink::E6) Pickable::IGNORE ]
        ]
    })
}

fn close(world: &mut World) {
    let windows: Vec<_> = world
        .query_filtered::<Entity, With<ShortcutsWindow>>()
        .iter(world)
        .collect();
    for window in windows {
        world.despawn(window);
    }
}

fn close_window(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        world.remove_resource::<Recording>();
        close(world);
    });
}

fn reset(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        world.remove_resource::<Recording>();
        world.resource_mut::<Workspace>().bindings.clear();
        store(world);
    });
}

fn record(event: On<Activate>, buttons: Query<&ShortcutButton>, mut commands: Commands) {
    if let Ok(&ShortcutButton(id)) = buttons.get(event.entity) {
        commands.queue(move |world: &mut World| {
            world.insert_resource(Recording(id));
            open(world);
        });
    }
}

fn store(world: &mut World) {
    if let Err(error) = save_now(world) {
        crate::dialog::message(world, "Keyboard Shortcuts", error.to_string());
    }
    open(world);
}

/// Takes the next key press as the new shortcut.
pub(super) fn capture(world: &mut World) {
    let Some(&Recording(id)) = world.get_resource::<Recording>() else {
        return;
    };
    let Some(chord) = Chord::pressed(world.resource::<ButtonInput<KeyCode>>()) else {
        return;
    };
    world.remove_resource::<Recording>();
    if chord == Chord::key(KeyCode::Escape) {
        return open(world);
    }
    let removed = chord == Chord::key(KeyCode::Backspace);
    if !removed && let Some(other) = user_of(world, chord).filter(|(other, _)| *other != id) {
        open(world);
        let text = format!("{chord} is already used for {}.", other.1);
        return crate::dialog::message(world, "Keyboard Shortcuts", text);
    }
    let binding = if removed {
        String::new()
    } else {
        chord.store()
    };
    world
        .resource_mut::<Workspace>()
        .bindings
        .insert(id.into(), binding);
    store(world);
}

fn user_of(world: &World, chord: Chord) -> Option<(&'static str, String)> {
    let workspace = world.resource::<Workspace>();
    world
        .resource::<Extensions>()
        .commands
        .iter()
        .find(|command| command.chord(workspace) == Some(chord))
        .map(|command| (command.id, command.title.clone()))
}
