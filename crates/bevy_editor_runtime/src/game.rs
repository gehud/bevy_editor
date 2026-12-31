//! Scene loading and session support for a project's game runtime.

use std::{
    env,
    path::{Path, PathBuf},
};

use bevy::{
    app::{MainScheduleOrder, SceneSpawnerSystems},
    ecs::schedule::ScheduleLabel,
    prelude::*,
};

use crate::{
    animation,
    files::GameFiles,
    instance, overrides,
    project::{ProjectResult, ProjectSettings},
    scene, session,
};

pub const PROJECT_ENV: &str = "BEVY_EDITOR_GAME_PROJECT";
/// Set this environment variable to a `.png` path to have the game save a picture of its window
/// after two seconds and exit.
const SCREENSHOT_ENV: &str = "BEVY_EDITOR_GAME_SCREENSHOT";
/// The width and height of the window for the picture, such as `1280x720`.
const SCREENSHOT_SIZE_ENV: &str = "BEVY_EDITOR_GAME_SCREENSHOT_SIZE";

#[derive(Resource)]
pub(crate) struct SceneLoadFailed;

/// Gameplay systems in this schedule run once per frame, except while the editor pauses the game.
/// Fixed-timestep gameplay can also use Bevy's FixedUpdate schedule.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GameUpdate;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct RunGameUpdate;

fn run_game_update(world: &mut World) {
    let paused = world
        .get_resource::<session::Pause>()
        .is_some_and(session::Pause::skips_frame);
    if !paused && !world.contains_resource::<SceneLoadFailed>() {
        world.run_schedule(GameUpdate);
    }
}

fn take_screenshot(
    time: Res<Time<Real>>,
    mut windows: Query<&mut Window>,
    mut state: Local<u8>,
    mut commands: Commands,
    mut exit: MessageWriter<AppExit>,
) {
    use bevy::render::view::screenshot::{Screenshot, save_to_disk};

    let Some(path) = env::var_os(SCREENSHOT_ENV) else {
        return;
    };
    match *state {
        0 => {
            let size = env::var(SCREENSHOT_SIZE_ENV).unwrap_or_default();
            if let Some((width, height)) = size.split_once('x')
                && let (Ok(width), Ok(height)) = (width.parse(), height.parse())
            {
                for mut window in &mut windows {
                    window.resolution.set(width, height);
                }
            }
            *state = 1;
        }
        1 if time.elapsed_secs() > 2.0 => {
            commands
                .spawn(Screenshot::primary_window())
                .observe(save_to_disk(PathBuf::from(path)));
            *state = 2;
        }
        2 if time.elapsed_secs() > 3.0 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}

/// The folder with the files of an exported game: next to the program, or in the resources of an app
/// on macOS.
fn installed_root(program: &Path) -> Option<PathBuf> {
    let folder = program.parent()?;
    [folder.to_owned(), folder.with_file_name("Resources")]
        .into_iter()
        .find(|folder| GameFiles::is_exported(folder))
}

/// The folder to load the game from, and the files in it. `project` is the one of the source code.
pub(crate) fn find_files(project: &Path) -> std::io::Result<(PathBuf, GameFiles)> {
    let program = env::current_exe()?;
    if env::var_os(PROJECT_ENV).is_none() {
        let embedded = || program.parent().filter(|_| GameFiles::has_embedded());
        let folder = installed_root(&program).or_else(|| embedded().map(Path::to_owned));
        if let Some(folder) = folder {
            let folder = folder.canonicalize()?;
            let files = GameFiles::exported(&folder)?;
            return Ok((folder, files));
        }
    }
    let folder = env::var_os(PROJECT_ENV)
        .map_or_else(|| project.to_owned(), PathBuf::from)
        .canonicalize()?;
    let files = GameFiles::folder(&folder);
    Ok((folder, files))
}

/// Also registers the asset folders. A game that runs without the editor processes its assets itself.
#[cfg_attr(
    not(feature = "processing"),
    expect(unused_variables, reason = "only needed to process assets")
)]
fn add_default_plugins(
    app: &mut App,
    root: &Path,
    files: &GameFiles,
    settings: &ProjectSettings,
) -> ProjectResult<()> {
    #[cfg(feature = "processing")]
    if settings.process_assets
        && let Some(processing) =
            crate::processing::Processing::for_development(app, root, settings)?
    {
        app.add_plugins(DefaultPlugins.set(crate::processing::Processing::asset_plugin()));
        processing.connect(app);
        return Ok(());
    }
    files.register_sources(app, settings);
    app.add_plugins(DefaultPlugins);
    Ok(())
}

