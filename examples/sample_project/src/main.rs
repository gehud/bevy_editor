//! The sample game owns its camera and simulation systems in every launch mode.

use bevy::prelude::*;
use sample_project::{SampleGameplay, SampleRegistrations};

fn main() -> Result<AppExit, Box<dyn std::error::Error + Send + Sync>> {
    let mut app = App::new();
    bevy_editor::game_runtime::configure_game(&mut app, env!("CARGO_MANIFEST_DIR"))?;
    Ok(app
        .add_plugins((SampleRegistrations, SampleGameplay))
        .add_systems(Startup, spawn_camera)
        .run())
}

fn spawn_camera(mut commands: Commands) {
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-6.0, 5.0, 9.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}
