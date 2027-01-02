//! Shared project configuration and named asset roots.

use std::{
    collections::BTreeMap,
    fmt, io,
    path::{Component, Path, PathBuf},
};

use crate::files::GameFiles;
use bevy::{
    asset::io::{AssetSourceBuilder, AssetSourceId, file::FileAssetReader},
    prelude::*,
};
use ron::value::RawValue;
use serde::{
    Deserialize, Deserializer, Serialize, Serializer,
    de::{self, DeserializeOwned, MapAccess, Visitor},
    ser::SerializeStruct,
};

pub const PROJECT_ASSET_SOURCE: &str = "project";
pub const PROJECT_FILE: &str = "bevy-editor.ron";
pub type ProjectResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Shared settings checked into the game project.
#[derive(Clone, Debug, PartialEq, Resource, Serialize, Deserialize)]
#[serde(default)]
pub struct ProjectSettings {
    pub version: u32,
    /// Folders with assets. The name comes first in asset paths, as in `project://a.png`.
    pub asset_roots: BTreeMap<String, AssetRoot>,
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
    /// Convert assets with Bevy's asset processor, as their `.meta` files say.
    #[serde(skip_serializing_if = "Clone::clone")]
    pub process_assets: bool,
    /// What the editor changes when assets are moved or renamed.
    #[serde(skip_serializing_if = "is_default")]
    pub update_references: UpdateReferences,
    /// How the editor makes a version of the game for players.
    #[serde(skip_serializing_if = "is_default")]
    pub export: ExportSettings,
    /// The settings of editor extensions, by the ID of the extension. The game can read them too.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub extensions: BTreeMap<String, Box<RawValue>>,
}

/// How an exported game stores the assets of a root. During development, all are files.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum AssetStore {
    /// As files in folders, next to the program.
    #[default]
    Files,
    /// In one file next to the program.
    Packed,
    /// In the program itself.
    Embedded,
}

/// A folder with assets. Settings write it as a path, or as `(path: "art", store: Embedded)`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AssetRoot {
    /// Relative to the project.
    pub path: PathBuf,
    pub store: AssetStore,
}

impl<T: Into<PathBuf>> From<T> for AssetRoot {
    fn from(path: T) -> Self {
        Self {
            path: path.into(),
            store: AssetStore::default(),
        }
    }
}

impl Serialize for AssetRoot {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if self.store == AssetStore::default() {
            return self.path.serialize(serializer);
        }
        let mut root = serializer.serialize_struct("AssetRoot", 2)?;
        root.serialize_field("path", &self.path)?;
        root.serialize_field("store", &self.store)?;
        root.end()
    }
}

impl<'de> Deserialize<'de> for AssetRoot {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        #[derive(Deserialize)]
        struct Fields {
            path: PathBuf,
            #[serde(default)]
            store: AssetStore,
        }

        struct PathOrFields;

        impl<'de> Visitor<'de> for PathOrFields {
            type Value = AssetRoot;

            fn expecting(&self, formatter: &mut fmt::Formatter) -> fmt::Result {
                formatter.write_str("a path or (path: \"art\", store: Embedded)")
            }

            fn visit_str<E: de::Error>(self, path: &str) -> Result<AssetRoot, E> {
                Ok(path.into())
            }

            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<AssetRoot, A::Error> {
                let Fields { path, store } =
                    Fields::deserialize(de::value::MapAccessDeserializer::new(map))?;
                Ok(AssetRoot { path, store })
            }
        }

        // Not `untagged`, which cannot read the names of enum variants in RON.
        deserializer.deserialize_any(PathOrFields)
    }
}

/// What an exported game contains.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExportSettings {
    /// The name of the exported files. The name of the package if absent.
    pub name: Option<String>,
    /// Files and folders that the game loads in a way that the editor does not find, relative to
    /// the project.
    pub include: Vec<PathBuf>,
    /// Export all assets, also those that nothing refers to.
    pub all_assets: bool,
}

