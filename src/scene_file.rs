//! File operations and state for open scene tabs.

mod disk;
mod recovery;
pub(crate) use disk::watch_open_scenes;
pub(crate) use recovery::{
    RESUME_ENV, cancel_restart, offer as offer_recovery, prepare_restart, store_unsaved,
};

use std::{
    collections::HashMap,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, EphemeralHandleBehavior, HandleSerializeProcessor},
    camera::{
        primitives::CascadesFrusta,
        visibility::{CascadesVisibleEntities, VisibilityClass},
    },
    ecs::{
        entity::{EntityHashMap, EntityHashSet, EntityMapper},
        entity_disabling::Disabled,
        query::Allow,
        reflect::ReflectMapEntities,
        relationship::RelationshipTarget,
    },
    light::Cascades,
    pbr::{
        DirectionalLightViewEntities, ExtractedDirectionalLight, ExtractedPointLight,
        ExtractedRectLight, PointAndSpotLightViewEntities, extract_lights,
    },
    prelude::*,
    reflect::serde::TypedReflectSerializer,
    render::{
        Extract, ExtractSchedule, RenderApp,
        camera::{ExtractedCamera, extract_cameras},
        sync_world::RenderEntity,
        view::ExtractedView,
    },
    window::{PrimaryWindow, WindowCloseRequested},
    world_serialization::WorldInstance,
};
use rfd::AsyncFileDialog;

use bevy_editor_runtime::compat::{MissingComponents, serialize as serialize_scene};
use bevy_editor_runtime::scene::{
    INSTANCE_OVERRIDES_HEADER, INSTANCE_REFERENCES_HEADER, SCENE_KEY_CURSOR_HEADER, SCENE_VERSION,
    SCENE_VERSION_HEADER, SavedOverrides, attach_overrides, decode_with, instance_references,
    overrides_header, saved_key_cursor,
};
pub(crate) use bevy_editor_runtime::scene::{decode, register_scene_loader};

use crate::{
    ProjectRoot,
    editing::{EditorOnly, SceneContent, SceneFilter, Selection, belongs_to_scene},
    scene_edit::{
        ComponentAction, DeletedScene, RootOrder, SceneEdit, SceneField, SceneHistory,
        cancel_previews, quarantine_deleted_children, set_component, set_override, step_history,
    },
    scene_instance::{FieldOverride, InstanceOverrides, OverrideKind},
};

pub struct SceneFilePlugin;

impl Plugin for SceneFilePlugin {
    fn build(&self, app: &mut App) {
        app.world_mut()
            .register_disabling_component::<InactiveScene>();
        app.world_mut()
            .register_disabling_component::<DeletedScene>();
        register_scene_loader(app);
        app.init_resource::<SceneDocuments>()
            .init_resource::<RootOrder>()
            .init_resource::<recovery::Recovery>()
            .init_resource::<SceneReloads>()
            .add_systems(Update, reload_saved_scenes)
            .add_systems(Update, recovery::tick)
            .add_observer(RootOrder::record_spawn)
            .add_observer(RootOrder::forget_spawn)
            .add_observer(RootOrder::record_scene_content)
            .add_observer(RootOrder::forget_scene_content)
            .add_systems(
                SpawnScene,
                (
                    crate::scene_instance::stop_recursive_instances
                        .before(bevy::app::SceneSpawnerSystems::WorldInstanceSpawn),
                    (
                        crate::scene_instance::mark_previews,
                        crate::scene_instance::remap_reloaded_instances,
                        crate::scene_instance::sync_overrides,
                        suspend_instance_children,
                        quarantine_deleted_children,
                    )
                        .chain()
                        .after(bevy::app::SceneSpawnerSystems::WorldInstanceSpawn),
                ),
            );
        if let Some(render_app) = app.get_sub_app_mut(RenderApp) {
            render_app.add_systems(
                ExtractSchedule,
                (
                    remove_inactive_lights.after(extract_lights),
                    suppress_game_cameras.after(extract_cameras),
                ),
            );
        }
    }
}

#[derive(Component)]
pub(crate) struct InactiveScene(u64);

type NewlyInactive = (
    Or<(Added<InactiveScene>, Added<DeletedScene>)>,
    Allow<InactiveScene>,
    Allow<DeletedScene>,
    Allow<Disabled>,
);

// Bevy skips disabled entities during extraction. Clear the cached lights and their
// shadow views before PBR tries to use shadow visibility data that has been discarded.
fn remove_inactive_lights(
    mut commands: Commands,
    inactive: Extract<Query<&RenderEntity, NewlyInactive>>,
) {
    for &render_entity in &inactive {
        commands.entity(*render_entity).try_remove::<(
            ExtractedDirectionalLight,
            DirectionalLightViewEntities,
            ExtractedPointLight,
            PointAndSpotLightViewEntities,
            ExtractedRectLight,
        )>();
    }
}

/// The cameras of the scene, and of a preview that is dragged into it.
type GameCamera = (
    With<Camera>,
    Or<(SceneFilter, With<crate::scene_instance::InstanceMember>)>,
);

// Keep authored camera settings intact while excluding their views from the editor render graph.
fn suppress_game_cameras(
    mut commands: Commands,
    cameras: Extract<Query<&RenderEntity, GameCamera>>,
) {
    for &camera in &cameras {
        commands
            .entity(*camera)
            .try_remove::<(ExtractedCamera, ExtractedView)>();
    }
}

#[derive(Default)]
pub(crate) struct SceneDocument {
    pub id: u64,
    pub path: Option<PathBuf>,
    saved_bytes: Option<Vec<u8>>,
    recovered: bool,
    recovered_from: Option<PathBuf>,
    pub history: SceneHistory,
    selection: Selection,
    root_order: Vec<Entity>,
}

impl SceneDocument {
    pub fn title(&self) -> String {
        let name = self
            .path
            .as_deref()
            .or(self.recovered_from.as_deref())
            .and_then(Path::file_name)
            .map_or_else(|| "Untitled".into(), |name| name.to_string_lossy());
        if self.recovered && self.path.is_none() {
            format!("{name} (recovered)")
        } else {
            name.into_owned()
        }
    }
}

#[derive(Resource)]
pub(crate) struct SceneDocuments {
    pub tabs: Vec<SceneDocument>,
    pub active: usize,
    next_id: u64,
}

impl Default for SceneDocuments {
    fn default() -> Self {
        Self {
            tabs: vec![SceneDocument::default()],
            active: 0,
            next_id: 1,
        }
    }
}

impl SceneDocuments {
    pub(crate) fn remap_instance_history(
        &mut self,
        replacements: &EntityHashMap<Entity>,
        registry: &bevy::reflect::TypeRegistry,
    ) {
        for tab in &mut self.tabs {
            tab.selection.remap(replacements);
            tab.history.remap_entities(replacements, registry);
        }
    }

    pub fn active_history_mut(&mut self) -> &mut SceneHistory {
        &mut self.tabs[self.active].history
    }

    pub fn current_path(&self) -> Option<&Path> {
        self.tabs[self.active].path.as_deref()
    }
}

fn suspend_active(world: &mut World, entities: &EntityHashSet) {
    cancel_previews(world);
    let roots = entities
        .iter()
        .copied()
        .filter(|&entity| {
            world.get::<ChildOf>(entity).is_none() && world.get::<Disabled>(entity).is_none()
        })
        .collect::<Vec<_>>();
    world.resource_mut::<RootOrder>().update(roots);
    let selection = std::mem::take(&mut *world.resource_mut::<Selection>());
    let root_order = std::mem::take(&mut world.resource_mut::<RootOrder>().entities);
    let mut documents = world.resource_mut::<SceneDocuments>();
    let active = documents.active;
    let tab = &mut documents.tabs[active];
    tab.selection = selection;
    tab.root_order = root_order;
    let id = tab.id;
    for &entity in entities {
        world.entity_mut(entity).insert(InactiveScene(id));
    }
    suspend_instance_children(world);
}

// A linked scene can finish loading or reload after its tab was suspended.
fn suspend_instance_children(world: &mut World) {
    let mut roots = world.query_filtered::<(&InactiveScene, &Children), Allow<Disabled>>();
    let mut pending: Vec<_> = roots
        .iter(world)
        .flat_map(|(scene, children)| children.iter().map(|child| (child, scene.0)))
        .collect();
    while let Some((entity, id)) = pending.pop() {
        if world.get::<InactiveScene>(entity).is_some()
            || !world.get_entity(entity).is_ok_and(belongs_to_scene)
        {
            continue;
        }
        if let Some(children) = world.get::<Children>(entity) {
            pending.extend(children.iter().map(|child| (child, id)));
        }
        world.entity_mut(entity).insert(InactiveScene(id));
    }
}

fn suspended_entities(world: &mut World, id: u64) -> EntityHashSet {
    world
        .query_filtered::<(Entity, &InactiveScene), Allow<Disabled>>()
        .iter(world)
        .filter_map(|(entity, scene)| (scene.0 == id).then_some(entity))
        .collect()
}

fn resume(world: &mut World, index: usize) {
    let (id, selection, root_order) = {
        let mut documents = world.resource_mut::<SceneDocuments>();
        documents.active = index;
        let tab = &mut documents.tabs[index];
        (
            tab.id,
            std::mem::take(&mut tab.selection),
            std::mem::take(&mut tab.root_order),
        )
    };
    for entity in suspended_entities(world, id) {
        let mut entity = world.entity_mut(entity);
        entity.remove::<InactiveScene>();
        refresh_reactivated_entity(&mut entity);
    }
    *world.resource_mut::<Selection>() = selection;
    world.resource_mut::<RootOrder>().entities = root_order;
}

pub(crate) fn refresh_reactivated_entity(entity: &mut EntityWorldMut) {
    // Change-driven systems may have skipped entities loaded into an inactive tab.
    if let Some(mut transform) = entity.get_mut::<Transform>() {
        transform.set_changed();
    }
    if let Some(mut visibility) = entity.get_mut::<Visibility>() {
        visibility.set_changed();
    }
    if let Some(mut visibility) = entity.get_mut::<ViewVisibility>() {
        visibility.set_changed();
    }
    // The spawner can miss a newly added root while its tab is inactive.
    if !entity.contains::<WorldInstance>() {
        if let Some(mut root) = entity.get_mut::<DynamicWorldRoot>() {
            root.set_changed();
        }
        if let Some(mut root) = entity.get_mut::<WorldAssetRoot>() {
            root.set_changed();
        }
    }
}

