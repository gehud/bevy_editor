//! Runs games made with Bevy Editor: project settings, scene files, asset files, linked scenes with overrides,
//! and transform clips. A shipped game needs this crate, and not the editor.
//!
//! The public API is what this page lists. Hidden modules are shared with the editor and can change
//! in any release.

mod game;
mod loader;

#[doc(hidden)]
pub mod animation;
#[doc(hidden)]
pub mod animator;
#[doc(hidden)]
pub mod asset_file;
#[doc(hidden)]
pub mod check;
#[doc(hidden)]
pub mod clip;
#[doc(hidden)]
pub mod compat;
#[doc(hidden)]
pub mod environment;
#[doc(hidden)]
pub mod field;
#[doc(hidden)]
pub mod files;
#[doc(hidden)]
pub mod imported;
#[doc(hidden)]
pub mod instance;
#[doc(hidden)]
pub mod live;
#[doc(hidden)]
pub mod material;
#[doc(hidden)]
pub mod mipmaps;
#[doc(hidden)]
pub mod model_materials;
#[doc(hidden)]
pub mod overrides;
#[doc(hidden)]
pub mod primitives;
#[cfg(feature = "processing")]
#[doc(hidden)]
pub mod processing;
#[doc(hidden)]
pub mod project;
#[doc(hidden)]
pub mod scene;
#[doc(hidden)]
pub mod session;
#[doc(hidden)]
pub mod shape;
#[doc(hidden)]
pub mod sprites;
#[doc(hidden)]
pub mod state_colors;
#[cfg(feature = "processing")]
#[doc(hidden)]
pub mod texture;
#[doc(hidden)]
pub mod tilemap;

use std::path::Path;

use bevy::prelude::*;

pub use animation::{TransformClip, TransformKeyframe};
pub use animator::{
    Animator, AnimatorCondition, AnimatorLayer, AnimatorParameter, AnimatorPlayback,
    AnimatorPlayer, AnimatorState, AnimatorTransition, BlendClip, Motion, ParameterTest,
    ParameterValue,
};
pub use asset_file::{AssetFileExt, FileAsset};
pub use clip::{Clip, ClipEvent, ClipMarker, ClipPlayer, ClipSource, Easing, Key, KeyValue, Track};
pub use compat::SceneCompatibilityExt;
pub use environment::{SceneEnvironment, Sky, SkyImage};
#[doc(hidden)]
pub use game::PROJECT_ENV;
pub use game::{GameUpdate, configure_game};
pub use model_materials::ModelMaterials;
pub use project::ProjectRoot;
pub use sprites::{Playback, SheetGrid, SpriteAnimation, SpriteAnimationTime, SpriteSheet};
pub use state_colors::{Look, StateColors};
pub use tilemap::Tilemap;

/// Runs the game in `root`: the runtime first, then the project's `shared` and `runtime` plugins.
///
/// `root` is used during development. An exported game reads the `bevy-editor.ron` next to its
/// executable instead.
///
/// With `--check-scenes`, the program checks all scenes of the project and exits.
pub fn run(root: impl AsRef<Path>, shared: impl Plugin, runtime: impl Plugin) -> AppExit {
    let root = root.as_ref();
    let shared = match check::check_from_command_line(root, shared) {
        Ok(exit) => return exit,
        Err(shared) => shared,
    };
    let mut app = App::new();
    if let Err(error) = configure_game(&mut app, root) {
        eprintln!("Could not start game project {}: {error}", root.display());
        return AppExit::error();
    }
    app.add_plugins((shared, runtime)).run()
}
