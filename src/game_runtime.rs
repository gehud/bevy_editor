//! Scene loading and editor session support for a project's standalone game.

use std::{env, path::Path};

pub(crate) mod session;

use bevy::{
    app::{MainScheduleOrder, SceneSpawnerSystems},
    ecs::schedule::ScheduleLabel,
    prelude::*,
};

use crate::{
    project::{ProjectResult, ProjectSettings, register_asset_sources},
    scene_file, scene_instance,
};

pub(crate) const PROJECT_ENV: &str = "BEVY_EDITOR_GAME_PROJECT";
pub(crate) const SCENE_ENV: &str = "BEVY_EDITOR_GAME_SCENE";

#[derive(Resource)]
struct SceneLoadFailed;

/// Gameplay systems in this schedule run once per running frame or single step.
/// Fixed-timestep gameplay can also use Bevy's FixedUpdate schedule.
#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
pub struct GameUpdate;

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct RunGameUpdate;

fn run_game_update(world: &mut World) {
    if !world.contains_resource::<SceneLoadFailed>()
        && !world
            .get_resource::<session::Session>()
            .is_some_and(session::Session::paused)
    {
        world.run_schedule(GameUpdate);
    }
}

/// Installs Bevy's default plugins and the project's asset mappings. Register the game's
/// reflected types, loaders, camera and gameplay on the app after calling this function.
/// The selected scene loads after Startup, so procedural handles can be populated there.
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
    let scene = env::var_os(SCENE_ENV)
        .map(Into::into)
        .or_else(|| settings.startup_scene.as_ref().map(|path| root.join(path)))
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
    scene_file::register_scene_loader(app);
    app.register_type::<crate::TransformClip>()
        .add_systems(GameUpdate, crate::scene_animation::play_scene_clips)
        .init_schedule(GameUpdate)
        .add_systems(RunGameUpdate, run_game_update)
        .world_mut()
        .resource_mut::<MainScheduleOrder>()
        .insert_after(SpawnScene, RunGameUpdate);
    if env::var_os(session::SESSION_ENV).is_some() {
        session::connect(app);
    }
    app.add_systems(PostStartup, move |world: &mut World| {
        if let Err(error) = scene_file::load_game_scene(world, &scene) {
            error!("Could not load {}: {error}", scene.display());
            world.insert_resource(SceneLoadFailed);
            world.write_message(AppExit::error());
        }
    });
    app.add_systems(
        SpawnScene,
        (
            scene_instance::stop_recursive_instances
                .before(SceneSpawnerSystems::WorldInstanceSpawn),
            (
                scene_instance::remap_reloaded_instances,
                scene_instance::sync_overrides,
            )
                .chain()
                .after(SceneSpawnerSystems::WorldInstanceSpawn),
        ),
    );
    Ok(())
}
