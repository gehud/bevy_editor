//! Development helpers.

use bevy::{
    input::ButtonState,
    prelude::*,
    render::view::screenshot::{Screenshot, save_to_disk},
};

/// Set this environment variable to a `.png` path to have the editor save a screenshot of its
/// window shortly after startup and then exit. Used to compare the UI against the design.
pub const SCREENSHOT_ENV: &str = "BEVY_EDITOR_SCREENSHOT";

/// Commands to run before the screenshot, by ID and separated by commas. `asset:<path>` selects
/// an asset, `mark:<path>` marks an entry of the Assets panel, `open:<file>` opens a scene,
/// `panel:<id>` shows a panel, `select:<name>` selects an object, and `assign:<path>` gives the selected object a material. `press:<x>:<y>`, `move:<x>:<y>` and
/// `release:<x>:<y>` use the left mouse button at a place in the window, and `right:<x>:<y>` clicks
/// the right one. `scroll:<x>:<y>` scrolls up at a place where the pointer already is. `key:<keys>` presses keys, such as `key:Command+Shift+KeyS`.
const COMMANDS_ENV: &str = "BEVY_EDITOR_SCREENSHOT_COMMANDS";
/// The first command runs after this many frames, and the others follow.
const COMMAND_FRAME: u32 = 60;
/// Captures after this many frames instead of [`CAPTURE_FRAME`].
const FRAME_ENV: &str = "BEVY_EDITOR_SCREENSHOT_FRAME";
/// Frames to wait before capturing, so assets and layout have settled.
const CAPTURE_FRAME: u32 = 120;
/// Frames to wait after capturing before exiting, so the file is written.
const EXIT_DELAY: u32 = 30;

pub struct DevPlugin;

impl Plugin for DevPlugin {
    fn build(&self, app: &mut App) {
        if let Ok(path) = std::env::var(SCREENSHOT_ENV) {
            app.insert_resource(ScreenshotRequest(path))
                .add_systems(Update, capture_screenshot);
        }
    }
}

#[derive(Resource)]
struct ScreenshotRequest(String);

/// Keys to release in the next frame.
#[derive(Resource)]
struct HeldKeys(crate::commands::Chord);

fn capture_screenshot(
    mut commands: Commands,
    request: Res<ScreenshotRequest>,
    mut frame: Local<u32>,
    mut exit: MessageWriter<AppExit>,
) {
    *frame += 1;
    commands.queue(|world: &mut World| {
        if let Some(HeldKeys(chord)) = world.remove_resource() {
            send_keys(world, chord, ButtonState::Released);
        }
    });
    if let Some(index) = frame.checked_sub(COMMAND_FRAME)
        && index.is_multiple_of(5)
        && let Ok(ids) = std::env::var(COMMANDS_ENV)
        && let Some(id) = ids.split(',').nth(index as usize / 5)
    {
        let id = id.to_owned();
        commands.queue(move |world: &mut World| {
            if let Some(path) = id.strip_prefix("mark:") {
                crate::ui::mark(world, path);
            } else if let Some((action, place)) = pointer_action(&id) {
                use_pointer(world, action, place);
            } else if let Some(chord) = id.strip_prefix("key:") {
                match crate::commands::Chord::parse(chord) {
                    Some(chord) => {
                        send_keys(world, chord, ButtonState::Pressed);
                        world.insert_resource(HeldKeys(chord));
                    }
                    None => warn!("Unknown key {chord}"),
                }
            } else if let Some(path) = id.strip_prefix("asset:") {
                crate::ui::show_asset(world, path.to_owned().into());
            } else if let Some(path) = id.strip_prefix("open:") {
                crate::scene_file::open_tab(world, std::path::Path::new(path));
            } else if let Some(panel) = id.strip_prefix("panel:") {
                crate::ui::show_panel(world, panel);
            } else if let Some(name) = id.strip_prefix("select:") {
                let mut names = world.query::<(Entity, &Name)>();
                let found = names.iter(world).find(|(_, found)| found.as_str() == name);
                if let Some((entity, _)) = found {
                    world
                        .resource_mut::<crate::editing::Selection>()
                        .select(entity);
                }
            } else if let Some(path) = id.strip_prefix("assign:") {
                let target = world.resource::<crate::editing::Selection>().primary();
                if let Some(target) = target
                    && let Err(error) =
                        crate::material::assign(world, target, path.to_owned().into())
                {
                    warn!("{error}");
                }
            } else if !crate::extensions::run_editor_command(world, &id) {
                warn!("Unknown command {id}");
            }
        });
    }
    let capture = std::env::var(FRAME_ENV)
        .ok()
        .and_then(|frame| frame.parse().ok())
        .unwrap_or(CAPTURE_FRAME);
    if *frame == capture {
        commands
            .spawn(Screenshot::primary_window())
            .observe(save_to_disk(request.0.clone()));
    } else if *frame == capture + EXIT_DELAY {
        exit.write(AppExit::Success);
    }
}