/// Installs Bevy's default plugins, the project's asset mappings and the startup scene.
/// Register the game's reflected types, loaders, camera and gameplay on the app after calling
/// this function. The startup scene loads after Startup, so procedural handles can be populated
/// there.
pub fn configure_game(app: &mut App, root: impl AsRef<Path>) -> ProjectResult<()> {
    let (root, files) = find_files(root.as_ref())?;
    let settings = ProjectSettings::load_from(&files)?;
    let scene = env::var_os(session::SCENE_ENV)
        .map(PathBuf::from)
        .or_else(|| settings.startup_scene.clone())
        .ok_or("Set a startup scene in bevy-editor.ron")?;

    add_default_plugins(app, &root, &files, &settings)?;
    scene::register_scene_loader(app);
    if settings.mipmaps {
        crate::mipmaps::add_systems(app);
    }
    app.insert_resource(settings);
    crate::environment::add_systems::<()>(app);
    crate::clip::add_systems(app);
    crate::animator::add_systems(app);
    crate::sprites::add_systems(app);
    crate::state_colors::add_systems(app);
    crate::tilemap::add_systems(app);
    app.add_systems(GameUpdate, crate::sprites::play_sprites);
    app.add_systems(Startup, crate::primitives::register);
    app.register_type::<animation::TransformClip>()
        .add_systems(GameUpdate, animation::play_scene_clips)
        .init_schedule(GameUpdate)
        .add_systems(RunGameUpdate, run_game_update)
        .world_mut()
        .resource_mut::<MainScheduleOrder>()
        .insert_after(SpawnScene, RunGameUpdate);
    if env::var_os(session::SESSION_ENV).is_some() {
        session::connect(app);
    }
    if env::var_os(SCREENSHOT_ENV).is_some() {
        app.add_systems(Update, take_screenshot);
    }
    app.add_systems(PostStartup, move |world: &mut World| {
        if let Err(error) = files
            .read(&scene)
            .map_err(Into::into)
            .and_then(|bytes| scene::load_game_scene(world, &bytes))
        {
            error!("Could not load {}: {error}", scene.display());
            world.insert_resource(SceneLoadFailed);
            world.write_message(AppExit::error());
        }
    });
    app.add_systems(
        SpawnScene,
        (
            instance::stop_recursive_instances.before(SceneSpawnerSystems::WorldInstanceSpawn),
            (instance::remap_instances, overrides::sync_overrides)
                .chain()
                .after(SceneSpawnerSystems::WorldInstanceSpawn),
        ),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exported_games_find_their_files() {
        let folder = tempfile::tempdir().unwrap();
        let contents = folder.path().join("Game.app/Contents");
        std::fs::create_dir_all(contents.join("Resources")).unwrap();
        std::fs::create_dir_all(contents.join("MacOS")).unwrap();
        let program = contents.join("MacOS/game");
        assert_eq!(installed_root(&program), None);
        let settings = contents
            .join("Resources")
            .join(crate::project::PROJECT_FILE);
        std::fs::write(settings, "()").unwrap();
        assert_eq!(installed_root(&program), Some(contents.join("Resources")));
        std::fs::write(
            contents.join("MacOS").join(crate::project::PROJECT_FILE),
            "()",
        )
        .unwrap();
        assert_eq!(installed_root(&program), Some(contents.join("MacOS")));
    }
}
