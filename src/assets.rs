//! The editor's own icons and shaders, stored in its binary.

use std::path::{Path, PathBuf};

use bevy::{asset::io::embedded::EmbeddedAssetRegistry, prelude::*};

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

/// Call this after `AssetPlugin` has been added.
pub(crate) fn embed(app: &mut App) {
    let registry = app.world().resource::<EmbeddedAssetRegistry>();
    for &(path, bytes) in SHADERS.iter().chain(crate::ui::icons::FILES) {
        registry.insert_asset(PathBuf::new(), &Path::new(FOLDER).join(path), bytes);
    }
}