pub(crate) fn select_tab(world: &mut World, id: u64) {
    let documents = world.resource::<SceneDocuments>();
    if let Some(index) = documents.tabs.iter().position(|tab| tab.id == id)
        && index != documents.active
    {
        let entities = scene_entities(world);
        suspend_active(world, &entities);
        resume(world, index);
    }
}

pub(crate) fn close_active_tab(world: &mut World) {
    let documents = world.resource::<SceneDocuments>();
    let id = documents.tabs[documents.active].id;
    close_tab(world, id);
}

pub(crate) fn select_next_tab(world: &mut World) {
    let documents = world.resource::<SceneDocuments>();
    let next = (documents.active + 1) % documents.tabs.len();
    let id = documents.tabs[next].id;
    select_tab(world, id);
}

pub(crate) fn close_tab(world: &mut World, id: u64) {
    let documents = world.resource::<SceneDocuments>();
    let Some(index) = documents.tabs.iter().position(|tab| tab.id == id) else {
        return;
    };
    if needs_saving(world, index) {
        ask_to_save(world, id, "closing", "Discard", move |world| {
            discard_tab(world, id)
        });
    } else {
        discard_tab(world, id);
    }
}

/// Closes a tab without asking to save it.
fn discard_tab(world: &mut World, id: u64) {
    let documents = world.resource::<SceneDocuments>();
    let Some(index) = documents.tabs.iter().position(|tab| tab.id == id) else {
        return;
    };
    let active = index == world.resource::<SceneDocuments>().active;
    if active {
        let entities = scene_entities(world);
        suspend_active(world, &entities);
    }
    let mut entities = suspended_entities(world, id);
    entities.extend(
        world
            .query_filtered::<(Entity, &DeletedScene), (Allow<DeletedScene>, Allow<Disabled>)>()
            .iter(world)
            .filter_map(|(entity, scene)| (scene.0 == id).then_some(entity)),
    );
    remove_entities(world, &entities);
    recovery::Recovery::forget(world, id);
    let mut documents = world.resource_mut::<SceneDocuments>();
    documents.tabs.remove(index);
    if documents.tabs.is_empty() {
        add_tab(world, None);
        return;
    } else if !active {
        documents.active -= usize::from(index < documents.active);
        return;
    }
    let next = index.min(documents.tabs.len() - 1);
    resume(world, next);
}

pub(crate) fn handle_window_close(
    mut requests: MessageReader<WindowCloseRequested>,
    primary: Single<Entity, With<PrimaryWindow>>,
    mut commands: Commands,
) {
    if requests.read().any(|request| request.window == *primary) {
        commands.queue(|world: &mut World| {
            // The answer to an open dialog may still change what there is to save.
            if world
                .get_resource::<crate::dialog::Dialogs>()
                .is_none_or(|dialogs| !dialogs.is_busy())
            {
                exit(world, Vec::new());
            }
        });
    }
}

/// Asks about each unsaved scene in turn and closes the editor, unless one is canceled.
/// `discarded` are the scenes whose changes the user gave up.
fn exit(world: &mut World, mut discarded: Vec<u64>) {
    let count = world.resource::<SceneDocuments>().tabs.len();
    let next = (0..count).find_map(|index| {
        let id = world.resource::<SceneDocuments>().tabs[index].id;
        (!discarded.contains(&id) && needs_saving(world, index)).then_some(id)
    });
    match next {
        Some(id) => ask_to_save(world, id, "closing", "Discard", move |world| {
            discarded.push(id);
            exit(world, discarded);
        }),
        None => finish_exit(world),
    }
}

fn finish_exit(world: &mut World) {
    if let Err(err) = crate::workspace::save_now(world) {
        warn!("{err}");
    }
    recovery::Recovery::clean_on_exit(world);
    world.write_message(AppExit::Success);
}

pub(crate) fn restore_tabs(
    world: &mut World,
    paths: &[PathBuf],
    active: Option<&Path>,
) -> Vec<PathBuf> {
    let mut failed = Vec::new();
    let initial_empty = scene_entities(world).is_empty();
    for path in paths {
        if let Err(error) = try_open_tab(world, path) {
            failed.push(path.clone());
            crate::console::report(
                world,
                format!("Could not restore {}: {error}", path.display()),
            );
        }
    }
    if initial_empty && world.resource::<SceneDocuments>().tabs.len() > 1 {
        let first = world.resource::<SceneDocuments>().tabs[0].id;
        close_tab(world, first);
    }
    if let Some(active) = active {
        let docs = world.resource::<SceneDocuments>();
        if let Some(id) = docs
            .tabs
            .iter()
            .find_map(|tab| (tab.path.as_deref() == Some(active)).then_some(tab.id))
        {
            select_tab(world, id);
        }
    }
    failed
}

/// Whether closing this tab would lose something.
fn needs_saving(world: &mut World, index: usize) -> bool {
    cancel_previews(world);
    let documents = world.resource::<SceneDocuments>();
    let tab = &documents.tabs[index];
    if tab.history.is_dirty() {
        return true;
    }
    let id = tab.id;
    if tab.path.is_some() {
        false
    } else if index == documents.active {
        !scene_entities(world).is_empty()
    } else {
        !suspended_entities(world, id).is_empty()
    }
}

/// Runs `then` after the user saved the scene or chose `skip`, and not at all on Cancel.
fn ask_to_save(
    world: &mut World,
    id: u64,
    before: &str,
    skip: &str,
    then: impl FnOnce(&mut World) + Send + Sync + 'static,
) {
    let documents = world.resource::<SceneDocuments>();
    let Some(tab) = documents.tabs.iter().find(|tab| tab.id == id) else {
        return;
    };
    let text = format!("Save changes to {} before {before}?", tab.title());
    crate::dialog::ask(
        world,
        "Save scene changes?",
        text,
        &["Save", skip, "Cancel"],
        move |world, choice| match choice {
            Some(0) => {
                let documents = world.resource::<SceneDocuments>();
                let active = documents.tabs[documents.active].id;
                select_tab(world, id);
                save_from_dialog(world, false, move |world, saved| {
                    select_tab(world, active);
                    if saved {
                        then(world);
                    }
                });
            }
            Some(1) => then(world),
            _ => {}
        },
    );
}

/// The titles of the open scenes with unsaved changes.
pub(crate) fn unsaved_scenes(world: &mut World) -> Vec<String> {
    cancel_previews(world);
    let documents = world.resource::<SceneDocuments>();
    documents
        .tabs
        .iter()
        .filter(|tab| tab.history.is_dirty())
        .map(SceneDocument::title)
        .collect()
}

/// Asks to save the startup scene before Play. Runs `then` if the game should launch.
pub(crate) fn confirm_play(
    world: &mut World,
    startup: &Path,
    then: impl FnOnce(&mut World) + Send + Sync + 'static,
) {
    cancel_previews(world);
    let startup = std::path::absolute(startup).unwrap_or_else(|_| startup.to_owned());
    let startup = startup.canonicalize().unwrap_or(startup);
    let unsaved = world
        .resource::<SceneDocuments>()
        .tabs
        .iter()
        .find(|tab| tab.path.as_deref() == Some(startup.as_path()))
        .filter(|tab| tab.history.is_dirty())
        .map(|tab| tab.id);
    match unsaved {
        Some(id) => ask_to_save(world, id, "playing", "Play Without Saving", then),
        None => then(world),
    }
}

fn add_tab(world: &mut World, path: Option<PathBuf>) {
    let mut documents = world.resource_mut::<SceneDocuments>();
    let id = documents.next_id;
    documents.next_id += 1;
    documents.active = documents.tabs.len();
    documents.tabs.push(SceneDocument {
        id,
        path,
        ..default()
    });
}

pub(crate) fn open_tab(world: &mut World, path: &Path) {
    if let Err(err) = try_open_tab(world, path) {
        show_file_error(world, err.as_ref());
    }
}

pub(crate) fn try_open_tab(
    world: &mut World,
    path: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = path.canonicalize()?;
    if let Some(id) = world
        .resource::<SceneDocuments>()
        .tabs
        .iter()
        .find_map(|tab| (tab.path.as_ref() == Some(&path)).then_some(tab.id))
    {
        select_tab(world, id);
        return Ok(());
    }
    let entities = scene_entities(world);
    let bytes = fs::read(&path)?;
    if bytes.starts_with(b"<<<<<<< ") || bytes.windows(9).any(|part| part == b"\n<<<<<<< ") {
        return Err(
            "Two branches changed this scene. Merge it with View → Show Changed Files, by \
                    clicking the scene there."
                .into(),
        );
    }
    let roots = open(world, Some(&path), &bytes)?;
    suspend_active(world, &entities);
    add_tab(world, Some(path));
    let mut documents = world.resource_mut::<SceneDocuments>();
    let active = documents.active;
    documents.tabs[active].saved_bytes = Some(bytes);
    world.resource_mut::<RootOrder>().entities = roots;
    Ok(())
}

fn show_file_error(world: &mut World, err: &dyn std::error::Error) {
    crate::dialog::message(world, "Scene file error", err.to_string());
}

#[derive(Component, Copy, Clone)]
pub(crate) enum FileAction {
    New,
    Open,
    Save,
    SaveAs,
    Recover,
}

impl FileAction {
    pub fn run(self, world: &mut World) {
        if let Err(err) = self.apply(world) {
            show_file_error(world, err.as_ref());
        }
    }

    fn apply(self, world: &mut World) -> Result<(), Box<dyn std::error::Error>> {
        if matches!(self, Self::New) {
            let entities = scene_entities(world);
            suspend_active(world, &entities);
            add_tab(world, None);
            return Ok(());
        }

        match self {
            Self::New => unreachable!(),
            Self::Recover => recovery::recover_from_dialog(world)?,
            Self::Open => {
                let picker = scene_dialog(world);
                crate::dialog::open_file(world, picker, |world, path| open_tab(world, &path));
            }
            Self::Save | Self::SaveAs => {
                save_from_dialog(world, matches!(self, Self::SaveAs), |_, _| {});
            }
        }
        Ok(())
    }
}

