//! Per-user state for a particular project checkout.

use std::{
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    ProjectRoot,
    editor_camera::SavedCamera,
    project::{ProjectSettings, save_settings},
    scene_file::{SceneDocuments, restore_tabs},
    ui::{
        dock::{DockLayout, SavedDock},
        panels::Panels,
    },
};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Shortcuts {
    pub undo: String,
    pub copy: String,
    pub paste: String,
    pub duplicate: String,
    pub delete: String,
    pub rename: String,
    pub frame: String,
}

impl Default for Shortcuts {
    fn default() -> Self {
        Self {
            undo: "KeyZ".into(),
            copy: "KeyC".into(),
            paste: "KeyV".into(),
            duplicate: "KeyD".into(),
            delete: "Delete".into(),
            rename: "F2".into(),
            frame: "KeyF".into(),
        }
    }
}

impl Shortcuts {
    pub fn validate(&self) -> crate::project::ProjectResult<()> {
        use bevy::reflect::{Typed, enums::VariantInfo};
        let info = KeyCode::type_info().as_enum()?;
        let modified = [&self.undo, &self.copy, &self.paste, &self.duplicate];
        let plain = [&self.delete, &self.rename, &self.frame];
        for group in [modified.as_slice(), plain.as_slice()] {
            let mut seen = std::collections::HashSet::new();
            for key in group {
                if !matches!(info.variant(key), Some(VariantInfo::Unit(_))) {
                    return Err(format!("Unknown physical key name {key}").into());
                }
                if !seen.insert(key) {
                    return Err(format!(
                        "Shortcut {key} is already assigned with the same modifiers."
                    )
                    .into());
                }
            }
        }
        Ok(())
    }
}

pub(crate) fn pressed(keys: &ButtonInput<KeyCode>, binding: &str) -> bool {
    use bevy::reflect::enums::Enum;
    keys.get_just_pressed()
        .any(|key| key.variant_name() == binding)
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct WorkspaceFile {
    version: u32,
    dock: Option<SavedDock>,
    cameras: std::collections::BTreeMap<u8, SavedCamera>,
    tabs: Vec<PathBuf>,
    active: Option<PathBuf>,
    shortcuts: Shortcuts,
}

impl Default for WorkspaceFile {
    fn default() -> Self {
        Self {
            version: 1,
            dock: None,
            cameras: Default::default(),
            tabs: Vec::new(),
            active: None,
            shortcuts: Shortcuts::default(),
        }
    }
}

#[derive(Resource)]
pub(crate) struct Workspace {
    path: PathBuf,
    saved: Option<WorkspaceFile>,
    pub shortcuts: Shortcuts,
    writable: bool,
    camera_restore: std::collections::BTreeMap<u8, SavedCamera>,
}

pub(crate) fn state_dir() -> PathBuf {
    if let Some(path) = env::var_os("BEVY_EDITOR_STATE_DIR") {
        return path.into();
    }
    let base = if cfg!(target_os = "windows") {
        env::var_os("LOCALAPPDATA").map(PathBuf::from)
    } else if cfg!(target_os = "macos") {
        env::var_os("HOME").map(|home| PathBuf::from(home).join("Library/Application Support"))
    } else {
        env::var_os("XDG_STATE_HOME")
            .map(PathBuf::from)
            .filter(|path| path.is_absolute())
            .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(".local/state")))
    };
    base.unwrap_or_else(env::temp_dir).join("bevy-editor")
}

impl Workspace {
    pub fn load(root: Option<&ProjectRoot>) -> Self {
        let scope = root.map_or_else(
            || "standalone".into(),
            |root| {
                let mut hash = 0xcbf29ce484222325u64;
                for byte in root.0.as_os_str().as_encoded_bytes() {
                    hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
                }
                format!("{hash:016x}")
            },
        );
        let path = state_dir().join("workspaces").join(format!("{scope}.ron"));
        let (saved, writable) = match fs::read(&path) {
            Ok(bytes) => match ron::de::from_bytes::<WorkspaceFile>(&bytes) {
                Ok(file) if file.version == 1 => (Some(file), true),
                result => {
                    eprintln!("Could not load workspace {}: {result:?}", path.display());
                    (None, false)
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => (None, true),
            Err(err) => {
                eprintln!("Could not read workspace {}: {err}", path.display());
                (None, false)
            }
        };
        Self {
            path,
            shortcuts: saved
                .as_ref()
                .map(|file| file.shortcuts.clone())
                .unwrap_or_default(),
            camera_restore: saved
                .as_ref()
                .map(|file| file.cameras.clone())
                .unwrap_or_default(),
            saved,
            writable,
        }
    }

    pub fn dock(&self, panels: &Panels) -> Option<DockLayout> {
        self.saved
            .as_ref()?
            .dock
            .as_ref()
            .map(|dock| dock.restore(panels))
    }

    pub fn camera(&self, slot: u8) -> Option<&SavedCamera> {
        self.camera_restore.get(&slot)
    }
}

pub(crate) fn restore(world: &mut World) {
    if world
        .get_resource::<crate::project_host::LaunchContext>()
        .is_some_and(|launch| launch.waiting)
    {
        return;
    }
    let workspace = world.resource::<Workspace>();
    let (paths, active) = match &workspace.saved {
        Some(file) => (file.tabs.clone(), file.active.clone()),
        None => {
            let startup = world
                .get_resource::<ProjectSettings>()
                .and_then(|settings| settings.startup_scene.as_deref());
            let path = world
                .get_resource::<ProjectRoot>()
                .zip(startup)
                .map(|(root, startup)| root.0.join(startup));
            (path.into_iter().collect(), None)
        }
    };
    restore_tabs(world, &paths, active.as_deref());
}

pub(crate) fn tick(world: &mut World, mut next: Local<Duration>) {
    let elapsed = world.resource::<Time<Real>>().elapsed();
    if elapsed >= *next {
        *next = elapsed + Duration::from_secs(2);
        save_now(world);
    }
}

pub(crate) fn save_now(world: &mut World) {
    let Some(workspace) = world.get_resource::<Workspace>() else {
        return;
    };
    if !workspace.writable
        || world
            .get_resource::<crate::project_host::LaunchContext>()
            .is_some_and(|launch| launch.waiting)
    {
        return;
    }
    let cameras = crate::editor_camera::capture_cameras(world);
    let workspace = world.resource::<Workspace>();
    let docs = world.resource::<SceneDocuments>();
    let dock = world.resource::<DockLayout>();
    let panels = world.resource::<Panels>();
    let mut file = WorkspaceFile {
        dock: Some(SavedDock::capture(dock, dock.root(), panels)),
        tabs: docs
            .tabs
            .iter()
            .filter_map(|tab| tab.path.clone())
            .collect(),
        active: docs.current_path().map(Path::to_owned),
        shortcuts: workspace.shortcuts.clone(),
        ..default()
    };
    file.cameras = workspace.camera_restore.clone();
    file.cameras.extend(cameras);
    if workspace.saved.as_ref() == Some(&file) {
        return;
    }
    if let Err(err) = save_settings(&workspace.path, &file) {
        warn!(
            "Could not save workspace {}: {err}",
            workspace.path.display()
        );
    } else {
        world.resource_mut::<Workspace>().saved = Some(file);
    }
}
