//! Material files: `.mat.ron`, an [`AssetFile`] for Bevy's [`StandardMaterial`].

use bevy::{image::ImageLoaderSettings, prelude::*};

use crate::asset_file::{self, AssetFile};

const EXTENSION: &str = "mat.ron";

/// The textures that hold colors. The others hold numbers and must not be converted from sRGB.
const COLOR_TEXTURES: [&str; 3] = [
    "base_color_texture",
    "emissive_texture",
    "specular_tint_texture",
];

pub fn register(app: &mut App) {
    let file = AssetFile {
        version_header: "// bevy_editor_material_version ",
        is_data_texture: Some(|field| !COLOR_TEXTURES.contains(&field)),
        finish: |material| {
            if let Some(material) = material.downcast_mut() {
                update_culling(material);
            }
        },
        ..AssetFile::new::<StandardMaterial>(EXTENSION)
    };
    asset_file::register::<StandardMaterial>(app, file);
}

pub fn is_material(path: &std::path::Path) -> bool {
    asset_file::has_extension(path, EXTENSION)
}

/// `cull_mode` is not reflected. It follows `double_sided`.
fn update_culling(material: &mut StandardMaterial) {
    material.cull_mode = if material.double_sided {
        None
    } else {
        StandardMaterial::default().cull_mode
    };
}

/// Image settings for a texture that holds numbers.
pub fn linear(settings: &mut ImageLoaderSettings) {
    settings.is_srgb = false;
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use bevy::{
        asset::{AssetPath, LoadFromPath, UntypedHandle},
        math::Affine2,
    };

    use super::*;
    use crate::{asset_file::LoadTextures, compat::PathCollector};

    /// Remembers which textures are loaded as data.
    struct Recorder<'a>(&'a AssetServer, Vec<(String, bool)>);

    impl LoadFromPath for Recorder<'_> {
        fn load_from_path_erased(&mut self, ty: TypeId, path: AssetPath<'static>) -> UntypedHandle {
            self.1.push((path.to_string(), false));
            self.0.load_from_path_erased(ty, path)
        }
    }

    impl LoadTextures for Recorder<'_> {
        fn load_data_texture(&mut self, path: AssetPath<'static>) -> UntypedHandle {
            self.1.push((path.to_string(), true));
            self.0.load_data_texture(path)
        }
    }

    #[test]
    fn materials_round_trip_with_only_changed_fields() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>();
        register(&mut app);
        let server = app.world().resource::<AssetServer>().clone();
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let file = AssetFile::find(&registry, "a.mat.ron".as_ref()).unwrap();
        let unchanged = file
            .encode(&registry, &StandardMaterial::default())
            .unwrap();
        assert_eq!(unchanged, "// bevy_editor_material_version 1\n(\n)\n");

        let material = StandardMaterial {
            base_color: Color::srgb(1.0, 0.5, 0.0),
            // The same image as a color and as numbers.
            base_color_texture: Some(server.load("textures/a.png")),
            normal_map_texture: Some(server.load("textures/a.png")),
            alpha_mode: AlphaMode::Mask(0.25),
            double_sided: true,
            uv_transform: Affine2::from_scale(Vec2::splat(4.0)),
            ..default()
        };
        let text = file.encode(&registry, &material).unwrap();
        assert!(text.contains("textures/a.png") && !text.contains("metallic"));
        let mut loader = Recorder(&server, Vec::new());
        let read = file.load(&registry, text.as_bytes(), &mut loader).unwrap();
        let path = || "textures/a.png".to_owned();
        assert_eq!(loader.1, [(path(), false), (path(), true)]);
        assert_eq!(file.encode(&registry, read.as_ref()).unwrap(), text);
        let read = read.downcast::<StandardMaterial>().unwrap();
        assert_eq!(read.alpha_mode, AlphaMode::Mask(0.25));
        assert_eq!(read.cull_mode, None);

        let mut unused = PathCollector::default();
        let mut fails = |text: &[u8]| file.decode(&registry, text, &mut unused).is_err();
        assert!(fails(b"(metallic: \"much\")"));
        assert!(fails(b"// bevy_editor_material_version 2\n()"));
        // A material without a file cannot be referred to.
        let unsaved = StandardMaterial {
            base_color_texture: Some(server.add(Image::default())),
            ..default()
        };
        assert!(file.encode(&registry, &unsaved).is_err());
    }
}