fn scene_dialog(world: &World) -> AsyncFileDialog {
    let dialog = AsyncFileDialog::new().add_filter("Bevy scene", &["bsn"]);
    let documents = world.resource::<SceneDocuments>();
    let tab = &documents.tabs[documents.active];
    if let Some(dir) = tab
        .path
        .as_deref()
        .or(tab.recovered_from.as_deref())
        .and_then(Path::parent)
        .or_else(|| world.get_resource::<ProjectRoot>().map(|p| p.0.as_path()))
    {
        dialog.set_directory(dir)
    } else {
        dialog
    }
}

/// Saves the active scene, after asking for a path if it needs one. `then` learns whether it was
/// saved.
fn save_from_dialog(
    world: &mut World,
    save_as: bool,
    then: impl FnOnce(&mut World, bool) + Send + Sync + 'static,
) {
    fn save(world: &mut World, path: &Path) -> bool {
        let result = save_tab(world, path);
        if let Err(error) = &result {
            show_file_error(world, error.as_ref());
        }
        result.is_ok()
    }

    let documents = world.resource::<SceneDocuments>();
    let tab = &documents.tabs[documents.active];
    let id = tab.id;
    if !save_as && let Some(path) = tab.path.clone() {
        let saved = save(world, &path);
        return then(world, saved);
    }
    let name = tab
        .path
        .as_deref()
        .or(tab.recovered_from.as_deref())
        .and_then(Path::file_name)
        .and_then(|name| name.to_str())
        .unwrap_or("Untitled.bsn");
    let picker = scene_dialog(world).set_file_name(name);
    crate::dialog::save_file(world, picker, move |world, path| {
        select_tab(world, id);
        let saved = path.is_some_and(|path| save(world, &path));
        then(world, saved);
    });
}

pub(crate) fn save_tab(world: &mut World, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let destination = path.canonicalize().unwrap_or_else(|_| {
        path.file_name()
            .zip(path.parent())
            .and_then(|(name, dir)| {
                let dir = if dir.as_os_str().is_empty() {
                    Path::new(".")
                } else {
                    dir
                };
                dir.canonicalize().ok().map(|dir| dir.join(name))
            })
            .unwrap_or_else(|| path.to_owned())
    });
    let documents = world.resource::<SceneDocuments>();
    if documents.current_path() == Some(path) && destination != path {
        return Err("This scene path now points to a different file. Use Save Scene As to save your edits to another file.".into());
    }
    if documents
        .tabs
        .iter()
        .enumerate()
        .any(|(index, tab)| index != documents.active && tab.path.as_deref() == Some(&destination))
    {
        return Err("This scene is already open in another tab".into());
    }

    cancel_previews(world);
    RootOrder::refresh(world);
    let entities = scene_entities(world);
    let prior = &world.resource::<SceneDocuments>().tabs[world.resource::<SceneDocuments>().active];
    let next = match prior.saved_bytes.as_deref() {
        Some(bytes) => match saved_key_cursor(bytes)? {
            Some(cursor) => cursor,
            None => decode(world, bytes)?
                .entities
                .iter()
                .map(|entry| entry.entity.to_bits())
                .max()
                .unwrap_or(0)
                .checked_add(1)
                .ok_or("Scene entity keys are exhausted")?,
        },
        None => 1,
    };
    let mut keys = SaveEntityKeys {
        by_entity: EntityHashMap::default(),
        used: EntityHashSet::default(),
        next,
    };
    let data = encode_scene_with_keys(
        world,
        &entities,
        &world.resource::<RootOrder>().entities,
        Some(&destination),
        &mut keys,
        true,
    )?
    .into_bytes();
    let temp = write_temp(&destination, &data)?;

    let documents = world.resource::<SceneDocuments>();
    let tab = &documents.tabs[documents.active];
    if tab.path.as_deref() == Some(&destination)
        && let Some(expected) = &tab.saved_bytes
    {
        match fs::read(&destination) {
            Ok(bytes) if bytes == *expected => {}
            Ok(_) => return Err(
                "This scene changed on disk. Use Save Scene As to save your edits to another file."
                    .into(),
            ),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err("This scene was removed from disk. Use Save Scene As to save your edits to another file.".into());
            }
            Err(err) => return Err(err.into()),
        }
    }

    temp.persist(&destination)?;
    for (entity, key) in keys.by_entity {
        if entities.contains(&entity)
            && let Ok(mut entity) = world.get_entity_mut(entity)
            && !entity.contains::<crate::scene_instance::InstanceMember>()
        {
            entity.insert(SceneEntityKey(key));
        }
    }
    let mut documents = world.resource_mut::<SceneDocuments>();
    let active = documents.active;
    let tab = &mut documents.tabs[active];
    tab.path = Some(destination.canonicalize().unwrap_or(destination));
    tab.saved_bytes = Some(data);
    tab.history.mark_saved();
    let id = tab.id;
    recovery::Recovery::forget(world, id);
    if let Some(project) = world.get_resource::<ProjectRoot>()
        && let Ok(roots) = crate::project_assets::Roots::read(
            project,
            world.get_resource::<crate::project::ProjectSettings>(),
        )
        && let Ok(place) = roots.locate(path)
    {
        let path = place.asset();
        if world
            .resource::<AssetServer>()
            .get_handle::<DynamicWorld>(path.clone())
            .is_some()
            && let Some(mut reloads) = world.get_resource_mut::<SceneReloads>()
        {
            reloads.0.insert(path, 4);
        }
    }
    Ok(())
}

