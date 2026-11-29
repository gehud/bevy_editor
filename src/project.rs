//! Shared project configuration and named asset roots.

use std::{
    collections::BTreeMap,
    fs, io,
    path::{Component, Path, PathBuf},
};

use bevy::{
    asset::io::{AssetSourceBuilder, file::FileAssetReader},
    prelude::*,
};
use serde::{Deserialize, Serialize};

pub(crate) const PROJECT_ASSET_SOURCE: &str = "project";
pub(crate) const PROJECT_FILE: &str = "bevy-editor.ron";
pub(crate) type ProjectResult<T> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

/// Shared settings checked into the game project.
#[derive(Clone, Debug, PartialEq, Resource, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ProjectSettings {
    pub version: u32,
    pub package: String,
    pub game_target: String,
    pub game_features: Vec<String>,
    pub editor_target: String,
    pub editor_features: Vec<String>,
    pub asset_roots: BTreeMap<String, PathBuf>,
    pub startup_scene: Option<PathBuf>,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version: 1,
            package: String::new(),
            game_target: String::new(),
            game_features: Vec::new(),
            editor_target: String::new(),
            editor_features: Vec::new(),
            asset_roots: [(PROJECT_ASSET_SOURCE.into(), PathBuf::from("assets"))].into(),
            startup_scene: None,
        }
    }
}

impl ProjectSettings {
    pub fn load(root: &Path) -> ProjectResult<Self> {
        let settings: Self = match fs::read(root.join(PROJECT_FILE)) {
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
        if !self.editor_target.is_empty()
            && (self.package.is_empty() || self.game_target.is_empty())
        {
            return Err("Set a Cargo package and game target for the editor host.".into());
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
        Ok(())
    }
}

fn relative_path(path: &Path) -> bool {
    !path.as_os_str().is_empty()
        && path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

pub(crate) fn save_settings(path: &Path, value: &impl Serialize) -> ProjectResult<()> {
    use std::io::Write;
    let parent = path.parent().ok_or("Settings path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(ron::ser::to_string_pretty(value, Default::default())?.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

/// Keep project loaders separate from the editor's own default asset source.
pub(crate) fn register_asset_sources(app: &mut App, root: &Path, settings: &ProjectSettings) {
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
    pub(crate) fn assets(&self, settings: Option<&ProjectSettings>) -> PathBuf {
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

#[cfg(test)]
pub(crate) fn register_asset_source(app: &mut App, root: &Path) {
    register_asset_sources(app, root, &ProjectSettings::default());
}
