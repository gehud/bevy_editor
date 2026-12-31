//! Files from any 1.x version open in later 1.x versions. Each version has a folder in `files`, which
//! never changes. When a format changes, add a folder with files of the new version.

use std::path::{Path, PathBuf};

use bevy::{
    ecs::entity::Entity, platform::collections::HashMap, prelude::*,
    world_serialization::DynamicWorld,
};
use bevy_editor_runtime::{
    Animator, AssetFileExt, Clip, KeyValue, Motion, SheetGrid, SpriteSheet, Tilemap,
    asset_file::AssetFile,
    check::{check_scenes, headless_app},
    compat::PathCollector,
    overrides::{InstanceOverrides, OverrideKind},
    project::ProjectSettings,
    scene::{attach_overrides, decode_with, instance_references, saved_key_cursor},
};
use serde::Deserialize;

#[derive(Component, Reflect, Default, Debug, PartialEq)]
#[reflect(Component, Default)]
struct Health {
    current: f32,
}

#[derive(Component, Reflect, Default)]
#[reflect(Component, Default)]
struct Target {
    #[entities]
    entity: Option<Entity>,
    #[entities]
    aim: Option<Entity>,
    weapon: Option<Handle<Weapon>>,
    health: HashMap<String, Health>,
}

#[derive(Asset, Reflect, Default)]
struct Weapon {
    damage: f32,
    icon: Option<Handle<Image>>,
    /// Newer than the files.
    range: f32,
}

struct Types;

impl Plugin for Types {
    fn build(&self, app: &mut App) {
        app.register_type::<Health>()
            .register_type::<Target>()
            .register_asset_file::<Weapon>("weapon");
    }
}

fn folder(version: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/files")
        .join(version)
}

fn open(version: &str) -> (PathBuf, App) {
    let root = folder(version);
    let app = headless_app(&root, Types).unwrap();
    (root, app)
}

fn scene(app: &App, file: &Path) -> DynamicWorld {
    let bytes = std::fs::read(file).unwrap();
    let registry = app.world().resource::<AppTypeRegistry>();
    let mut scene = decode_with(registry, &bytes, &mut PathCollector::default()).unwrap();
    attach_overrides(&mut scene, &bytes, &registry.read()).unwrap();
    scene
}

fn get<C: Component + FromReflect + TypePath>(scene: &DynamicWorld, id: u64) -> C {
    let entity = scene
        .entities
        .iter()
        .find(|entity| entity.entity.to_bits() == id);
    entity
        .unwrap()
        .components
        .iter()
        .find(|component| component.represents::<C>())
        .and_then(|component| C::from_reflect(component.as_ref()))
        .unwrap()
}

fn asset<T: FromReflect>(app: &App, file: &Path) -> (T, Vec<String>) {
    let registry = app.world().resource::<AppTypeRegistry>().read();
    let mut paths = PathCollector::default();
    let bytes = std::fs::read(file).unwrap();
    let asset = AssetFile::find(&registry, file)
        .unwrap()
        .decode(&registry, &bytes, &mut paths)
        .unwrap();
    let paths = paths.0.iter().map(ToString::to_string).collect();
    (T::from_reflect(asset.as_partial_reflect()).unwrap(), paths)
}

#[test]
fn every_version_has_no_unreadable_files() {
    let mut versions = 0;
    for entry in std::fs::read_dir(folder("")).unwrap() {
        let root = entry.unwrap().path();
        let app = headless_app(&root, Types).unwrap();
        let (count, problems) = check_scenes(app.world(), &root).unwrap();
        for file in &problems {
            println!("{}: {:?}", file.path.display(), file.problems);
        }
        assert!(count >= 10, "{count} files");
        assert!(problems.is_empty());
        versions += 1;
    }
    assert!(versions > 0);
}

