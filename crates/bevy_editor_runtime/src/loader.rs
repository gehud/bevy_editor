//! Loads scene files, as a `DynamicWorld` or as a scene for `bsn!`.

use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    prelude::*,
    scene::ScenePatch,
};

use crate::scene::{attach_overrides, read_world};

/// Every scene file ends with `.` and this.
pub const SCENE_EXTENSION: &str = "bsn";

/// Reads scenes with the editor's data, which is in comments at the top.
#[derive(TypePath)]
#[type_path = "bevy_editor::scene_file::loader"]
pub struct EditorSceneLoader(AppTypeRegistry);

impl FromWorld for EditorSceneLoader {
    fn from_world(world: &mut World) -> Self {
        Self(world.resource::<AppTypeRegistry>().clone())
    }
}

impl AssetLoader for EditorSceneLoader {
    type Asset = DynamicWorld;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<DynamicWorld, BevyError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let registry = self.0.read();
        let mut scene = read_world(&registry, &bytes, context)?;
        attach_overrides(&mut scene, &bytes, &registry)?;
        Ok(scene)
    }

    fn extensions(&self) -> &[&str] {
        &[SCENE_EXTENSION]
    }
}

/// Lets `bsn!` include a scene file, as in `bsn! { :"enemy.bsn" }`. The entity becomes an instance of
/// the file, like a linked scene in the editor: what the file contains spawns as its children.
#[derive(Default, TypePath)]
#[type_path = "bevy_editor::scene_file::loader"]
pub struct ScenePatchLoader;

impl AssetLoader for ScenePatchLoader {
    type Asset = ScenePatch;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        _: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<ScenePatch, BevyError> {
        let path = context.path().clone_owned();
        let world: Handle<DynamicWorld> = context.load(path);
        let dependencies = vec![world.clone().untyped()];
        Ok(ScenePatch {
            scene: Some(Box::new(bsn! { DynamicWorldRoot(world) })),
            dependencies,
            resolved: None,
        })
    }

    fn extensions(&self) -> &[&str] {
        &[SCENE_EXTENSION]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bsn_includes_scene_files() {
        let folder = tempfile::tempdir().unwrap();
        let scene = "// bevy_editor_scene_version 1\n(resources: {}, entities: {
            1: (components: {
                \"bevy_ecs::name::Name\": \"Barrel\",
                \"bevy_transform::components::transform::Transform\": (
                    translation: (1.0, 2.0, 3.0), rotation: (0.0, 0.0, 0.0, 1.0), scale: (1.0, 1.0, 1.0)),
            }),
        })";
        std::fs::write(folder.path().join("tank.bsn"), scene).unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: folder.path().to_string_lossy().into_owned(),
                ..default()
            },
            bevy::world_serialization::WorldSerializationPlugin,
            bevy::scene::ScenePlugin,
        ));
        crate::scene::register_scene_loader(&mut app);
        crate::scene::register_scene_types(&mut app);
        let world = app.world_mut();
        let tank = world
            .queue_spawn_scene(
                bsn! { :"tank.bsn" Name("Tank") Transform { scale: Vec3::splat(2.0) } },
            )
            .id();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while app.world().get::<Children>(tank).is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the scene did not spawn"
            );
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        let world = app.world();
        assert_eq!(world.get::<Name>(tank).unwrap().as_str(), "Tank");
        assert_eq!(
            world.get::<Transform>(tank).unwrap().scale,
            Vec3::splat(2.0)
        );
        let barrel = world.get::<Children>(tank).unwrap()[0];
        assert_eq!(world.get::<Name>(barrel).unwrap().as_str(), "Barrel");
        assert_eq!(
            world.get::<Transform>(barrel).unwrap().translation,
            Vec3::new(1.0, 2.0, 3.0)
        );

        // Without a type, the file is a `DynamicWorld`, as before.
        let server = world.resource::<AssetServer>().clone();
        let untyped = server.load_builder().load_untyped("tank.bsn");
        while !server.is_loaded(&untyped) {
            assert!(std::time::Instant::now() < deadline);
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update();
        let assets = app
            .world()
            .resource::<Assets<bevy::asset::LoadedUntypedAsset>>();
        let loaded = assets.get(&untyped).unwrap();
        assert!(loaded.handle.clone().try_typed::<DynamicWorld>().is_ok());
    }
}
