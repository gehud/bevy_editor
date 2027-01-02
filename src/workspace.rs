//! Per-user state for a particular project checkout.

use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
    time::Duration,
};

use bevy::prelude::*;
use serde::{Deserialize, Serialize};

use crate::{
    ProjectRoot,
    editor_camera::SavedCamera,
    project::{ProjectResult, ProjectSettings, save_settings},
    scene_file::{SceneDocuments, restore_tabs},
    ui::{
        AssetBrowserState, AssetsView, InspectorState, InspectorView,
        dock::{DockLayout, SavedDock},
        panels::Panels,
    },
};

/// Shortcuts as stored before commands had IDs: physical key names.
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
struct OldShortcuts {
    undo: String,
    copy: String,
    paste: String,
    duplicate: String,
    delete: String,
    rename: String,
    frame: String,
}

impl OldShortcuts {
    fn convert(&self, bindings: &mut BTreeMap<String, String>) {
        for (id, prefix, key, default) in [
            ("bevy.undo", "Command+", &self.undo, "KeyZ"),
            ("bevy.redo", "Command+Shift+", &self.undo, "KeyZ"),
            ("bevy.copy", "Command+", &self.copy, "KeyC"),
            ("bevy.paste", "Command+", &self.paste, "KeyV"),
            ("bevy.duplicate", "Command+", &self.duplicate, "KeyD"),
            ("bevy.delete", "", &self.delete, "Delete"),
            ("bevy.rename", "", &self.rename, "F2"),
            ("bevy.frame", "", &self.frame, "KeyF"),
        ] {
            if !key.is_empty() && key != default {
                bindings
                    .entry(id.into())
                    .or_insert_with(|| format!("{prefix}{key}"));
            }
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct WorkspaceFile {
    version: u32,
    dock: Option<SavedDock>,
    cameras: BTreeMap<u8, SavedCamera>,
    tabs: Vec<PathBuf>,
    active: Option<PathBuf>,
    /// Shortcuts the user changed, by command ID. An empty text means none.
    bindings: BTreeMap<String, String>,
    /// The size of the interface; 1 is the size of the display settings.
    ui_scale: f32,
    /// The layout and the favorites of the Assets panel.
    assets: AssetsView,
    inspector: InspectorView,
    #[serde(skip_serializing)]
    shortcuts: OldShortcuts,
}

impl Default for WorkspaceFile {
    fn default() -> Self {
        Self {
            version: 1,
            dock: None,
            cameras: Default::default(),
            tabs: Vec::new(),
            active: None,
            bindings: BTreeMap::new(),
            ui_scale: 1.0,
            assets: Default::default(),
            inspector: Default::default(),
            shortcuts: OldShortcuts::default(),
        }
    }
}

#[derive(Resource)]
pub(crate) struct Workspace {
    path: PathBuf,
    saved: Option<WorkspaceFile>,
    pub bindings: BTreeMap<String, String>,
    pub ui_scale: f32,
    writable: bool,
    failed_tabs: Vec<PathBuf>,
    camera_restore: BTreeMap<u8, SavedCamera>,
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

/// A stable folder key (FNV-1a) for a project's local state.
pub(crate) fn project_key(root: &Path) -> String {
    let mut hash = 0xcbf29ce484222325u64;
    for byte in root.as_os_str().as_encoded_bytes() {
        hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
    }
    format!("{hash:016x}")
}

impl Workspace {
    /// The layout and the favorites of the Assets panel, as they were saved.
    pub fn assets_view(&self) -> AssetsView {
        let saved = self.saved.as_ref();
        saved.map_or_else(AssetsView::default, |file| file.assets.clone())
    }

    /// The mode and the preview pane of the Inspector, as they were saved.
    pub fn inspector_view(&self) -> InspectorView {
        let saved = self.saved.as_ref();
        saved.map_or_else(InspectorView::default, |file| file.inspector.clone())
    }

    pub fn load(root: Option<&ProjectRoot>) -> Self {
        let scope = root.map_or_else(|| "standalone".into(), |root| project_key(&root.0));
        let path = state_dir().join("workspaces").join(format!("{scope}.ron"));
        Self::load_file(path)
    }

    fn load_file(path: PathBuf) -> Self {
        let (mut saved, writable) = match fs::read(&path) {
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
        let mut bindings = BTreeMap::new();
        if let Some(file) = &mut saved {
            bindings.clone_from(&file.bindings);
            std::mem::take(&mut file.shortcuts).convert(&mut bindings);
        }
        Self {
            path,
            failed_tabs: Vec::new(),
            bindings,
            ui_scale: (saved.as_ref()).map_or(1.0, |file| crate::ui::valid_scale(file.ui_scale)),
            camera_restore: saved
                .as_ref()
                .map(|file| file.cameras.clone())
                .unwrap_or_default(),
            saved,
            writable,
        }
    }

    #[cfg(test)]
    pub fn for_tests() -> Self {
        Self::load_file(PathBuf::from("no such workspace"))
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
    let failed = restore_tabs(world, &paths, active.as_deref());
    if !failed.is_empty() {
        world.resource_mut::<Workspace>().failed_tabs = failed;
        crate::ui::project_menu::show_console(world);
    }
}

pub(crate) fn tick(world: &mut World, mut next: Local<Duration>) {
    let elapsed = world.resource::<Time<Real>>().elapsed();
    if elapsed >= *next {
        *next = elapsed + Duration::from_secs(2);
        if let Err(err) = save_now(world) {
            warn!("{err}");
        }
    }
}

pub(crate) fn save_now(world: &mut World) -> ProjectResult<()> {
    let Some(workspace) = world.get_resource::<Workspace>() else {
        return Ok(());
    };
    if !workspace.writable {
        return Ok(());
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
        bindings: workspace.bindings.clone(),
        ui_scale: workspace.ui_scale,
        assets: world
            .get_resource::<AssetBrowserState>()
            .map(|browser| browser.view().clone())
            .unwrap_or_default(),
        inspector: world
            .get_resource::<InspectorState>()
            .map(|inspector| inspector.view.clone())
            .unwrap_or_default(),
        ..default()
    };
    for path in &workspace.failed_tabs {
        if !file.tabs.contains(path) {
            file.tabs.push(path.clone());
        }
    }
    file.cameras = workspace.camera_restore.clone();
    file.cameras.extend(cameras);
    if workspace.saved.as_ref() == Some(&file) {
        return Ok(());
    }
    save_settings(&workspace.path, &file).map_err(|err| {
        format!(
            "Could not save workspace {}: {err}",
            workspace.path.display()
        )
    })?;
    world.resource_mut::<Workspace>().saved = Some(file);
    Ok(())
}

#[cfg(test)]
#[test]
fn reopening_workspace_restores_saved_health_edit_tabs_and_dock() {
    use std::any::TypeId;

    use bevy::world_serialization::WorldInstanceSpawner;
    use sample_project::Health;

    use crate::{
        console::ConsoleLog,
        editing::Selection,
        scene_edit::SceneField,
        scene_file::{SceneFilePlugin, save_tab, select_tab, try_open_tab},
        ui::panels::default_layout,
    };

    fn setup(path: &Path) -> App {
        let mut app = App::new();
        let panels = Panels::default();
        let workspace = Workspace::load_file(path.to_owned());
        let dock = workspace
            .dock(&panels)
            .unwrap_or_else(|| default_layout(&panels));
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>()
            .init_resource::<ConsoleLog>()
            .register_type::<Health>()
            .insert_resource(panels)
            .insert_resource(workspace)
            .insert_resource(dock);
        app
    }

    let folder = tempfile::tempdir().unwrap();
    let path = folder.path().join("workspace.ron");
    let scene = folder.path().join("health.bsn");
    let other = folder.path().join("other.bsn");
    let mut app = setup(&path);
    let world = app.world_mut();
    world.spawn((Transform::IDENTITY, Health::default()));
    save_tab(world, &scene).unwrap();
    fs::write(&other, "(resources: {}, entities: {})").unwrap();
    try_open_tab(world, &other).unwrap();
    select_tab(world, 0);

    let entity = world
        .query_filtered::<Entity, With<Health>>()
        .single(world)
        .unwrap();
    let field = SceneField {
        entity,
        component: TypeId::of::<Health>(),
        path: "current".into(),
        map_keys: Vec::new(),
    };
    assert!(field.write(world, &74u32));
    field.record_replacement(world, Box::new(100u32), Box::new(74u32));
    save_tab(world, &scene).unwrap();
    let panels = world.resource::<Panels>();
    let console = panels
        .ids()
        .find(|id| panels.get(*id).id == "console")
        .unwrap();
    let mut dock = world.resource_mut::<DockLayout>();
    dock.remove_panel(console);
    world
        .resource_mut::<Workspace>()
        .bindings
        .insert("bevy.frame".into(), "KeyJ".into());
    world.resource_mut::<Workspace>().ui_scale = 1.25;
    save_now(world).unwrap();

    let mut reopened = setup(&path);
    let world = reopened.world_mut();
    restore(world);
    let docs = world.resource::<SceneDocuments>();
    assert_eq!(docs.tabs.len(), 2);
    assert_eq!(
        docs.current_path(),
        Some(scene.canonicalize().unwrap().as_path())
    );
    assert_eq!(world.query::<&Health>().single(world).unwrap().current, 74);
    assert!(world.resource::<DockLayout>().leaf_of(console).is_none());
    assert_eq!(world.resource::<Workspace>().bindings["bevy.frame"], "KeyJ");
    assert_eq!(world.resource::<Workspace>().ui_scale, 1.25);

    // The choices for the Assets panel are kept too, and older files have none.
    assert_eq!(
        world.resource::<Workspace>().assets_view(),
        AssetsView::default()
    );
    let text = r#"(version: 1, assets: (layout: OneColumn, tile_size: 0.0, favorites: [
        (name: "Props", folder: "project://props")]))"#;
    fs::write(&path, text).unwrap();
    let view = Workspace::load_file(path.clone()).assets_view();
    assert_ne!(view, AssetsView::default());
    world.insert_resource(AssetBrowserState::with_view(view.clone()));
    world.remove_resource::<Workspace>();
    world.insert_resource(Workspace::load_file(path.clone()));
    save_now(world).unwrap();
    assert_eq!(Workspace::load_file(path.clone()).assets_view(), view);

    // So are the mode and the preview pane of the Inspector.
    assert_eq!(
        Workspace::load_file(path.clone()).inspector_view(),
        InspectorView::default()
    );
    let text = "(version: 1, inspector: (debug: true, preview_height: 300.0))";
    fs::write(&path, text).unwrap();
    let view = Workspace::load_file(path.clone()).inspector_view();
    assert_ne!(view, InspectorView::default());
    world.insert_resource(InspectorState::with_view(view.clone()));
    world.insert_resource(Workspace::load_file(path.clone()));
    save_now(world).unwrap();
    assert_eq!(Workspace::load_file(path.clone()).inspector_view(), view);

    // Keys from before commands had IDs.
    fs::write(
        &path,
        r#"(version: 1, shortcuts: (undo: "KeyU", copy: "KeyC", delete: "Backspace"))"#,
    )
    .unwrap();
    let bindings = Workspace::load_file(path).bindings;
    assert_eq!(bindings["bevy.undo"], "Command+KeyU");
    assert_eq!(bindings["bevy.redo"], "Command+Shift+KeyU");
    assert_eq!(bindings["bevy.delete"], "Backspace");
    assert_eq!(bindings.len(), 3);
}
