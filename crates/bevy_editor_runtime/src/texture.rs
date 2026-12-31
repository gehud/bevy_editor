//! Stores textures in the BC7 format, which graphics cards read without unpacking.

use std::io::Cursor;

use bevy::{
    asset::{
        AssetPath,
        io::{Reader, Writer},
        meta::{AssetAction, AssetMeta, AssetMetaDyn},
        processor::{Process, ProcessContext, ProcessError},
    },
    image::{ImageFormat, ImageFormatSetting, ImageLoader, ImageLoaderSettings},
    prelude::*,
    tasks::futures_lite::AsyncWriteExt,
};
use ctt::{
    AlphaMode, ColorSpace, Container, ConvertSettings, Format, FormatDesc, ImageRef, SurfaceRef,
    TargetFormat, TextureKind, convert_and_encode, encoders::Encoder,
};
use serde::{Deserialize, Serialize};

/// The sizes of an image that BC7 can store are multiples of this.
const BLOCK: u32 = 4;

/// Compresses a texture, or keeps it as it is.
#[derive(TypePath)]
#[type_path = "bevy_editor_runtime"]
pub struct TextureProcessor;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TextureSettings {
    /// How the game loads the texture.
    pub loader: ImageLoaderSettings,
    pub compress: bool,
    /// Whether a compressed texture has smaller versions of itself for distant surfaces.
    pub mipmaps: bool,
}

impl Default for TextureSettings {
    fn default() -> Self {
        Self {
            loader: default(),
            compress: true,
            mipmaps: true,
        }
    }
}

impl TextureSettings {
    /// The contents of the `.meta` file.
    pub fn meta(self) -> Vec<u8> {
        let action = AssetAction::Process {
            processor: TextureProcessor::type_path().to_owned(),
            settings: self,
        };
        AssetMetaDyn::serialize(&AssetMeta::<(), TextureProcessor>::new(action))
    }

    /// Reads a `.meta` file. `None` if it is for another processor or for a loader.
    pub fn read(meta: &[u8]) -> Option<Self> {
        match ron::de::from_bytes::<AssetMeta<(), TextureProcessor>>(meta)
            .ok()?
            .asset
        {
            AssetAction::Process {
                processor,
                settings,
            } if [
                TextureProcessor::type_path(),
                TextureProcessor::short_type_path(),
            ]
            .contains(&processor.as_str()) =>
            {
                Some(settings)
            }
            _ => None,
        }
    }
}

impl Process for TextureProcessor {
    type Settings = TextureSettings;
    type OutputLoader = ImageLoader;

    async fn process(
        &self,
        context: &mut ProcessContext<'_>,
        settings: &TextureSettings,
        writer: &mut Writer,
    ) -> Result<ImageLoaderSettings, ProcessError> {
        let path: AssetPath<'static> = context.path().clone();
        let mut bytes = Vec::new();
        let read = Reader::read_to_end(context.asset_reader(), &mut bytes).await;
        read.map_err(|error| ProcessError::AssetReaderError {
            path: path.clone(),
            err: error.into(),
        })?;
        let mut loader = settings.loader.clone();
        if settings.compress {
            match compress(&bytes, loader.is_srgb, settings.mipmaps) {
                Ok(compressed) => {
                    bytes = compressed;
                    loader.format = ImageFormatSetting::Format(ImageFormat::Ktx2);
                }
                // The game works with the original.
                Err(reason) => warn!("{path} is not compressed: {reason}"),
            }
        }
        let written = writer.write_all(&bytes).await;
        written.map_err(|error| ProcessError::AssetWriterError {
            path,
            err: error.into(),
        })?;
        Ok(loader)
    }
}

fn compress(bytes: &[u8], color: bool, mipmaps: bool) -> Result<Vec<u8>, String> {
    let image = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|error| error.to_string())?
        .decode()
        .map_err(|error| error.to_string())?
        .into_rgba8();
    let (width, height) = image.dimensions();
    if !width.is_multiple_of(BLOCK) || !height.is_multiple_of(BLOCK) {
        return Err(format!(
            "it has {width} × {height} pixels, which are not multiples of {BLOCK}"
        ));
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
    // Exported games are packed later, so the file needs no compression of its own.
    convert_and_encode(source, convert, Container::ktx2()).map_err(|error| error.to_string())
}
