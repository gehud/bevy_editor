use std::{
    io::{self, BufRead, Write},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use bevy::{ecs::schedule::Schedules, prelude::*, time::TimeSystems};
use serde::{Deserialize, Serialize};

pub(crate) const SESSION_ENV: &str = "BEVY_EDITOR_GAME_SESSION";
pub(crate) const REPORT_PREFIX: &str = "BEVY_EDITOR_SESSION_V1 ";

#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Control {
    Pause,
    Resume,
    Step,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum State {
    Running,
    Paused,
}

#[derive(Default, Serialize, Deserialize)]
pub(crate) struct Inspection {
    pub resources: String,
    pub systems: String,
}

pub(crate) fn inspect(world: &World) -> Inspection {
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

#[derive(Serialize, Deserialize)]
pub(crate) struct Report {
    pub state: State,
    pub acknowledged: Option<Control>,
    pub inspection: Option<Inspection>,
}

#[derive(Resource)]
pub(super) struct Session {
    controls: Mutex<mpsc::Receiver<Control>>,
    state: State,
    acknowledged: Option<Control>,
    stepping: bool,
    next_inspection: Instant,
}

impl Session {
    pub(super) fn paused(&self) -> bool {
        self.state == State::Paused && !self.stepping
    }
}

pub(super) fn connect(app: &mut App) {
    let (sender, controls) = mpsc::sync_channel(8);
    thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if let Ok(command) = serde_json::from_str(&line)
                && sender.send(command).is_err()
            {
                break;
            }
        }
    });
    install(app, controls);
    app.add_systems(Last, acknowledge);
}

fn install(app: &mut App, controls: mpsc::Receiver<Control>) {
    app.insert_resource(Session {
        controls: Mutex::new(controls),
        state: State::Running,
        acknowledged: None,
        stepping: false,
        next_inspection: Instant::now(),
    })
    .add_systems(
        First,
        (receive.before(TimeSystems), advance_step.after(TimeSystems)),
    );
}

fn receive(
    mut session: ResMut<Session>,
    mut time: ResMut<Time<Virtual>>,
    mut exit: MessageWriter<AppExit>,
) {
    let command = match session.controls.get_mut().unwrap().try_recv() {
        Ok(command) => command,
        Err(mpsc::TryRecvError::Empty) => return,
        Err(mpsc::TryRecvError::Disconnected) => {
            exit.write(AppExit::Success);
            return;
        }
    };
    match command {
        Control::Pause => {
            time.pause();
            session.state = State::Paused;
        }
        Control::Resume => {
            time.unpause();
            session.state = State::Running;
        }
        Control::Step if session.state == State::Paused => {
            session.stepping = true;
        }
        Control::Step => {}
    }
    session.acknowledged = Some(command);
}

fn advance_step(
    session: Res<Session>,
    fixed: Res<Time<Fixed>>,
    mut virtual_time: ResMut<Time<Virtual>>,
    mut time: ResMut<Time>,
) {
    if session.stepping {
        // TimeSystems already updated the real clock and left the paused virtual
        // clock still. Advance only the simulation by one fixed interval.
        virtual_time.advance_by(fixed.timestep());
        *time = virtual_time.as_generic();
    }
}

fn acknowledge(world: &mut World) {
    let Some(report) = finish_frame(world) else {
        return;
    };
    let mut stdout = io::stdout().lock();
    if let Ok(json) = serde_json::to_string(&report) {
        let _ = writeln!(stdout, "{REPORT_PREFIX}{json}").and_then(|()| stdout.flush());
    }
}

fn finish_frame(world: &mut World) -> Option<Report> {
    let now = Instant::now();
    let mut session = world.resource_mut::<Session>();
    session.stepping = false;
    let acknowledged = session.acknowledged.take();
    let state = session.state;
    let refresh = now >= session.next_inspection;
    if refresh {
        session.next_inspection = now + Duration::from_secs(1);
    }
    ((refresh || acknowledged.is_some()) && !world.contains_resource::<super::SceneLoadFailed>())
        .then(|| Report {
            state,
            acknowledged,
            inspection: refresh.then(|| inspect(world)),
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::time::TimeUpdateStrategy;

    #[derive(Resource, Default)]
    struct Ticks {
        game: Vec<Duration>,
        fixed: usize,
    }

    #[test]
    fn pause_and_step_advance_gameplay_once_without_adjusting_the_real_clock() {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                20,
            )))
            .init_resource::<Ticks>()
            .add_systems(super::super::RunGameUpdate, super::super::run_game_update)
            .add_systems(
                super::super::GameUpdate,
                |time: Res<Time>, mut ticks: ResMut<Ticks>| {
                    ticks.game.push(time.delta());
                },
            )
            .add_systems(FixedUpdate, |mut ticks: ResMut<Ticks>| ticks.fixed += 1);
        app.world_mut()
            .resource_mut::<bevy::app::MainScheduleOrder>()
            .insert_after(Update, super::super::RunGameUpdate);
        let (sender, receiver) = mpsc::channel();
        install(&mut app, receiver);
        app.add_systems(Last, |world: &mut World| {
            finish_frame(world);
        });

        app.update();
        sender.send(Control::Pause).unwrap();
        app.update();
        let before = app.world().resource::<Time<Virtual>>().elapsed();
        let before_real = app.world().resource::<Time<Real>>().elapsed();
        let before_fixed = app.world().resource::<Ticks>().fixed;
        app.update();
        assert_eq!(app.world().resource::<Ticks>().game.len(), 1);

        sender.send(Control::Step).unwrap();
        app.update();
        app.update();
        let world = app.world();
        let timestep = world.resource::<Time<Fixed>>().timestep();
        let ticks = world.resource::<Ticks>();
        assert_eq!(ticks.game.len(), 2);
        assert_eq!(ticks.game[1], timestep);
        assert_eq!(ticks.fixed, before_fixed + 1);
        assert_eq!(
            world.resource::<Time<Virtual>>().elapsed(),
            before + timestep
        );
        assert_eq!(
            world.resource::<Time<Real>>().elapsed(),
            before_real + Duration::from_millis(60)
        );
        assert!(world.resource::<Session>().paused());

        sender.send(Control::Resume).unwrap();
        app.update();
        assert_eq!(app.world().resource::<Ticks>().game.len(), 3);
    }
}
