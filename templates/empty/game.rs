//! The game.

use bevy::prelude::*;

/// Used in the editor and in the game: register your components here.
pub struct SharedPlugin;

impl Plugin for SharedPlugin {
    fn build(&self, _app: &mut App) {}
}

/// Used only in the game: add your systems here.
///
/// Systems in `bevy_editor_runtime::GameUpdate` run every frame, and stop while the editor pauses
/// the game.
pub struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, _app: &mut App) {}
}
