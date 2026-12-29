//! Notices when another program changes the file of an open scene.

use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    time::{Duration, SystemTime},
};

use bevy::prelude::*;
use rfd::{MessageButtons, MessageDialog, MessageDialogResult};

use super::{SceneDocuments, discard_tab, select_tab, show_file_error, try_open_tab};
use crate::scene_edit::{FieldPreview, TransformPreview};

const INTERVAL: Duration = Duration::from_secs(2);

type Stamp = (SystemTime, u64);

#[derive(Default)]
pub(crate) struct DiskWatch {
    next: Duration,
    files: HashMap<u64, WatchedFile>,
}

#[derive(Default)]
struct WatchedFile {
    path: PathBuf,
    /// The file at the last check. A new stamp must stay for one interval, so that a file still
    /// being written is not read.
    seen: Option<Stamp>,
    /// The last version compared with the open scene.
    compared: Option<Stamp>,
}

pub(crate) fn watch_open_scenes(world: &mut World, mut watch: Local<DiskWatch>) {
    let elapsed = world.resource::<Time<Real>>().elapsed();
    if elapsed < watch.next
        || world.contains_resource::<TransformPreview>()
        || world.contains_resource::<FieldPreview>()
    {
        return;
    }
    watch.next = elapsed + INTERVAL;
    let changed = watch.changed(world.resource::<SceneDocuments>());
    if changed.is_empty() {
        return;
    }
    let names: Vec<_> = world
        .resource::<SceneDocuments>()
        .tabs
        .iter()
        .filter(|tab| changed.contains(&tab.id))
        .map(|tab| {
            let unsaved = if tab.history.is_dirty() {
                " (you have unsaved edits)"
            } else {
                ""
            };
            format!("{}{unsaved}", tab.title())
        })
        .collect();
    let choice = MessageDialog::new()
        .set_title("Scenes changed on disk")
        .set_description(format!(
            "Another program changed these open scenes:\n\n{}\n\n\
             Reloading discards unsaved edits and the undo history. If you keep your version, use \
             Save Scene As to save it.",
            names.join("\n")
        ))
        .set_buttons(MessageButtons::OkCancelCustom(
            "Reload".into(),
            "Keep Mine".into(),
        ))
        .show();
    if matches!(choice, MessageDialogResult::Custom(choice) if choice == "Reload") {
        for id in changed {
            if let Err(error) = reload_tab(world, id) {
                show_file_error(error.as_ref());
            }
        }
    }
}

impl DiskWatch {
    /// Open scenes whose file differs from what was loaded or saved. Reports each version once.
    fn changed(&mut self, documents: &SceneDocuments) -> Vec<u64> {
        self.files
            .retain(|id, _| documents.tabs.iter().any(|tab| tab.id == *id));
        let mut changed = Vec::new();
        for tab in &documents.tabs {
            let (Some(path), Some(saved)) = (&tab.path, &tab.saved_bytes) else {
                continue;
            };
            // A missing file is reported when saving.
            let Ok(stamp) =
                fs::metadata(path).and_then(|metadata| Ok((metadata.modified()?, metadata.len())))
            else {
                continue;
            };
            let file = self.files.entry(tab.id).or_default();
            if file.path != *path {
                *file = WatchedFile {
                    path: path.clone(),
                    ..default()
                };
            }
            if file.compared == Some(stamp) || file.seen.replace(stamp) != Some(stamp) {
                continue;
            }
            let Ok(bytes) = fs::read(path) else {
                continue;
            };
            file.compared = Some(stamp);
            if bytes != *saved {
                changed.push(tab.id);
            }
        }
        changed
    }
}

/// Replaces a tab with the current version of its file. The tab stays as it was if that fails.
fn reload_tab(world: &mut World, id: u64) -> Result<(), Box<dyn std::error::Error>> {
    let mut documents = world.resource_mut::<SceneDocuments>();
    let active = documents.tabs[documents.active].id;
    let Some(index) = documents.tabs.iter().position(|tab| tab.id == id) else {
        return Ok(());
    };
    // Without its path, the old tab does not count as already open.
    let Some(path) = documents.tabs[index].path.take() else {
        return Ok(());
    };
    if let Err(error) = try_open_tab(world, &path) {
        world.resource_mut::<SceneDocuments>().tabs[index].path = Some(path);
        return Err(error);
    }
    discard_tab(world, id);
    let mut documents = world.resource_mut::<SceneDocuments>();
    let opened = documents.active;
    let tab = documents.tabs.remove(opened);
    documents.tabs.insert(index, tab);
    documents.active = index;
    if active != id {
        select_tab(world, active);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use bevy::world_serialization::WorldInstanceSpawner;

    use super::*;
    use crate::{
        editing::Selection,
        scene_edit::{RootOrder, SceneEdit},
        scene_file::{SceneFilePlugin, save_tab},
    };

    #[test]
    fn external_changes_are_reported_once_and_reload_in_place() {
        let files = tempfile::tempdir().unwrap();
        let first = files.path().join("first.scn.ron");
        let second = files.path().join("second.scn.ron");
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>();
        let world = app.world_mut();
        let entity =
            SceneEdit::spawn(world, None, (Name::new("Before"), Transform::IDENTITY)).unwrap();
        save_tab(world, &first).unwrap();
        let original = fs::read_to_string(&first).unwrap();
        fs::write(&second, "(resources: {}, entities: {})").unwrap();
        try_open_tab(world, &second).unwrap();
        let ids = |world: &World| {
            let tabs = &world.resource::<SceneDocuments>().tabs;
            tabs.iter().map(|tab| tab.id).collect::<Vec<_>>()
        };
        let [first_id, second_id] = ids(world)[..] else {
            panic!("two tabs")
        };

        let mut watch = DiskWatch::default();
        let mut check = |world: &World| watch.changed(world.resource::<SceneDocuments>());
        assert!(check(world).is_empty());
        assert!(check(world).is_empty());
        fs::write(&first, original.replace("Before", "After!!")).unwrap();
        assert!(check(world).is_empty(), "the file may still be changing");
        assert_eq!(check(world), [first_id]);
        assert!(check(world).is_empty(), "each version is reported once");

        reload_tab(world, first_id).unwrap();
        assert!(world.get_entity(entity).is_err());
        let documents = world.resource::<SceneDocuments>();
        assert_eq!(documents.tabs[1].id, second_id);
        assert_eq!(documents.active, 1);
        assert!(!documents.tabs[0].history.is_dirty());
        let reloaded = ids(world)[0];
        select_tab(world, reloaded);
        let root = world.resource::<RootOrder>().entities[0];
        assert_eq!(world.get::<Name>(root).unwrap().as_str(), "After!!");

        fs::write(&first, "broken").unwrap();
        assert!(reload_tab(world, reloaded).is_err());
        assert_eq!(world.get::<Name>(root).unwrap().as_str(), "After!!");
        assert_eq!(ids(world), [reloaded, second_id]);
    }
}
