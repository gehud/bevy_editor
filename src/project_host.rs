//! Build project hosts on a worker and replace the running editor only after a successful build.

use std::{
    collections::BTreeMap,
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant, SystemTime},
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};

use crate::{
    EditorPlugin, ProjectRoot,
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    scene_file::{confirm_exit, finish_exit},
    workspace,
};

const STOCK: &str = "BEVY_EDITOR_STOCK";
const RECENTS: &str = "recent-projects.ron";

/// Entry point for the stock editor. The first argument may be a project directory.
pub fn run_editor() {
    let stock = env::var_os(STOCK).is_some();
    let root = env::args_os().nth(1).map(PathBuf::from).or_else(|| {
        (!stock)
            .then(|| recent_projects().into_iter().find(|root| root.is_dir()))
            .flatten()
    });
    run(root, stock, false, |_, _| {});
}

/// Entry point for a project's editor binary. Register types, loaders and authored assets in
/// `configure`. Source registration before the editor's AssetPlugin is handled by project settings.
pub fn run_project_editor(default_root: impl AsRef<Path>, configure: impl FnOnce(&mut App, &Path)) {
    let stock = env::var_os(STOCK).is_some();
    let root = env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| default_root.as_ref().to_owned());
    run(Some(root), stock, !stock, configure);
}

fn run(
    root: Option<PathBuf>,
    stock: bool,
    integrated: bool,
    configure: impl FnOnce(&mut App, &Path),
) {
    let root = root.map(|path| path.canonicalize().unwrap_or(path));
    let mut app = App::new();
    let pending = (!stock && !integrated)
        .then_some(root.as_deref())
        .flatten()
        .filter(|root| {
            ProjectSettings::load(root).is_ok_and(|settings| !settings.editor_target.is_empty())
        })
        .map(Path::to_owned);
    // A launcher awaiting a typed host has a separate, temporary workspace.
    app.insert_resource(LaunchContext {
        integrated,
        waiting: pending.is_some(),
    });
    app.add_plugins(EditorPlugin {
        demo_scene: root.is_none(),
        project: root.clone(),
    });
    if let Some(root) = root {
        if integrated {
            configure(&mut app, &root);
        }
        if pending.is_none() {
            remember(app.world_mut(), &root);
        }
    }
    if let Some(root) = pending {
        app.add_systems(Startup, move |world: &mut World| {
            crate::ui::project_menu::show_console(world);
            request_open(world, root.clone());
        });
    }
    app.run();
}

#[derive(Resource)]
pub(crate) struct LaunchContext {
    pub integrated: bool,
    pub waiting: bool,
}

#[derive(Resource, Default)]
pub(crate) struct BuildStatus {
    pub text: String,
    build: Option<Task<BuildResult>>,
    ready: Option<Launch>,
    watch: Option<Task<SourceStamps>>,
    stamps: Option<SourceStamps>,
    next_scan: Option<Instant>,
}

impl BuildStatus {
    pub fn building(&self) -> bool {
        self.build.is_some()
    }
}

pub(crate) fn report(world: &mut World, message: String) {
    warn!("{message}");
    append_log(world, &message);
}

pub(crate) fn append_log(world: &mut World, message: &str) {
    if message.is_empty() {
        return;
    }
    const LIMIT: usize = 64 * 1024;
    let mut status = world.resource_mut::<BuildStatus>();
    status.text.push_str(message);
    status.text.push('\n');
    if status.text.len() > LIMIT {
        let start = status.text.ceil_char_boundary(status.text.len() - LIMIT);
        status.text.drain(..start);
    }
}

pub(crate) fn recent_projects() -> Vec<PathBuf> {
    fs::read(workspace::state_dir().join(RECENTS))
        .ok()
        .and_then(|bytes| ron::de::from_bytes(&bytes).ok())
        .unwrap_or_default()
}

fn remember(world: &mut World, root: &Path) {
    if !root.is_dir() {
        return;
    }
    let mut recent = recent_projects();
    recent.retain(|path| path != root);
    recent.insert(0, root.to_owned());
    recent.truncate(8);
    if let Err(err) = save_settings(&workspace::state_dir().join(RECENTS), &recent) {
        report(world, format!("Could not update recent projects: {err}"));
    }
}

