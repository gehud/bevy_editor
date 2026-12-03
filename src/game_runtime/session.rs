use std::{
    io::{self, BufRead, Write},
    sync::{Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

use bevy::{ecs::schedule::Schedules, prelude::*};
use serde::{Deserialize, Serialize};

pub(crate) const SESSION_ENV: &str = "BEVY_EDITOR_GAME_SESSION";
pub(crate) const REPORT_PREFIX: &str = "BEVY_EDITOR_SESSION_V1 ";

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

#[derive(Resource)]
pub(super) struct Session {
    closed: Mutex<mpsc::Receiver<()>>,
}

pub(super) fn connect(app: &mut App) {
    let (sender, closed) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let stdin = io::stdin();
        let mut lines = stdin.lock().lines();
        while let Some(Ok(_)) = lines.next() {}
        let _ = sender.send(());
    });
    app.insert_resource(Session {
        closed: Mutex::new(closed),
    })
    .add_systems(First, exit_on_editor_close)
    .add_systems(Last, report);
}

fn exit_on_editor_close(session: Res<Session>, mut exit: MessageWriter<AppExit>) {
    match session.closed.lock().unwrap().try_recv() {
        Ok(()) | Err(mpsc::TryRecvError::Disconnected) => {
            exit.write(AppExit::Success);
        }
        Err(mpsc::TryRecvError::Empty) => {}
    }
}

fn report(world: &mut World, mut next: Local<Option<Instant>>) {
    let now = Instant::now();
    if next.is_some_and(|deadline| now < deadline) {
        return;
    }
    *next = Some(now + Duration::from_secs(1));
    if world.contains_resource::<super::SceneLoadFailed>() {
        return;
    }
    let inspection = inspect(world);
    let Ok(json) = serde_json::to_string(&inspection) else {
        return;
    };
    let mut stdout = io::stdout().lock();
    let _ = writeln!(stdout, "{REPORT_PREFIX}{json}").and_then(|()| stdout.flush());
}
