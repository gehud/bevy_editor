//! **Project → Build and Restart**: compiles the project and continues in the new program with the
//! same scenes, unsaved edits and selection.

use std::{
    env, fs,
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
    /// Program files that were moved away for the build, with their paths before.
    moved: Vec<(PathBuf, PathBuf)>,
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
    let moved = if cfg!(windows) {
        move_program(&program()?)
    } else {
        Vec::new()
    };
    let child = Command::new(&command[0])
        .args(&command[1..])
        .current_dir(&root)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let mut child = match child {
        Ok(child) => child,
        Err(error) => {
            restore_program(&moved);
            return Err(error.into());
        }
    };
    let (sender, output) = mpsc::channel();
    forward(child.stdout.take().unwrap(), sender.clone());
    forward(child.stderr.take().unwrap(), sender);
    Ok(Build {
        child,
        output: Mutex::new(output),
        moved,
    })
}

/// The ending of program files that a build replaced. The next build deletes them.
const OLD: &str = "old-program";

/// Windows does not let the build overwrite a program that is running, but its file can be renamed.
/// Cargo keeps a second link to the file in another folder below the same one.
fn move_program(program: &Path) -> Vec<(PathBuf, PathBuf)> {
    let same = |path: &Path| {
        let (a, b) = (path.metadata().ok()?, program.metadata().ok()?);
        Some(a.is_file() && a.len() == b.len() && a.modified().ok()? == b.modified().ok()?)
    };
    let mut files = Vec::new();
    let mut folders: Vec<_> = program.parent().map(Path::to_owned).into_iter().collect();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if path.extension().is_some_and(|end| end == OLD) {
                // Fails while that program still runs.
                let _ = fs::remove_file(path);
            } else if path.extension() == program.extension() && same(&path) == Some(true) {
                files.push(path);
            }
        }
    }
    files
        .into_iter()
        .filter_map(|path| {
            let mut name = path.file_name()?.to_owned();
            name.push(format!(".{}.{OLD}", std::process::id()));
            let old = path.with_file_name(name);
            fs::rename(&path, &old).ok()?;
            Some((path, old))
        })
        .collect()
}

/// After a build that failed, the program must still exist, for example to play the game.
fn restore_program(moved: &[(PathBuf, PathBuf)]) {
    for (path, old) in moved {
        if !path.exists() {
            let _ = fs::rename(old, path);
        }
    }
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
        Ok(_) => {
            restore_program(&build.moved);
            console::report(world, "The build failed. The editor keeps running.".into());
        }
        Err(error) => console::report(world, format!("Could not finish the build: {error}")),
    }
}

fn restart(world: &mut World) -> ProjectResult<()> {
    crate::game_session::stop_now(world);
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

    /// Uses this test's own program, whose file is locked on Windows.
    #[test]
    fn a_running_program_makes_room_for_the_new_one() {
        let folder = tempfile::tempdir_in(env::current_exe().unwrap().parent().unwrap()).unwrap();
        let inner = folder.path().join("deps");
        fs::create_dir(&inner).unwrap();
        let program = folder.path().join("game.exe");
        let link = inner.join("game-1.exe");
        fs::hard_link(env::current_exe().unwrap(), &program).unwrap();
        fs::hard_link(&program, &link).unwrap();
        fs::write(inner.join("other.exe"), "other").unwrap();
        fs::write(inner.join(format!("game.exe.1.{OLD}")), "older").unwrap();

        let moved = move_program(&program);
        assert_eq!(moved.len(), 2);
        assert!(!program.exists() && !link.exists());
        assert!(inner.join("other.exe").exists());
        assert!(!inner.join(format!("game.exe.1.{OLD}")).exists());

        fs::write(&link, "new").unwrap();
        restore_program(&moved);
        assert_eq!(fs::read(&link).unwrap(), b"new");
        assert!(program.metadata().unwrap().len() > 3);
    }
}
