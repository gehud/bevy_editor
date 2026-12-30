//! The sample game's reflected components, procedural assets, and simulation.

use std::path::Path;

use bevy::{
    asset::{io::embedded::EmbeddedAssetRegistry, uuid_handle},
    prelude::*,
};
use bevy_editor_runtime::{AnimatorPlayer, AssetFileExt, ClipEvent};

/// Registration shared by the editor and the runtime.
pub struct SampleShared;

impl Plugin for SampleShared {
    fn build(&self, app: &mut App) {
        app.register_type::<Spinner>()
            .register_type::<Health>()
            .register_type::<Unit>()
            .register_type::<Weapon>()
            .register_type::<Pace>()
            .register_asset_file::<WeaponStats>("weapon.ron")
            .add_systems(Startup, register_procedural_assets);
    }

    fn finish(&self, app: &mut App) {
        // Use stable embedded paths in both editor and runtime modes.
        let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/embedded");
        let registry = app.world().resource::<EmbeddedAssetRegistry>();
        let assets: [(&str, &'static [u8]); 2] = [
            (
                "textures/team-banner.png",
                include_bytes!("embedded/textures/team-banner.png"),
            ),
            (
                "audio/notification.ogg",
                include_bytes!("embedded/audio/notification.ogg"),
            ),
        ];
        for (file, bytes) in assets {
            registry.insert_asset(
                source.join(file),
                &Path::new("sample_project").join(file),
                bytes,
            );
        }
    }
}

/// Rotates the entity around `axis`.
#[derive(Component, Reflect, Clone)]
#[reflect(Component)]
#[type_path = "sample_project::scene"]
pub struct Spinner {
    /// Radians per second.
    pub speed: f32,
    pub axis: Vec3,
}

#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default)]
#[type_path = "sample_project::scene"]
pub struct Health {
    pub current: u32,
    pub max: u32,
    pub regenerating: bool,
}

impl Default for Health {
    fn default() -> Self {
        Self {
            current: 100,
            max: 100,
            regenerating: false,
        }
    }
}

#[derive(Reflect, Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Team {
    #[default]
    Neutral,
    Red,
    Blue,
}

#[derive(Reflect, Clone, Default)]
pub struct Stats {
    pub speed: f32,
    pub armor: i32,
    pub attack_range: f64,
}

#[derive(Component, Reflect, Clone)]
#[reflect(Component)]
#[type_path = "sample_project::scene"]
pub struct Unit {
    pub display_name: String,
    pub team: Team,
    pub stats: Stats,
}

/// An asset of the game. The editor creates and edits its `.weapon.ron` files.
#[derive(Asset, Reflect, Clone)]
#[type_path = "sample_project::scene"]
pub struct WeaponStats {
    pub display_name: String,
    pub damage: f32,
    pub range: f32,
    pub team: Team,
    /// Damage of each further hit in a row.
    pub combo: Vec<f32>,
    pub icon: Option<Handle<Image>>,
    /// What the weapon turns into with an upgrade.
    pub upgrade: Option<Handle<WeaponStats>>,
}

impl Default for WeaponStats {
    fn default() -> Self {
        Self {
            display_name: "Weapon".into(),
            damage: 10.0,
            range: 5.0,
            team: Team::Neutral,
            combo: Vec::new(),
            icon: None,
            upgrade: None,
        }
    }
}

#[derive(Component, Reflect, Clone, Default)]
#[reflect(Component, Default)]
#[type_path = "sample_project::scene"]
pub struct Weapon {
    pub stats: Handle<WeaponStats>,
}

/// A character that stands, walks and runs in turn.
#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default)]
#[type_path = "sample_project::scene"]
pub struct Pace {
    /// The `speed` of its animator when it runs.
    pub fastest: f32,
}

impl Default for Pace {
    fn default() -> Self {
        Self { fastest: 3.0 }
    }
}

pub(super) fn change_pace(time: Res<Time>, mut characters: Query<(&Pace, &mut AnimatorPlayer)>) {
    // A pause at both ends of the wave.
    let wave = (time.elapsed_secs() * 0.5 - 1.2).sin() * 0.75 + 0.5;
    for (pace, mut animator) in &mut characters {
        animator.set_number("speed", wave.clamp(0.0, 1.0) * pace.fastest);
    }
}

