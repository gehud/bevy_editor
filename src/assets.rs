//! The editor's own icons and shaders, stored in its binary.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use bevy::{asset::io::embedded::EmbeddedAssetRegistry, prelude::*};
use bevy_editor_runtime::processing::Processing;

use crate::project::{ProjectSettings, register_asset_sources};

/// The folder of the editor's files in the `embedded` asset source.
pub(crate) const FOLDER: &str = "bevy_editor";

const SHADERS: &[(&str, &[u8])] = &[
    (
        "shaders/flat_grid.wesl",
        include_bytes!("../assets/shaders/flat_grid.wesl"),
    ),
    (
        "shaders/infinite_grid.wesl",
        include_bytes!("../assets/shaders/infinite_grid.wesl"),
    ),
    (
        "shaders/selection_outline.wesl",
        include_bytes!("../assets/shaders/selection_outline.wesl"),
    ),
];

/// Prepares the asset sources of a project before `AssetPlugin` is added. They have the same names as
/// in the game, so asset paths in shared code work in both.
pub(crate) fn register(
    app: &mut App,
    root: &Path,
    settings: &ProjectSettings,
) -> Option<Processing> {
    if settings.process_assets {
        // After a restart, the old editor may take a moment to exit.
        let restarted = std::env::var_os(crate::scene_file::RESUME_ENV).is_some();
        let deadline = Instant::now() + Duration::from_secs(if restarted { 10 } else { 0 });
        let problem = loop {
            match Processing::for_development(app, root, settings) {
                Ok(Some(processing)) => return Some(processing),
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) => {
                    break "Another program processes the assets of this project, such as the game. \
                           Changes to processed assets do not show until you close it and open the \
                           project again."
                        .to_owned();
                }
                Err(error) => break format!("Could not process the assets: {error}"),
            }
        };
        crate::console::report(app.world_mut(), problem);
    }
    register_asset_sources(app, root, settings);
    None
}

/// Call this after `AssetPlugin` has been added.
pub(crate) fn embed(app: &mut App) {
    let registry = app.world().resource::<EmbeddedAssetRegistry>();
    for &(path, bytes) in SHADERS.iter().chain(crate::ui::icons::FILES) {
        registry.insert_asset(PathBuf::new(), &Path::new(FOLDER).join(path), bytes);
    }
}
