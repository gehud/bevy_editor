//! Finds the asset files that a game needs.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{
        AssetPath,
        meta::{AssetActionMinimal, AssetMetaMinimal},
    },
    image::ImageLoader,
    prelude::*,
    reflect::TypeRegistry,
};
use bevy_editor_runtime::{asset_file::AssetFile, texture::TextureSettings};

use crate::{
    project::{ProjectResult, ProjectSettings},
    project_assets::{AssetUses, collect_files, gltf, is_scene, sidecar},
    ui::read_import_settings,
};

/// Paths are relative to the project.
#[derive(Default)]
pub(super) struct Assets {
    pub files: BTreeSet<PathBuf>,
    pub left_out: Vec<PathBuf>,
    /// Textures that can be compressed.
    pub textures: BTreeMap<PathBuf, TextureSettings>,
    pub problems: Vec<String>,
}

/// Larger files are not searched for the paths of other assets.
const TEXT_LIMIT: u64 = 1 << 20;

pub(super) fn collect(
    world: &World,
    project: &Path,
    settings: &ProjectSettings,
) -> ProjectResult<Assets> {
    let scene = (settings.startup_scene.as_ref())
        .ok_or("Set a startup scene in Project Settings. The exported game starts with it.")?;
    let registry = world.resource::<AppTypeRegistry>();
    let uses = AssetUses::of_project(project, settings, registry)?;
    let used = uses.used_by_file();

    // All files, with the paths that code can load them by. Folders of assets can overlap.
    let mut all: BTreeMap<PathBuf, Vec<String>> = BTreeMap::new();
    for folder in settings.asset_roots.values() {
        let folder = project.join(&folder.path);
        if !folder.is_dir() {
            return Err(format!("The asset folder {} does not exist.", folder.display()).into());
        }
        let folder = folder.canonicalize()?;
        let mut files = BTreeSet::new();
        collect_files(&folder, &mut files, &|_| true)?;
        for file in files {
            if file
                .extension()
                .is_some_and(|extension| extension == "meta")
            {
                continue;
            }
            let path = file.strip_prefix(&folder)?.to_string_lossy();
            let path = path.replace('\\', "/");
            all.entry(file).or_default().push(path);
        }
    }

    let mut waiting = Vec::new();
    let scene = project.join(scene);
    waiting.push(
        scene
            .canonicalize()
            .map_err(|error| format!("The startup scene {}: {error}", scene.display()))?,
    );
    for path in &settings.export.include {
        let path = project
            .join(path)
            .canonicalize()
            .map_err(|error| format!("{} to export: {error}", path.display()))?;
        if path.is_dir() {
            let mut files = BTreeSet::new();
            collect_files(&path, &mut files, &|_| true)?;
            waiting.extend(files);
        } else {
            waiting.push(path);
        }
    }
    if settings.export.all_assets {
        waiting.extend(all.keys().cloned());
    } else {
        waiting.extend(mentioned(&source_code(project)?, &all));
    }

    let mut result = Assets::default();
    let mut found = BTreeSet::new();
    while let Some(file) = waiting.pop() {
        if !found.insert(file.clone()) {
            continue;
        }
        if !file.is_file() {
            // The user of the file is known, but the message is about all of them anyway.
            result
                .problems
                .push(format!("Missing asset: {}", file.display()));
            found.remove(&file);
            continue;
        }
        if uses.unreadable.contains(&file) {
            return Err(format!(
                "{} cannot be read. Check All Scenes shows why.",
                file.strip_prefix(project).unwrap_or(&file).display()
            )
            .into());
        }
        if let Some(assets) = used.get(file.as_path()) {
            waiting.extend(assets.iter().map(|path| path.to_path_buf()));
        }
        if is_shader(&file) {
            // Shaders import each other by names, so they stay together.
            waiting.extend(all.keys().filter(|file| is_shader(file)).cloned());
        }
        // Also in scenes and asset files: a text field can hold a path.
        if is_data(&file, &registry.read()) && file.metadata()?.len() < TEXT_LIMIT {
            waiting.extend(mentioned(&String::from_utf8_lossy(&fs::read(&file)?), &all));
        }
    }
    result.problems.sort_unstable();
    result.problems.dedup();

    let relative = |file: &Path| -> ProjectResult<PathBuf> {
        Ok(file
            .strip_prefix(project)
            .map_err(|_| format!("{} is not in the project folder", file.display()))?
            .to_owned())
    };
    for file in all.keys().filter(|file| !found.contains(*file)) {
        result.left_out.push(relative(file)?);
    }
    for (file, color) in textures(project, settings, &found, &used) {
        let own = fs::read(sidecar(&file)).ok();
        if own.as_deref().is_some_and(has_processor) {
            continue;
        }
        let mut loader = match read_import_settings::<ImageLoader>(own.as_deref()) {
            Ok(loader) => loader,
            Err(problem) => {
                let file = relative(&file)?;
                (result.problems).push(format!("Import settings of {}: {problem}", file.display()));
                continue;
            }
        };
        loader.is_srgb = color;
        let compressed = TextureSettings {
            loader,
            compress: true,
            mipmaps: settings.mipmaps,
        };
        result.textures.insert(relative(&file)?, compressed);
    }
    for file in found {
        let settings = sidecar(&file);
        if settings.is_file() {
            result.files.insert(relative(&settings)?);
        }
        result.files.insert(relative(&file)?);
    }
    Ok(result)
}

