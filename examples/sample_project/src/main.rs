//! One binary for both modes: `--editor` opens the editor, otherwise the game runs.

use bevy::prelude::*;
use sample_project::{SampleEditor, SampleRuntime, SampleShared};

fn main() -> AppExit {
    bevy_editor::run(
        env!("CARGO_MANIFEST_DIR"),
        SampleShared,
        SampleEditor,
        SampleRuntime,
    )
}
