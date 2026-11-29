//! Scene loading and editor session support for a project's standalone game.

use std::{env, path::Path};

use bevy::{app::SceneSpawnerSystems, prelude::*};

use crate::{
    project::{ProjectResult, ProjectSettings, register_asset_sources},
    scene_file, scene_instance,
};

pub(crate) const PROJECT_ENV: &str = "BEVY_EDITOR_GAME_PROJECT";
pub(crate) const SCENE_ENV: &str = "BEVY_EDITOR_GAME_SCENE";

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
    app.add_systems(PostStartup, move |world: &mut World| {
        if let Err(error) = scene_file::load_game_scene(world, &scene) {
            error!("Could not load {}: {error}", scene.display());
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
