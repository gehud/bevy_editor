//! **Project → Build and Restart**: compiles the project and continues in the new program with the
//! same scenes, unsaved edits and selection.

use std::{
    env,
    io::{BufRead, BufReader, Read},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Mutex, OnceLock,
        mpsc::{self, Receiver, Sender},
    },
    thread,
};

use bevy::prelude::*;

use crate::{
    ProjectRoot, console,
    project::{ProjectResult, ProjectSettings},
};

/// The path of this program when it started. After a rebuild, the system may report the replaced
/// file as deleted.
pub(crate) fn program() -> ProjectResult<PathBuf> {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    if let Some(path) = PATH.get() {
        return Ok(path.clone());
    }
    let path = env::current_exe()?;
    Ok(PATH.get_or_init(|| path).clone())
}

#[derive(Resource)]
pub(crate) struct Build {
    child: Child,
    output: Mutex<Receiver<String>>,
}

impl Drop for Build {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub(crate) fn start(world: &mut World) {
    if world.contains_resource::<Build>() {
        return crate::dialog::message(world, "Build and Restart", "A build is already running.");
    }
    crate::ui::show_console(world);
    match begin(world) {
        Ok(build) => world.insert_resource(build),
        Err(error) => console::report(world, format!("Could not start the build: {error}")),
    }
}

fn begin(world: &mut World) -> ProjectResult<Build> {
    let root = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0
        .clone();
    let custom = ProjectSettings::load(&root)?.build_command;
    let command = if custom.is_empty() {
        cargo_command(&program()?)?
    } else {
        custom
    };
    console::append_log(world, &format!("Running {}", command.join(" ")));
    let mut child = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (sender, output) = mpsc::channel();
    forward(child.stdout.take().unwrap(), sender.clone());
    forward(child.stderr.take().unwrap(), sender);
    Ok(Build {
        child,
        output: Mutex::new(output),
    })
}

/// The Cargo command that builds a program found in Cargo's target folder.
fn cargo_command(program: &Path) -> ProjectResult<Vec<String>> {
    let name = program
        .file_stem()
        .and_then(|name| name.to_str())
        .ok_or("The program has no name")?;
    let mut folders = program
        .ancestors()
        .skip(1)
        .filter_map(|folder| folder.file_name()?.to_str());
    let mut profile = folders.next();
    let mut kind = "--bin";
    if profile == Some("examples") {
        kind = "--example";
        profile = folders.next();
    }
    let mut command = vec!["cargo".to_owned(), "build".into(), kind.into(), name.into()];
    match profile {
        Some("debug") => {}
        Some(profile) => command.extend(["--profile".into(), profile.into()]),
        None => return Err("Set build_command in bevy-editor.ron".into()),
    }
    Ok(command)
}

fn forward(stream: impl Read + Send + 'static, output: Sender<String>) {
    thread::spawn(move || {
        for line in BufReader::new(stream).split(b'\n').map_while(Result::ok) {
            let line = String::from_utf8_lossy(&line).trim_end().to_owned();
            if output.send(line).is_err() {
                break;
            }
        }
    });
}

pub(crate) fn poll(world: &mut World) {
    let Some(mut build) = world.remove_resource::<Build>() else {
        return;
    };
    let mut lines = Vec::new();
    let done = loop {
        match build.output.get_mut().unwrap().try_recv() {
            Ok(line) => lines.push(line),
            Err(mpsc::TryRecvError::Empty) => break false,
            Err(mpsc::TryRecvError::Disconnected) => break true,
        }
    };
    for line in lines {
        console::append_log(world, &line);
    }
    if !done {
        world.insert_resource(build);
        return;
    }
    match build.child.wait() {
        Ok(status) if status.success() => {
            console::append_log(world, "Build finished. Restarting…");
            if let Err(error) = restart(world) {
                console::report(world, format!("Could not restart: {error}"));
            }
        }
        Ok(_) => console::report(world, "The build failed. The editor keeps running.".into()),
        Err(error) => console::report(world, format!("Could not finish the build: {error}")),
    }
}

fn restart(world: &mut World) -> ProjectResult<()> {
    crate::game_session::stop(world);
    crate::workspace::save_now(world)?;
    let resume = crate::scene_file::prepare_restart(world)?;
    let started = Command::new(program()?)
        .args(env::args_os().skip(1))
        .env(crate::scene_file::RESUME_ENV, resume)
        .spawn();
    if let Err(error) = started {
        crate::scene_file::cancel_restart(world);
        return Err(error.into());
    }
    world.write_message(AppExit::Success);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_command_follows_the_running_program() {
        let command = |path: &str| cargo_command(Path::new(path)).unwrap().join(" ");
        assert_eq!(command("/p/target/debug/game"), "cargo build --bin game");
        assert_eq!(
            command("/p/target/release/game"),
            "cargo build --bin game --profile release"
        );
        assert_eq!(
            command("/p/target/debug/examples/demo"),
            "cargo build --example demo"
        );
    }
}
