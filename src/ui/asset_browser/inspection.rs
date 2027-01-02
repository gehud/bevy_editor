//! Read-only inspection of the root asset and labels emitted by Bevy's asset loaders.

use std::{
    any::TypeId,
    collections::HashMap,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{
        AssetLoader, AssetPath, LoadContext,
        io::{AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, Reader, VecReader},
    },
    ecs::system::SystemParam,
    prelude::*,
};

use super::catalog::Catalog;

/// The size of the pictures for small tiles. Large ones use the picture of the Inspector.
const TILE_THUMBNAIL: u32 = 96;
const INSPECTION_SOURCE: &str = "editor_inspection";

pub(crate) fn register_asset_inspection_source(app: &mut App) {
    app.register_asset_source(
        INSPECTION_SOURCE,
        AssetSourceBuilder::new(|| Box::new(InspectionReader))
            .with_processed_reader(|| Box::new(InspectionReader)),
    );
}

/// Virtual requests have no file of their own. The requested file is loaded by Bevy inside
/// `DetailsLoader`, where the labeled assets can be read before the loader's output is dropped.
struct InspectionReader;

impl AssetReader for InspectionReader {
    async fn read(&self, _path: &Path) -> Result<impl Reader, AssetReaderError> {
        Ok(VecReader::new(Vec::new()))
    }

    async fn read_meta(&self, path: &Path) -> Result<impl Reader, AssetReaderError> {
        Err::<VecReader, _>(AssetReaderError::NotFound(path.into()))
    }

    async fn read_directory(&self, path: &Path) -> Result<Box<PathStream>, AssetReaderError> {
        Err(AssetReaderError::NotFound(path.into()))
    }

    async fn is_directory(&self, _path: &Path) -> Result<bool, AssetReaderError> {
        Ok(false)
    }
}

#[derive(Asset, TypePath)]
pub(in crate::ui) struct AssetDetails(pub(in crate::ui) Result<FileLabels, String>);

