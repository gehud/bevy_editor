//! One binary for both modes: `--editor` opens the editor, otherwise the game runs. Without the
//! `editor` feature, it is only the game.

use bevy::prelude::*;
use sample_project::{SampleRuntime, SampleShared};

const PROJECT: &str = env!("CARGO_MANIFEST_DIR");

#[cfg(feature = "editor")]
fn main() -> AppExit {
    bevy_editor::run(
        PROJECT,
        SampleShared,
        sample_project::SampleEditor,
        SampleRuntime,
    )
}

#[cfg(not(feature = "editor"))]
fn main() -> AppExit {
    bevy_editor_runtime::run(PROJECT, SampleShared, SampleRuntime)
}