/// Shrinks until it is gone.
#[derive(Component)]
pub(super) struct Dust;

/// Footsteps are events in the animation clips of the character.
pub(super) fn raise_dust(
    step: On<ClipEvent>,
    places: Query<&GlobalTransform>,
    mut commands: Commands,
) {
    // While two animations blend, only the steps of the stronger one count.
    if step.name != "footstep" || step.weight < 0.5 {
        return;
    }
    let Ok(place) = places.get(step.entity) else {
        return;
    };
    let along = if step.value == "front" { 0.7 } else { -0.5 };
    let at = place.translation() + place.rotation() * Vec3::new(0.0, 0.05, along);
    commands.spawn((
        Dust,
        Mesh3d(DUST_MESH),
        MeshMaterial3d(METAL),
        Transform::from_translation(at).with_scale(Vec3::splat(0.12)),
    ));
}

pub(super) fn settle_dust(
    time: Res<Time>,
    mut dust: Query<(Entity, &mut Transform), With<Dust>>,
    mut commands: Commands,
) {
    for (entity, mut place) in &mut dust {
        place.scale -= time.delta_secs() * 0.3;
        if place.scale.x <= 0.0 {
            commands.entity(entity).despawn();
        }
    }
}

/// Turns every [`Spinner`].
pub(super) fn spin(time: Res<Time>, mut spinners: Query<(&Spinner, &mut Transform)>) {
    for (spinner, mut transform) in &mut spinners {
        if let Ok(axis) = Dir3::new(spinner.axis) {
            transform.rotate_axis(axis, spinner.speed * time.delta_secs());
        }
    }
}

const METAL: Handle<StandardMaterial> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28001");
const DUST_MESH: Handle<Mesh> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28009");

/// UUID assets referenced by the saved startup scene.
fn register_procedural_assets(
    asset_server: Res<AssetServer>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    // These procedural assets are referenced by saved scenes, so give them stable handles.
    let red: Handle<StandardMaterial> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28002");
    let stone: Handle<StandardMaterial> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28003");
    let blue: Handle<StandardMaterial> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28004");
    for (handle, color) in [
        (&METAL, Color::srgb(0.35, 0.38, 0.42)),
        (&red, Color::srgb(0.8, 0.25, 0.2)),
    ] {
        materials
            .insert(
                handle.id(),
                StandardMaterial {
                    base_color: color,
                    perceptual_roughness: 0.7,
                    ..default()
                },
            )
            .unwrap();
    }
    materials
        .insert(
            stone.id(),
            StandardMaterial {
                base_color_texture: Some(asset_server.load("project://textures/stone-checker.png")),
                perceptual_roughness: 0.85,
                ..default()
            },
        )
        .unwrap();
    materials
        .insert(
            blue.id(),
            StandardMaterial {
                base_color_texture: Some(
                    asset_server.load("embedded://sample_project/textures/team-banner.png"),
                ),
                perceptual_roughness: 0.7,
                ..default()
            },
        )
        .unwrap();
    let ground: Handle<Mesh> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28005");
    let turret: Handle<Mesh> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28006");
    let barrel: Handle<Mesh> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28007");
    let capsule: Handle<Mesh> = uuid_handle!("2efed1fc-3236-4e90-b612-4f2b3eb28008");
    meshes
        .insert(
            ground.id(),
            Plane3d::default().mesh().size(12.0, 12.0).build(),
        )
        .unwrap();
    meshes
        .insert(turret.id(), Cylinder::new(0.6, 0.8).into())
        .unwrap();
    meshes
        .insert(barrel.id(), Cuboid::new(0.2, 0.2, 1.4).into())
        .unwrap();
    meshes
        .insert(capsule.id(), Capsule3d::new(0.35, 0.8).into())
        .unwrap();
    meshes
        .insert(DUST_MESH.id(), Sphere::new(0.5).into())
        .unwrap();
}
