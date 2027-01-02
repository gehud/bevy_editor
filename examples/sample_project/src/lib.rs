//! Registration, editor and gameplay plugins for the sample game.

#[cfg(feature = "editor")]
mod editor;
mod scene;

#[cfg(feature = "editor")]
pub use editor::SampleEditor;
pub use scene::{Health, Pace, SampleShared, Weapon, WeaponStats};

use bevy::prelude::*;

/// Runtime plugin: simulation systems and the game camera.
pub struct SampleRuntime;

impl Plugin for SampleRuntime {
    fn build(&self, app: &mut App) {
        app.add_systems(
            bevy_editor_runtime::GameUpdate,
            (scene::spin, scene::change_pace, scene::settle_dust),
        )
        .add_observer(scene::raise_dust)
        .add_systems(Startup, (spawn_camera, scene::load_dust))
        .add_systems(Update, prefer_scene_cameras);
    }
}

/// Shows scenes that have no camera.
#[derive(Component)]
struct DefaultCamera;

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        DefaultCamera,
        Camera3d::default(),
        // Bevy draws UI on the camera with the highest order, even if that one is not active.
        Camera {
            order: -1,
            ..default()
        },
        Transform::from_xyz(-6.0, 5.0, 9.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}

fn prefer_scene_cameras(
    scene: Query<(), (With<Camera>, Without<DefaultCamera>)>,
    mut default: Query<&mut Camera, With<DefaultCamera>>,
) {
    for mut camera in &mut default {
        let active = scene.is_empty();
        if camera.is_active != active {
            camera.is_active = active;
        }
    }
}
