//! Builds and runs the project game without modifying the editor's active document.

use std::{
    io::{BufRead, BufReader, Read, Write},
    path::PathBuf,
    process::{Child, Stdio},
    sync::{
        Mutex,
        mpsc::{self, Receiver, SyncSender},
    },
    thread,
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};

use crate::{
    ProjectRoot,
    game_runtime::{PROJECT_ENV, SCENE_ENV},
    project::{ProjectResult, ProjectSettings},
    project_host::{self, Artifact},
    scene_file,
};

type GameBuild = Task<(ProjectResult<Artifact>, String)>;

#[derive(Resource, Default)]
pub(crate) struct GameSession {
    pending: Option<Pending>,
    running: Option<Running>,
}

struct Pending {
    build: GameBuild,
    root: PathBuf,
    scene: Option<tempfile::NamedTempFile>,
}

struct Running {
    child: Child,
    output: Mutex<Receiver<String>>,
    _scene: tempfile::NamedTempFile,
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
            &[],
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
    } else if let Some(running) = session.running.take() {
        drop(running);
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
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (output, received) = mpsc::sync_channel(512);
    read_output(child.stdout.take().unwrap(), output.clone());
    read_output(child.stderr.take().unwrap(), output);
    Ok(Running {
        child,
        output: Mutex::new(received),
        _scene: scene,
    })
}

fn read_output(stream: impl Read + Send + 'static, output: SyncSender<String>) {
    thread::spawn(move || {
        for line in BufReader::new(stream).lines() {
            let Ok(line) = line else { break };
            if output.send(line).is_err() {
                break;
            }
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
        let Some(running) = &mut session.running else {
            return;
        };
        for line in running.output.get_mut().unwrap().try_iter().take(512) {
            project_host::append_log(world, &line);
        }
        match running.child.try_wait() {
            Ok(None) => {}
            Ok(Some(status)) => {
                project_host::append_log(world, &format!("Game exited ({status})."));
                if !status.success() {
                    crate::ui::project_menu::show_console(world);
                }
                session.running = None;
            }
            Err(error) => {
                project_host::report(world, format!("Could not monitor game: {error}"));
                session.running = None;
            }
        }
    });
}
