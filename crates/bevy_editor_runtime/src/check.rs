//! Finds problems in all scenes of a project, in the editor or from the command line.

use std::{
    io,
    path::{Path, PathBuf},
};

use bevy::{
    app::{PluginGroup, PluginGroupBuilder},
    prelude::*,
    render::{
        RenderPlugin,
        settings::{RenderCreation, WgpuSettings},
    },
    window::ExitCondition,
    winit::WinitPlugin,
};

use crate::{
    asset_file::AssetFile,
    compat::{MissingComponents, PathCollector},
    files::GameFiles,
    loader::SCENE_EXTENSION,
    overrides::InstanceOverrides,
    project::{PROJECT_ASSET_SOURCE, ProjectResult, ProjectSettings},
    scene::{attach_overrides, decode_with, register_scene_loader},
};

/// The command line argument that checks the project's scenes instead of starting the game.
pub const CHECK_ARGUMENT: &str = "--check-scenes";

pub struct SceneProblems {
    /// Relative to the project.
    pub path: PathBuf,
    pub problems: Vec<String>,
}

/// Reads every scene and asset file in the project. Returns the number of files and those with problems.
pub fn check_scenes(world: &World, root: &Path) -> io::Result<(usize, Vec<SceneProblems>)> {
    check_files(world, &GameFiles::folder(root))
}

pub fn check_files(world: &World, files: &GameFiles) -> io::Result<(usize, Vec<SceneProblems>)> {
    let settings = world
        .get_resource::<ProjectSettings>()
        .cloned()
        .unwrap_or_default();
    let registry = world.resource::<AppTypeRegistry>();
    let mut scenes = files.list()?;
    scenes.retain(|path| is_scene(path) || AssetFile::find(&registry.read(), path).is_some());
    let mut found = Vec::new();
    for path in &scenes {
        let bytes = files.read(path)?;
        let file = AssetFile::find(&registry.read(), path);
        let problems = if let Some(file) = file {
            check_asset(world, &file, files, &settings, &bytes)
        } else {
            check(world, files, &settings, &bytes)
        };
        if !problems.is_empty() {
            found.push(SceneProblems {
                path: path.clone(),
                problems,
            });
        }
    }
    Ok((scenes.len(), found))
}

fn check(
    world: &World,
    files: &GameFiles,
    settings: &ProjectSettings,
    bytes: &[u8],
) -> Vec<String> {
    let registry = world.resource::<AppTypeRegistry>();
    let mut paths = PathCollector::default();
    let mut scene = match decode_with(registry, bytes, &mut paths) {
        Ok(scene) => scene,
        Err(error) => return vec![error.to_string()],
    };
    let mut problems = Vec::new();
    if let Err(error) = attach_overrides(&mut scene, bytes, &registry.read()) {
        problems.push(error.to_string());
    }
    let overrides = scene
        .entities
        .iter()
        .flat_map(|entity| &entity.components)
        .filter_map(|value| value.try_downcast_ref::<InstanceOverrides>());
    for entry in overrides.flat_map(|data| &data.0) {
        // Only the paths are of interest. Missing fields show up in the editor.
        entry.read(&registry.read(), &mut paths);
    }
    for entity in &scene.entities {
        let name = entity
            .components
            .iter()
            .find_map(|value| value.try_downcast_ref::<Name>())
            .map_or_else(|| "unnamed".to_owned(), ToString::to_string);
        for missing in entity
            .components
            .iter()
            .filter_map(|value| value.try_downcast_ref::<MissingComponents>())
            .flat_map(|missing| &missing.0)
        {
            problems.push(format!(
                "Entity {} ({name}): cannot read {}: {}",
                entity.entity.to_bits(),
                missing.type_path,
                missing.problem
            ));
        }
    }
    problems.extend(missing_assets(files, settings, paths));
    problems
}

fn check_asset(
    world: &World,
    file: &AssetFile,
    files: &GameFiles,
    settings: &ProjectSettings,
    bytes: &[u8],
) -> Vec<String> {
    let mut paths = PathCollector::default();
    let registry = world.resource::<AppTypeRegistry>().read();
    match file.decode(&registry, bytes, &mut paths) {
        Ok(_) => missing_assets(files, settings, paths),
        Err(error) => vec![error],
    }
}

