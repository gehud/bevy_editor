//! The program without a project: the start screen, and the commands `new`, `add` and `upgrade`.

use std::{
    env, fs,
    path::{Path, PathBuf},
    process::Command,
};

use bevy::{prelude::*, window::WindowResolution};
use serde::{Deserialize, Serialize};

use crate::{
    create::{self, Source, Template},
    process::Process,
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    workspace::state_dir,
};

/// Starts the start screen instead of the project, for **File → Projects**.
pub(crate) const PROJECTS_ARGUMENT: &str = "--projects";
/// Projects in the list.
const RECENT: usize = 20;

const HELP: &str = "\
Bevy Editor

bevy_editor                              open the start screen
bevy_editor new <folder> [--template T]  create a project: 3d, 2d or empty
bevy_editor add <folder>                 add the editor to an existing game
bevy_editor upgrade <folder>             give the files of an older project their current names
bevy_editor open <folder>                build a project and open it in the editor
bevy_editor --demo                       open the editor without a project
";

/// Runs the `bevy_editor` program: the start screen, or what the command line asks for.
pub fn run_standalone() -> AppExit {
    let arguments: Vec<String> = env::args().skip(1).collect();
    let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
    let result = match arguments.as_slice() {
        [] | [PROJECTS_ARGUMENT] => return start_screen(None),
        ["--demo"] => {
            return App::new().add_plugins(crate::EditorPlugin::default()).run();
        }
        ["new", folder] => new(folder, Template::default()),
        ["new", folder, "--template", template] => {
            Template::find(template).and_then(|template| new(folder, template))
        }
        ["add", folder] => Source::current()
            .and_then(|source| create::add(Path::new(folder), &source))
            .map(|left| println!("Added the editor to Cargo.toml.\n\n{left}")),
        ["upgrade", folder] => crate::upgrade::upgrade(Path::new(folder))
            .map(|report| println!("{}", report.join("\n"))),
        ["open", folder] => match project_folder(Path::new(folder)) {
            Ok(folder) => return start_screen(Some(folder)),
            Err(error) => Err(error),
        },
        ["help" | "--help" | "-h"] => {
            print!("{HELP}");
            Ok(())
        }
        _ => {
            eprint!("{HELP}");
            return AppExit::error();
        }
    };
    match result {
        Ok(()) => AppExit::Success,
        Err(error) => {
            eprintln!("{error}");
            AppExit::error()
        }
    }
}

fn new(folder: &str, template: Template) -> ProjectResult<()> {
    let folder = std::path::absolute(folder)?;
    create::create(&folder, template, &Source::current()?)?;
    println!(
        "Created {}. Open it in the editor:\n\n    cd {:?}\n    cargo run -- --editor",
        folder.display(),
        folder.display()
    );
    Ok(())
}

pub(crate) fn start_screen(open: Option<PathBuf>) -> AppExit {
    let mut app = App::new();
    app.add_plugins(DefaultPlugins.set(WindowPlugin {
        primary_window: Some(Window {
            title: "Bevy Editor".into(),
            resolution: WindowResolution::new(980, 640),
            decorations: false,
            ..default()
        }),
        ..default()
    }));
    crate::assets::embed(&mut app);
    app.add_plugins((crate::ui::start::StartUiPlugin, crate::dev::DevPlugin));
    if let Some(folder) = open {
        app.add_systems(PostStartup, move |world: &mut World| {
            begin(world, &folder);
        });
    }
    app.run()
}

/// Opens the start screen in a program of its own.
pub(crate) fn show_projects(world: &mut World) {
    let started = crate::rebuild::program()
        .and_then(|program| Ok(Command::new(program).arg(PROJECTS_ARGUMENT).spawn()?));
    if let Err(error) = started {
        crate::dialog::message(world, "Projects", error.to_string());
    }
}

/// The projects that were opened before, the last one first.
#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Recent {
    pub projects: Vec<PathBuf>,
}

impl Recent {
    pub fn load() -> Self {
        Self::load_file(&state_dir().join("projects.ron"))
    }

    fn load_file(path: &Path) -> Self {
        // The list is not worth a message if it cannot be read.
        fs::read(path)
            .ok()
            .and_then(|bytes| ron::de::from_bytes(&bytes).ok())
            .unwrap_or_default()
    }

    fn change(path: &Path, change: impl FnOnce(&mut Vec<PathBuf>)) -> ProjectResult<()> {
        let mut recent = Self::load_file(path);
        change(&mut recent.projects);
        recent.projects.truncate(RECENT);
        save_settings(path, &recent)
    }

    /// Puts a project at the top of the list.
    pub fn add(project: &Path) -> ProjectResult<()> {
        Self::change(&state_dir().join("projects.ron"), |projects| {
            projects.retain(|path| path != project);
            projects.insert(0, project.to_owned());
        })
    }

    pub fn remove(project: &Path) -> ProjectResult<()> {
        Self::change(&state_dir().join("projects.ron"), |projects| {
            projects.retain(|path| path != project);
        })
    }
}

/// Checks that a folder is a project that the editor can open.
pub(crate) fn project_folder(folder: &Path) -> ProjectResult<PathBuf> {
    // Not `canonicalize`: Cargo has trouble with the paths it returns on Windows.
    let folder = std::path::absolute(folder)?;
    if !folder.join("Cargo.toml").is_file() {
        return Err(format!("{} has no Cargo.toml", folder.display()).into());
    }
    if !folder.join(PROJECT_FILE).is_file() {
        return Err(format!(
            "{} has no {PROJECT_FILE}. Add the editor to this game first, with the command\n\n\
             bevy_editor add {:?}",
            folder.display(),
            folder.display()
        )
        .into());
    }
    Ok(folder)
}

