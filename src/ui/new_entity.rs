//! **Add Entity**: lights, cameras, shapes, 2D and UI entities with sensible defaults.

use bevy::prelude::*;
use bevy_editor_runtime::{SceneEnvironment, SpriteAnimation, SpriteSheet, Tilemap, primitives};

use crate::{editing::Selection, scene_edit::SceneEdit};

use super::{hierarchy::SceneTreeState, picker};

type Spawn = fn(&mut World, Option<Entity>, Name) -> Result<Entity, &'static str>;

pub(crate) struct Preset {
    group: &'static str,
    pub name: &'static str,
    /// The command that adds it.
    pub id: &'static str,
    pub run: fn(&mut World),
    spawn: Spawn,
}

macro_rules! presets {
    ($($group:literal, $name:literal => $bundle:expr;)*) => {
        &[$(Preset {
            group: $group,
            name: $name,
            id: concat!("bevy.add.", $name),
            run: |world| add_named(world, $name),
            spawn: |world, parent, name| SceneEdit::spawn(world, parent, (name, $bundle)),
        }),*]
    };
}

fn shape(mesh: Handle<Mesh>, height: f32) -> impl Bundle {
    (
        Mesh3d(mesh),
        MeshMaterial3d(primitives::MATERIAL),
        Transform::from_xyz(0.0, height, 0.0),
        Visibility::default(),
    )
}

/// A light or camera above the ground that looks at the origin.
fn looking_at_origin(x: f32, y: f32, z: f32) -> Transform {
    Transform::from_xyz(x, y, z).looking_at(Vec3::ZERO, Vec3::Y)
}

pub(crate) const PRESETS: &[Preset] = presets! {
    "General", "Empty" => (Transform::default(), Visibility::default());
    "3D shape", "Cube" => shape(primitives::CUBE, 0.5);
    "3D shape", "Sphere" => shape(primitives::SPHERE, 0.5);
    "3D shape", "Plane" => shape(primitives::PLANE, 0.0);
    "3D shape", "Cylinder" => shape(primitives::CYLINDER, 0.5);
    "3D shape", "Capsule" => shape(primitives::CAPSULE, 1.0);
    "3D shape", "Cone" => shape(primitives::CONE, 0.5);
    "3D shape", "Torus" => shape(primitives::TORUS, 0.25);
    "Light", "Directional Light" => (
        DirectionalLight { shadow_maps_enabled: true, ..default() },
        looking_at_origin(4.0, 8.0, 4.0),
    );
    "Light", "Point Light" => (
        PointLight { shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(0.0, 3.0, 0.0),
    );
    "Light", "Spot Light" => (
        SpotLight { shadow_maps_enabled: true, ..default() },
        Transform::from_xyz(0.0, 5.0, 0.0).looking_at(Vec3::ZERO, Vec3::Z),
    );
    "Camera", "Camera 3D" => (Camera3d::default(), looking_at_origin(-5.0, 4.0, 8.0));
    "Camera", "Camera 2D" => (Camera2d, Transform::default());
    "3D", "Environment" => SceneEnvironment::default();
    "2D", "Sprite" => (
        Sprite::from_color(Color::WHITE, Vec2::splat(100.0)),
        Transform::default(),
    );
    "2D", "Animated Sprite" => (
        Sprite::default(),
        SpriteSheet::default(),
        SpriteAnimation::default(),
        Transform::default(),
    );
    "2D", "Tilemap" => Tilemap::default();
    "2D", "Text 2D" => (Text2d::new("Text"), Transform::default());
    "UI", "UI Node" => Node { width: px(200), height: px(100), ..default() };
    "UI", "UI Text" => Text::new("Text");
};

/// Lets the user choose what to add. The new entity becomes a child of the selected one.
pub(crate) fn pick_new_entity(world: &mut World) {
    let items = PRESETS
        .iter()
        .map(|preset| picker::Item::new(preset.name, preset.group))
        .collect();
    picker::open(world, "Add an entity", items, |world, index| {
        add(world, &PRESETS[index]);
    });
}

fn add_named(world: &mut World, name: &str) {
    if let Some(preset) = PRESETS.iter().find(|preset| preset.name == name) {
        add(world, preset);
    }
}

fn add(world: &mut World, preset: &Preset) {
    let parent = world.resource::<Selection>().primary().filter(|&parent| {
        world
            .get_entity(parent)
            .is_ok_and(crate::editing::belongs_to_scene)
    });
    match (preset.spawn)(world, parent, Name::new(preset.name)) {
        Ok(entity) => {
            let mut tree = world.resource_mut::<SceneTreeState>();
            if let Some(parent) = parent {
                tree.expand(parent);
            }
            tree.reveal(entity);
        }
        Err(error) => crate::dialog::message(world, "Add Entity", error),
    }
}

#[cfg(test)]
mod tests {
    use bevy::world_serialization::WorldInstanceSpawner;

    use super::*;
    use crate::{
        scene_edit::step_history,
        scene_file::{SceneFilePlugin, save_tab, try_open_tab},
    };

    #[test]
    fn every_preset_can_be_saved_and_undone() {
        let files = tempfile::tempdir().unwrap();
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>()
            .init_resource::<SceneTreeState>()
            .init_asset::<Mesh>()
            .init_asset::<StandardMaterial>()
            .init_asset::<Image>()
            .init_asset::<Font>();
        bevy_editor_runtime::scene::register_scene_types(&mut app);
        let world = app.world_mut();
        for preset in PRESETS {
            world.resource_mut::<Selection>().clear();
            add(world, preset);
            assert!(world.resource::<Selection>().primary().is_some());
        }
        let path = files.path().join("presets.scn.ron");
        save_tab(world, &path).unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        for preset in PRESETS {
            assert!(text.contains(&format!("\"{}\"", preset.name)));
        }
        for _ in PRESETS {
            step_history(world, false);
        }
        assert!(world.resource::<Selection>().entities().is_empty());
        std::fs::copy(&path, files.path().join("copy.scn.ron")).unwrap();
        try_open_tab(world, &files.path().join("copy.scn.ron")).unwrap();
        assert_eq!(
            world
                .resource::<crate::scene_edit::RootOrder>()
                .entities
                .len(),
            PRESETS.len()
        );
    }
}