fn missing_assets(
    files: &GameFiles,
    settings: &ProjectSettings,
    mut paths: PathCollector,
) -> Vec<String> {
    let mut problems = Vec::new();
    paths.0.sort_by_key(ToString::to_string);
    paths.0.dedup();
    for path in paths.0 {
        let source = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
        if let Some(root) = settings.asset_roots.get(source)
            && !files.exists(&root.path.join(path.path()))
        {
            problems.push(format!("Missing asset {path}"));
        }
    }
    problems
}

pub fn is_scene(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == SCENE_EXTENSION)
}

/// Knows the project's types and assets, but has no window and uses no GPU.
pub fn headless_app(root: &Path, shared: impl Plugin) -> ProjectResult<App> {
    headless(&GameFiles::folder(root), shared)
}

fn headless(files: &GameFiles, shared: impl Plugin) -> ProjectResult<App> {
    let settings = ProjectSettings::load_from(files)?;
    let mut app = App::new();
    files.register_sources(&mut app, &settings);
    // Only the result is of interest.
    app.add_plugins(without_window().disable::<bevy::log::LogPlugin>());
    add_project(&mut app, settings, shared);
    Ok(app)
}

fn without_window() -> PluginGroupBuilder {
    DefaultPlugins
        .set(WindowPlugin {
            primary_window: None,
            exit_condition: ExitCondition::DontExit,
            ..default()
        })
        .set(RenderPlugin {
            render_creation: RenderCreation::Automatic(Box::new(WgpuSettings {
                backends: None,
                ..default()
            })),
            ..default()
        })
        .disable::<WinitPlugin>()
}

fn add_project(app: &mut App, settings: ProjectSettings, shared: impl Plugin) {
    register_scene_loader(app);
    app.register_type::<crate::TransformClip>()
        .insert_resource(settings)
        .add_plugins(shared);
    app.finish();
    app.cleanup();
}

/// Like [`headless_app`], and can process the assets for an exported game, unless the project turns
/// that off.
#[cfg(feature = "processing")]
pub fn export_app(
    root: &Path,
    shared: impl Plugin,
) -> ProjectResult<(App, Option<crate::processing::Processing>)> {
    use bevy::app::{TaskPoolOptions, TaskPoolPlugin, TaskPoolThreadAssignmentPolicy};

    use crate::processing::{Processing, export_folder};

    let settings = ProjectSettings::load(root)?;
    if !settings.process_assets {
        return Ok((headless_app(root, shared)?, None));
    }
    let mut app = App::new();
    let processing = Processing::new(&mut app, root, &settings, &export_folder(root))?
        .ok_or("Another export of this project is running.")?;
    let mut task_pool_options = TaskPoolOptions::default();
    // Files are processed in these threads, and nothing else runs.
    task_pool_options.io = TaskPoolThreadAssignmentPolicy {
        max_threads: usize::MAX,
        percent: 1.0,
        ..task_pool_options.io
    };
    let plugins = without_window()
        .set(Processing::asset_plugin())
        .set(TaskPoolPlugin { task_pool_options })
        .set(bevy::log::LogPlugin {
            filter: "off,bevy_asset=error,bevy_editor_runtime=warn".into(),
            ..default()
        });
    app.add_plugins(plugins);
    processing.clone().connect(&mut app);
    add_project(&mut app, settings, shared);
    Ok((app, Some(processing)))
}

/// Checks the scenes and prints the result if the program was started with `--check-scenes`.
/// Needs no window and no GPU. Exits with an error if a scene has problems.
pub fn check_from_command_line(root: &Path, shared: impl Plugin) -> Result<AppExit, impl Plugin> {
    if !std::env::args_os().any(|argument| argument.to_str() == Some(CHECK_ARGUMENT)) {
        return Err(shared);
    }
    let result = (|| -> ProjectResult<bool> {
        let (_, files) = crate::game::find_files(root)?;
        let app = headless(&files, shared)?;
        let (count, found) = check_files(app.world(), &files)?;
        for scene in &found {
            println!("{}", scene.path.display());
            for problem in &scene.problems {
                println!("  {problem}");
            }
        }
        println!(
            "Checked {count} scenes and asset files. {} have problems.",
            found.len()
        );
        Ok(found.is_empty())
    })();
    Ok(match result {
        Ok(true) => AppExit::Success,
        Ok(false) => AppExit::error(),
        Err(error) => {
            eprintln!("Could not check scenes: {error}");
            AppExit::error()
        }
    })
}
