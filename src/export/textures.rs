//! Stores textures in the BC7 format, which graphics cards read without unpacking.
//!
//! A compressed texture keeps its path, so nothing that refers to it changes. Its import settings
//! tell the game that the file has another format than its name says.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    thread,
};

use bevy::image::{ImageFormat, ImageFormatSetting, ImageLoader};
use ctt::{
    AlphaMode, ColorSpace, Container, ConvertSettings, Format, FormatDesc, ImageRef, SurfaceRef,
    TargetFormat, TextureKind, convert_and_encode, encoders::Encoder,
};

use crate::{
    project::ProjectResult,
    project_assets::sidecar,
    ui::{read_import_settings, write_import_settings},
};

/// Compresses files below `folder`. The value tells whether the texture holds colors.
pub(super) fn compress(
    folder: &Path,
    textures: &BTreeMap<PathBuf, bool>,
    mipmaps: bool,
) -> ProjectResult<()> {
    if textures.is_empty() {
        return Ok(());
    }
    println!("Compressing {} textures", textures.len());
    let waiting = Mutex::new(textures.iter());
    let problems = Mutex::new(Vec::new());
    let threads = thread::available_parallelism().map_or(1, usize::from);
    thread::scope(|scope| {
        for _ in 0..threads.min(textures.len()) {
            scope.spawn(|| {
                loop {
                    let next = waiting.lock().unwrap().next();
                    let Some((path, &color)) = next else {
                        break;
                    };
                    match compress_file(&folder.join(path), color, mipmaps) {
                        Ok(None) => {}
                        // The game works with the original, so this does not stop the export.
                        Ok(Some(reason)) => {
                            println!("  {} stays as it is: {reason}", path.display());
                        }
                        Err(error) => {
                            let mut problems = problems.lock().unwrap();
                            problems.push(format!("{}: {error}", path.display()));
                        }
                    }
                }
            });
        }
    });
    let problems = problems.into_inner().unwrap();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n").into())
    }
}

/// Returns why a file was left alone.
fn compress_file(path: &Path, color: bool, mipmaps: bool) -> ProjectResult<Option<String>> {
    let meta = sidecar(path);
    let mut settings = read_import_settings::<ImageLoader>(fs::read(&meta).ok().as_deref())?;
    let image = match image::ImageReader::open(path)?
        .with_guessed_format()?
        .decode()
    {
        Ok(image) => image.into_rgba8(),
        Err(error) => return Ok(Some(error.to_string())),
    };
    let (width, height) = image.dimensions();
    if width % 4 != 0 || height % 4 != 0 {
        return Ok(Some(format!(
            "{width} × {height} pixels, which are not multiples of 4"
        )));
    }
    let opaque = image.pixels().all(|pixel| pixel[3] == 255);
    let (from, to, color_space) = if color {
        (
            Format::R8G8B8A8_SRGB,
            Format::BC7_SRGB_BLOCK,
            ColorSpace::Srgb,
        )
    } else {
        (
            Format::R8G8B8A8_UNORM,
            Format::BC7_UNORM_BLOCK,
            ColorSpace::Linear,
        )
    };
    let surface = SurfaceRef {
        data: image.as_raw(),
        width,
        height,
        depth: 1,
        stride: width * 4,
        slice_stride: 0,
    };
    let source = ImageRef {
        surfaces: vec![vec![surface]],
        kind: TextureKind::Texture2D,
        desc: FormatDesc {
            format: from,
            color_space,
            alpha: if opaque {
                AlphaMode::Opaque
            } else {
                AlphaMode::Straight
            },
        },
    };
    let convert = ConvertSettings {
        format: Some(TargetFormat::Compressed {
            format: to,
            encoder: Encoder::Auto,
        }),
        mipmap: mipmaps,
        ..Default::default()
    };
    // The files are packed later, so they need no compression of their own.
    let bytes = convert_and_encode(source, convert, Container::ktx2())?;
    settings.format = ImageFormatSetting::Format(ImageFormat::Ktx2);
    settings.is_srgb = color;
    fs::write(path, bytes)?;
    fs::write(meta, write_import_settings::<ImageLoader>(&settings)?)?;
    Ok(None)
}

#[cfg(test)]
mod tests {
    use bevy::{image::CompressedImageFormats, prelude::*, render::render_resource::TextureFormat};

    use super::*;

    #[test]
    fn compressed_textures_load_under_their_old_path() {
        let folder = tempfile::tempdir().unwrap();
        let save = |name: &str, size: u32| {
            let pixel = image::Rgba([200, 100, 50, 255]);
            let image = image::RgbaImage::from_pixel(size, size, pixel);
            image.save(folder.path().join(name)).unwrap();
        };
        save("color.png", 64);
        save("normal.png", 32);
        save("odd.png", 30);
        let textures = [
            ("color.png", true),
            ("normal.png", false),
            ("odd.png", true),
        ];
        let textures = textures.map(|(path, color)| (path.into(), color)).into();
        compress(folder.path(), &textures, true).unwrap();
        assert!(!folder.path().join("odd.png.meta").exists());

        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: folder.path().to_string_lossy().into_owned(),
                ..default()
            },
            ImagePlugin::default(),
        ))
        .register_asset_loader(ImageLoader::new(CompressedImageFormats::BC));
        let server = app.world().resource::<AssetServer>().clone();
        let handles: Vec<Handle<Image>> = ["color.png", "normal.png", "odd.png"]
            .map(|path| server.load(path))
            .into();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !handles.iter().all(|handle| server.is_loaded(handle)) {
            assert!(std::time::Instant::now() < deadline);
            for handle in &handles {
                assert!(!server.load_state(handle).is_failed());
            }
            app.update();
            thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update();
        let images = app.world().resource::<Assets<Image>>();
        let found: Vec<_> = handles
            .iter()
            .map(|handle| {
                let texture = &images.get(handle).unwrap().texture_descriptor;
                (texture.format, texture.size.width, texture.mip_level_count)
            })
            .collect();
        assert_eq!(
            found,
            [
                (TextureFormat::Bc7RgbaUnormSrgb, 64, 7),
                (TextureFormat::Bc7RgbaUnorm, 32, 6),
                (TextureFormat::Rgba8UnormSrgb, 30, 1),
            ]
        );
    }
}