pub(crate) fn request_open(world: &mut World, root: PathBuf) {
    let result = (|| {
        let root = root.canonicalize()?;
        if !root.is_dir() {
            return Err("Choose a project directory.".into());
        }
        let settings = ProjectSettings::load(&root)?;
        if settings.editor_target.is_empty() {
            launch(
                world,
                Launch {
                    root,
                    artifact: None,
                },
            )?;
        } else {
            begin(world, root, settings, true);
        }
        Ok(())
    })();
    if let Err(err) = result as ProjectResult<()> {
        report(world, format!("Could not open project: {err}"));
    }
}

pub(crate) fn rebuild(world: &mut World) {
    let Some(root) = world
        .get_resource::<ProjectRoot>()
        .map(|root| root.0.clone())
    else {
        return;
    };
    match ProjectSettings::load(&root) {
        Ok(settings) if !settings.editor_target.is_empty() => begin(world, root, settings, true),
        Ok(_) => report(
            world,
            "Set an editor target in Project Settings to build a host.".into(),
        ),
        Err(err) => report(world, format!("Could not read project settings: {err}")),
    }
}

fn begin(world: &mut World, root: PathBuf, settings: ProjectSettings, restart: bool) {
    let mut status = world.resource_mut::<BuildStatus>();
    if status.build.is_some() {
        report(world, "A project host build is already running.".into());
        return;
    }
    let message = format!(
        "Building {} for {}…",
        settings.editor_target,
        root.display()
    );
    status.ready = None;
    status.build = Some(IoTaskPool::get().spawn(async move {
        let (artifact, log) = build(&root, &settings);
        BuildResult {
            root,
            artifact,
            log,
            restart,
        }
    }));
    append_log(world, &message);
}

struct BuildResult {
    root: PathBuf,
    artifact: ProjectResult<Artifact>,
    log: String,
    restart: bool,
}

struct Launch {
    root: PathBuf,
    artifact: Option<Artifact>,
}

pub(crate) struct Artifact {
    pub executable: PathBuf,
    pub dynamic_bevy: bool,
    library_path: std::ffi::OsString,
}

impl Artifact {
    pub(crate) fn command(&self) -> Command {
        let mut command = Command::new(&self.executable);
        command.env(library_path_variable(), &self.library_path);
        command
    }
}

fn library_path_variable() -> &'static str {
    if cfg!(windows) {
        "PATH"
    } else if cfg!(target_os = "macos") {
        "DYLD_FALLBACK_LIBRARY_PATH"
    } else {
        "LD_LIBRARY_PATH"
    }
}

fn build(root: &Path, settings: &ProjectSettings) -> (ProjectResult<Artifact>, String) {
    build_binary(
        root,
        &settings.package,
        &settings.editor_target,
        &settings.editor_features,
        &[],
    )
}

pub(crate) fn build_binary(
    root: &Path,
    package: &str,
    binary: &str,
    features: &[String],
    options: &[&str],
) -> (ProjectResult<Artifact>, String) {
    let mut log = String::new();
    let result = (|| {
        let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
        let mut command = Command::new(cargo);
        command.current_dir(root).args([
            "build",
            "--message-format=json",
            "--package",
            package,
            "--bin",
            binary,
        ]);
        command.args(options);
        if !features.is_empty() {
            command.arg("--features").arg(features.join(","));
        }
        let output = command.output()?;
        log.push_str(&String::from_utf8_lossy(&output.stderr));
        let mut executable = None;
        let mut dynamic_bevy = false;
        for line in output.stdout.split(|byte| *byte == b'\n') {
            let Ok(message) = serde_json::from_slice::<serde_json::Value>(line) else {
                continue;
            };
            match message["reason"].as_str() {
                Some("compiler-message") => {
                    if let Some(diagnostic) = message["message"]["rendered"].as_str() {
                        log.push_str(diagnostic);
                    }
                }
                Some("compiler-artifact")
                    if message["target"]["name"].as_str() == Some("bevy_dylib") =>
                {
                    dynamic_bevy = true;
                }
                Some("compiler-artifact")
                    if message["target"]["name"].as_str() == Some(binary)
                        && let Some(path) = message["executable"].as_str() =>
                {
                    executable = Some(PathBuf::from(path));
                }
                _ => {}
            }
        }
        if !output.status.success() {
            return Err(format!("Cargo failed ({})", output.status).into());
        }
        let executable =
            executable.ok_or("Cargo produced no executable for the selected binary")?;
        let target = executable
            .parent()
            .ok_or("Cargo executable has no parent")?;
        let mut paths = vec![target.join("deps"), target.to_owned()];
        let rustc = env::var_os("RUSTC").unwrap_or_else(|| "rustc".into());
        if let Ok(output) = Command::new(rustc)
            .current_dir(root)
            .args(["--print", "target-libdir"])
            .output()
            && output.status.success()
        {
            paths.push(PathBuf::from(
                String::from_utf8_lossy(&output.stdout).trim(),
            ));
        }
        paths.extend(env::split_paths(
            &env::var_os(library_path_variable()).unwrap_or_default(),
        ));
        Ok(Artifact {
            executable,
            dynamic_bevy,
            library_path: env::join_paths(paths)?,
        })
    })();
    (result, log)
}