/// Whether import settings name an asset processor.
fn has_processor(meta: &[u8]) -> bool {
    ron::de::from_bytes::<AssetMetaMinimal>(meta)
        .is_ok_and(|meta| matches!(meta.asset, AssetActionMinimal::Process { .. }))
}

/// The text of the project's Rust files.
fn source_code(project: &Path) -> ProjectResult<String> {
    let mut files = BTreeSet::new();
    collect_files(project, &mut files, &|path| {
        path.extension().is_some_and(|extension| extension == "rs")
    })?;
    let mut code = String::new();
    for file in files {
        code.push_str(&String::from_utf8_lossy(&fs::read(file)?));
    }
    Ok(code)
}

/// The assets whose path is in a text, such as `"textures/a.png"`, `"project://textures/a.png"` or
/// `"models/b.glb#Scene0"`. The path of a folder stands for everything in it.
fn mentioned(text: &str, all: &BTreeMap<PathBuf, Vec<String>>) -> Vec<PathBuf> {
    let starts = |path: &str| {
        text.match_indices(path).any(|(start, _)| {
            let before = text[..start].chars().next_back();
            let after = text[start + path.len()..].chars().next();
            matches!(before, Some('"' | '\'' | '/'))
                && matches!(after, Some('"' | '\'' | '#' | '\\'))
        })
    };
    let mut folders = BTreeMap::new();
    let mut in_folder = |path: &str| {
        path.match_indices('/').any(|(end, _)| {
            let folder = &path[..end];
            *folders.entry(folder.to_owned()).or_insert_with(|| {
                [format!("\"{folder}\""), format!("\"{folder}/\"")]
                    .iter()
                    .any(|quoted| text.contains(quoted.as_str()))
            })
        })
    };
    all.iter()
        .filter(|(_, paths)| paths.iter().any(|path| starts(path) || in_folder(path)))
        .map(|(file, _)| file.clone())
        .collect()
}

fn has_extension(path: &Path, extensions: &[&str]) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| extensions.contains(&extension))
}

fn is_shader(path: &Path) -> bool {
    has_extension(path, &["wesl", "wgsl", "glsl", "vert", "frag"])
}

fn is_data(path: &Path, registry: &TypeRegistry) -> bool {
    is_scene(path)
        || AssetFile::find(registry, path).is_some()
        || has_extension(path, &["ron", "json", "toml", "txt", "csv", "yaml", "yml"])
}

fn is_material(path: &Path) -> bool {
    has_extension(path, &["mat"])
}

