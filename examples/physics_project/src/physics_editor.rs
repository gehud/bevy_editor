//! Extends the editor for physics, only with the public API in `bevy_editor::extensions`.

use std::{fs, path::Path};

use avian3d::prelude::*;
use bevy::{
    feathers::controls::FeathersSlider,
    prelude::*,
    ui_widgets::{SliderValue, ValueChange, slider_self_update},
};
use bevy_editor::{editing::Selection, extensions::*};

use crate::game::{Force, PHYSICS, PhysicsSettings};

const MAKE_SOLID: &str = "physics-example.make-solid";

pub struct PhysicsEditor;

impl Plugin for PhysicsEditor {
    fn build(&self, app: &mut App) {
        app.register_menu_command(MAKE_SOLID, "Physics", "Make Solid", make_solid)
            .place_editor_command(MAKE_SOLID, CommandPlace::EntityMenu)
            .place_editor_command(MAKE_SOLID, CommandPlace::ViewportToolbar { icon: None })
            .register_value_editor::<Force, _>(force_slider)
            .register_settings_page(PHYSICS, "Physics", gravity_settings)
            .register_importer(&["level"], import_level)
            .add_systems(Update, outline_colliders);
    }
}

/// Gives the selected objects a body that does not move, and a collider in the shape of their mesh.
fn make_solid(world: &mut World) {
    let objects = world.resource::<Selection>().entities().to_vec();
    let _ = one_undo_step(world, "Make solid", |world| {
        for entity in objects {
            if world.get::<Mesh3d>(entity).is_some() {
                set_scene_component(world, entity, RigidBody::Static);
                set_scene_component(world, entity, ColliderConstructor::ConvexHullFromMesh);
            }
        }
        Ok::<_, ()>(())
    });
}

fn force_slider(context: ValueEditorContext, force: Force) -> impl Scene {
    let value = SliderValue(force.0);
    bsn! {
        @FeathersSlider { @min: 0.0, @max: 30.0 }
        value
        context
        on(slider_self_update)
        on(change_force)
    }
}

fn change_force(
    change: On<ValueChange<f32>>,
    contexts: Query<&ValueEditorContext>,
    mut commands: Commands,
) {
    if let Ok(context) = contexts.get(change.source) {
        let force = Force(change.value);
        context.edit(&mut commands, change.source, force, change.is_final);
    }
}

fn gravity_settings(world: &World) -> impl Scene + use<> {
    let settings: PhysicsSettings = extension_settings(world, PHYSICS);
    let value = SliderValue(settings.gravity);
    bsn! {
        Node { column_gap: px(8), align_items: AlignItems::Center }
        Children [
            Node { width: px(170) }
            Text::new("Gravity in m/s²")
            TextFont { font_size: px(12) }
            --
            @FeathersSlider { @min: 0.0, @max: 20.0 }
            Node { flex_grow: 1.0 }
            value
            on(slider_self_update)
            on(change_gravity)
        ]
    }
}

fn change_gravity(change: On<ValueChange<f32>>, mut commands: Commands) {
    let gravity = change.value;
    commands.queue(move |world: &mut World| {
        let settings = PhysicsSettings { gravity };
        if let Err(error) = set_extension_settings(world, PHYSICS, &settings) {
            error!("Could not store the gravity: {error}");
        }
    });
}

/// Draws the colliders whose size is known without the physics engine.
fn outline_colliders(
    colliders: Query<(&ColliderConstructor, &GlobalTransform)>,
    mut gizmos: Gizmos,
) {
    let color = bevy::color::palettes::css::LIME;
    for (collider, transform) in &colliders {
        match *collider {
            ColliderConstructor::Sphere { radius } => {
                let scale = transform.scale().max_element();
                gizmos.sphere(transform.to_isometry(), radius * scale, color);
            }
            ColliderConstructor::Cuboid {
                x_length,
                y_length,
                z_length,
            } => {
                let size = Transform::from_scale(Vec3::new(x_length, y_length, z_length));
                gizmos.cube(*transform * size, color);
            }
            _ => {}
        }
    }
}

/// Makes a scene of a text file: each `#` is a wall.
fn import_level(file: &Path, output: &Path) -> Result<(), ImportError> {
    let text = fs::read_to_string(file)?;
    let mut objects = String::new();
    let mut id = 1;
    for (z, line) in text.lines().enumerate() {
        for (x, _) in line.chars().enumerate().filter(|(_, tile)| *tile == '#') {
            objects.push_str(&format!(
                r#"
    {id}: (
      components: {{
        "bevy_ecs::name::Name": "Wall {id}",
        "bevy_transform::components::transform::Transform": (translation: ({x}.0, 0.5, {z}.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
        "bevy_mesh::components::Mesh3d": (Uuid("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0001")),
        "bevy_pbr::mesh_material::MeshMaterial3d<bevy_pbr::pbr_material::StandardMaterial>": (Uuid("6d1c0a52-3f0e-4a43-9c1f-2f6d1b7e0008")),
        "avian3d::dynamics::rigid_body::RigidBody": Static,
        "avian3d::collision::collider::constructor::ColliderConstructor": Cuboid(x_length: 1.0, y_length: 1.0, z_length: 1.0),
      }},
    ),"#
            ));
            id += 1;
        }
    }
    if objects.is_empty() {
        return Err("The level has no walls, which are written as #".into());
    }
    let name = file.file_stem().ok_or("The file has no name")?;
    let scene = format!("(\n  resources: {{}},\n  entities: {{{objects}\n  }},\n)\n");
    let target = Path::new(name).with_extension("scn.ron");
    fs::write(output.join(target), scene)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use bevy_editor::game_runtime::check::check_scenes;

    use super::*;

    #[test]
    fn imported_levels_are_scenes_that_the_game_can_read() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir(&assets).unwrap();
        let level = Path::new(env!("CARGO_MANIFEST_DIR")).join("levels/first.level");
        import_level(&level, &assets).unwrap();
        let scene = fs::read_to_string(assets.join("first.scn.ron")).unwrap();
        assert_eq!(scene.matches("RigidBody").count(), 21);

        let app = bevy_editor::game_runtime::check::headless_app(
            project.path(),
            crate::game::SharedPlugin,
        )
        .unwrap();
        let (count, problems) = check_scenes(app.world(), project.path()).unwrap();
        assert_eq!(count, 1);
        assert!(problems.is_empty(), "{:?}", problems[0].problems);
    }
}