pub(crate) fn restart_ready(world: &mut World) {
    let ready = world.resource_mut::<BuildStatus>().ready.take();
    if let Some(ready) = ready
        && let Err(err) = launch(world, ready)
    {
        report(world, format!("Could not restart the editor: {err}"));
    }
}

fn launch(world: &mut World, launch: Launch) -> ProjectResult<()> {
    if !confirm_exit(world) {
        world.resource_mut::<BuildStatus>().ready = Some(launch);
        return Ok(());
    }
    workspace::save_now(world)?;
    let mut child = if let Some(artifact) = &launch.artifact {
        let mut command = artifact.command();
        command.env_remove(STOCK);
        command
    } else {
        let mut command = Command::new(env::current_exe()?);
        command.env(STOCK, "1");
        command
    };
    child
        .current_dir(&launch.root)
        .env(
            "BEVY_EDITOR_STATE_DIR",
            std::path::absolute(workspace::state_dir())?,
        )
        .arg(&launch.root)
        .spawn()?;
    finish_exit(world);
    Ok(())
}

pub(crate) fn poll(world: &mut World) {
    let result = world
        .resource_mut::<BuildStatus>()
        .build
        .as_mut()
        .and_then(check_ready);
    if let Some(result) = result {
        world.resource_mut::<BuildStatus>().build = None;
        append_log(world, &result.log);
        match result.artifact {
            Ok(artifact) => {
                append_log(
                    world,
                    "Host built. Choose Project → Restart with Built Host to reopen it.",
                );
                world.resource_mut::<BuildStatus>().ready = Some(Launch {
                    root: result.root,
                    artifact: Some(artifact),
                });
                if result.restart {
                    restart_ready(world);
                }
            }
            Err(err) => {
                report(world, format!("Host build failed: {err}"));
                crate::ui::project_menu::show_console(world);
            }
        }
    }
    if !world
        .get_resource::<LaunchContext>()
        .is_some_and(|context| context.integrated)
        || world.resource::<BuildStatus>().build.is_some()
    {
        return;
    }
    let Some(root) = world
        .get_resource::<ProjectRoot>()
        .map(|root| root.0.clone())
    else {
        return;
    };
    let mut state = world.resource_mut::<BuildStatus>();
    if let Some(stamps) = state.watch.as_mut().and_then(check_ready) {
        state.watch = None;
        let changed = state
            .stamps
            .replace(stamps)
            .is_some_and(|old| Some(&old) != state.stamps.as_ref());
        if changed
            && let Ok(settings) = ProjectSettings::load(&root)
            && !settings.editor_target.is_empty()
        {
            begin(world, root, settings, false);
            return;
        }
    }
    let now = Instant::now();
    if state.watch.is_none() && state.next_scan.is_none_or(|deadline| now >= deadline) {
        state.next_scan = Some(now + Duration::from_secs(2));
        state.watch = Some(IoTaskPool::get().spawn(async move {
            let mut stamps = SourceStamps::new();
            scan_sources(&root, &mut stamps);
            stamps
        }));
    }
}

type SourceStamps = BTreeMap<PathBuf, (SystemTime, u64)>;

fn scan_sources(root: &Path, stamps: &mut SourceStamps) {
    let Ok(entries) = fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_dir() {
            if ![".git", "target", "assets"]
                .iter()
                .any(|name| entry.file_name() == *name)
            {
                scan_sources(&path, stamps);
            }
        } else if kind.is_file()
            && (path.extension().is_some_and(|ext| ext == "rs")
                || entry.file_name() == "Cargo.toml")
            && let Ok(meta) = entry.metadata()
            && let Ok(modified) = meta.modified()
        {
            stamps.insert(path, (modified, meta.len()));
        }
    }
}

