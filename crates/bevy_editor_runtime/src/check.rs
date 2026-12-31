//! Finds problems in all scenes of a project, in the editor or from the command line.

use std::{
    fs, io,
    path::{Path, PathBuf},
};

use bevy::{
    app::PluginGroup,
    prelude::*,
    reflect::TypeRegistry,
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
    overrides::InstanceOverrides,
    project::{
        PROJECT_ASSET_SOURCE, ProjectResult, ProjectSettings, is_other_project,
        register_asset_sources,
    },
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
    let settings = world
        .get_resource::<ProjectSettings>()
        .cloned()
        .unwrap_or_default();
    let mut scenes = Vec::new();
    let registry = world.resource::<AppTypeRegistry>();
    find_scenes(root, &registry.read(), &mut scenes)?;
    scenes.sort();
    let mut found = Vec::new();
    for path in &scenes {
        let bytes = fs::read(path)?;
        let file = AssetFile::find(&registry.read(), path);
        let problems = if let Some(file) = file {
            check_asset(world, &file, root, &settings, &bytes)
        } else {
            check(world, root, &settings, &bytes)
        };
        if !problems.is_empty() {
            found.push(SceneProblems {
                path: path.strip_prefix(root).unwrap_or(path).to_owned(),
                problems,
            });
        }
    }
    Ok((scenes.len(), found))
}

fn check(world: &World, root: &Path, settings: &ProjectSettings, bytes: &[u8]) -> Vec<String> {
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
    problems.extend(missing_assets(root, settings, paths));
    problems
}

fn check_asset(
    world: &World,
    file: &AssetFile,
    root: &Path,
    settings: &ProjectSettings,
    bytes: &[u8],
) -> Vec<String> {
    let mut paths = PathCollector::default();
    let registry = world.resource::<AppTypeRegistry>().read();
    match file.decode(&registry, bytes, &mut paths) {
        Ok(_) => missing_assets(root, settings, paths),
        Err(error) => vec![error],
    }
}

fn missing_assets(
    root: &Path,
    settings: &ProjectSettings,
    mut paths: PathCollector,
) -> Vec<String> {
    let mut problems = Vec::new();
    paths.0.sort_by_key(ToString::to_string);
    paths.0.dedup();
    for path in paths.0 {
        let source = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
        if let Some(folder) = settings.asset_roots.get(source)
            && !root.join(folder).join(path.path()).is_file()
        {
            problems.push(format!("Missing asset {path}"));
        }
    }
    problems
}

fn find_scenes(
    folder: &Path,
    registry: &TypeRegistry,
    scenes: &mut Vec<PathBuf>,
) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let kind = entry.file_type()?;
        if kind.is_dir()
            && !name.starts_with('.')
            && name != "target"
            && !is_other_project(&entry.path())
        {
            find_scenes(&entry.path(), registry, scenes)?;
        } else if kind.is_file()
            && (name.ends_with(".scn.ron")
                || name.ends_with(".scn")
                || AssetFile::find(registry, Path::new(&*name)).is_some())
        {
            scenes.push(entry.path());
        }
    }
    Ok(())
}

/// Knows the project's types and assets, but has no window and uses no GPU.
pub fn headless_app(root: &Path, shared: impl Plugin) -> ProjectResult<App> {
    let settings = ProjectSettings::load(root)?;
    let mut app = App::new();
    register_asset_sources(&mut app, root, &settings);
    let assets = root.join(&settings.asset_roots[PROJECT_ASSET_SOURCE]);
    app.add_plugins(
        DefaultPlugins
            .set(AssetPlugin {
                file_path: assets.to_string_lossy().into_owned(),
                ..default()
            })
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
            // Only the result is of interest.
            .disable::<bevy::log::LogPlugin>(),
    );
    register_scene_loader(&mut app);
    app.register_type::<crate::TransformClip>()
        .insert_resource(settings)
        .add_plugins(shared);
    app.finish();
    app.cleanup();
    Ok(app)
}

/// Checks the scenes and prints the result if the program was started with `--check-scenes`.
/// Needs no window and no GPU. Exits with an error if a scene has problems.
pub fn check_from_command_line(root: &Path, shared: impl Plugin) -> Result<AppExit, impl Plugin> {
    if !std::env::args_os().any(|argument| argument.to_str() == Some(CHECK_ARGUMENT)) {
        return Err(shared);
    }
    let result = (|| -> ProjectResult<bool> {
        let root = crate::game::find_root(root)?;
        let app = headless_app(&root, shared)?;
        let (count, found) = check_scenes(app.world(), &root)?;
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
