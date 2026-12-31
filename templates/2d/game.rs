//! The game: move the player with W, A, S and D.

use bevy::prelude::*;
use bevy_editor_runtime::GameUpdate;

/// Used in the editor and in the game: register your components here.
pub struct SharedPlugin;

impl Plugin for SharedPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Player>();
    }
}

/// Used only in the game: add your systems here.
pub struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        // These systems stop while the editor pauses the game.
        app.add_systems(GameUpdate, move_players);
    }
}

/// The object that the keyboard moves. Add it to other objects in the Inspector.
#[derive(Component, Reflect)]
#[reflect(Component, Default)]
pub struct Player {
    /// In pixels per second.
    pub speed: f32,
}

impl Default for Player {
    fn default() -> Self {
        Self { speed: 300.0 }
    }
}

fn move_players(
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time>,
    mut players: Query<(&Player, &mut Transform)>,
) {
    let mut direction = Vec3::ZERO;
    for (key, step) in [
        (KeyCode::KeyW, Vec3::Y),
        (KeyCode::KeyS, Vec3::NEG_Y),
        (KeyCode::KeyA, Vec3::NEG_X),
        (KeyCode::KeyD, Vec3::X),
    ] {
        if keys.pressed(key) {
            direction += step;
        }
    }
    let direction = direction.normalize_or_zero();
    for (player, mut transform) in &mut players {
        transform.translation += direction * player.speed * time.delta_secs();
    }
}
