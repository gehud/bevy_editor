//! Preserve editor metadata in RON comments so the game can still load the scene body.

use bevy::{
    asset::{AssetLoader, LoadContext, io::Reader},
    prelude::*,
};

use crate::scene::{attach_overrides, read_world};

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
        &["scn", "scn.ron"]
    }
}
