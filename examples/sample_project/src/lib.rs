//! Registration, editor and gameplay plugins for the sample game.

#[cfg(feature = "editor")]
mod editor;
mod scene;

#[cfg(feature = "editor")]
pub use editor::SampleEditor;
pub use scene::{Health, SampleShared, Weapon, WeaponStats};

use bevy::prelude::*;

/// Runtime plugin: simulation systems and the game camera.
pub struct SampleRuntime;

impl Plugin for SampleRuntime {
    fn build(&self, app: &mut App) {
        app.add_systems(bevy_editor_runtime::GameUpdate, scene::spin)
            .add_systems(Startup, spawn_camera);
    }
}

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-6.0, 5.0, 9.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}