/// Does what the window does when keys are pressed, or released.
fn send_keys(world: &mut World, chord: crate::commands::Chord, state: bevy::input::ButtonState) {
    use bevy::{
        input::keyboard::{Key, KeyboardInput, NativeKey},
        window::{PrimaryWindow, WindowEvent},
    };

    let mut windows = world.query_filtered::<Entity, With<PrimaryWindow>>();
    let Ok(window) = windows.single(world) else {
        return;
    };
    let modifiers = [
        (chord.command, KeyCode::ControlLeft),
        (chord.shift, KeyCode::ShiftLeft),
        (chord.alt, KeyCode::AltLeft),
    ];
    let keys = modifiers
        .iter()
        .filter_map(|(used, key)| used.then_some(*key))
        .chain([chord.key]);
    // Letters can be typed into text fields.
    let typed = |key_code: KeyCode| {
        let name = format!("{key_code:?}");
        let letter = name.strip_prefix("Key").filter(|_| !chord.command)?;
        Some(letter.to_lowercase())
    };
    for key_code in keys {
        let text = typed(key_code);
        let input = KeyboardInput {
            key_code,
            logical_key: match key_code {
                KeyCode::Enter => Key::Enter,
                KeyCode::Escape => Key::Escape,
                KeyCode::Tab => Key::Tab,
                _ => match &text {
                    Some(text) => Key::Character(text.as_str().into()),
                    None => Key::Unidentified(NativeKey::Unidentified),
                },
            },
            state,
            text: text.map(Into::into),
            repeat: false,
            window,
        };
        world.write_message(WindowEvent::from(input.clone()));
        world.write_message(input);
    }
}

fn pointer_action(id: &str) -> Option<(&str, Vec2)> {
    let (action, place) = id.split_once(':')?;
    let (x, y) = place.split_once(':')?;
    matches!(action, "press" | "move" | "release" | "right" | "scroll")
        .then_some((action, Vec2::new(x.parse().ok()?, y.parse().ok()?)))
}

/// Does what the window does for real input.
fn use_pointer(world: &mut World, action: &str, position: Vec2) {
    use bevy::{
        input::{
            ButtonState,
            mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel},
            touch::TouchPhase,
        },
        window::{CursorMoved, PrimaryWindow, WindowEvent},
    };

    let mut windows = world.query_filtered::<(Entity, &mut Window), With<PrimaryWindow>>();
    let Ok((window, mut data)) = windows.single_mut(world) else {
        return;
    };
    let before = data.cursor_position().unwrap_or(position);
    // Going around change detection keeps the real pointer where it is.
    data.bypass_change_detection()
        .set_cursor_position(Some(position));
    let delta = position - before;
    let moved = CursorMoved {
        window,
        position,
        delta: Some(delta),
    };
    world.write_message(WindowEvent::from(moved.clone()));
    world.write_message(moved);
    world.write_message(MouseMotion { delta });
    if action == "scroll" {
        let scroll = MouseWheel {
            unit: MouseScrollUnit::Line,
            x: 0.0,
            y: 5.0,
            window,
            phase: TouchPhase::Moved,
        };
        world.write_message(WindowEvent::from(scroll));
        world.write_message(scroll);
    }
    let mut button = |button, state| {
        let input = MouseButtonInput {
            button,
            state,
            window,
        };
        world.write_message(WindowEvent::from(input));
        world.write_message(input);
    };
    match action {
        "press" => button(MouseButton::Left, ButtonState::Pressed),
        "release" => button(MouseButton::Left, ButtonState::Released),
        "right" => {
            button(MouseButton::Right, ButtonState::Pressed);
            button(MouseButton::Right, ButtonState::Released);
        }
        _ => {}
    }
}
