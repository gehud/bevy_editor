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
    pub asset_roots: BTreeMap<String, PathBuf>,
    pub startup_scene: Option<PathBuf>,
}

impl Default for ProjectSettings {
    fn default() -> Self {
        Self {
            version: 1,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_round_trip_and_default_without_a_file() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            ProjectSettings::load(folder.path()).unwrap(),
            ProjectSettings::default()
        );
        let mut settings = ProjectSettings {
            startup_scene: Some("assets/main.scn.ron".into()),
            ..default()
        };
        settings.asset_roots.insert("shared".into(), "art".into());
        save_settings(&folder.path().join(PROJECT_FILE), &settings).unwrap();
        assert_eq!(ProjectSettings::load(folder.path()).unwrap(), settings);
        fs::write(folder.path().join(PROJECT_FILE), "(version: 2)").unwrap();
        assert!(ProjectSettings::load(folder.path()).is_err());
    }

    #[test]
    fn settings_reject_paths_outside_the_project_and_reserved_sources() {
        let with_root = |name: &str, path: &str| {
            let mut settings = ProjectSettings::default();
            settings.asset_roots.insert(name.into(), path.into());
            settings.validate()
        };
        assert!(with_root("shared-art_2", "art/shared").is_ok());
        assert!(with_root("embedded", "art").is_err());
        assert!(with_root("bad name", "art").is_err());
        assert!(with_root("shared", "../art").is_err());
        assert!(with_root("shared", "").is_err());
        let mut settings = ProjectSettings::default();
        settings.asset_roots.clear();
        assert!(settings.validate().is_err());
        let settings = ProjectSettings {
            startup_scene: Some("/tmp/main.scn.ron".into()),
            ..default()
        };
        assert!(settings.validate().is_err());
    }
}
