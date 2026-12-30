//! Material files: `.mat.ron`, a RON struct with the fields of Bevy's [`StandardMaterial`] that
//! differ from its defaults.

use bevy::{
    asset::{
        AssetLoader, AssetPath, EphemeralHandleBehavior, HandleDeserializeProcessor,
        HandleSerializeProcessor, LoadContext, LoadFromPath, io::Reader,
    },
    image::ImageLoaderSettings,
    prelude::*,
    reflect::{
        TypeRegistry,
        serde::{TypedReflectDeserializer, TypedReflectSerializer},
        structs::Struct,
    },
};
use serde::de::DeserializeSeed;

use crate::{compat::PathCollector, scene::scene_header};

pub const EXTENSION: &str = "mat.ron";
const VERSION: u32 = 1;
const VERSION_HEADER: &str = "// bevy_editor_material_version ";

/// The textures that hold colors. The others hold numbers and must not be converted from sRGB.
const COLOR_TEXTURES: [&str; 3] = [
    "base_color_texture",
    "emissive_texture",
    "specular_tint_texture",
];

pub fn is_material(path: &std::path::Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".mat.ron"))
}

/// Whether a texture field of the material holds colors.
pub fn is_color_texture(field: &str) -> bool {
    COLOR_TEXTURES.contains(&field)
}

pub fn encode(registry: &TypeRegistry, material: &StandardMaterial) -> Result<String, String> {
    let default = StandardMaterial::default();
    let handles = HandleSerializeProcessor {
        ephemeral_handle_behavior: EphemeralHandleBehavior::Error,
    };
    let mut text = format!("{VERSION_HEADER}{VERSION}\n(\n");
    for (index, (name, value)) in material.iter_fields().enumerate() {
        let unchanged = default
            .field_at(index)
            .is_some_and(|default| value.reflect_partial_eq(default) == Some(true));
        if unchanged {
            continue;
        }
        let value = TypedReflectSerializer::with_processor(value, registry, &handles);
        let value = ron::to_string(&value).map_err(|error| format!("{name}: {error}"))?;
        text.push_str(&format!("    {name}: {value},\n"));
    }
    text.push_str(")\n");
    Ok(text)
}

pub fn decode(
    registry: &TypeRegistry,
    bytes: &[u8],
    loader: &mut dyn LoadFromPath,
) -> Result<StandardMaterial, String> {
    let version: u32 = scene_header(bytes, VERSION_HEADER)
        .map(ron::de::from_bytes)
        .transpose()
        .map_err(|error| error.to_string())?
        .unwrap_or(VERSION);
    if version > VERSION {
        return Err("This material was saved by a newer version of the editor".into());
    }
    let registration = registry
        .get(std::any::TypeId::of::<StandardMaterial>())
        .ok_or("StandardMaterial is not registered")?;
    let mut processor = HandleDeserializeProcessor {
        load_from_path: loader,
    };
    let mut deserializer = ron::de::Deserializer::from_bytes(bytes).map_err(|e| e.to_string())?;
    let fields = TypedReflectDeserializer::with_processor(registration, registry, &mut processor)
        .deserialize(&mut deserializer)
        .map_err(|error| deserializer.span_error(error).to_string())?;
    deserializer
        .end()
        .map_err(|error| deserializer.span_error(error).to_string())?;
    let mut material = StandardMaterial::default();
    material
        .try_apply(fields.as_ref())
        .map_err(|error| error.to_string())?;
    update_culling(&mut material);
    Ok(material)
}

/// `cull_mode` is not reflected. It follows `double_sided`.
pub fn update_culling(material: &mut StandardMaterial) {
    material.cull_mode = if material.double_sided {
        None
    } else {
        StandardMaterial::default().cull_mode
    };
}

/// Reads a material and loads its textures with `load`, which gets the name of the field.
pub fn load_with(
    registry: &TypeRegistry,
    bytes: &[u8],
    mut load: impl FnMut(&str, AssetPath<'static>) -> Handle<Image>,
) -> Result<StandardMaterial, String> {
    let mut paths = PathCollector::default();
    let mut material = decode(registry, bytes, &mut paths)?;
    let placeholders = paths.placeholders();
    for index in 0..material.field_len() {
        let name = material.name_at(index).unwrap_or_default().to_owned();
        if let Some(texture) = material
            .field_at_mut(index)
            .and_then(|field| field.try_downcast_mut::<Option<Handle<Image>>>())
            && let Some(Handle::Uuid(uuid, _)) = texture
            && let Some(path) = placeholders.get(uuid)
        {
            *texture = Some(load(&name, path.clone()));
        }
    }
    Ok(material)
}

/// Image settings for a texture that holds numbers.
pub fn linear(settings: &mut ImageLoaderSettings) {
    settings.is_srgb = false;
}

#[derive(TypePath)]
#[type_path = "bevy_editor::material"]
pub struct MaterialLoader(AppTypeRegistry);

impl FromWorld for MaterialLoader {
    fn from_world(world: &mut World) -> Self {
        Self(world.resource::<AppTypeRegistry>().clone())
    }
}

impl AssetLoader for MaterialLoader {
    type Asset = StandardMaterial;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<StandardMaterial, BevyError> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes).await?;
        let material = load_with(&self.0.read(), &bytes, |field, path| {
            let builder = context.load_builder();
            if is_color_texture(field) {
                builder.load(path)
            } else {
                builder.with_settings(linear).load(path)
            }
        })?;
        Ok(material)
    }

    fn extensions(&self) -> &[&str] {
        &[EXTENSION]
    }
}

#[cfg(test)]
mod tests {
    use bevy::math::Affine2;

    use super::*;

    #[test]
    fn materials_round_trip_with_only_changed_fields() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>();
        let server = app.world().resource::<AssetServer>().clone();
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let unchanged = encode(&registry, &StandardMaterial::default()).unwrap();
        assert_eq!(unchanged, "// bevy_editor_material_version 1\n(\n)\n");

        let material = StandardMaterial {
            base_color: Color::srgb(1.0, 0.5, 0.0),
            normal_map_texture: Some(server.load("textures/normal.png")),
            alpha_mode: AlphaMode::Mask(0.25),
            double_sided: true,
            uv_transform: Affine2::from_scale(Vec2::splat(4.0)),
            ..default()
        };
        let text = encode(&registry, &material).unwrap();
        assert!(text.contains("textures/normal.png") && !text.contains("metallic"));
        let mut loaded = Vec::new();
        let read = load_with(&registry, text.as_bytes(), |field, path| {
            loaded.push((field.to_owned(), path.to_string()));
            server.load(path)
        })
        .unwrap();
        assert_eq!(
            loaded,
            [(
                "normal_map_texture".to_owned(),
                "textures/normal.png".into()
            )]
        );
        assert_eq!(encode(&registry, &read).unwrap(), text);
        assert_eq!(read.alpha_mode, AlphaMode::Mask(0.25));
        assert_eq!(read.cull_mode, None);

        let mut unused = PathCollector::default();
        assert!(decode(&registry, b"(metallic: \"much\")", &mut unused).is_err());
        let newer = b"// bevy_editor_material_version 2\n()";
        assert!(decode(&registry, newer, &mut unused).is_err());
        // A material without a file cannot be referred to.
        let unsaved = StandardMaterial {
            base_color_texture: Some(server.add(Image::default())),
            ..default()
        };
        assert!(encode(&registry, &unsaved).is_err());
    }
}
