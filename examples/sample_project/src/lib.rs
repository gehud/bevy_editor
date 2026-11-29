//! Registration and gameplay plugins shared by the sample binaries.

mod scene;

pub use scene::{Health, SampleRegistrations};

/// Standalone simulation systems.
pub struct SampleGameplay;

impl bevy::prelude::Plugin for SampleGameplay {
    fn build(&self, app: &mut bevy::prelude::App) {
        app.add_systems(bevy_editor::game_runtime::GameUpdate, scene::spin);
    }
}