pub(in crate::ui) struct FileLabels {
    pub(in crate::ui) root_type: &'static str,
    pub(super) tile_thumbnail: Option<Handle<Image>>,
    pub(in crate::ui) thumbnail: Option<Handle<Image>>,
    pub(super) preview_scene: Option<AssetPath<'static>>,
    pub(in crate::ui) dimensions: Option<UVec2>,
    pub(in crate::ui) labels: Vec<(String, &'static str, TypeId)>,
    pub(in crate::ui) root_type_id: TypeId,
}

impl FileLabels {
    /// The type of the asset with this path. A model file stands for its scene.
    pub(in crate::ui) fn subject(
        &self,
        path: &AssetPath<'static>,
    ) -> Option<(TypeId, AssetPath<'static>)> {
        if let Some(label) = path.label() {
            let find = |label: &str| self.labels.iter().find(|(name, _, _)| name == label);
            // The material of a model file has one that can be drawn.
            let material = format!("{label}/std");
            if let Some((_, _, kind)) = find(&material) {
                return Some((*kind, path.clone().with_label(material)));
            }
            let (_, _, kind) = find(label)?;
            return Some((*kind, path.clone()));
        }
        Some(match &self.preview_scene {
            Some(scene) => (TypeId::of::<WorldAsset>(), scene.clone()),
            None => (self.root_type_id, path.clone()),
        })
    }
}

#[derive(TypePath)]
pub(super) struct DetailsLoader {
    /// The assets folders of the project, by the names of their sources.
    folders: HashMap<String, PathBuf>,
}

impl FromWorld for DetailsLoader {
    fn from_world(world: &mut World) -> Self {
        let project = world.get_resource::<crate::ProjectRoot>();
        let settings = world.get_resource::<crate::project::ProjectSettings>();
        let folders = project.zip(settings).map(|(project, settings)| {
            let folders = settings.asset_roots.iter();
            folders
                .map(|(name, folder)| (name.clone(), project.0.join(&folder.path)))
                .collect()
        });
        Self {
            folders: folders.unwrap_or_default(),
        }
    }
}

impl DetailsLoader {
    /// The pixels of an image. Those of a compressed texture come from the file it was made from.
    fn pixels(&self, image: &Image, path: &AssetPath) -> Option<image::DynamicImage> {
        if !image.is_compressed() {
            return image.clone().try_into_dynamic().ok();
        }
        let folder = self.folders.get(path.source().as_str()?)?;
        let bytes = std::fs::read(folder.join(path.path())).ok()?;
        image::load_from_memory(&bytes).ok()
    }
}

impl AssetLoader for DetailsLoader {
    type Asset = AssetDetails;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        _reader: &mut dyn Reader,
        _settings: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<AssetDetails, BevyError> {
        let mut parts = context.path().path().components();
        let source = parts
            .next()
            .and_then(|part| part.as_os_str().to_str())
            .ok_or("Asset inspection request has no source")?
            .to_owned();
        let path = crate::project_assets::asset_path(&parts).with_source(source);
        let loaded = match context
            .load_builder()
            .load_untyped_value(path.clone())
            .await
        {
            Ok(asset) => asset,
            Err(error) => return Ok(AssetDetails(Err(error.to_string()))),
        };
        let preview_scene = loaded.get::<bevy::gltf::Gltf>().and_then(|gltf| {
            gltf.default_scene
                .as_ref()
                .or_else(|| gltf.scenes.first())?
                .path()
                .cloned()
        });
        let image = loaded.get::<Image>();
        let dimensions = image.map(Image::size);
        let (thumbnail, tile_thumbnail) = image
            .and_then(|image| {
                let srgb = image.texture_descriptor.format.is_srgb();
                let pixels = self.pixels(image, &path)?;
                let large = Image::from_dynamic(pixels.thumbnail(192, 192), srgb, default());
                let tile = Image::from_dynamic(
                    pixels.thumbnail(TILE_THUMBNAIL, TILE_THUMBNAIL),
                    srgb,
                    default(),
                );
                Some((
                    Some(context.add_labeled_asset("Thumbnail", large)),
                    Some(context.add_labeled_asset("Tile", tile)),
                ))
            })
            .unwrap_or_default();
        let mut labels = loaded
            .iter_labels()
            .map(|label| {
                let asset = loaded
                    .get_labeled(label)
                    .expect("label came from the loader");
                (
                    label.to_owned(),
                    short_type(asset.asset_type_name()),
                    asset.asset_type_id(),
                )
            })
            .collect::<Vec<_>>();
        labels.sort_unstable_by(|(a, _, _), (b, _, _)| a.cmp(b));
        Ok(AssetDetails(Ok(FileLabels {
            thumbnail,
            tile_thumbnail,
            preview_scene,
            dimensions,
            root_type: short_type(loaded.asset_type_name()),
            root_type_id: loaded.asset_type_id(),
            labels,
        })))
    }
}

#[derive(SystemParam)]
pub(in crate::ui) struct Inspections<'w, 's> {
    server: Res<'w, AssetServer>,
    assets: Res<'w, Assets<AssetDetails>>,
    handles: Local<'s, HashMap<AssetPath<'static>, Handle<AssetDetails>>>,
}

impl Inspections<'_, '_> {
    pub(super) fn is_changed(&self) -> bool {
        self.assets.is_changed()
    }

    pub(super) fn retain_files(&mut self, catalog: &Catalog) {
        self.handles.retain(|path, _| catalog.contains_file(path));
    }

    pub(super) fn pending(&self, path: &AssetPath<'static>) -> bool {
        self.handles.get(path).is_some_and(|handle| {
            matches!(
                self.server.get_load_state(handle.id()),
                None | Some(bevy::asset::LoadState::NotLoaded | bevy::asset::LoadState::Loading)
            )
        })
    }

    /// Whether the file is loaded, or cannot be.
    pub(super) fn is_known(&self, path: &AssetPath<'static>) -> bool {
        self.handles.contains_key(path) && !self.pending(path)
    }

    pub(super) fn get(&mut self, path: &AssetPath<'static>) -> Option<&FileLabels> {
        // Inspect files when the browser lists them, and keep the result across view changes.
        let source = path.source().as_str()?;
        let handle = self
            .handles
            .entry(path.clone())
            .or_insert_with(|| self.server.load(inspection_request(source, path.path())));
        self.assets.get(handle)?.0.as_ref().ok()
    }
}

pub(in crate::ui) fn reload_asset_inspection(server: &AssetServer, path: &AssetPath) {
    if let Some(source) = path.source().as_str() {
        server.reload(inspection_request(source, path.path()));
    }
}

pub(in crate::ui) fn inspection_request(source: &str, path: &Path) -> AssetPath<'static> {
    crate::project_assets::asset_path(PathBuf::from(source).join(path))
        .with_source(INSPECTION_SOURCE)
}

pub(super) fn short_type(name: &str) -> &str {
    let base = name.split('<').next().unwrap_or(name);
    let start = base.rfind("::").map_or(0, |separator| separator + 2);
    &name[start..]
}