/// The textures that only materials and models use. Anything else may read the pixels of an image,
/// as tilemaps do, or needs them unchanged, as pixel art does.
fn textures(
    project: &Path,
    settings: &ProjectSettings,
    files: &BTreeSet<PathBuf>,
    used: &BTreeMap<&Path, BTreeSet<&Path>>,
) -> BTreeMap<PathBuf, bool> {
    let mut found: BTreeMap<PathBuf, Option<bool>> = BTreeMap::new();
    let mut add = |file: PathBuf, color: Option<bool>| {
        let known = found.entry(file).or_insert(color);
        if *known != color {
            *known = None;
        }
    };
    for user in files {
        if gltf::is_model(user) {
            for (path, color) in model_textures(project, settings, user) {
                add(path, color);
            }
            continue;
        }
        for asset in used.get(user.as_path()).into_iter().flatten() {
            let color = is_material(user).then(|| {
                let bytes = fs::read(sidecar(asset)).ok();
                read_import_settings::<ImageLoader>(bytes.as_deref())
                    .ok()
                    .filter(|settings| {
                        settings.texture_format.is_none() && settings.array_layout.is_none()
                    })
                    .map(|settings| settings.is_srgb)
            });
            add(asset.to_path_buf(), color.flatten());
        }
    }
    found
        .into_iter()
        .filter_map(|(file, color)| Some((file, color?)))
        .filter(|(file, _)| {
            files.contains(file) && has_extension(file, &["png", "jpg", "jpeg", "tga", "bmp"])
        })
        .collect()
}

