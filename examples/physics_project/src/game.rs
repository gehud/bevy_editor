//! The game: push the ball with W, A, S and D, and jump with Space.

use avian3d::prelude::*;
use bevy::prelude::*;
use bevy_editor_runtime::project::ProjectSettings;
use bevy_enhanced_input::prelude::*;
use serde::{Deserialize, Serialize};

/// Used in the editor and in the game. The editor only has to know the components. If it ran the
/// physics too, objects would fall while they are edited.
pub struct SharedPlugin;

impl Plugin for SharedPlugin {
    fn build(&self, app: &mut App) {
        app.register_type::<Player>()
            .register_type::<RigidBody>()
            .register_type::<ColliderConstructor>()
            .register_type::<Restitution>()
            .register_type::<Friction>();
    }
}

/// Used only in the game.
pub struct GamePlugin;

impl Plugin for GamePlugin {
    fn build(&self, app: &mut App) {
        let settings = app.world().resource::<ProjectSettings>();
        let physics = settings
            .extension::<PhysicsSettings>(PHYSICS)
            .unwrap_or_else(|error| {
                error!("Could not read the physics settings: {error}");
                None
            })
            .unwrap_or_default();
        app.add_plugins((PhysicsPlugins::default(), EnhancedInputPlugin))
            .insert_resource(Gravity(Vec3::NEG_Y * physics.gravity))
            .add_input_context::<Player>()
            .add_observer(add_controls)
            .add_observer(push)
            .add_observer(jump);
    }
}

/// Where the settings are in `bevy-editor.ron`.
pub const PHYSICS: &str = "physics-example";

#[derive(Serialize, Deserialize, Clone, Copy)]
#[serde(default)]
pub struct PhysicsSettings {
    pub gravity: f32,
}

impl Default for PhysicsSettings {
    fn default() -> Self {
        Self { gravity: 9.81 }
    }
}

/// The object that the keyboard moves.
#[derive(Component, Reflect)]
#[reflect(Component, Default)]
pub struct Player {
    pub push: Force,
    pub jump: Force,
}

impl Default for Player {
    fn default() -> Self {
        Self {
            push: Force(12.0),
            jump: Force(6.0),
        }
    }
}

/// A strength from 0 to 30. The editor shows it as a slider.
#[derive(Reflect, Clone, Copy, PartialEq, Default)]
#[reflect(Default)]
pub struct Force(pub f32);

#[derive(InputAction)]
#[action_output(Vec2)]
struct Push;

#[derive(InputAction)]
#[action_output(bool)]
struct Jump;

fn add_controls(added: On<Add<Player>>, mut commands: Commands) {
    commands.entity(added.entity).apply_scene(bsn! {
        Actions<Player> [
            Action::<Push>::new()
            Bindings [ {preset::cardinal::wasd_keys()} ]
            --
            Action::<Jump>::new()
            Press::default()
            Bindings [ Binding(KeyCode::Space) ]
        ]
    });
}

fn push(
    event: On<Fire<Push>>,
    time: Res<Time>,
    mut players: Query<(&Player, &mut LinearVelocity)>,
) {
    if let Ok((player, mut velocity)) = players.get_mut(event.context) {
        let change = event.value * player.push.0 * time.delta_secs();
        velocity.0 += Vec3::new(change.x, 0.0, -change.y);
    }
}

fn jump(event: On<Fire<Jump>>, mut players: Query<(&Player, &mut LinearVelocity)>) {
    if let Ok((player, mut velocity)) = players.get_mut(event.context)
        && velocity.y.abs() < 0.1
    {
        velocity.y = player.jump.0;
    }
}
