//! The connection between a running game and the editor that started it. The editor writes one
//! [`Request`] per line to the game's standard input, and the game writes [`Report`]s between its
//! own output.

use std::{
    io::{self, BufRead, Write},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use bevy::{ecs::schedule::Schedules, prelude::*, time::TimeSystems};
use serde::{Deserialize, Serialize};

use crate::live::{self, LiveComponent, LiveEntity};

pub const SESSION_ENV: &str = "BEVY_EDITOR_GAME_SESSION";
/// The scene to load instead of the project's startup scene.
pub const SCENE_ENV: &str = "BEVY_EDITOR_GAME_SCENE";
pub const REPORT_PREFIX: &str = "BEVY_EDITOR_SESSION_V2 ";

/// Time between reports about frame time, resources and systems.
const SLOW: Duration = Duration::from_secs(1);
/// Time between reports about the watched entities.
const FAST: Duration = Duration::from_millis(200);
/// The game time that passes in a single step.
const STEP: Duration = Duration::from_nanos(1_000_000_000 / 60);

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Request {
    Pause(bool),
    /// Runs one frame while paused.
    Step,
    /// How fast game time passes.
    Speed(f32),
    /// Sends the list of entities and the components of one of them, until the next `Watch`.
    Watch {
        entities: bool,
        selected: Option<u64>,
    },
    /// Changes a field to a value in RON.
    Set {
        entity: u64,
        component: String,
        path: String,
        value: String,
    },
    Exit,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Report {
    Inspection(Inspection),
    State(State),
    Entities(Vec<LiveEntity>),
    /// `None` when the entity does not exist.
    Components(u64, Option<Vec<LiveComponent>>),
    /// A request failed.
    Problem(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct State {
    pub paused: bool,
    pub speed: f32,
    /// Milliseconds.
    pub frame_time: f32,
    pub longest_frame: f32,
    pub entities: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Inspection {
    pub resources: String,
    pub systems: String,
}

pub fn inspect(world: &World) -> Inspection {
    let mut resources: Vec<_> = world
        .iter_resources()
        .map(|(_, info, _)| info.name().to_string())
        .collect();
    resources.sort_unstable();
    let mut systems: Vec<_> = world
        .resource::<Schedules>()
        .iter()
        .map(|(label, schedule)| {
            let mut names: Vec<_> = schedule
                .systems()
                .map(|systems| {
                    systems
                        .map(|(_, system)| system.name().to_string())
                        .collect()
                })
                .unwrap_or_default();
            names.sort_unstable();
            let entries = if names.is_empty() {
                format!("  {} systems registered", schedule.systems_len())
            } else {
                format!("  {}", names.join("\n  "))
            };
            format!("{label:?}\n{entries}")
        })
        .collect();
    systems.sort_unstable();
    Inspection {
        resources: resources.join("\n"),
        systems: systems.join("\n\n"),
    }
}

/// Whether the editor paused the game.
#[derive(Resource, Default)]
pub struct Pause {
    paused: bool,
    step: bool,
    /// The game had paused its own time before.
    was_paused: bool,
}

impl Pause {
    pub(crate) fn skips_frame(&self) -> bool {
        self.paused && !self.step
    }
}

#[derive(Resource)]
struct Session {
    requests: Mutex<mpsc::Receiver<Request>>,
    entities: bool,
    selected: Option<u64>,
}

pub fn connect(app: &mut App) {
    let (sender, requests) = mpsc::channel();
    thread::spawn(move || {
        for line in io::stdin().lock().lines().map_while(Result::ok) {
            match serde_json::from_str(&line) {
                Ok(request) => {
                    if sender.send(request).is_err() {
                        return;
                    }
                }
                Err(error) => warn!("Unknown request from the editor: {error}"),
            }
        }
        // The editor closed.
        let _ = sender.send(Request::Exit);
    });
    add_session(app, requests);
}

fn add_session(app: &mut App, requests: mpsc::Receiver<Request>) {
    app.insert_resource(Session {
        requests: Mutex::new(requests),
        entities: false,
        selected: None,
    })
    .init_resource::<Pause>()
    .add_systems(First, receive.before(TimeSystems))
    .add_systems(First, step_time.after(TimeSystems))
    .add_systems(Last, report);
}

fn receive(world: &mut World) {
    loop {
        let request = world
            .resource_mut::<Session>()
            .requests
            .get_mut()
            .unwrap()
            .try_recv();
        match request {
            Ok(request) => handle(world, request),
            Err(_) => return,
        }
    }
}

fn handle(world: &mut World, request: Request) {
    match request {
        Request::Pause(paused) => {
            let mut state = world.resource_mut::<Pause>();
            if state.paused == paused {
                return;
            }
            state.paused = paused;
            let was_paused = state.was_paused;
            let mut time = world.resource_mut::<Time<Virtual>>();
            if paused {
                let before = time.is_paused();
                time.pause();
                world.resource_mut::<Pause>().was_paused = before;
            } else if !was_paused {
                time.unpause();
            }
        }
        Request::Step => {
            let mut state = world.resource_mut::<Pause>();
            state.step = state.paused;
        }
        Request::Speed(speed) => {
            if speed.is_finite() && speed >= 0.0 {
                world
                    .resource_mut::<Time<Virtual>>()
                    .set_relative_speed(speed);
            }
        }
        Request::Watch { entities, selected } => {
            let mut session = world.resource_mut::<Session>();
            session.entities = entities;
            session.selected = selected;
        }
        Request::Set {
            entity,
            component,
            path,
            value,
        } => {
            if let Err(error) = live::set_field(world, entity, &component, &path, &value) {
                let name = component.rsplit("::").next().unwrap_or_default();
                send(&Report::Problem(format!(
                    "Cannot set {name}{path} to {value}: {error}"
                )));
            }
        }
        Request::Exit => {
            world.write_message(AppExit::Success);
        }
    }
}

fn step_time(pause: Res<Pause>, mut game: ResMut<Time<Virtual>>, mut time: ResMut<Time>) {
    if pause.paused && pause.step {
        game.advance_by(STEP);
        *time = game.as_generic();
    }
}

#[derive(Default)]
struct Reported {
    next_slow: Option<Instant>,
    next_fast: Option<Instant>,
    frames: u32,
    since: Option<Instant>,
    longest: Duration,
    paused: bool,
    inspection: Inspection,
    entities: Option<Vec<LiveEntity>>,
    components: Option<Report>,
}

fn report(world: &mut World, mut last: Local<Reported>) {
    let now = Instant::now();
    let last = &mut *last;
    last.frames += 1;
    last.longest = last.longest.max(world.resource::<Time<Real>>().delta());
    let pause = world.resource::<Pause>();
    let (paused, stepped) = (pause.paused, pause.step);
    world.resource_mut::<Pause>().step = false;
    if world.contains_resource::<crate::game::SceneLoadFailed>() {
        return;
    }

    if last.next_slow.is_none_or(|next| now >= next) || paused != last.paused {
        let since = last.since.replace(now).unwrap_or(now);
        send(&Report::State(State {
            paused,
            speed: world.resource::<Time<Virtual>>().relative_speed(),
            frame_time: (now - since).as_secs_f32() * 1000.0 / last.frames as f32,
            longest_frame: last.longest.as_secs_f32() * 1000.0,
            entities: world.entities().count_spawned() as usize,
        }));
        last.next_slow = Some(now + SLOW);
        last.paused = paused;
        last.frames = 0;
        last.longest = Duration::ZERO;
        let inspection = inspect(world);
        if inspection != last.inspection {
            last.inspection = inspection.clone();
            send(&Report::Inspection(inspection));
        }
    }

    if !stepped && last.next_fast.is_some_and(|next| now < next) {
        return;
    }
    last.next_fast = Some(now + FAST);
    let session = world.resource::<Session>();
    if session.entities {
        let entities = live::entities(world);
        if last.entities.as_ref() != Some(&entities) {
            send(&Report::Entities(entities.clone()));
            last.entities = Some(entities);
        }
    } else {
        last.entities = None;
    }
    if let Some(selected) = session.selected {
        let components = Report::Components(selected, live::components(world, selected));
        if last.components.as_ref() != Some(&components) {
            send(&components);
            last.components = Some(components);
        }
    } else {
        last.components = None;
    }
}

fn send(report: &Report) {
    let Ok(json) = serde_json::to_string(report) else {
        return;
    };
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{REPORT_PREFIX}{json}").and_then(|()| stdout.flush());
}

#[cfg(test)]
mod tests {
    use bevy::time::TimeUpdateStrategy;

    use super::*;

    #[test]
    fn pause_step_speed_and_exit() {
        let mut app = App::new();
        let (sender, requests) = mpsc::channel();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                100,
            )));
        add_session(&mut app, requests);
        let mut frame = |requests: &[Request]| {
            for request in requests {
                sender.send(request.clone()).unwrap();
            }
            app.update();
            (
                app.world().resource::<Time>().delta(),
                app.should_exit().is_some(),
            )
        };
        frame(&[]);
        let normal = Duration::from_millis(100);
        assert_eq!(frame(&[]).0, normal);
        assert_eq!(frame(&[Request::Step]).0, normal);
        assert_eq!(frame(&[Request::Pause(true)]).0, Duration::ZERO);
        assert_eq!(frame(&[Request::Step]).0, STEP);
        assert_eq!(frame(&[]).0, Duration::ZERO);
        let resumed = frame(&[Request::Pause(false), Request::Speed(0.5)]);
        assert_eq!(resumed, (Duration::from_millis(50), false));
        assert!(frame(&[Request::Exit]).1);
    }
}
