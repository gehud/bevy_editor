//! `cargo run -- --editor` opens the editor, and `cargo run` starts the game.

// An exported game on Windows opens no console window.
#![cfg_attr(not(feature = "editor"), windows_subsystem = "windows")]

mod game;
#[cfg(feature = "editor")]
mod physics_editor;

use bevy::prelude::*;

const PROJECT: &str = env!("CARGO_MANIFEST_DIR");

#[cfg(feature = "editor")]
fn main() -> AppExit {
    bevy_editor::run(
        PROJECT,
        game::SharedPlugin,
        physics_editor::PhysicsEditor,
        game::GamePlugin,
    )
}

#[cfg(not(feature = "editor"))]
fn main() -> AppExit {
    bevy_editor_runtime::run(PROJECT, game::SharedPlugin, game::GamePlugin)
}
