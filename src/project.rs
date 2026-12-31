//! Shared project settings: read by the runtime crate, written by the editor.

use std::{fs, path::Path};

use serde::Serialize;

pub(crate) use bevy_editor_runtime::project::*;

pub(crate) fn settings_text(value: &impl Serialize) -> ProjectResult<String> {
    Ok(ron::ser::to_string_pretty(value, Default::default())?)
}

pub(crate) fn save_settings(path: &Path, value: &impl Serialize) -> ProjectResult<()> {
    use std::io::Write;
    let parent = path.parent().ok_or("Settings path has no parent")?;
    fs::create_dir_all(parent)?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(settings_text(value)?.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use bevy::prelude::*;
    use bevy_editor_runtime::project::{AssetRoot, AssetStore};

    use super::*;

    #[test]
    fn settings_round_trip_and_default_without_a_file() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(
            ProjectSettings::load(folder.path()).unwrap(),
            ProjectSettings::default()
        );
        let mut settings = ProjectSettings {
            startup_scene: Some("assets/main.bsn".into()),
            ..default()
        };
        settings.asset_roots.insert("shared".into(), "art".into());
        let intro = AssetRoot {
            path: "intro".into(),
            store: AssetStore::Embedded,
        };
        settings.asset_roots.insert("intro".into(), intro);
        save_settings(&folder.path().join(PROJECT_FILE), &settings).unwrap();
        assert_eq!(ProjectSettings::load(folder.path()).unwrap(), settings);
        let text = fs::read_to_string(folder.path().join(PROJECT_FILE)).unwrap();
        assert!(text.contains("\"shared\": \"art\""), "{text}");
        settings.asset_roots.insert("shared".into(), "intro".into());
        assert!(settings.validate().is_err());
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
            startup_scene: Some("/tmp/main.bsn".into()),
            ..default()
        };
        assert!(settings.validate().is_err());
    }
}
