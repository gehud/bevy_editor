//! Basic shapes with fixed asset IDs, so that saved scenes can use them.

use bevy::{asset::uuid_handle, prelude::*};

pub const CUBE: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0001");
pub const SPHERE: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0002");
pub const PLANE: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0003");
pub const CYLINDER: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0004");
pub const CAPSULE: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0005");
pub const CONE: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0006");
pub const TORUS: Handle<Mesh> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0007");
pub const MATERIAL: Handle<StandardMaterial> = uuid_handle!("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0008");

/// Adds the shapes. The editor and the game both run this at startup.
pub fn register(mut meshes: ResMut<Assets<Mesh>>, mut materials: ResMut<Assets<StandardMaterial>>) {
    let shapes: [(Handle<Mesh>, Mesh); 7] = [
        (CUBE, Cuboid::default().into()),
        (SPHERE, Sphere::new(0.5).into()),
        (PLANE, Plane3d::default().mesh().size(10.0, 10.0).build()),
        (CYLINDER, Cylinder::new(0.5, 1.0).into()),
        (CAPSULE, Capsule3d::new(0.5, 1.0).into()),
        (CONE, Cone::new(0.5, 1.0).into()),
        (TORUS, Torus::new(0.25, 0.5).into()),
    ];
    for (handle, mesh) in shapes {
        let _ = meshes.insert(handle.id(), mesh);
    }
    let material = StandardMaterial {
        base_color: Color::srgb(0.8, 0.8, 0.8),
        perceptual_roughness: 0.8,
        ..default()
    };
    let _ = materials.insert(MATERIAL.id(), material);
}
