//! Stores textures in the BC7 format, which graphics cards read without unpacking.
//!
//! A compressed texture keeps its path, so nothing that refers to it changes. Its import settings
//! tell the game that the file has another format than its name says.
//!
//! Results are kept for the next export, because the conversion is slow.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{Cursor, Write},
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
    cache: &Path,
) -> ProjectResult<()> {
    if textures.is_empty() {
        return Ok(());
    }
    println!("Compressing {} textures", textures.len());
    fs::create_dir_all(cache)?;
    let used = Mutex::new(BTreeSet::new());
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
                    match compress_file(&folder.join(path), color, mipmaps, cache) {
                        Ok(Compressed::File(file)) => {
                            used.lock().unwrap().insert(file);
                        }
                        // The game works with the original, so this does not stop the export.
                        Ok(Compressed::Unchanged(reason)) => {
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
    // Older versions of the textures are not needed again.
    let used = used.into_inner().unwrap();
    for entry in fs::read_dir(cache)? {
        let path = entry?.path();
        if !used.contains(&path) {
            fs::remove_file(path)?;
        }
    }
    let problems = problems.into_inner().unwrap();
    if problems.is_empty() {
        Ok(())
    } else {
        Err(problems.join("\n").into())
    }
}

enum Compressed {
    /// The file in the cache.
    File(PathBuf),
    /// Why a file was left alone.
    Unchanged(String),
}

/// Change this when the conversion gives other results.
const VERSION: u8 = 1;

fn compress_file(
    path: &Path,
    color: bool,
    mipmaps: bool,
    cache: &Path,
) -> ProjectResult<Compressed> {
    let original = fs::read(path)?;
    let mut hash = blake3::Hasher::new();
    hash.update(&[VERSION, u8::from(color), u8::from(mipmaps)]);
    hash.update(&original);
    let cached = cache.join(hash.finalize().to_hex().as_str());
    if !cached.is_file() {
        let bytes = match convert(&original, color, mipmaps)? {
            Ok(bytes) => bytes,
            Err(reason) => return Ok(Compressed::Unchanged(reason)),
        };
        // An export that stops here must not leave half of a file.
        let mut file = tempfile::NamedTempFile::new_in(cache)?;
        file.write_all(&bytes)?;
        file.persist(&cached)?;
    }
    let meta = sidecar(path);
    let mut settings = read_import_settings::<ImageLoader>(fs::read(&meta).ok().as_deref())?;
    settings.format = ImageFormatSetting::Format(ImageFormat::Ktx2);
    settings.is_srgb = color;
    fs::copy(&cached, path)?;
    fs::write(meta, write_import_settings::<ImageLoader>(&settings)?)?;
    Ok(Compressed::File(cached))
}

/// The inner error is why an image cannot be converted.
fn convert(bytes: &[u8], color: bool, mipmaps: bool) -> ProjectResult<Result<Vec<u8>, String>> {
    let image = match image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()?
        .decode()
    {
        Ok(image) => image.into_rgba8(),
        Err(error) => return Ok(Err(error.to_string())),
    };
    let (width, height) = image.dimensions();
    if width % 4 != 0 || height % 4 != 0 {
        return Ok(Err(format!(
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
    Ok(Ok(convert_and_encode(source, convert, Container::ktx2())?))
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
        let cache = tempfile::tempdir().unwrap();
        let old = cache.path().join("old");
        fs::write(&old, "old").unwrap();
        let originals = tempfile::tempdir().unwrap();
        fs::copy(
            folder.path().join("color.png"),
            originals.path().join("color.png"),
        )
        .unwrap();
        compress(folder.path(), &textures, true, cache.path()).unwrap();
        assert!(!old.exists());
        // The second time, the result comes from the cache.
        let cached = |path: PathBuf| -> Vec<PathBuf> {
            let files = fs::read_dir(path).unwrap();
            files.map(|file| file.unwrap().path()).collect()
        };
        assert_eq!(cached(cache.path().into()).len(), 2);
        let color = [("color.png".into(), true)].into();
        compress(originals.path(), &color, true, cache.path()).unwrap();
        let file = &cached(cache.path().into())[..];
        assert_eq!(file.len(), 1);
        fs::write(&file[0], "marked").unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([200, 100, 50, 255]))
            .save(originals.path().join("color.png"))
            .unwrap();
        compress(originals.path(), &color, true, cache.path()).unwrap();
        let bytes = fs::read(originals.path().join("color.png")).unwrap();
        assert_eq!(bytes, b"marked");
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
