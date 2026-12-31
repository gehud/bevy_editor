//! Shared project configuration and named asset roots.

use std::{
    collections::BTreeMap,
    io,
    path::{Component, Path, PathBuf},
};

use crate::files::GameFiles;
use bevy::{
    asset::io::{AssetSourceBuilder, file::FileAssetReader},
    prelude::*,
};
use ron::value::RawValue;
use serde::{Deserialize, Serialize, de::DeserializeOwned};

pub const PROJECT_ASSET_SOURCE: &str = "project";
pub const PROJECT_FILE: &str = "bevy-editor.ron";
pub type ProjectResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Shared settings checked into the game project.
#[derive(Clone, Debug, PartialEq, Resource, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    pub version: u32,
    pub asset_roots: BTreeMap<String, PathBuf>,
    pub startup_scene: Option<PathBuf>,
    /// Program and arguments for **Build and Restart**. Empty means `cargo build`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub build_command: Vec<String>,
    /// Arguments that the editor starts the game with.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub launch_arguments: Vec<String>,
    /// Games that **Play** starts at once, for example to test multiplayer.
    #[serde(skip_serializing_if = "is_one")]
    pub game_instances: u8,
    /// Make mipmaps for the project's textures when they load.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub mipmaps: bool,
    /// How the editor makes a version of the game for players.
    #[serde(skip_serializing_if = "is_default")]
    pub export: ExportSettings,
    /// The settings of editor extensions, by the ID of the extension. The game can read them too.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, Box<RawValue>>,
}

/// How an exported game stores assets.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delivery {
    /// As files in folders, next to the program.
    #[default]
    Files,
    /// In one file next to the program.
    Packed,
    /// In the program itself.
    Embedded,
}

/// What an exported game contains.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    /// How the game stores its assets and settings.
    pub assets: Delivery,
    /// Files and folders that it stores in another way, relative to the project.
    pub placed: BTreeMap<PathBuf, Delivery>,
    /// The name of the exported files. The name of the package if absent.
    pub name: Option<String>,
    /// Files and folders that the game loads in a way that the editor does not find, relative to
    /// the project.
    pub include: Vec<PathBuf>,
    /// Export all assets, also those that nothing refers to.
    pub all_assets: bool,
    /// Store the textures of materials and models in a format that graphics cards read directly.
    pub compress_textures: bool,
}

impl Default for ExportSettings {
    fn default() -> Self {
        Self {
            assets: Delivery::default(),
            placed: BTreeMap::new(),
            name: None,
            include: Vec::new(),
            all_assets: false,
            compress_textures: true,
        }
    }
}

impl ExportSettings {
    /// How the game stores a file. The path is relative to the project.
    pub fn delivery(&self, path: &Path) -> Delivery {
        path.ancestors()
            .find_map(|path| self.placed.get(path))
            .copied()
            .unwrap_or(self.assets)
    }
}

fn is_default(settings: &ExportSettings) -> bool {
    *settings == ExportSettings::default()
}

pub const MAX_GAME_INSTANCES: u8 = 8;

fn is_one(count: &u8) -> bool {
    *count == 1
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version: 1,
            asset_roots: [(PROJECT_ASSET_SOURCE.into(), PathBuf::from("assets"))].into(),
            startup_scene: None,
            build_command: Vec::new(),
            launch_arguments: Vec::new(),
            game_instances: 1,
            mipmaps: false,
            export: ExportSettings::default(),
            extensions: BTreeMap::new(),
        }
    }
}

impl ProjectSettings {
    /// The settings of an extension, or `None` if the project has none. Shared and runtime plugins
    /// find the project settings as a resource while they build.
    pub fn extension<T: DeserializeOwned>(&self, id: &str) -> ProjectResult<Option<T>> {
        let value = self.extensions.get(id);
        Ok(value.map(|value| value.into_rust()).transpose()?)
    }

    pub fn load(root: &Path) -> ProjectResult<Self> {
        Self::load_from(&GameFiles::folder(root))
    }

    pub fn load_from(files: &GameFiles) -> ProjectResult<Self> {
        let settings: Self = match files.read(Path::new(PROJECT_FILE)) {
            Ok(bytes) => ron::de::from_bytes(&bytes)?,
            Err(err) if err.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(err) => return Err(err.into()),
        };
        settings.validate()?;
        Ok(settings)
    }

    pub fn validate(&self) -> ProjectResult<()> {
        if self.version != 1 {
            return Err(format!("Unsupported project settings version {}", self.version).into());
        }
        if !(1..=MAX_GAME_INSTANCES).contains(&self.game_instances) {
            return Err(format!("Play can start 1 to {MAX_GAME_INSTANCES} games.").into());
        }
        if !self.asset_roots.contains_key(PROJECT_ASSET_SOURCE) {
            return Err("An asset root named project is required.".into());
        }
        for (name, path) in &self.asset_roots {
            if ["embedded", "editor_inspection"].contains(&name.as_str())
                || name.is_empty()
                || !name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
                || !relative_path(path)
            {
                return Err(format!("Invalid asset root {name} = {}", path.display()).into());
            }
        }
        if self
            .startup_scene
            .as_deref()
            .is_some_and(|path| !relative_path(path))
        {
            return Err("The startup scene must be relative to the project folder.".into());
        }
        if let Some(path) = self
            .export
            .include
            .iter()
            .chain(self.export.placed.keys())
            .find(|path| !relative_path(path))
        {
            let path = path.display();
            return Err(format!("{path} to export must be relative to the project folder.").into());
        }
        if self
            .export
            .name
            .as_deref()
            .is_some_and(|name| !file_name(name))
        {
            return Err("The name of the exported game must be a valid file name.".into());
        }
        Ok(())
    }
}

/// Whether all platforms accept a name for a file.
fn file_name(name: &str) -> bool {
    !name.is_empty()
        && name.trim() == name
        && !name.starts_with('.')
        && !name.ends_with('.')
        && !name.contains(|ch: char| ch.is_control() || r#"/\:*?"<>|"#.contains(ch))
}

/// Whether a folder inside of a project is a project itself, such as an exported game.
pub fn is_other_project(folder: &Path) -> bool {
    folder.join(PROJECT_FILE).is_file()
}

fn relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// Keep project loaders separate from the editor's own default asset source.
pub fn register_asset_sources(app: &mut App, root: &Path, settings: &ProjectSettings) {
    for (name, path) in &settings.asset_roots {
        let path = root.join(path);
        app.register_asset_source(
            name.clone(),
            AssetSourceBuilder::new(move || Box::new(FileAssetReader::new(&path))),
        );
    }
}

/// The folder of the project open in the editor. Absent when no project is open.
#[derive(Resource, Clone, Debug)]
pub struct ProjectRoot(pub PathBuf);

impl ProjectRoot {
    pub fn assets(&self, settings: Option<&ProjectSettings>) -> PathBuf {
        self.0.join(
            settings
                .and_then(|s| s.asset_roots.get(PROJECT_ASSET_SOURCE))
                .map_or(Path::new("assets"), PathBuf::as_path),
        )
    }

    /// The project's display name: the folder name.
    pub fn name(&self) -> String {
        let path = self.0.canonicalize().unwrap_or_else(|_| self.0.clone());
        path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }
}

/// Registers the default asset roots, for tests.
pub fn register_asset_source(app: &mut App, root: &Path) {
    register_asset_sources(app, root, &ProjectSettings::default());
}
