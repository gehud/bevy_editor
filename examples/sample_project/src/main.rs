//! The sample game runs the saved scene, with its own camera and simulation systems.

use bevy::prelude::*;
use sample_project::{SampleAssetSources, SampleGameplay, SampleRegistrations};

fn main() {
    App::new()
        .add_plugins((
            SampleAssetSources,
            DefaultPlugins,
            SampleRegistrations,
            SampleGameplay,
        ))
        .add_systems(Startup, spawn_world)
        .run();
}

fn spawn_world(mut commands: Commands, assets: Res<AssetServer>) {
    commands.spawn(DynamicWorldRoot(
        assets.load("project://scenes/main.scn.ron"),
    ));
    commands.spawn((
        Camera3d::default(),
        Transform::from_xyz(-6.0, 5.0, 9.0).looking_at(Vec3::new(0.0, 0.5, 0.0), Vec3::Y),
    ));
}
