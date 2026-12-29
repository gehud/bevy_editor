//! The standalone editor sandbox. `cargo run` opens the editor with the built-in demo scene.

use bevy::{app::AppExit, prelude::*};

fn main() -> AppExit {
    App::new()
        .add_plugins(bevy_editor::EditorPlugin::default())
        .run()
}