#[test]
fn project_settings_of_1_0() {
    #[derive(Deserialize)]
    struct Physics {
        gravity: f32,
    }
    let settings = ProjectSettings::load(&folder("1.0")).unwrap();
    assert_eq!(settings.asset_roots["shared"].path, Path::new("assets"));
    assert_eq!(
        settings.startup_scene.as_deref(),
        Some(Path::new("assets/scenes/main.bsn"))
    );
    assert_eq!(settings.build_command.len(), 4);
    assert_eq!(settings.launch_arguments, ["--level", "2"]);
    assert_eq!(settings.game_instances, 2);
    assert!(settings.mipmaps);
    assert_eq!(settings.export.name.as_deref(), Some("My Game"));
    assert_eq!(settings.export.include, [Path::new("assets/voices")]);
    // The file also has the setting `compress_textures`, which does not exist any more.
    assert!(settings.export.all_assets && settings.process_assets);
    let physics: Physics = settings.extension("physics").unwrap().unwrap();
    assert_eq!(physics.gravity, 9.5);
}

#[test]
fn scenes_of_1_0() {
    let (root, app) = open("1.0");
    let file = root.join("assets/scenes/main.bsn");
    let main = scene(&app, &file);
    assert_eq!(main.entities.len(), 3);
    assert_eq!(get::<Name>(&main, 2).as_str(), "Child");
    assert_eq!(get::<ChildOf>(&main, 2).parent().to_bits(), 1);
    assert_eq!(get::<Transform>(&main, 2).translation, Vec3::Y * 2.0);
    let target: Target = get(&main, 2);
    assert_eq!(target.entity.map(Entity::to_bits), Some(1));
    assert_eq!(target.aim.map(Entity::to_bits), Some(8));
    assert!(target.weapon.is_some());
    assert_eq!(target.health["arm"], Health { current: 2.5 });

    let overrides: InstanceOverrides = get(&main, 3);
    let [moved, removed] = &overrides.0[..] else {
        panic!("two overrides")
    };
    let value = moved.value(app.world()).expect("a readable override");
    assert_eq!(
        value.downcast_ref::<Vec3>(),
        Some(&Vec3::new(1.0, 2.0, 3.0))
    );
    assert_eq!(removed.target.kind, OverrideKind::RemovedComponent);

    let bytes = std::fs::read(file).unwrap();
    assert_eq!(saved_key_cursor(&bytes).unwrap(), Some(9));
    let references = instance_references(&bytes).unwrap();
    assert_eq!((references[0].reference, references[0].root), (8, 3));

    let flat = scene(&app, &root.join("assets/scenes/2d.bsn"));
    let sheet: SpriteSheet = get(&flat, 3);
    assert_eq!(
        sheet.grid,
        SheetGrid {
            columns: 4,
            rows: 1,
            ..default()
        }
    );
    assert_eq!(get::<Tilemap>(&flat, 2).size, UVec2::new(26, 14));
}

#[test]
fn asset_files_of_1_0() {
    let (root, app) = open("1.0");
    let assets = root.join("assets");
    let (material, paths) = asset::<StandardMaterial>(&app, &assets.join("materials/brick.mat"));
    assert_eq!(material.perceptual_roughness, 0.75);
    assert_eq!(paths, ["project://textures/brick.png"]);

    let (weapon, paths) = asset::<Weapon>(&app, &assets.join("weapons/sword.weapon"));
    assert_eq!((weapon.damage, weapon.range), (40.0, 0.0));
    assert!(weapon.icon.is_some());
    assert_eq!(paths, ["project://textures/brick.png"]);

    let (clip, _) = asset::<Clip>(&app, &assets.join("animations/door.clip"));
    assert_eq!(clip.duration, 4.0);
    assert_eq!(clip.tracks[0].keys.len(), 4);
    assert!(matches!(
        clip.tracks[1].keys[1].value,
        KeyValue::Number(90000.0)
    ));

    let (animator, _) = asset::<Animator>(&app, &assets.join("animations/fox.animator"));
    let body = &animator.layers[0];
    assert_eq!((body.states.len(), body.transitions.len()), (2, 2));
    assert!(matches!(&body.states[0].motion, Motion::Blend { clips, .. } if clips.len() == 3));
}