/// A project that is being built, to be opened afterwards.
#[derive(Resource)]
pub(crate) struct Opening {
    pub folder: PathBuf,
    process: Process,
    pub output: Vec<String>,
}

/// Cargo, for a project of its own. The variables that the running Cargo set do not apply there.
fn cargo(folder: &Path) -> Command {
    let mut command = Command::new("cargo");
    command.current_dir(folder).env_remove("RUSTUP_TOOLCHAIN");
    command
}

/// Whether the editor is a feature of the project that has to be turned on.
fn features(folder: &Path) -> Vec<&'static str> {
    let has_feature = fs::read_to_string(folder.join("Cargo.toml"))
        .ok()
        .and_then(|text| text.parse::<toml_edit::DocumentMut>().ok())
        .is_some_and(|manifest| {
            manifest
                .get("features")
                .is_some_and(|features| features.get("editor").is_some())
        });
    if has_feature {
        vec!["--features", "editor"]
    } else {
        Vec::new()
    }
}

/// Builds the project, then opens it.
pub(crate) fn begin(world: &mut World, folder: &Path) {
    let start = || -> ProjectResult<Opening> {
        let folder = project_folder(folder)?;
        let custom = ProjectSettings::load(&folder)?.build_command;
        let mut command = cargo(&folder);
        if let Some((program, arguments)) = custom.split_first() {
            command = Command::new(program);
            command.current_dir(&folder).args(arguments);
        } else {
            command.arg("build").args(features(&folder));
        }
        let process = Process::start(&mut command).map_err(cargo_error)?;
        Ok(Opening {
            folder,
            process,
            output: Vec::new(),
        })
    };
    match start() {
        Ok(opening) => world.insert_resource(opening),
        Err(error) => crate::dialog::message(world, "Open Project", error.to_string()),
    }
}

fn cargo_error(error: std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::NotFound {
        "Cargo was not found. Install Rust from https://rustup.rs, then start the editor again."
            .into()
    } else {
        format!("Could not start Cargo: {error}")
    }
}

pub(crate) fn poll(world: &mut World) {
    let Some(mut opening) = world.get_resource_mut::<Opening>() else {
        return;
    };
    let (lines, result) = opening.bypass_change_detection().process.read();
    if !lines.is_empty() {
        opening.output.extend(lines);
    }
    let Some(result) = result else {
        return;
    };
    let Some(opening) = world.remove_resource::<Opening>() else {
        return;
    };
    let failed = match result {
        Ok(status) if status.success() => cargo(&opening.folder)
            .arg("run")
            .args(features(&opening.folder))
            .args(["--", "--editor"])
            .spawn()
            .err()
            .map(cargo_error),
        Ok(_) => {
            let errors = first_errors(&opening.output);
            Some(format!("The project does not compile.\n\n{errors}"))
        }
        Err(error) => Some(error.to_string()),
    };
    match failed {
        Some(error) => crate::dialog::message(world, "Open Project", error),
        None => {
            world.write_message(AppExit::Success);
        }
    }
}

/// The part of a failed build's output that is worth showing.
fn first_errors(output: &[String]) -> String {
    let start = output
        .iter()
        .position(|line| line.starts_with("error"))
        .unwrap_or(output.len().saturating_sub(20));
    let mut lines = output[start..].to_vec();
    lines.truncate(40);
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recent_projects_are_listed_once_and_last_first() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("projects.ron");
        for project in ["a", "b", "a"] {
            Recent::change(&path, |projects| {
                projects.retain(|path| path != Path::new(project));
                projects.insert(0, project.into());
            })
            .unwrap();
        }
        assert_eq!(
            Recent::load_file(&path).projects,
            [PathBuf::from("a"), PathBuf::from("b")]
        );
        Recent::change(&path, |projects| {
            *projects = (0..50).map(|index| index.to_string().into()).collect();
        })
        .unwrap();
        assert_eq!(Recent::load_file(&path).projects.len(), RECENT);
        fs::write(&path, "nonsense").unwrap();
        assert!(Recent::load_file(&path).projects.is_empty());
    }

    #[test]
    fn a_failed_build_shows_its_first_error() {
        let output = [
            "Compiling a",
            "error[E0425]: cannot find",
            " --> src/main.rs",
            "help",
        ];
        let output = output.map(str::to_owned);
        assert!(first_errors(&output).starts_with("error[E0425]"));
        assert_eq!(first_errors(&output[..1]), "Compiling a");
        assert_eq!(first_errors(&[]), "");
    }

    #[test]
    fn only_projects_can_be_opened() {
        let folder = tempfile::tempdir().unwrap();
        assert!(project_folder(folder.path()).is_err());
        fs::write(folder.path().join("Cargo.toml"), "[features]\neditor = []").unwrap();
        assert!(project_folder(folder.path()).is_err());
        fs::write(folder.path().join(PROJECT_FILE), "()").unwrap();
        assert!(project_folder(folder.path()).is_ok());
        assert_eq!(features(folder.path()), ["--features", "editor"]);
    }
}