/// Where the editor puts the new paths of assets that are moved or renamed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdateReferences {
    /// Scenes, asset files, glTF models and the startup scene.
    pub assets: bool,
    /// The imports of WESL shaders.
    pub shaders: bool,
    /// Whole asset paths in the strings of Rust code.
    pub code: bool,
}

impl Default for UpdateReferences {
    fn default() -> Self {
        Self {
            assets: true,
            shaders: true,
            code: true,
        }
    }
}

fn is_default<T: Default + PartialEq>(value: &T) -> bool {
    *value == T::default()
}

pub const MAX_GAME_INSTANCES: u8 = 8;

fn is_one(count: &u8) -> bool {
    *count == 1
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version: 1,
            asset_roots: [(PROJECT_ASSET_SOURCE.into(), "assets".into())].into(),
            startup_scene: None,
            build_command: Vec::new(),
            launch_arguments: Vec::new(),
            game_instances: 1,
            mipmaps: false,
            process_assets: true,
            update_references: UpdateReferences::default(),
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

    /// How an exported game stores a file, whose path is relative to the project. If one root is
    /// inside of another, the inner one decides. The asset server does not read files outside of
    /// all roots, so they stay files.
    pub fn store(&self, path: &Path) -> AssetStore {
        self.asset_roots
            .values()
            .filter(|root| path.starts_with(&root.path))
            .max_by_key(|root| root.path.components().count())
            .map_or(AssetStore::Files, |root| root.store)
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
        let mut stores = BTreeMap::new();
        for (name, AssetRoot { path, store }) in &self.asset_roots {
            if ["embedded", "editor_inspection"].contains(&name.as_str())
                || name.is_empty()
                || !name
                    .bytes()
                    .all(|ch| ch.is_ascii_alphanumeric() || ch == b'-' || ch == b'_')
                || !relative_path(path)
            {
                return Err(format!("Invalid asset root {name} = {}", path.display()).into());
            }
            if stores
                .insert(path, store)
                .is_some_and(|other| other != store)
            {
                let path = path.display();
                return Err(format!("Two asset roots store the folder {path} differently.").into());
            }
        }
        if self
            .startup_scene
            .as_deref()
            .is_some_and(|path| !relative_path(path))
        {
            return Err("The startup scene must be relative to the project folder.".into());
        }
        if let Some(path) = self.export.include.iter().find(|path| !relative_path(path)) {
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

/// Whether a folder is a project itself, such as an exported game.
pub fn is_other_project(folder: &Path) -> bool {
    folder.join(PROJECT_FILE).is_file()
}

/// Whether a folder inside of a project has no files of the project itself: hidden folders, build
/// output, processed assets, and other projects such as exported games.
pub fn is_left_out(folder: &Path) -> bool {
    let name = folder.file_name().unwrap_or_default().to_string_lossy();
    name.starts_with('.')
        || name == "target"
        || name == crate::imported::IMPORTED_FOLDER
        || is_other_project(folder)
}

fn relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

/// Lets the asset server read the asset folders of a project. The project's assets folder is also the
/// default source. Call this before `AssetPlugin` is added.
///
/// Processed assets are read where the editor puts them. This does not process assets itself.
pub fn register_asset_sources(app: &mut App, root: &Path, settings: &ProjectSettings) {
    let results = settings
        .process_assets
        .then(|| crate::imported::development_folder(root));
    let source = |name: &str, folder: &AssetRoot| {
        let assets = root.join(&folder.path);
        match &results {
            Some(results) => {
                let results = crate::imported::results_of(results, name);
                crate::imported::source(assets, results)
            }
            None => AssetSourceBuilder::new(move || Box::new(FileAssetReader::new(&assets))),
        }
    };
    for (name, folder) in &settings.asset_roots {
        if name == PROJECT_ASSET_SOURCE {
            app.register_asset_source(AssetSourceId::Default, source(name, folder));
        }
        app.register_asset_source(name.clone(), source(name, folder));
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
                .map_or(Path::new("assets"), |root| root.path.as_path()),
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
