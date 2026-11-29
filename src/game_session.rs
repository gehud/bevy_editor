//! Builds and runs the project game without modifying the editor's active document.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, ChildStdin, ExitStatus, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
    time::{Duration, Instant},
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};

use crate::{
    ProjectRoot,
    game_runtime::{
        PROJECT_ENV, SCENE_ENV,
        session::{Control, Inspection, REPORT_PREFIX, Report, SESSION_ENV, State},
    },
    project::{ProjectResult, ProjectSettings},
    project_host::{self, Artifact},
    scene_file,
};

type GameBuild = Task<(ProjectResult<Artifact>, String)>;

#[derive(Resource, Default)]
pub(crate) struct GameSession {
    pending: Option<Pending>,
    running: Option<Running>,
    pub inspection: Option<Inspection>,
    pub state: Option<State>,
    awaiting: Option<Control>,
}

struct Pending {
    build: GameBuild,
    root: PathBuf,
    scene: Option<tempfile::NamedTempFile>,
}

struct Running {
    child: Child,
    input: ChildStdin,
    output: Mutex<Receiver<Output>>,
    exited: Option<(ExitStatus, Instant)>,
    _scene: tempfile::NamedTempFile,
}

enum Output {
    Log(String),
    Report(Report),
}

impl GameSession {
    pub fn label(&self) -> &'static str {
        match (
            self.pending.as_ref(),
            self.running.as_ref(),
            self.state,
            self.awaiting,
        ) {
            (Some(pending), _, _, _) if pending.scene.is_none() => "Canceling Play",
            (Some(_), _, _, _) => "Building game",
            (_, Some(_), None, _) => "Connecting to game",
            (_, _, _, Some(Control::Pause)) => "Pausing",
            (_, _, _, Some(Control::Resume)) => "Resuming",
            (_, _, _, Some(Control::Step)) => "Stepping",
            (_, _, Some(State::Running), _) => "Game running",
            (_, _, Some(State::Paused), _) => "Game paused",
            _ => "Editor",
        }
    }

    fn disconnect(&mut self) {
        self.running = None;
        self.state = None;
        self.awaiting = None;
        self.inspection = None;
    }
}

pub(crate) fn toggle_pause(world: &mut World) {
    if let Some(state) = world.resource::<GameSession>().state {
        let command = if state == State::Paused {
            Control::Resume
        } else {
            Control::Pause
        };
        send(world, command);
    }
}

pub(crate) fn step(world: &mut World) {
    if world.resource::<GameSession>().state == Some(State::Paused) {
        send(world, Control::Step);
    }
}

fn send(world: &mut World, command: Control) {
    let mut session = world.resource_mut::<GameSession>();
    if session.awaiting.is_some() {
        return;
    }
    let Some(running) = &mut session.running else {
        return;
    };
    let result = serde_json::to_writer(&mut running.input, &command)
        .map_err(std::io::Error::other)
        .and_then(|()| writeln!(&mut running.input));
    match result {
        Ok(()) => session.awaiting = Some(command),
        Err(error) => project_host::report(world, format!("Game control failed: {error}")),
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn play(world: &mut World) {
    let session = world.resource::<GameSession>();
    if session.pending.is_some() || session.running.is_some() {
        return;
    }
    if let Err(error) = begin_play(world) {
        project_host::report(world, format!("Could not play: {error}"));
        crate::ui::project_menu::show_console(world);
    }
}

fn begin_play(world: &mut World) -> ProjectResult<()> {
    let root = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0
        .clone();
    let settings = world
        .get_resource::<ProjectSettings>()
        .ok_or("Project settings could not be loaded")?
        .clone();
    if settings.package.is_empty() || settings.game_target.is_empty() {
        return Err("Set the Cargo package and game target in Project Settings".into());
    }
    let snapshot = scene_file::play_snapshot(world).map_err(|error| error.to_string())?;
    let mut scene = tempfile::Builder::new().suffix(".scn.ron").tempfile()?;
    scene.write_all(snapshot.as_bytes())?;

    project_host::append_log(
        world,
        &format!("Building {} for Play…", settings.game_target),
    );
    let build_root = root.clone();
    let build = IoTaskPool::get().spawn(async move {
        project_host::build_binary(
            &build_root,
            &settings.package,
            &settings.game_target,
            &settings.game_features,
            &[],
        )
    });
    world.resource_mut::<GameSession>().pending = Some(Pending {
        build,
        root,
        scene: Some(scene),
    });
    Ok(())
}

pub(crate) fn stop(world: &mut World) {
    let mut session = world.resource_mut::<GameSession>();
    if let Some(pending) = &mut session.pending {
        if pending.scene.take().is_some() {
            project_host::append_log(world, "Play canceled. Cargo will finish its current build.");
        }
    } else if session.running.is_some() {
        session.disconnect();
        project_host::append_log(world, "Game stopped.");
    }
}

fn launch(
    artifact: Artifact,
    root: PathBuf,
    scene: tempfile::NamedTempFile,
) -> ProjectResult<Running> {
    let mut child = artifact
        .command()
        .current_dir(&root)
        .env(PROJECT_ENV, &root)
        .env(SCENE_ENV, scene.path())
        .env(SESSION_ENV, "1")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (output, received) = mpsc::sync_channel(512);
    read_output(child.stdout.take().unwrap(), output.clone(), true);
    read_output(child.stderr.take().unwrap(), output, false);
    Ok(Running {
        input: child.stdin.take().unwrap(),
        child,
        exited: None,
        output: Mutex::new(received),
        _scene: scene,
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
                && let Ok(report) = serde_json::from_str(json)
            {
                Output::Report(report)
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
        if let Some((artifact, log)) = session
            .pending
            .as_mut()
            .and_then(|pending| check_ready(&mut pending.build))
        {
            let Pending { root, scene, .. } = session.pending.take().unwrap();
            project_host::append_log(world, &log);
            if let Some(scene) = scene {
                match artifact.and_then(|artifact| launch(artifact, root, scene)) {
                    Ok(running) => {
                        session.running = Some(running);
                        project_host::append_log(world, "Game launched.");
                    }
                    Err(error) => {
                        project_host::report(world, format!("Could not launch game: {error}"));
                        crate::ui::project_menu::show_console(world);
                    }
                }
            }
        }
        let session = &mut *session;
        let Some(running) = &mut session.running else {
            return;
        };
        let receiver = running.output.get_mut().unwrap();
        let mut drained = false;
        for _ in 0..512 {
            match receiver.try_recv() {
                Ok(Output::Log(line)) => project_host::append_log(world, &line),
                Ok(Output::Report(report)) => {
                    session.state = Some(report.state);
                    if report.acknowledged.is_some() && report.acknowledged == session.awaiting {
                        session.awaiting = None;
                    }
                    if let Some(inspection) = report.inspection {
                        session.inspection = Some(inspection);
                    }
                }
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
                project_host::append_log(world, &format!("Game exited ({status})."));
                if !status.success() {
                    crate::ui::project_menu::show_console(world);
                }
                session.disconnect();
            }
            Err(error) => {
                project_host::report(world, format!("Could not monitor game: {error}"));
                session.disconnect();
            }
        }
    });
}
