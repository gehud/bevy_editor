//! Draws new frames only while something happens, so an idle editor uses little power.
//!
//! Window events wake the editor by themselves. After one, frames continue for a moment, and they
//! continue for as long as something on screen moves or changes. An extension whose view changes in
//! another way can write Bevy's `RequestRedraw` message each frame.

use std::time::Duration;

use bevy::{
    prelude::*,
    window::{RequestRedraw, WindowEvent},
    winit::{UpdateMode, WinitSettings},
};

use crate::game_session::GameSession;

/// How long frames continue after the last sign of activity. Layout, asset loading and shader
/// compilation take several frames to settle.
const SETTLE: Duration = Duration::from_millis(500);
/// Startup loads and compiles more.
const STARTUP: Duration = Duration::from_secs(5);
/// Time between frames when nothing happens. Background work is picked up at this rate.
const IDLE_WAIT: Duration = Duration::from_millis(500);
/// The same while a game sends its output to the Console.
const PLAYING_WAIT: Duration = Duration::from_millis(50);

pub(crate) struct RedrawPlugin;

impl Plugin for RedrawPlugin {
    fn build(&self, app: &mut App) {
        app.add_systems(Startup, set_mode);
        if !always_draw() {
            app.add_systems(Last, request_frames);
        }
    }
}

/// Screenshots and benchmarks count frames.
fn always_draw() -> bool {
    std::env::var_os(crate::dev::SCREENSHOT_ENV).is_some()
        || std::env::var_os(crate::benchmark::BENCHMARK_ENV).is_some()
}

fn mode(wait: Duration) -> WinitSettings {
    let mode = if always_draw() {
        UpdateMode::Continuous
    } else {
        UpdateMode::reactive_low_power(wait)
    };
    WinitSettings {
        focused_mode: mode,
        unfocused_mode: mode,
    }
}

fn set_mode(settings: Option<ResMut<WinitSettings>>) {
    if let Some(mut settings) = settings {
        *settings = mode(IDLE_WAIT);
    }
}

type OnScreen = Or<(
    Changed<GlobalTransform>,
    Changed<Node>,
    Changed<Text>,
    Changed<TextColor>,
    Changed<BackgroundColor>,
    Changed<ImageNode>,
    Added<Mesh3d>,
)>;

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn request_frames(
    mut events: MessageReader<WindowEvent>,
    mut images: MessageReader<AssetEvent<Image>>,
    mut meshes: MessageReader<AssetEvent<Mesh>>,
    mut materials: MessageReader<AssetEvent<StandardMaterial>>,
    changed: Query<(), OnScreen>,
    (mouse, keys): (Res<ButtonInput<MouseButton>>, Res<ButtonInput<KeyCode>>),
    session: Res<GameSession>,
    (build, export): (
        Option<Res<crate::rebuild::Build>>,
        Option<Res<crate::ui::Export>>,
    ),
    time: Res<Time<Real>>,
    mut settings: ResMut<WinitSettings>,
    mut draw_until: Local<Option<Duration>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    let now = time.elapsed();
    let until = draw_until.get_or_insert(now + STARTUP);
    let events = events.read().count() + images.read().count();
    if events + meshes.read().count() + materials.read().count() > 0
        || mouse.get_pressed().next().is_some()
        || keys.get_pressed().next().is_some()
        || !changed.is_empty()
    {
        *until = (*until).max(now + SETTLE);
    }
    if now < *until {
        redraw.write(RequestRedraw);
    }
    let next = mode(
        if session.is_running() || session.is_waiting() || build.is_some() || export.is_some() {
            PLAYING_WAIT
        } else {
            IDLE_WAIT
        },
    );
    if settings.focused_mode != next.focused_mode {
        *settings = next;
    }
}
