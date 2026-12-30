//! Runs the project game in a separate process without the editor.

use std::{
    io::{BufRead, BufReader, Read},
    path::Path,
    process::{Child, ChildStdin, Command, ExitStatus, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use bevy::prelude::*;

use crate::{
    ProjectRoot, console,
    game_runtime::{
        PROJECT_ENV,
        session::{Inspection, REPORT_PREFIX, SESSION_ENV},
    },
    project::{ProjectResult, ProjectSettings},
    scene_file,
};

#[derive(Resource, Default)]
pub(crate) struct GameSession {
    running: Option<Running>,
    pub inspection: Option<Inspection>,
}

struct Running {
    child: Child,
    _input: ChildStdin,
    output: Mutex<Receiver<Output>>,
    exited: Option<(ExitStatus, Instant)>,
}

enum Output {
    Log(String),
    Inspection(Inspection),
}

impl GameSession {
    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn label(&self) -> &'static str {
        if self.running.is_some() {
            "Game running"
        } else {
            "Editor"
        }
    }

    fn disconnect(&mut self) {
        self.running = None;
        self.inspection = None;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn play(world: &mut World) {
    if world.resource::<GameSession>().running.is_some() {
        return;
    }
    if let Err(error) = begin_play(world) {
        report_play_error(world, error.as_ref());
    }
}

fn begin_play(world: &mut World) -> ProjectResult<()> {
    let root = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0
        .clone();
    let settings = ProjectSettings::load(&root)?;
    let startup = settings
        .startup_scene
        .as_ref()
        .ok_or("Set a startup scene in Project Settings")?;
    let scene = root.join(startup);
    if !scene.is_file() {
        return Err(format!(
            "The startup scene {} does not exist. Save it before playing.",
            scene.display()
        )
        .into());
    }
    scene_file::confirm_play(world, &scene.clone(), move |world| {
        console::append_log(world, &format!("Playing {}…", scene.display()));
        match launch(&root) {
            Ok(running) => {
                world.resource_mut::<GameSession>().running = Some(running);
                console::append_log(world, "Game launched.");
            }
            Err(error) => report_play_error(world, error.as_ref()),
        }
    });
    Ok(())
}

fn report_play_error(world: &mut World, error: &dyn std::error::Error) {
    console::report(world, format!("Could not play: {error}"));
    crate::ui::project_menu::show_console(world);
}

pub(crate) fn stop(world: &mut World) {
    let stopped = {
        let mut session = world.resource_mut::<GameSession>();
        let running = session.running.is_some();
        if running {
            session.disconnect();
        }
        running
    };
    if stopped {
        console::append_log(world, "Game stopped.");
    }
}

fn launch(root: &Path) -> ProjectResult<Running> {
    let mut command = Command::new(crate::rebuild::program()?);
    command
        .current_dir(root)
        .env(PROJECT_ENV, root)
        .env(SESSION_ENV, "1");
    start(command)
}

fn start(mut command: Command) -> ProjectResult<Running> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (output, received) = mpsc::sync_channel(512);
    read_output(child.stdout.take().unwrap(), output.clone(), true);
    read_output(child.stderr.take().unwrap(), output, false);
    Ok(Running {
        _input: child.stdin.take().unwrap(),
        child,
        exited: None,
        output: Mutex::new(received),
    })
}

fn read_output(stream: impl Read + Send + 'static, output: SyncSender<Output>, protocol: bool) {
    thread::spawn(move || {
        let mut stream = BufReader::new(stream);
        let mut bytes = Vec::new();
        while stream
            .read_until(b'\n', &mut bytes)
            .is_ok_and(|count| count != 0)
        {
            let line = String::from_utf8_lossy(&bytes);
            let line = line.trim_end_matches(['\r', '\n']);
            let message = if protocol
                && let Some(json) = line.strip_prefix(REPORT_PREFIX)
                && let Ok(inspection) = serde_json::from_str(json)
            {
                Output::Inspection(inspection)
            } else {
                Output::Log(line.into())
            };
            if output.send(message).is_err() {
                break;
            }
            bytes.clear();
        }
    });
}

pub(crate) fn poll(world: &mut World) {
    world.resource_scope(|world, mut session: Mut<GameSession>| {
        let session = &mut *session;
        let Some(running) = &mut session.running else {
            return;
        };
        let receiver = running.output.get_mut().unwrap();
        let mut drained = false;
        for _ in 0..512 {
            match receiver.try_recv() {
                Ok(Output::Log(line)) => console::append_log(world, &line),
                Ok(Output::Inspection(inspection)) => session.inspection = Some(inspection),
                Err(mpsc::TryRecvError::Empty) => break,
                Err(mpsc::TryRecvError::Disconnected) => {
                    drained = true;
                    break;
                }
            }
        }
        let exit = running
            .exited
            .map_or_else(|| running.child.try_wait(), |(status, _)| Ok(Some(status)));
        match exit {
            Ok(None) => {}
            Ok(Some(status))
                if !drained
                    && running.exited.is_none_or(|(_, observed)| {
                        observed.elapsed() < Duration::from_millis(250)
                    }) =>
            {
                // Let the readers forward the final lines. A descendant can keep a pipe
                // open after the game exits, so stop waiting after a short grace period.
                running
                    .exited
                    .get_or_insert_with(|| (status, Instant::now()));
            }
            Ok(Some(status)) => {
                console::append_log(world, &format!("Game exited ({status})."));
                if !status.success() {
                    crate::ui::project_menu::show_console(world);
                }
                session.disconnect();
            }
            Err(error) => {
                console::report(world, format!("Could not monitor game: {error}"));
                session.disconnect();
            }
        }
    });
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{
        console::ConsoleLog,
        ui::panels::{Panels, default_layout},
    };

    fn world(script: &str) -> World {
        let mut command = Command::new("sh");
        command.args(["-c", script]);
        let mut world = World::new();
        let panels = Panels::default();
        world.insert_resource(default_layout(&panels));
        world.insert_resource(panels);
        world.init_resource::<ConsoleLog>();
        world.insert_resource(GameSession {
            running: Some(start(command).unwrap()),
            inspection: None,
        });
        world
    }

    fn poll_until(world: &mut World, done: impl Fn(&World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !done(world) {
            assert!(Instant::now() < deadline, "the game did not respond");
            poll(world);
            thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn game_output_reports_and_exit_status_reach_the_editor() {
        let mut world = world(&format!(
            "echo hello; echo oops >&2; \
             echo '{REPORT_PREFIX}{{\"resources\":\"Score\",\"systems\":\"walk\"}}'; \
             sleep 0.2; exit 3"
        ));
        poll_until(&mut world, |world| {
            world.resource::<GameSession>().inspection.is_some()
        });
        let session = world.resource::<GameSession>();
        assert_eq!(session.label(), "Game running");
        assert_eq!(session.inspection.as_ref().unwrap().resources, "Score");

        poll_until(&mut world, |world| {
            world.resource::<GameSession>().running.is_none()
        });
        let text = world.resource::<ConsoleLog>().text();
        assert!(text.contains("hello\n") && text.contains("oops\n"));
        assert!(!text.contains(REPORT_PREFIX));
        assert!(text.contains("Game exited (exit status: 3)."));
        assert!(world.resource::<GameSession>().inspection.is_none());
    }

    #[test]
    fn stop_ends_a_running_game() {
        let mut world = world("exec sleep 60");
        let started = Instant::now();
        stop(&mut world);
        assert!(started.elapsed() < Duration::from_secs(5));
        assert_eq!(world.resource::<GameSession>().label(), "Editor");
        assert_eq!(world.resource::<ConsoleLog>().text(), "Game stopped.\n");
        stop(&mut world);
        assert_eq!(world.resource::<ConsoleLog>().text(), "Game stopped.\n");
    }
}