/// The spawner debounces successive asset events for a few frames. Start each save reload
/// after that window and coalesce saves of the same source.
#[derive(Resource, Default)]
struct SceneReloads(HashMap<AssetPath<'static>, u8>);

fn reload_saved_scenes(mut queued: ResMut<SceneReloads>, server: Res<AssetServer>) {
    queued.0.retain(|path, frames| {
        if *frames != 0 {
            *frames -= 1;
            return true;
        }
        server.reload(path.clone());
        false
    });
}

pub(crate) fn apply_override_to_source(
    world: &mut World,
    containing: u64,
    path: &Path,
    entry: &FieldOverride,
) -> Result<(), Box<dyn std::error::Error>> {
    let path = path.canonicalize()?;
    let tabs = &world.resource::<SceneDocuments>().tabs;
    if tabs
        .iter()
        .any(|tab| tab.path.as_ref() == Some(&path) && tab.history.is_dirty())
    {
        return Err("Save the open source scene before applying an override".into());
    }
    try_open_tab(world, &path)?;
    let result = (|| {
        let entity = world
            .query_filtered::<(Entity, &SceneEntityKey), SceneFilter>()
            .iter(world)
            .find_map(|(entity, key)| {
                (Some(key.0.to_bits()) == entry.target.file_id()).then_some(entity)
            })
            .ok_or("The source entity no longer exists")?;
        if let Some(target) = entry.target.from_inner_link() {
            // The source scene has the inner link, and stores the value as its override.
            let mut entry = entry.clone();
            entry.target = target;
            set_override(world, entity, entry);
            return save_tab(world, &path).inspect_err(|_| step_history(world, false));
        }
        if entry.target.kind != OverrideKind::Value {
            let component = entry.component(world);
            let done = match (entry.target.kind, component) {
                (OverrideKind::RemovedEntity, _) => SceneEdit::Delete(vec![entity]).commit(world),
                (OverrideKind::RemovedComponent, Some(component)) => {
                    ComponentAction::Remove.commit(world, &[entity], component)
                }
                (_, Some(_)) => entry
                    .value(world)
                    .is_some_and(|value| set_component(world, entity, value.as_ref())),
                _ => false,
            };
            if !done {
                return Err("The source scene does not allow this change".into());
            }
            return save_tab(world, &path).inspect_err(|_| step_history(world, false));
        }
        let field = SceneField {
            entity,
            component: entry
                .component(world)
                .ok_or("The source component no longer exists")?,
            path: entry.target.field.clone(),
            map_keys: Vec::new(),
        };
        let value = entry
            .value(world)
            .ok_or("The override value could not be decoded")?;
        let previous = field
            .read_unchecked(world)
            .ok_or("The source field no longer exists")?;
        if previous.as_any().type_id() != value.as_any().type_id() {
            return Err("The source field changed its type".into());
        }
        if previous.reflect_partial_eq(value.as_partial_reflect()) == Some(true) {
            return Ok(());
        }
        if !field.write(world, value.as_ref()) {
            return Err("The source field could not be changed".into());
        }
        if let Err(error) = save_tab(world, &path) {
            field.write(world, previous.as_ref());
            return Err(error);
        }
        field.record_replacement(world, previous, value);
        world
            .resource_mut::<SceneDocuments>()
            .active_history_mut()
            .mark_saved();
        Ok(())
    })();
    select_tab(world, containing);
    result
}

fn write_temp(path: &Path, data: &[u8]) -> io::Result<tempfile::NamedTempFile> {
    let parent = path
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temp = tempfile::NamedTempFile::new_in(parent)?;
    temp.write_all(data)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

fn scene_entities(world: &mut World) -> EntityHashSet {
    world
        .query_filtered::<Entity, (SceneFilter, Allow<Disabled>)>()
        .iter(world)
        .collect()
}

pub(crate) fn remove_entities(world: &mut World, entities: &EntityHashSet) {
    // A scene parent may have an editor-owned child; detach it before recursive despawn.
    let retained: Vec<_> = entities
        .iter()
        .filter_map(|e| world.get::<Children>(*e))
        .flat_map(|children| children.iter())
        .filter(|e| !entities.contains(e))
        .collect();
    for child in retained {
        world.entity_mut(child).remove::<ChildOf>();
    }
    for &entity in entities {
        if let Ok(entity) = world.get_entity_mut(entity) {
            entity.despawn();
        }
    }
}

#[cfg(test)]
fn serialize(
    world: &World,
    entities: &EntityHashSet,
    destination: &Path,
) -> Result<String, Box<dyn std::error::Error>> {
    encode_scene(
        world,
        entities,
        &world.resource::<RootOrder>().entities,
        Some(destination),
    )
}

/// The authored entities selected in the active scene, by their keys. Gives keys to all entities
/// first, so that a snapshot taken afterwards uses the same ones.
fn selected_keys(world: &mut World) -> Vec<u64> {
    let entities = scene_entities(world);
    let mut next = entities
        .iter()
        .filter_map(|&entity| Some(world.get::<SceneEntityKey>(entity)?.0.to_bits()))
        .max()
        .unwrap_or(0);
    for entity in entities {
        if world.get::<SceneEntityKey>(entity).is_none() {
            next += 1;
            if let Some(key) = Entity::try_from_bits(next) {
                world.entity_mut(entity).insert(SceneEntityKey(key));
            }
        }
    }
    world
        .resource::<Selection>()
        .entities()
        .iter()
        .filter(|&&entity| {
            world
                .get::<crate::scene_instance::InstanceMember>(entity)
                .is_none()
        })
        .filter_map(|&entity| Some(world.get::<SceneEntityKey>(entity)?.0.to_bits()))
        .collect()
}

/// The entity's ID in its scene file. `None` until the scene is saved.
pub(crate) fn file_id(entity: EntityRef) -> Option<u64> {
    Some(entity.get::<SceneEntityKey>()?.0.to_bits())
}

/// The entity of the active scene with this ID in its file.
pub(crate) fn entity_with_file_id(world: &mut World, id: u64) -> Option<Entity> {
    let entities = scene_entities(world);
    entities.into_iter().find(|&entity| {
        world
            .get_entity(entity)
            .is_ok_and(|entity| file_id(entity) == Some(id))
    })
}

fn select_keys(world: &mut World, keys: &[u64]) {
    let entities: HashMap<_, _> = world
        .query_filtered::<(Entity, &SceneEntityKey), SceneFilter>()
        .iter(world)
        .map(|(entity, key)| (key.0.to_bits(), entity))
        .collect();
    let mut selection = Selection::default();
    for entity in keys.iter().filter_map(|key| entities.get(key)) {
        selection.add(*entity);
    }
    *world.resource_mut::<Selection>() = selection;
}

/// Original key in the scene file. The game still reads standard Bevy world serialization.
#[derive(Component)]
struct SceneEntityKey(Entity);

struct SaveEntityKeys {
    by_entity: EntityHashMap<Entity>,
    used: EntityHashSet,
    next: u64,
}

impl SaveEntityKeys {
    fn allocate(&mut self, preferred: Entity) -> Entity {
        if preferred != Entity::PLACEHOLDER && self.used.insert(preferred) {
            return preferred;
        }
        loop {
            let bits = self.next;
            self.next += 1;
            if let Some(key) = Entity::try_from_bits(bits)
                && key != Entity::PLACEHOLDER
                && self.used.insert(key)
            {
                return key;
            }
        }
    }
}

impl EntityMapper for SaveEntityKeys {
    fn get_mapped(&mut self, entity: Entity) -> Entity {
        if entity == Entity::PLACEHOLDER {
            return entity;
        }
        if let Some(&key) = self.by_entity.get(&entity) {
            return key;
        }
        // Reserve a distinct dangling reference for targets excluded from the file.
        let key = self.allocate(entity);
        self.by_entity.insert(entity, key);
        key
    }

    fn set_mapped(&mut self, source: Entity, target: Entity) {
        self.used.insert(target);
        self.by_entity.insert(source, target);
    }
}

fn encode_scene(
    world: &World,
    entities: &EntityHashSet,
    root_order: &[Entity],
    destination: Option<&Path>,
) -> Result<String, Box<dyn std::error::Error>> {
    let mut keys = SaveEntityKeys {
        by_entity: EntityHashMap::default(),
        used: EntityHashSet::default(),
        next: 1,
    };
    encode_scene_with_keys(world, entities, root_order, destination, &mut keys, false)
}

/// Writes a part of the active scene to a scene file of its own. `transforms` replace those of its
/// roots, which are saved in this order.
pub(crate) fn save_part(
    world: &mut World,
    entities: &EntityHashSet,
    transforms: &[(Entity, Transform)],
    destination: &Path,
) -> Result<(), Box<dyn std::error::Error>> {
    let tabs = &world.resource::<SceneDocuments>().tabs;
    let file = destination.canonicalize();
    if file.is_ok_and(|file| tabs.iter().any(|tab| tab.path.as_ref() == Some(&file))) {
        return Err("This scene is open. Close it, or choose another file.".into());
    }
    // Nothing sees the other values, because they are back before anything else runs.
    let swap = |world: &mut World, transforms: &[(Entity, Transform)]| -> Vec<_> {
        let swap = |&(entity, next): &(Entity, Transform)| {
            let mut transform = world.get_mut::<Transform>(entity)?;
            let transform = transform.bypass_change_detection();
            Some((entity, std::mem::replace(transform, next)))
        };
        transforms.iter().filter_map(swap).collect()
    };
    let before = swap(world, transforms);
    let order: Vec<_> = transforms.iter().map(|(entity, _)| *entity).collect();
    let mut keys = SaveEntityKeys {
        by_entity: EntityHashMap::default(),
        used: EntityHashSet::default(),
        next: 1,
    };
    let text = encode_scene_with_keys(world, entities, &order, Some(destination), &mut keys, true);
    swap(world, &before);
    write_temp(destination, text?.as_bytes())?.persist(destination)?;
    Ok(())
}

pub(crate) fn discard_derived_scene_components(
    builder: DynamicWorldBuilder<'_>,
) -> DynamicWorldBuilder<'_> {
    builder
        .deny_component::<GlobalTransform>()
        .deny_component::<InheritedVisibility>()
        .deny_component::<ViewVisibility>()
        .deny_component::<VisibilityClass>()
        .deny_component::<bevy::render::camera::CameraRenderGraph>()
        .deny_component::<bevy::camera::CameraMainTextureUsages>()
        .deny_component::<bevy::camera::primitives::Aabb>()
        .deny_component::<bevy::camera::primitives::Frustum>()
        .deny_component::<bevy::camera::visibility::VisibleEntities>()
        .deny_component::<bevy::ui::ComputedNode>()
        .deny_component::<bevy::ui::ComputedUiTargetCamera>()
        .deny_component::<bevy::ui::ComputedUiRenderTargetInfo>()
        .deny_component::<bevy::ui::UiGlobalTransform>()
        .deny_component::<bevy::ui::ComputedStackIndex>()
        .deny_component::<bevy::ui::ContentSize>()
        .deny_component::<bevy::ui::widget::TextNodeFlags>()
        .deny_component::<bevy::transform::components::TransformTreeChanged>()
        .deny_component::<bevy::text::ComputedTextBlock>()
        .deny_component::<bevy::text::TextLayoutInfo>()
}

/// Sprites and tilemaps bake their render geometry after loading. Their authored
/// components are the source of truth, while ordinary Mesh2d entities keep their handles.
pub(crate) fn strip_generated_2d_render_data(world: &World, scene: &mut DynamicWorld) {
    use bevy::{
        reflect::ReflectMut,
        sprite_render::{TilemapChunk, TilemapChunkMaterial, TilemapChunkTileData},
    };

    for entry in &mut scene.entities {
        if (world.get::<bevy_editor_runtime::SpriteSheet>(entry.entity)).is_some() {
            // The part of the image to show comes from the sheet's frame.
            for component in &mut entry.components {
                if (component.represents::<Sprite>() || component.represents::<ImageNode>())
                    && let ReflectMut::Struct(fields) = component.reflect_mut()
                    && let Some(rect) = fields.field_mut("rect")
                {
                    rect.apply(&None::<Rect>);
                }
            }
        }
        for component in &mut entry.components {
            // The size of the window is not part of the scene.
            if component.represents::<Camera>()
                && let ReflectMut::Struct(camera) = component.reflect_mut()
                && let Some(computed) = camera.field_mut("computed")
            {
                computed.apply(&bevy::camera::ComputedCameraValues::default());
            }
        }
        if world.get::<Sprite>(entry.entity).is_some() {
            entry.components.retain(|component| {
                !component.represents::<Mesh2d>()
                    && !component.represents::<MeshMaterial2d<SpriteMeshMaterial>>()
            });
        } else if world.get::<TilemapChunk>(entry.entity).is_some() {
            let painted = world
                .get::<bevy_editor_runtime::Tilemap>(entry.entity)
                .is_some();
            if painted {
                entry.components.retain(|component| {
                    !component.represents::<TilemapChunk>()
                        && !component.represents::<TilemapChunkTileData>()
                });
            }
            entry.components.retain(|component| {
                !component.represents::<Mesh2d>()
                    && !component.represents::<MeshMaterial2d<TilemapChunkMaterial>>()
            });
        }
    }
}

fn encode_scene_with_keys(
    world: &World,
    entities: &EntityHashSet,
    root_order: &[Entity],
    destination: Option<&Path>,
    keys: &mut SaveEntityKeys,
    persistent: bool,
) -> Result<String, Box<dyn std::error::Error>> {
    let registry = world.resource::<AppTypeRegistry>();
    // Instance content is spawned again from the asset when the root is loaded.
    let instances = world.resource::<WorldInstanceSpawner>();
    let generated: EntityHashSet = entities
        .iter()
        .filter_map(|entity| world.get::<WorldInstance>(*entity))
        .flat_map(|instance| instances.iter_instance_entities(**instance))
        .collect();
    let authored: EntityHashSet = entities.difference(&generated).copied().collect();
    let mut scene =
        discard_derived_scene_components(DynamicWorldBuilder::from_world(world, &registry.read()))
            .deny_component::<InstanceOverrides>()
            .deny_component::<Children>()
            .deny_component::<ChildOf>()
            .deny_component::<Cascades>()
            .deny_component::<CascadesFrusta>()
            .deny_component::<CascadesVisibleEntities>()
            .extract_entities(authored.iter().copied())
            .build();
    strip_generated_2d_render_data(world, &mut scene);
    if let Some(destination) = destination {
        crate::scene_instance::validate_links(
            world,
            Some(destination),
            crate::scene_instance::links(&scene),
        )?;
    }
    let registry = registry.read();
    let order: HashMap<_, _> = root_order
        .iter()
        .enumerate()
        .map(|(i, e)| (*e, i))
        .collect();
    scene.entities.sort_by_key(|e| {
        (
            order.get(&e.entity).copied().unwrap_or(usize::MAX),
            // The order in the file does not change each time the scene is opened.
            (world.get::<SceneEntityKey>(e.entity)).map_or(u64::MAX, |key| key.0.to_bits()),
            e.entity,
        )
    });
    // Reserve original file keys before assigning keys to entities created since the file opened.
    for entity in &scene.entities {
        if let Some(&SceneEntityKey(preferred)) = world.get::<SceneEntityKey>(entity.entity) {
            if persistent {
                keys.next = keys.next.max(
                    preferred
                        .to_bits()
                        .checked_add(1)
                        .ok_or("Scene entity keys are exhausted")?,
                );
            }
            let key = keys.allocate(preferred);
            keys.set_mapped(entity.entity, key);
        }
    }
    for entity in &scene.entities {
        if persistent && !keys.by_entity.contains_key(&entity.entity) {
            let key = keys.allocate(Entity::PLACEHOLDER);
            keys.set_mapped(entity.entity, key);
        } else {
            keys.get_mapped(entity.entity);
        }
    }

    // Bevy otherwise silently replaces procedural asset handles with default handles.
    let processor = HandleSerializeProcessor {
        ephemeral_handle_behavior: EphemeralHandleBehavior::Error,
    };
    let mut overrides = SavedOverrides::new();
    for entity in &mut scene.entities {
        if let Some(data) = world.get::<InstanceOverrides>(entity.entity) {
            overrides.push((keys.get_mapped(entity.entity).to_bits(), data.clone()));
        }
        if let Some(parent) = world.get::<ChildOf>(entity.entity)
            && authored.contains(&parent.parent())
        {
            entity.components.push(Box::new(parent.clone()));
        }
        if let Some(children) = world.get::<Children>(entity.entity) {
            let children: Vec<_> = children.iter().filter(|e| authored.contains(e)).collect();
            if !children.is_empty() {
                entity
                    .components
                    .push(Box::new(Children::from_collection_risky(children)));
            }
        }
        for component in &mut entity.components {
            if let Some(concrete) = component.try_as_reflect_mut()
                && let Some(reflect) =
                    registry.get_type_data::<ReflectComponent>(concrete.as_any().type_id())
            {
                reflect.map_entities(concrete, keys);
            } else if let Some(info) = component.get_represented_type_info()
                && let Some(reflect) = registry.get_type_data::<ReflectMapEntities>(info.type_id())
            {
                reflect.map_entities(component.as_partial_reflect_mut(), keys);
            }
            ron::to_string(&TypedReflectSerializer::with_processor(
                component.as_partial_reflect(),
                &registry,
                &processor,
            ))
            .map_err(|err| {
                format!(
                    "Cannot save {} on {:?}: {err}",
                    component.reflect_type_path(),
                    entity.entity
                )
            })?;
        }
        entity.entity = keys.get_mapped(entity.entity);
    }
    let mut text = serialize_scene(scene, &registry)?;
    let references =
        crate::scene_instance::save_instance_references(world, &authored, &keys.by_entity);
    if !references.is_empty() {
        text = format!(
            "{INSTANCE_REFERENCES_HEADER}{}\n{text}",
            ron::to_string(&references)?
        );
    }
    if !overrides.is_empty() {
        text = format!(
            "{INSTANCE_OVERRIDES_HEADER}{}\n{text}",
            ron::to_string(&overrides)?
        );
    }
    if persistent {
        text = format!(
            "{SCENE_VERSION_HEADER}{SCENE_VERSION}\n{SCENE_KEY_CURSOR_HEADER}{}\n{text}",
            keys.next
        );
    }
    Ok(text)
}

pub(crate) fn rewrite_asset_paths(
    registry: &AppTypeRegistry,
    bytes: &[u8],
    mapper: &mut crate::project_assets::AssetPathChange,
) -> Result<Option<Vec<u8>>, Box<dyn std::error::Error>> {
    let scene = decode_with(registry, bytes, mapper)?;
    // The text of components that cannot be read is not searched for asset paths.
    for missing in scene
        .entities
        .iter()
        .flat_map(|entity| &entity.components)
        .filter_map(|component| component.try_downcast_ref::<MissingComponents>())
        .flat_map(|missing| &missing.0)
    {
        if mapper.may_be_in(missing.value.as_bytes()) {
            return Err(format!("{} cannot be read and may use it", missing.type_path).into());
        }
    }
    let mut references = instance_references(bytes)?;
    for reference in &mut references {
        for (source, _) in &mut reference.sources {
            if let Some(path) = mapper.rewrite(&AssetPath::parse(source).into_owned()) {
                *source = path.to_string();
            }
        }
    }
    let mut overrides = overrides_header(bytes)?.unwrap_or_default();
    for entry in overrides.iter_mut().flat_map(|(_, data)| &mut data.0) {
        let registry = registry.read();
        if let Some(value) = entry.read(&registry, mapper) {
            entry.set_value(&registry, value.as_ref());
        }
    }
    if !mapper.has_replacement() {
        return Ok(None);
    }
    let mut text = mapper.restore_paths(serialize_scene(scene, &registry.read())?)?;
    if !references.is_empty() {
        text = format!(
            "{INSTANCE_REFERENCES_HEADER}{}\n{text}",
            ron::to_string(&references)?
        );
    }
    if !overrides.is_empty() {
        for entry in overrides.iter_mut().flat_map(|(_, data)| &mut data.0) {
            entry.map_text(|text| mapper.restore_paths(text))?;
        }
        let data = ron::to_string(&overrides)?;
        text = format!("{INSTANCE_OVERRIDES_HEADER}{data}\n{text}");
    }
    if let Some(cursor) = saved_key_cursor(bytes)? {
        text = format!(
            "{SCENE_VERSION_HEADER}{SCENE_VERSION}\n{SCENE_KEY_CURSOR_HEADER}{cursor}\n{text}"
        );
    }
    Ok(Some(text.into_bytes()))
}

fn open(
    world: &mut World,
    path: Option<&Path>,
    bytes: &[u8],
) -> Result<Vec<Entity>, Box<dyn std::error::Error>> {
    let references = instance_references(bytes)?;
    let mut scene = decode(world, bytes)?;
    attach_overrides(
        &mut scene,
        bytes,
        &world.resource::<AppTypeRegistry>().read(),
    )
    .map_err(|error| error.to_string())?;
    let missing: std::collections::BTreeSet<_> = scene
        .entities
        .iter()
        .flat_map(|entity| &entity.components)
        .filter_map(|component| component.try_downcast_ref::<MissingComponents>())
        .flat_map(|missing| &missing.0)
        .map(|missing| missing.type_path.clone())
        .collect();
    let name = path.map_or_else(|| "A scene".into(), |path| path.display().to_string());
    for component in missing {
        crate::console::append_log(
            world,
            &format!("WARN {name}: cannot read {component}. It is kept in the file unchanged."),
        );
    }
    if !references.is_empty() {
        let authored: EntityHashSet = scene.entities.iter().map(|entry| entry.entity).collect();
        let mut targets = EntityHashSet::default();
        for entry in &references {
            let Some(reference) = Entity::try_from_bits(entry.reference) else {
                return Err("Invalid generated reference key".into());
            };
            if reference == Entity::PLACEHOLDER
                || authored.contains(&reference)
                || !targets.insert(reference)
                || !Entity::try_from_bits(entry.root).is_some_and(|root| authored.contains(&root))
                || entry.sources.is_empty()
            {
                return Err("Invalid generated scene reference".into());
            }
        }
    }
    crate::scene_instance::validate_links(world, path, crate::scene_instance::links(&scene))?;
    let mut map = EntityHashMap::default();
    if let Err(err) = scene.write_to_world(world, &mut map) {
        remove_entities(world, &map.values().copied().collect());
        return Err(err.into());
    }
    for entry in &scene.entities {
        if let Some(&entity) = map.get(&entry.entity) {
            world
                .entity_mut(entity)
                .insert((SceneContent, SceneEntityKey(entry.entity)));
        }
    }
    crate::scene_instance::restore_instance_references(world, &map, references);
    Ok(scene
        .entities
        .iter()
        .filter_map(|entry| {
            let entity = *map.get(&entry.entity)?;
            (world.get::<ChildOf>(entity).is_none()
                && world.get::<EditorOnly>(entity).is_none()
                && world.get::<Disabled>(entity).is_none())
            .then_some(entity)
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use bevy::ui::UiTargetCamera;
    use bevy_editor_runtime::scene::{load_game_scene, register_ui_camera_mapping};

    use super::*;
    use crate::{editing::EditorOnly, scene_edit::TransformPreview};

    #[test]
    fn a_dragged_scene_stays_out_of_the_edited_one() {
        use crate::{
            project::register_asset_source,
            scene_instance::{InstanceMember, SceneAsset},
        };
        use bevy::world_serialization::WorldSerializationPlugin;
        use std::time::{Duration, Instant};

        let project = tempfile::tempdir().unwrap();
        let assets = project.path().canonicalize().unwrap().join("assets");
        fs::create_dir_all(&assets).unwrap();
        let mut app = App::new();
        register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            SceneFilePlugin,
        ))
        .init_resource::<Selection>()
        .insert_resource(ProjectRoot(project.path().into()));

        let world = app.world_mut();
        let parent = world.spawn(Transform::default()).id();
        world.spawn((Transform::default(), ChildOf(parent)));
        save_tab(world, &assets.join("inner.bsn")).unwrap();
        FileAction::New.apply(world).unwrap();
        let inner = SceneAsset::Dynamic("project://inner.bsn".into());
        inner.instantiate(world, None, Vec3::ZERO).unwrap();
        save_tab(world, &assets.join("outer.bsn")).unwrap();

        // A scene cannot be in itself.
        let outer = SceneAsset::Dynamic("project://outer.bsn".into());
        let preview = outer.preview(world, Transform::default());
        assert!(!world.entity(preview).contains::<DynamicWorldRoot>());
        world.entity_mut(preview).despawn();

        FileAction::New.apply(world).unwrap();
        let preview = outer.preview(world, Transform::from_xyz(1.0, 2.0, 3.0));
        let deadline = Instant::now() + Duration::from_secs(5);
        let members = loop {
            app.update();
            let world = app.world_mut();
            let in_scene = world
                .query_filtered::<(), SceneFilter>()
                .iter(world)
                .count();
            assert_eq!(in_scene, 0);
            let mut children = world.query::<&Children>();
            let children = children.query(world);
            let members: Vec<_> = children.iter_descendants(preview).collect();
            if members.len() == 3 {
                break members;
            }
            assert!(Instant::now() < deadline, "the preview did not load");
            std::thread::sleep(Duration::from_millis(10));
        };
        let world = app.world_mut();
        for member in members {
            assert!(world.entity(member).contains::<InstanceMember>());
        }
        world.entity_mut(preview).despawn();

        let model = SceneAsset::Model("project://models/fox.glb#Scene0".into());
        assert_eq!(model.name(), "fox");
    }

    #[test]
    fn linked_override_survives_source_edit_move_and_reopen() {
        use crate::{
            project::register_asset_source,
            project_assets::AssetChangeContext,
            scene_edit::{SceneField, step_history},
            scene_instance::{InstanceMember, InstanceOverrides, OverrideProblems, SceneAsset},
        };
        use bevy::world_serialization::WorldSerializationPlugin;
        use std::{
            any::TypeId,
            time::{Duration, Instant},
        };

        fn wait_for(app: &mut App, mut condition: impl FnMut(&mut World) -> bool) {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                app.update();
                if condition(app.world_mut()) {
                    break;
                }
                if Instant::now() >= deadline {
                    let world = app.world_mut();
                    let entities = children(world);
                    let handles = world
                        .query::<&DynamicWorldRoot>()
                        .iter(world)
                        .map(|root| {
                            (
                                root.0.path(),
                                world.resource::<AssetServer>().get_load_state(root.id()),
                            )
                        })
                        .collect::<Vec<_>>();
                    panic!("linked scene did not reload: {entities:?}; {handles:?}");
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        }

        fn children(world: &mut World) -> Vec<(Entity, Entity, Transform)> {
            world
                .query::<(Entity, &InstanceMember, &Transform)>()
                .iter(world)
                .map(|(entity, member, transform)| (entity, member.root, *transform))
                .collect()
        }

        let project = tempfile::tempdir().unwrap();
        let assets = project.path().canonicalize().unwrap().join("assets");
        fs::create_dir_all(assets.join("moved")).unwrap();
        let source = assets.join("source.bsn");
        let containing = assets.join("containing.bsn");
        let moved = assets.join("moved/new.bsn");
        let mut app = App::new();
        register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            SceneFilePlugin,
        ))
        .init_resource::<Selection>()
        .insert_resource(ProjectRoot(project.path().into()));

        let world = app.world_mut();
        let authored = world.spawn(Transform::default()).id();
        save_tab(world, &source).unwrap();
        FileAction::New.apply(world).unwrap();
        let link = SceneAsset::Dynamic("project://source.bsn".into());
        link.instantiate(world, None, Vec3::ZERO).unwrap();
        let first = world.resource::<Selection>().primary().unwrap();
        link.instantiate(world, None, Vec3::X).unwrap();
        wait_for(&mut app, |world| children(world).len() == 2);

        let world = app.world_mut();
        let child = children(world)
            .into_iter()
            .find(|child| child.1 == first)
            .unwrap()
            .0;
        let field = || SceneField {
            entity: child,
            component: TypeId::of::<Transform>(),
            path: ".translation.x".into(),
            map_keys: Vec::new(),
        };
        field().edit(world, Entity::PLACEHOLDER, true, |value| {
            *value.try_downcast_mut::<f32>().unwrap() = 9.0;
        });
        assert_eq!(world.get::<InstanceOverrides>(first).unwrap().0.len(), 1);
        step_history(world, false);
        assert_eq!(world.get::<Transform>(child).unwrap().translation.x, 0.0);
        step_history(world, true);
        save_tab(world, &containing).unwrap();
        let docs = world.resource::<SceneDocuments>();
        let main_id = docs.tabs[docs.active].id;
        let source_id = docs.tabs[0].id;
        select_tab(world, source_id);
        world.get_mut::<Transform>(authored).unwrap().translation.y = 4.0;
        save_tab(world, &source).unwrap();
        select_tab(world, main_id);
        wait_for(&mut app, |world| {
            let children = children(world);
            children.len() == 2
                && children.iter().all(|child| child.2.translation.y == 4.0)
                && children
                    .iter()
                    .any(|child| child.1 == first && child.2.translation.x == 9.0)
        });

        let world = app.world_mut();
        let plan = AssetChangeContext::capture(world)
            .unwrap()
            .prepare(&[("source.bsn".into(), Some("moved/new.bsn".into()))])
            .unwrap();
        assert!(plan.documents.contains(&containing));
        plan.commit(world).unwrap();
        assert!(!source.exists());
        assert!(moved.exists());
        close_tab(world, main_id);
        close_tab(world, source_id);
        try_open_tab(world, &containing).unwrap();
        wait_for(&mut app, |world| {
            let children = children(world);
            children.len() == 2
                && children.iter().all(|child| child.2.translation.y == 4.0)
                && children
                    .iter()
                    .filter(|child| child.2.translation.x == 9.0)
                    .count()
                    == 1
        });

        let world = app.world_mut();
        let bytes = fs::read(&containing).unwrap();
        let plain_scene = decode(world, &bytes).unwrap();
        assert!(plain_scene.entities.iter().all(|entry| {
            entry
                .components
                .iter()
                .all(|component| !component.represents::<InstanceOverrides>())
        }));
        FileAction::New.apply(world).unwrap();
        let docs = world.resource::<SceneDocuments>();
        let nested = docs.tabs[docs.active].id;
        SceneAsset::Dynamic("project://containing.bsn".into())
            .instantiate(world, None, Vec3::ZERO)
            .unwrap();
        wait_for(&mut app, |world| {
            let children = children(world);
            children.len() == 4
                && children
                    .iter()
                    .filter(|child| child.2.translation.x == 9.0)
                    .count()
                    == 1
        });
        let world = app.world_mut();
        step_history(world, false);
        close_tab(world, nested);

        let world = app.world_mut();
        let (child, root, _) = children(world)
            .into_iter()
            .find(|child| child.2.translation.x == 9.0)
            .unwrap();
        let data = world.get::<InstanceOverrides>(root).unwrap().clone();
        crate::scene_edit::change_overrides(world, root, |data| data.0.clear());
        assert_eq!(world.get::<Transform>(child).unwrap().translation.x, 0.0);
        crate::scene_edit::change_overrides(world, root, |current| *current = data);
        let docs = world.resource::<SceneDocuments>();
        let main_id = docs.tabs[docs.active].id;
        let entry = world.get::<InstanceOverrides>(root).unwrap().0[0].clone();
        apply_override_to_source(world, main_id, &moved, &entry).unwrap();
        wait_for(&mut app, |world| {
            let children = children(world);
            children.len() == 2 && children.iter().all(|child| child.2.translation.x == 9.0)
        });

        let world = app.world_mut();
        try_open_tab(world, &moved).unwrap();
        let old = world
            .query_filtered::<Entity, SceneFilter>()
            .single(world)
            .unwrap();
        world.despawn(old);
        world.spawn(Transform::from_xyz(17.0, 0.0, 0.0));
        save_tab(world, &moved).unwrap();
        select_tab(world, main_id);
        wait_for(&mut app, |world| {
            world
                .get::<OverrideProblems>(root)
                .is_some_and(|problems| problems.0.len() == 1)
                && children(world)
                    .iter()
                    .all(|child| child.2.translation.x == 17.0)
        });
    }

    #[test]
    fn linked_scenes_allow_shared_children_and_reject_cycles_before_replacing_a_document() {
        use crate::{project::register_asset_source, scene_instance::SceneAsset};
        use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

        let project = tempfile::tempdir().unwrap();
        let folder = project.path().join("assets");
        fs::create_dir(&folder).unwrap();
        let mut app = App::new();
        register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
        ))
        .init_resource::<SceneDocuments>()
        .init_resource::<RootOrder>()
        .init_resource::<Selection>()
        .insert_resource(ProjectRoot(project.path().into()));
        let world = app.world_mut();
        world.register_disabling_component::<DeletedScene>();
        let write = |filename: &str, dependencies: &[&str]| {
            let mut scene = DynamicWorld::default();
            for (i, path) in dependencies.iter().enumerate() {
                let handle = world
                    .resource::<AssetServer>()
                    .load(format!("project://{path}"));
                scene.entities.push(DynamicEntity {
                    entity: Entity::from_bits(i as u64 + 1),
                    components: vec![
                        Box::new(Transform::default()),
                        Box::new(DynamicWorldRoot(handle)),
                    ],
                });
            }
            let data = scene
                .serialize(&world.resource::<AppTypeRegistry>().read())
                .unwrap();
            fs::write(folder.join(filename), data).unwrap();
        };
        write("leaf.bsn", &[]);
        write("branch.bsn", &["leaf.bsn", "leaf.bsn"]);
        write("cycle.bsn", &["branch.bsn"]);
        let asset = SceneAsset::Dynamic("project://branch.bsn".into());
        let parent = world.spawn(Transform::default()).id();
        let position = Vec3::new(1., 2., 3.);
        asset.instantiate(world, Some(parent), position).unwrap();
        let instance = world.resource::<Selection>().primary().unwrap();
        crate::scene_edit::step_history(world, false);
        assert!(world.get::<DeletedScene>(instance).is_some());
        crate::scene_edit::step_history(world, true);
        assert!(world.get::<DeletedScene>(instance).is_none());
        assert!(world.get::<DynamicWorldRoot>(instance).is_some());
        assert_eq!(world.get::<ChildOf>(instance).unwrap().parent(), parent);
        assert_eq!(
            world.get::<Transform>(instance).unwrap().translation,
            position
        );
        let entities = scene_entities(world);
        let leaf = folder.join("leaf.bsn");
        assert!(
            serialize(world, &entities, &leaf)
                .unwrap_err()
                .to_string()
                .contains("Recursive")
        );
        world.resource_mut::<SceneDocuments>().tabs[0].path = Some(leaf.clone());
        assert!(asset.instantiate(world, None, position).is_err());
        assert!(
            SceneAsset::Dynamic("project://leaf.bsn".into())
                .instantiate(world, None, position)
                .is_err()
        );
        assert_eq!(world.resource::<Selection>().primary(), Some(instance));
        // Now create an already-cyclic graph on disk: branch -> leaf -> branch.
        fs::copy(folder.join("cycle.bsn"), leaf).unwrap();
        let cycle = folder.join("cycle.bsn");
        assert!(
            open(world, Some(&cycle), &fs::read(&cycle).unwrap())
                .unwrap_err()
                .to_string()
                .contains("Recursive")
        );
        assert_eq!(scene_entities(world), entities);
    }

    #[test]
    fn opening_and_switching_tabs_keeps_each_scenes_entities_and_selection() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<RootOrder>()
            .init_resource::<Selection>();
        let world = app.world_mut();
        let root = world
            .spawn((Name::new("Original"), Transform::default()))
            .id();
        world.resource_mut::<Selection>().select(root);
        world.resource_mut::<RootOrder>().entities.push(root);
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("scene.bsn");
        let saved = serialize(world, &EntityHashSet::from_iter([root]), &path).unwrap();
        fs::write(&path, &saved).unwrap();
        try_open_tab(world, &path).unwrap();
        let opened = *scene_entities(world).iter().next().unwrap();
        let documents = world.resource::<SceneDocuments>();
        assert_eq!(
            documents.tabs[documents.active].saved_bytes.as_deref(),
            Some(saved.as_bytes())
        );
        assert_ne!(opened, root);
        assert!(world.resource::<Selection>().entities().is_empty());
        assert!(world.get_entity(root).is_ok());
        let late_child = world
            .spawn((Name::new("Late child"), Transform::default(), ChildOf(root)))
            .id();
        suspend_instance_children(world);
        assert_eq!(scene_entities(world), EntityHashSet::from_iter([opened]));
        world.entity_mut(opened).insert(Name::new("Opened"));
        world.resource_mut::<Selection>().select(opened);
        select_tab(world, 0);
        assert_eq!(
            scene_entities(world),
            EntityHashSet::from_iter([root, late_child])
        );
        assert_eq!(world.resource::<Selection>().primary(), Some(root));
        assert_eq!(world.resource::<RootOrder>().entities, vec![root]);
        assert_eq!(world.get::<Name>(root).unwrap().as_str(), "Original");
        crate::scene_edit::SceneEdit::Rename(vec![root], "Renamed".into()).commit(world);
        TransformPreview::begin(world, root, Transform::IDENTITY, None);
        TransformPreview::update(world, root, Transform::from_xyz(1., 2., 3.));

        try_open_tab(world, &path).unwrap();
        assert_eq!(world.get::<Transform>(root), Some(&Transform::IDENTITY));
        assert_eq!(world.resource::<SceneDocuments>().tabs.len(), 2);
        assert_eq!(scene_entities(world), EntityHashSet::from_iter([opened]));
        assert_eq!(world.resource::<Selection>().primary(), Some(opened));
        assert_eq!(world.get::<Name>(opened).unwrap().as_str(), "Opened");
        crate::scene_edit::step_history(world, false);
        assert_eq!(world.get::<Name>(opened).unwrap().as_str(), "Opened");
        assert_eq!(world.get::<Name>(root).unwrap().as_str(), "Renamed");
        select_tab(world, 0);
        crate::scene_edit::step_history(world, false);
        assert_eq!(world.get::<Name>(root).unwrap().as_str(), "Original");
        try_open_tab(world, &path).unwrap();

        fs::write(&path, "incomplete scene").unwrap();
        let invalid = folder.path().join("invalid.bsn");
        fs::rename(path, &invalid).unwrap();
        assert!(try_open_tab(world, &invalid).is_err());
        assert_eq!(world.resource::<SceneDocuments>().tabs.len(), 2);
        assert_eq!(scene_entities(world), EntityHashSet::from_iter([opened]));
    }

    #[test]
    fn deleted_entities_are_excluded_from_saves_and_freed_on_tab_close() {
        use crate::scene_edit::SceneEdit;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>();
        let world = app.world_mut();
        let parent = world.spawn((Transform::IDENTITY, Name::new("Parent"))).id();
        let deleted = world
            .spawn((Transform::IDENTITY, Name::new("Deleted"), ChildOf(parent)))
            .id();
        let child = world
            .spawn((Transform::IDENTITY, Name::new("Child"), ChildOf(deleted)))
            .id();
        assert!(SceneEdit::Delete(vec![deleted]).commit(world));
        assert!(world.get::<DeletedScene>(child).is_some());
        let late_child = world
            .spawn((Transform::IDENTITY, Name::new("Late"), ChildOf(deleted)))
            .id();
        quarantine_deleted_children(world);
        assert!(world.get::<DeletedScene>(late_child).is_some());

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("scene.bsn");
        save_tab(world, &path).unwrap();
        let data = fs::read_to_string(&path).unwrap();
        assert!(data.contains("Parent"));
        assert!(!data.contains("Deleted"));
        assert!(!data.contains("Late"));

        FileAction::New.apply(world).unwrap();
        close_tab(world, 0);
        for entity in [parent, deleted, child, late_child] {
            assert!(world.get_entity(entity).is_err());
        }
    }

    #[test]
    fn clean_saved_and_empty_untitled_tabs_close_without_a_prompt() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>();
        let world = app.world_mut();
        let root = world.spawn((Name::new("Saved"), Transform::IDENTITY)).id();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("scene.bsn");
        save_tab(world, &path).unwrap();
        FileAction::New.apply(world).unwrap();

        close_tab(world, 0);
        assert!(world.get_entity(root).is_err());
        assert_eq!(world.resource::<SceneDocuments>().tabs.len(), 1);
        let id = world.resource::<SceneDocuments>().tabs[0].id;
        close_tab(world, id);
        let documents = world.resource::<SceneDocuments>();
        assert_eq!(documents.tabs.len(), 1);
        assert_ne!(documents.tabs[0].id, id);
    }

    #[test]
    fn save_detects_external_changes_and_keeps_the_unsaved_revision() {
        use crate::scene_edit::SceneEdit;

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>();
        let world = app.world_mut();
        let root = world
            .spawn((Name::new("Original"), Transform::IDENTITY))
            .id();
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("scene.bsn");
        save_tab(world, &path).unwrap();
        assert!(SceneEdit::Rename(vec![root], "Edited".into()).commit(world));

        fs::write(&path, "external change").unwrap();
        assert!(
            save_tab(world, &path)
                .unwrap_err()
                .to_string()
                .contains("changed on disk")
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), "external change");
        fs::remove_file(&path).unwrap();
        assert!(
            save_tab(world, &path)
                .unwrap_err()
                .to_string()
                .contains("removed from disk")
        );
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        let recovered = folder.path().join("unsaved-edits.bsn");
        save_tab(world, &recovered).unwrap();
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
        assert!(fs::read_to_string(&recovered).unwrap().contains("Edited"));
    }

    #[test]
    fn authored_asset_and_subtree_references_survive_group_undo_and_reopen() {
        use crate::scene_edit::{SceneClipboard, SceneField, TransformPreview, step_history};

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct AuthoringLink(Handle<Image>, #[entities] Entity);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_asset::<Image>()
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>()
            .register_type::<AuthoringLink>();
        let world = app.world_mut();
        let original = world
            .spawn((Name::new("Original"), Transform::default()))
            .id();
        let child = world.spawn((Transform::default(), ChildOf(original))).id();
        world
            .entity_mut(original)
            .insert(AuthoringLink(Handle::default(), child));
        SceneField {
            entity: original,
            component: std::any::TypeId::of::<AuthoringLink>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        }
        .assign_asset(
            world,
            Entity::PLACEHOLDER,
            &[],
            Some(bevy::asset::AssetPath::parse("texture.png").into_owned()),
        );
        world.resource_mut::<Selection>().select(original);
        SceneClipboard::duplicate(world);
        let copy = world.resource::<Selection>().primary().unwrap();

        let group = [original, copy];
        TransformPreview::begin_group(
            world,
            group
                .map(|entity| (entity, Transform::default(), None))
                .to_vec(),
        );
        TransformPreview::update_group(
            world,
            group
                .map(|entity| (entity, Transform::from_xyz(3.0, 0.0, 0.0)))
                .to_vec(),
        );
        TransformPreview::finish(world, true);
        assert!(
            group.iter().all(
                |&entity| world.get::<Transform>(entity).unwrap().translation == Vec3::X * 3.0
            )
        );
        step_history(world, false);
        assert!(
            group
                .iter()
                .all(|&entity| world.get::<Transform>(entity).unwrap().translation == Vec3::ZERO)
        );

        let entities = scene_entities(world);
        let data = encode_scene(world, &entities, &group, None).unwrap();
        let roots = open(world, None, data.as_bytes()).unwrap();
        assert_eq!(roots.len(), 2);
        for root in roots {
            let link = world.get::<AuthoringLink>(root).unwrap();
            assert_eq!(link.0.path().unwrap().to_string(), "texture.png");
            assert_eq!(link.1, world.get::<Children>(root).unwrap()[0]);
            assert_ne!(link.1, child);
        }
    }

    #[test]
    fn cameras_are_saved_without_computed_values() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            bevy::asset::AssetPlugin::default(),
            bevy::world_serialization::WorldSerializationPlugin,
        ))
        .init_resource::<SceneDocuments>();
        bevy_editor_runtime::scene::register_scene_loader(&mut app);
        bevy_editor_runtime::scene::register_scene_types(&mut app);
        let world = app.world_mut();
        let camera = world
            .spawn((
                Camera3d::default(),
                bevy::render::view::ColorGrading::default(),
            ))
            .id();
        world
            .get_mut::<Camera>(camera)
            .unwrap()
            .computed
            .clip_from_view = Mat4::from_scale(Vec3::splat(7.5));
        world
            .entity_mut(camera)
            .insert(bevy::camera::primitives::Aabb::default());
        let entities = EntityHashSet::from_iter([camera]);
        let text = encode_scene(world, &entities, &[camera], None).unwrap();
        assert!(text.contains("midtones_range"));
        assert!(!text.contains("7.5") && !text.contains("Aabb"));
        let roots = open(world, None, text.as_bytes()).unwrap();
        assert!(
            world
                .get::<bevy::render::view::ColorGrading>(roots[0])
                .is_some()
        );
    }

    #[test]
    fn generated_references_survive_save_and_reopen() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct GeneratedTarget(#[entities] Entity);

        let project = tempfile::tempdir().unwrap();
        let assets = project.path().canonicalize().unwrap().join("assets");
        fs::create_dir(&assets).unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::world_serialization::WorldSerializationPlugin,
            SceneFilePlugin,
        ))
        .register_type::<GeneratedTarget>();
        let world = app.world_mut();
        let source = world
            .spawn((Name::new("Generated"), Transform::default()))
            .id();
        let asset =
            encode_scene(world, &EntityHashSet::from_iter([source]), &[source], None).unwrap();
        world.despawn(source);
        fs::write(assets.join("linked.bsn"), asset).unwrap();
        let handle = world.resource::<AssetServer>().load("project://linked.bsn");
        let root = world
            .spawn((Transform::default(), DynamicWorldRoot(handle)))
            .id();

        fn wait_for_child(app: &mut App, root: Entity) -> Entity {
            for _ in 0..200 {
                app.update();
                if let Some(children) = app.world().get::<Children>(root) {
                    return children[0];
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            panic!("Linked scene did not spawn");
        }

        let child = wait_for_child(&mut app, root);
        let world = app.world_mut();
        let source = world
            .spawn((Transform::default(), GeneratedTarget(child)))
            .id();
        let data = encode_scene(
            world,
            &EntityHashSet::from_iter([root, source, child]),
            &[root, source],
            None,
        )
        .unwrap();
        assert_eq!(instance_references(data.as_bytes()).unwrap().len(), 1);
        let roots = open(world, None, data.as_bytes()).unwrap();
        let new_child = wait_for_child(&mut app, roots[0]);
        assert_ne!(new_child, child);
        assert_eq!(
            app.world().get::<GeneratedTarget>(roots[1]).unwrap().0,
            new_child
        );
    }

    #[test]
    fn resaving_preserves_file_keys_and_reflected_entity_references() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Target(#[entities] Entity);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<RootOrder>()
            .register_type::<Target>();
        let world = app.world_mut();
        let target = world
            .spawn((Name::new("Target"), Transform::default()))
            .id();
        let source = world
            .spawn((Name::new("Source"), Transform::default(), Target(target)))
            .id();
        let original = EntityHashSet::from_iter([source, target]);
        let first = encode_scene(world, &original, &[source, target], None).unwrap();
        let roots = open(world, None, first.as_bytes()).unwrap();
        assert_ne!(roots[0], source);
        assert_ne!(roots[1], target);
        assert_eq!(world.get::<Target>(roots[0]).unwrap().0, roots[1]);

        let reopened = roots.iter().copied().collect();
        let second = encode_scene(world, &reopened, &roots, None).unwrap();
        let first = decode(world, first.as_bytes()).unwrap();
        let decoded = decode(world, second.as_bytes()).unwrap();
        assert_eq!(first.entities.len(), decoded.entities.len());
        for (before, after) in first.entities.iter().zip(&decoded.entities) {
            assert_eq!(before.entity, after.entity);
        }
        let again = open(world, None, second.as_bytes()).unwrap();
        assert_eq!(world.get::<Target>(again[0]).unwrap().0, again[1]);
    }

    fn scene_snapshot(world: &mut World) -> String {
        cancel_previews(world);
        let entities = scene_entities(world);
        let roots = world.resource::<RootOrder>().entities.clone();
        encode_scene(world, &entities, &roots, None).unwrap()
    }

    #[test]
    fn game_ui_and_sprites_survive_scene_round_trip() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<SceneDocuments>()
            .init_resource::<RootOrder>()
            .register_type::<Node>()
            .register_type::<Text>()
            .register_type::<BackgroundColor>()
            .register_type::<Camera>()
            .register_type::<Camera2d>()
            .register_type::<Sprite>()
            .register_type::<Mesh2d>()
            .register_type::<MeshMaterial2d<SpriteMeshMaterial>>()
            .init_asset::<Mesh>()
            .init_asset::<SpriteMeshMaterial>()
            .register_type::<sample_project::Health>();
        register_ui_camera_mapping(&mut app);
        let world = app.world_mut();
        let camera = world
            .spawn((
                Name::new("Game camera"),
                Camera2d,
                Camera {
                    order: 1,
                    ..default()
                },
            ))
            .id();
        let root = world
            .spawn((
                SceneContent,
                Name::new("Game UI"),
                Node {
                    width: px(250.),
                    height: px(60.),
                    padding: UiRect::all(px(12.)),
                    ..default()
                },
                BackgroundColor(Color::srgb(0.15, 0.45, 0.9)),
                UiTargetCamera(camera),
            ))
            .id();
        world.spawn((
            SceneContent,
            Node::default(),
            Text::new("Game HUD"),
            ChildOf(root),
        ));
        world.spawn((
            SceneContent,
            Name::new("Game state"),
            sample_project::Health {
                current: 50,
                ..default()
            },
        ));
        let baked_mesh = world
            .resource_mut::<Assets<Mesh>>()
            .add(Rectangle::default());
        let baked_material = world
            .resource_mut::<Assets<SpriteMeshMaterial>>()
            .add(SpriteMeshMaterial::default());
        world.spawn((
            Mesh2d(baked_mesh),
            MeshMaterial2d(baked_material),
            Name::new("Sprite"),
            Sprite::from_color(Color::srgb(1.0, 0.2, 0.1), Vec2::splat(144.)),
        ));
        world.spawn((Name::new("Editor UI"), Node::default()));
        let snapshot = scene_snapshot(world);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("play.bsn");
        fs::write(&path, &snapshot).unwrap();
        let old = scene_entities(world);
        assert_eq!(old.len(), 5);
        remove_entities(world, &old);

        load_game_scene(world, &fs::read(&path).unwrap()).unwrap();
        assert_eq!(world.query::<&Sprite>().iter(world).count(), 1);
        assert_eq!(world.query::<&Mesh2d>().iter(world).count(), 0);
        assert_eq!(world.query::<&Node>().iter(world).count(), 3);
        assert_eq!(world.query::<&SceneContent>().iter(world).count(), 0);
        let (ui, camera) = world
            .query::<(Entity, &UiTargetCamera)>()
            .single(world)
            .unwrap();
        assert_ne!(ui, root);
        assert!(world.get::<Camera2d>(camera.entity()).is_some());

        let roots = open(world, Some(&path), snapshot.as_bytes()).unwrap();
        assert_eq!(roots.len(), 4);
        let root = roots
            .into_iter()
            .find(|&entity| world.get::<Node>(entity).is_some())
            .unwrap();
        let child = world.get::<Children>(root).unwrap()[0];
        assert_eq!(world.get::<ChildOf>(child).unwrap().parent(), root);
        assert_eq!(world.get::<Text>(child).unwrap().0, "Game HUD");
        assert!(world.get::<SceneContent>(child).is_some());
        let copied = scene_entities(world);
        // The four roots and their UI child belong to the reopened document.
        // Clear the runtime's duplicate camera and sprite in this shared test world.
        let extra: EntityHashSet = world
            .query_filtered::<Entity, (SceneFilter, Without<SceneContent>)>()
            .iter(world)
            .collect();
        remove_entities(world, &extra);
        let reopened = scene_snapshot(world);
        assert_eq!(copied.len(), 7);
        assert_eq!(
            decode(world, reopened.as_bytes()).unwrap().entities.len(),
            5
        );
    }

    #[test]
    fn scene_round_trip_remaps_children_and_keeps_editor_entities() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<RootOrder>();
        let world = app.world_mut();
        let root = world.spawn((Name::new("Root"), Transform::default())).id();
        let transform = Transform::from_xyz(3., 4., 5.);
        world.spawn((Name::new("Child"), transform, ChildOf(root)));
        let editor = world
            .spawn((EditorOnly, Transform::default(), ChildOf(root)))
            .id();
        let ui = world.spawn(Node::default()).id();
        let second_root = world
            .spawn((Name::new("Second root"), Transform::default()))
            .id();
        world.resource_mut::<RootOrder>().entities = vec![second_root, root];
        let old = scene_entities(world);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roundtrip.bsn");
        let data = serialize(world, &old, &path).unwrap();
        fs::write(&path, b"incomplete file").unwrap();
        assert!(open(world, Some(&path), b"incomplete file").is_err());
        assert!(world.get_entity(root).is_ok());
        fs::write(&path, data).unwrap();
        let roots = open(world, Some(&path), &fs::read(&path).unwrap()).unwrap();
        let names: Vec<_> = roots
            .iter()
            .map(|&entity| world.get::<Name>(entity).unwrap().as_str())
            .collect();
        assert_eq!(names, ["Second root", "Root"]);
        remove_entities(world, &old);
        assert!(world.get_entity(ui).is_ok());
        assert!(world.get_entity(editor).is_ok());
        assert!(world.get::<ChildOf>(editor).is_none());
        assert_eq!(scene_entities(world).len(), 3);
        let (parent, name, actual) = world
            .query::<(&ChildOf, &Name, &Transform)>()
            .single(world)
            .unwrap();
        assert_eq!(name.as_str(), "Child");
        assert_eq!(*actual, transform);
        assert_eq!(world.get::<Name>(parent.parent()).unwrap().as_str(), "Root");
    }

    #[test]
    fn closing_asks_about_unsaved_scenes_and_saves_the_right_one() {
        use crate::dialog::answer_with;

        let files = tempfile::tempdir().unwrap();
        let path = files.path().join("first.bsn");
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>()
            .add_message::<AppExit>();
        let world = app.world_mut();
        crate::scene_edit::SceneEdit::spawn(world, None, (Name::new("A"), Transform::IDENTITY))
            .unwrap();
        save_tab(world, &path).unwrap();
        let entity = world.resource::<RootOrder>().entities[0];
        crate::scene_edit::SceneEdit::Rename(vec![entity], "B".into()).commit(world);
        FileAction::New.apply(world).unwrap();
        let tabs = |world: &World| world.resource::<SceneDocuments>().tabs.len();

        close_tab(world, 0);
        answer_with(world, "Cancel");
        assert_eq!(tabs(world), 2);
        exit(world, Vec::new());
        answer_with(world, "Cancel");
        assert!(world.resource::<Messages<AppExit>>().is_empty());

        close_tab(world, 0);
        answer_with(world, "Save");
        assert_eq!(tabs(world), 1);
        assert!(fs::read_to_string(&path).unwrap().contains("\"B\""));
        assert!(world.get_entity(entity).is_err());

        crate::scene_edit::SceneEdit::spawn(world, None, Transform::IDENTITY).unwrap();
        exit(world, Vec::new());
        answer_with(world, "Discard");
        assert!(!world.resource::<Messages<AppExit>>().is_empty());
    }
}