pub(crate) fn create_project(root: &Path) -> ProjectResult<()> {
    if root.exists() && fs::read_dir(root)?.next().is_some() {
        return Err("Choose an empty directory for the new project.".into());
    }
    let name = root
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or("The project needs a folder name")?;
    let package: String = name
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect();
    let package = format!("game_{package}");
    let library = package.clone();
    let editor = toml_path(Path::new(env!("CARGO_MANIFEST_DIR")))?;
    let bevy = toml_path(&Path::new(env!("CARGO_MANIFEST_DIR")).join("bevy"))?;
    let manifest = format!(
        r#"[package]
name = "{package}"
version = "0.1.0"
edition = "2024"
default-run = "{package}"

[features]
editor = ["bevy_editor/dev"]

[dependencies]
bevy = {{ path = {bevy} }}
bevy_editor = {{ path = {editor}, default-features = false }}

[[bin]]
name = "editor"
path = "src/bin/editor.rs"
required-features = ["editor"]

[workspace]
"#
    );
    fs::create_dir_all(root.join("src/bin"))?;
    fs::create_dir_all(root.join("assets/scenes"))?;
    write_new(&root.join("Cargo.toml"), &manifest)?;
    write_new(
        &root.join("src/lib.rs"),
        r#"use bevy::prelude::*;

pub struct GameRegistrations;
impl Plugin for GameRegistrations {
    fn build(&self, _app: &mut App) {}
}

pub struct Gameplay;
impl Plugin for Gameplay {
    fn build(&self, _app: &mut App) {}
}
"#,
    )?;
    write_new(
        &root.join("src/main.rs"),
        &format!(
            r#"use bevy::prelude::*;
use {library}::{{GameRegistrations, Gameplay}};

fn main() -> Result<AppExit, Box<dyn std::error::Error + Send + Sync>> {{
    let mut app = App::new();
    bevy_editor::game_runtime::configure_game(&mut app, env!("CARGO_MANIFEST_DIR"))?;
    Ok(app.add_plugins((GameRegistrations, Gameplay)).run())
}}
"#
        ),
    )?;
    write_new(
        &root.join("src/bin/editor.rs"),
        &format!(
            r#"fn main() {{
    bevy_editor::run_project_editor(env!("CARGO_MANIFEST_DIR"), |app, _root| {{
        app.add_plugins({library}::GameRegistrations);
    }});
}}
"#
        ),
    )?;
    write_new(
        &root.join("assets/scenes/main.scn.ron"),
        "(resources: {}, entities: {})\n",
    )?;
    write_new(&root.join(".gitignore"), "/target\n")?;
    save_settings(
        &root.join(PROJECT_FILE),
        &ProjectSettings {
            package: package.clone(),
            game_target: package,
            editor_target: "editor".into(),
            editor_features: vec!["editor".into()],
            startup_scene: Some("assets/scenes/main.scn.ron".into()),
            ..default()
        },
    )
}

fn write_new(path: &Path, text: &str) -> io::Result<()> {
    use std::io::Write;
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(text.as_bytes())
}

fn toml_path(path: &Path) -> ProjectResult<String> {
    Ok(serde_json::to_string(
        path.to_str()
            .ok_or("The editor source path must be UTF-8")?,
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cargo_failure_reports_source_and_preserves_saved_scene() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("test-project");
        create_project(&root).unwrap();
        let scene = root.join("assets/scenes/main.scn.ron");
        let saved = fs::read(&scene).unwrap();
        let mut settings = ProjectSettings::load(&root).unwrap();

        // Reuse the scaffold's configuration with a tiny host so the test does not compile Bevy.
        let binary = root.join("src/bin/editor.rs");
        fs::write(
            root.join("Cargo.toml"),
            format!(
                "[package]\nname = {:?}\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
                settings.package,
            ),
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), "").unwrap();
        fs::remove_file(root.join("src/main.rs")).unwrap();
        settings.editor_features.clear();

        fs::write(&binary, "fn main() { unknown_game_registration(); }").unwrap();
        let (artifact, log) = build(&root, &settings);
        assert!(artifact.is_err());
        assert!(log.contains("unknown_game_registration"));
        assert!(log.replace('\\', "/").contains("src/bin/editor.rs"));
        assert_eq!(fs::read(&scene).unwrap(), saved);

        fs::write(&binary, "fn main() {}").unwrap();
        let (artifact, log) = build(&root, &settings);
        assert!(
            artifact
                .unwrap_or_else(|error| panic!("{error}\n{log}"))
                .executable
                .is_file()
        );
        assert_eq!(fs::read(&scene).unwrap(), saved);
    }
}