fn model_textures(
    project: &Path,
    settings: &ProjectSettings,
    model: &Path,
) -> Vec<(PathBuf, Option<bool>)> {
    let folder = settings
        .asset_roots
        .iter()
        .filter_map(|(name, folder)| Some((name, project.join(&folder.path).canonicalize().ok()?)))
        .find(|(_, folder)| model.starts_with(folder));
    let Some((name, folder)) = folder else {
        return Vec::new();
    };
    let Ok(path) = model.strip_prefix(&folder) else {
        return Vec::new();
    };
    let path = AssetPath::from(path.to_owned()).with_source(name.clone());
    fs::read(model)
        .ok()
        .and_then(|bytes| gltf::textures(&bytes, &path).ok())
        .unwrap_or_default()
        .into_iter()
        .filter_map(|(path, color)| {
            let source = path.source().as_str()?;
            let folder = settings.asset_roots.get(source)?;
            let file = project.join(&folder.path).join(path.path());
            Some((file.canonicalize().ok()?, color))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(paths: &[&str]) -> BTreeMap<PathBuf, Vec<String>> {
        paths
            .iter()
            .map(|path| (Path::new("/game/assets").join(path), vec![path.to_string()]))
            .collect()
    }

    #[test]
    fn code_mentions_assets_by_path_and_by_folder() {
        let all = all(&["a.png", "ui/a.png", "sounds/deep/b.ogg", "c.glb", "d.txt"]);
        let found = |text: &str| {
            mentioned(text, &all)
                .into_iter()
                .map(|path| {
                    let path = path.strip_prefix("/game/assets").unwrap();
                    path.to_string_lossy().replace('\\', "/")
                })
                .collect::<Vec<_>>()
        };
        assert_eq!(found(r#"load("ui/a.png")"#), ["a.png", "ui/a.png"]);
        assert_eq!(found(r#"load("project://a.png")"#), ["a.png"]);
        assert_eq!(found(r#"load("c.glb#Scene0")"#), ["c.glb"]);
        assert_eq!(found(r#"load_folder("sounds")"#), ["sounds/deep/b.ogg"]);
        assert_eq!(
            found(r#"load_folder("sounds/deep/")"#),
            ["sounds/deep/b.ogg"]
        );
        assert!(found("// d.txt, a.png.bak and \"data.png\"").is_empty());
    }

    fn project() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = folder.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let name = |path: &str| {
            format!(
                "(resources: {{}}, entities: {{1: (components: {{\
                 \"bevy_world_serialization::components::WorldAssetRoot\": (Path(\"{path}\")),\
                 }}),}})"
            )
        };
        write(
            "assets/main.bsn",
            &name("project://models/tree.gltf#Scene0"),
        );
        write(
            "assets/other.bsn",
            &name("project://models/rock.gltf#Scene0"),
        );
        write(
            "assets/models/tree.gltf",
            r#"{"asset": {"version": "2.0"}, "buffers": [{"uri": "tree.bin", "byteLength": 1}],
                "images": [{"uri": "bark.png"}, {"uri": "bump.png"}, {"uri": "both.png"}],
                "textures": [{"source": 0}, {"source": 1}, {"source": 2}],
                "materials": [{
                    "pbrMetallicRoughness": {"baseColorTexture": {"index": 0}},
                    "normalTexture": {"index": 1}, "occlusionTexture": {"index": 2},
                    "emissiveTexture": {"index": 2}}]}"#,
        );
        write(
            "assets/models/rock.gltf",
            r#"{"asset": {"version": "2.0"}}"#,
        );
        for file in [
            "models/tree.bin",
            "models/bark.png",
            "models/bump.png",
            "models/both.png",
        ] {
            write(&format!("assets/{file}"), "data");
        }
        write(
            "assets/models/bark.png.meta",
            r#"(
                meta_format_version: "1.0",
                asset: Load(
                    loader: "bevy_image::image_loader::ImageLoader",
                    settings: (
                        format: FromExtension,
                        is_srgb: false,
                        sampler: Default,
                        asset_usage: ("MAIN_WORLD | RENDER_WORLD"),
                    ),
                ),
            )"#,
        );
        write("assets/levels.ron", "[\"voices/hello.ogg\"]");
        write("assets/voices/hello.ogg", "data");
        write("assets/extra/a.txt", "data");
        write("assets/unused.png", "data");
        write("src/main.rs", "fn main() { load(\"levels.ron\"); }");
        write("export/game/bevy-editor.ron", "()");
        write("export/game/assets/main.bsn", "(broken");
        folder
    }

    fn collect_all(folder: &Path, settings: &ProjectSettings) -> ProjectResult<Assets> {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        bevy_editor_runtime::scene::register_scene_loader(&mut app);
        bevy_editor_runtime::scene::register_scene_types(&mut app);
        collect(app.world(), &folder.canonicalize().unwrap(), settings)
    }

    #[test]
    fn only_assets_that_the_game_reaches_are_exported() {
        let folder = project();
        let mut settings = ProjectSettings {
            startup_scene: Some("assets/main.bsn".into()),
            ..default()
        };
        settings.export.include = vec!["assets/extra".into()];
        let assets = collect_all(folder.path(), &settings).unwrap();
        let expected = [
            "assets/extra/a.txt",
            "assets/levels.ron",
            "assets/main.bsn",
            "assets/models/bark.png",
            "assets/models/bark.png.meta",
            "assets/models/both.png",
            "assets/models/bump.png",
            "assets/models/tree.bin",
            "assets/models/tree.gltf",
            "assets/voices/hello.ogg",
        ];
        assert_eq!(assets.files, expected.map(PathBuf::from).into());
        let left_out = ["models/rock.gltf", "other.bsn", "unused.png"];
        let left_out = left_out.map(|path| Path::new("assets").join(path));
        assert_eq!(assets.left_out, left_out);
        assert!(assets.problems.is_empty(), "{:?}", assets.problems);
        // An image that is used for colors and for other data has no right format.
        let textures = [
            ("assets/models/bark.png".into(), true),
            ("assets/models/bump.png".into(), false),
        ];
        let colors = |assets: &Assets| -> BTreeMap<PathBuf, bool> {
            let textures = assets.textures.iter();
            textures
                .map(|(path, settings)| (path.clone(), settings.loader.is_srgb))
                .collect()
        };
        assert_eq!(colors(&assets), textures.into());

        // Settings for a processor come first.
        let meta = folder.path().join("assets/models/bark.png.meta");
        fs::write(&meta, TextureSettings::default().meta()).unwrap();
        let assets = collect_all(folder.path(), &settings).unwrap();
        assert_eq!(colors(&assets).len(), 1);
        fs::write(&meta, "broken").unwrap();
        let assets = collect_all(folder.path(), &settings).unwrap();
        assert_eq!((colors(&assets).len(), assets.problems.len()), (1, 1));

        settings.export.all_assets = true;
        let assets = collect_all(folder.path(), &settings).unwrap();
        assert!(assets.left_out.is_empty());
        assert!(assets.files.contains(Path::new("assets/unused.png")));
    }

    #[test]
    fn problems_stop_the_export_or_are_listed() {
        let folder = project();
        let mut settings = ProjectSettings::default();
        assert!(collect_all(folder.path(), &settings).is_err());
        settings.startup_scene = Some("assets/none.bsn".into());
        assert!(collect_all(folder.path(), &settings).is_err());
        settings.startup_scene = Some("assets/main.bsn".into());
        fs::remove_file(folder.path().join("assets/models/tree.bin")).unwrap();
        let assets = collect_all(folder.path(), &settings).unwrap();
        assert_eq!(assets.problems.len(), 1);
        assert!(assets.problems[0].contains("tree.bin"));
        fs::write(folder.path().join("assets/main.bsn"), "(broken").unwrap();
        assert!(collect_all(folder.path(), &settings).is_err());
    }
}
