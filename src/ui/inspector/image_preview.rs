//! Images in the preview pane, as large as fits.

use std::sync::Arc;

use bevy::{
    prelude::*,
    render::render_resource::{TextureDimension, TextureFormat, TextureSampleType},
};

use super::preview::{InspectorPreview, PreviewTarget};
use crate::ui::{
    asset_browser::{AssetDetails, inspection_request},
    style::{ink, label},
};

pub(super) struct ImagePreview;

/// Small images are not enlarged more than this.
const LARGEST_SCALE: f32 = 8.0;

/// An image that fills its parent, but keeps its shape.
#[derive(Component, Clone)]
pub(in crate::ui) struct FittedImage {
    /// Shown once it is loaded, if the interface can show it.
    image: Arc<Handle<Image>>,
    size: Vec2,
}

impl InspectorPreview for ImagePreview {
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        let server = world.resource::<AssetServer>();
        let PreviewTarget::Asset(path) = target else {
            return Box::new(bsn! { Node {} });
        };
        let details = path.source().as_str().and_then(|source| {
            let request = inspection_request(source, path.path());
            let handle = server.get_handle::<AssetDetails>(request)?;
            let details = world.resource::<Assets<AssetDetails>>().get(&handle)?;
            details.0.as_ref().ok()
        });
        // The textures of a model have no thumbnail.
        let thumbnail = details
            .filter(|_| path.label().is_none())
            .and_then(|details| Some((details.thumbnail.clone()?, details.dimensions?)));
        let image = Arc::new(server.load::<Image>(path.clone()));
        let (thumbnail, size) = match thumbnail {
            Some((thumbnail, size)) => (thumbnail, size.as_vec2()),
            None => (Handle::default(), Vec2::ZERO),
        };
        let fitted = FittedImage { image, size };
        Box::new(bsn! {
            fitted
            ImageNode { image: {thumbnail} }
            Node { width: px(0), height: px(0), flex_shrink: 0.0 }
        })
    }

    fn info(&self, world: &World, target: &PreviewTarget) -> String {
        let PreviewTarget::Asset(path) = target else {
            return String::new();
        };
        let server = world.resource::<AssetServer>();
        let image = server
            .get_handle::<Image>(path)
            .and_then(|handle| world.resource::<Assets<Image>>().get(&handle));
        image.map_or_else(String::new, |image| {
            let size = image.size();
            let format = image.texture_descriptor.format;
            format!("{} × {} · {format:?}", size.x, size.y)
        })
    }
}

/// Whether the interface can draw it. It cannot draw cube maps, and some formats.
fn is_drawable(image: &Image) -> bool {
    let texture = &image.texture_descriptor;
    texture.dimension == TextureDimension::D2
        && texture.size.depth_or_array_layers == 1
        && texture.format != TextureFormat::Rgba32Float
        && matches!(
            texture.format.sample_type(None, None),
            Some(TextureSampleType::Float { filterable: true })
        )
}

pub(in crate::ui) fn fit_images(
    images: Res<Assets<Image>>,
    mut nodes: Query<(
        Entity,
        &mut FittedImage,
        &mut ImageNode,
        &mut Node,
        &ChildOf,
    )>,
    areas: Query<&ComputedNode>,
    mut commands: Commands,
) {
    for (entity, mut fitted, mut shown, mut node, parent) in &mut nodes {
        if shown.image != *fitted.image
            && let Some(image) = images.get(&*fitted.image)
        {
            if is_drawable(image) {
                shown.image = (*fitted.image).clone();
                fitted.size = image.size_f32();
            } else if fitted.size == Vec2::ZERO {
                let parent = parent.parent();
                commands.entity(entity).despawn();
                commands.entity(parent).apply_scene(bsn! {
                    Children [ @label("This image cannot be shown", ink::DIM) ]
                });
                continue;
            }
        }
        let Ok(area) = areas.get(parent.parent()) else {
            continue;
        };
        let area = area.size() * area.inverse_scale_factor - Vec2::splat(12.0);
        if fitted.size.min_element() <= 0.0 || area.min_element() <= 0.0 {
            continue;
        }
        let scale = (area / fitted.size).min_element().min(LARGEST_SCALE);
        let size = fitted.size * scale;
        if (node.width, node.height) != (px(size.x), px(size.y)) {
            node.width = px(size.x);
            node.height = px(size.y);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::{
        asset::RenderAssetUsages, image::TextureFormatPixelInfo, render::render_resource::Extent3d,
    };

    #[test]
    fn images_that_the_interface_cannot_draw_are_recognized() {
        let image = |layers, format: TextureFormat| {
            let size = Extent3d {
                width: 4,
                height: 4,
                depth_or_array_layers: layers,
            };
            let pixel = vec![0; format.pixel_size().unwrap()];
            Image::new_fill(
                size,
                TextureDimension::D2,
                &pixel,
                format,
                RenderAssetUsages::all(),
            )
        };
        assert!(is_drawable(&image(1, TextureFormat::Rgba8UnormSrgb)));
        assert!(is_drawable(&image(1, TextureFormat::Rgba16Float)));
        assert!(!is_drawable(&image(6, TextureFormat::Rgba8UnormSrgb)));
        assert!(!is_drawable(&image(1, TextureFormat::Rgba32Float)));
        assert!(!is_drawable(&image(1, TextureFormat::R32Uint)));
    }
}
