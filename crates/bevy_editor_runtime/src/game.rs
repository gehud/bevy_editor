//! Scene loading and session support for a project's game runtime.

use std::{env, path::Path};

use bevy::{
    app::{MainScheduleOrder, SceneSpawnerSystems},
    ecs::schedule::ScheduleLabel,
    prelude::*,
};

use crate::{
    animation, instance, overrides,
    project::{ProjectResult, ProjectSettings, register_asset_sources},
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
                .observe(save_to_disk(std::path::PathBuf::from(path)));
            *state = 2;
        }
        2 if time.elapsed_secs() > 3.0 => {
            exit.write(AppExit::Success);
        }
        _ => {}
    }
}

/// Installs Bevy's default plugins, the project's asset mappings and the startup scene.
/// Register the game's reflected types, loaders, camera and gameplay on the app after calling
/// this function. The startup scene loads after Startup, so procedural handles can be populated
/// there.
pub fn configure_game(app: &mut App, root: impl AsRef<Path>) -> ProjectResult<()> {
    let current_exe = env::current_exe()?;
    let installed = current_exe
        .parent()
        .filter(|path| path.join(crate::project::PROJECT_FILE).is_file());
    let root = env::var_os(PROJECT_ENV)
        .map(Into::into)
        .or_else(|| installed.map(Path::to_owned))
        .unwrap_or_else(|| root.as_ref().to_owned())
        .canonicalize()?;
    let settings = ProjectSettings::load(&root)?;
    let scene = env::var_os(session::SCENE_ENV)
        .map(Into::into)
        .or_else(|| settings.startup_scene.clone())
        .map(|path: std::path::PathBuf| root.join(path))
        .ok_or("Set a startup scene in bevy-editor.ron")?;

    register_asset_sources(app, &root, &settings);
    let asset_root = root.join(&settings.asset_roots[crate::project::PROJECT_ASSET_SOURCE]);
    app.add_plugins(
        DefaultPlugins.set(AssetPlugin {
            file_path: asset_root
                .to_str()
                .ok_or("Asset root must be UTF-8")?
                .into(),
            ..default()
        }),
    );
    scene::register_scene_loader(app);
    if settings.mipmaps {
        crate::mipmaps::add_systems(app);
    }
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
        if let Err(error) = scene::load_game_scene(world, &scene) {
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
