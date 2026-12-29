use std::{
    collections::HashMap,
    fs, io,
    path::{Path, PathBuf},
    sync::{
        Mutex,
        mpsc::{self, Receiver, Sender},
    },
    thread::{self, JoinHandle},
    time::{Duration, SystemTime},
};

use bevy::prelude::*;
use rfd::FileDialog;
use serde::{Deserialize, Serialize};

use crate::{
    ProjectRoot,
    scene_edit::{FieldPreview, RootOrder, TransformPreview},
};

use super::{
    InactiveScene, SceneDocuments, add_tab, encode_scene, open, scene_entities, suspend_active,
    write_temp,
};

const INTERVAL: Duration = Duration::from_secs(15);
const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct RecoveryFile {
    version: u32,
    project: Option<PathBuf>,
    original: Option<PathBuf>,
    scene: String,
}

#[derive(Resource, Default)]
pub(super) struct Recovery {
    snapshots: HashMap<u64, Snapshot>,
    worker: Option<Worker>,
    /// Crashed sessions whose snapshots now belong to tabs of this one.
    adopted: Vec<SessionLock>,
    quitting: bool,
}

/// Held while a session runs, so that another editor does not take its snapshots for a crash.
struct SessionLock {
    path: PathBuf,
    _file: fs::File,
}

impl SessionLock {
    fn acquire(directory: &Path, session: &str) -> io::Result<Self> {
        fs::create_dir_all(directory)?;
        let path = directory.join(format!("{session}.lock"));
        let file = fs::File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)?;
        file.try_lock()?;
        Ok(Self { path, _file: file })
    }
}

impl Drop for SessionLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

struct Snapshot {
    revision: Option<u64>,
    path: PathBuf,
}

impl Recovery {
    pub fn forget(world: &mut World, id: u64) {
        if let Some(mut recovery) = world.get_resource_mut::<Self>() {
            recovery.remove(id);
        }
    }

    pub fn clean_on_exit(world: &mut World) {
        if let Some(mut recovery) = world.get_resource_mut::<Self>() {
            recovery.quitting = true;
            let ids: Vec<_> = recovery.snapshots.keys().copied().collect();
            for id in ids {
                recovery.remove(id);
            }
        }
    }

    fn remove(&mut self, id: u64) {
        if let Some(snapshot) = self.snapshots.remove(&id)
            && let Some(worker) = &self.worker
        {
            worker.send(Job::Remove(snapshot.path));
        }
    }

    fn capture(world: &mut World, directory: &Path) {
        let previewing = world.contains_resource::<TransformPreview>()
            || world.contains_resource::<FieldPreview>();
        let project = project_path(world);
        world.resource_scope(|world, mut recovery: Mut<Self>| {
            let recovery = &mut *recovery;
            if recovery.quitting {
                return;
            }
            let failures = recovery
                .worker
                .as_mut()
                .map_or_else(Vec::new, Worker::take_failures);
            for (id, revision) in failures {
                if let Some(snapshot) = recovery.snapshots.get_mut(&id)
                    && snapshot.revision == Some(revision)
                {
                    snapshot.revision = None;
                }
            }
            let documents = world.resource::<SceneDocuments>();
            let candidates: Vec<_> = documents
                .tabs
                .iter()
                .enumerate()
                .filter_map(|(index, tab)| {
                    if !tab.history.is_dirty() {
                        recovery.remove(tab.id);
                        return None;
                    }
                    let active = index == documents.active;
                    let revision = tab.history.generation();
                    if active && previewing
                        || recovery
                            .snapshots
                            .get(&tab.id)
                            .is_some_and(|snapshot| snapshot.revision == Some(revision))
                    {
                        return None;
                    }
                    Some((
                        tab.id,
                        active,
                        revision,
                        tab.path.clone().or_else(|| tab.recovered_from.clone()),
                        tab.root_order.clone(),
                    ))
                })
                .collect();

            for (id, active, revision, path, inactive_order) in candidates {
                let (entities, order) = if active {
                    RootOrder::refresh(world);
                    (
                        scene_entities(world),
                        world.resource::<RootOrder>().entities.clone(),
                    )
                } else {
                    let entities = world
                        .query_filtered::<(Entity, &InactiveScene), (
                            crate::editing::SceneFilter,
                            bevy::ecs::query::Allow<bevy::ecs::entity_disabling::Disabled>,
                        )>()
                        .iter(world)
                        .filter_map(|(entity, scene)| (scene.0 == id).then_some(entity))
                        .collect();
                    (entities, inactive_order)
                };
                let scene = match encode_scene(world, &entities, &order, None) {
                    Ok(scene) => scene,
                    Err(err) => {
                        warn!("Could not snapshot scene tab {id}: {err}");
                        continue;
                    }
                };
                let original = path;
                let payload = RecoveryFile {
                    version: VERSION,
                    project: project.clone(),
                    original,
                    scene,
                };
                let worker = recovery
                    .worker
                    .get_or_insert_with(|| Worker::start(directory));
                let name = payload
                    .original
                    .as_deref()
                    .and_then(Path::file_stem)
                    .and_then(|name| name.to_str())
                    .unwrap_or("Untitled");
                let name: String = name
                    .chars()
                    .take(40)
                    .map(|ch| {
                        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                            ch
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let filename = recovery.snapshots.get(&id).map_or_else(
                    || directory.join(format!("{name}-{}-{id}.recovery.ron", worker.session)),
                    |snapshot| snapshot.path.clone(),
                );
                if worker.send(Job::Write {
                    id,
                    revision,
                    path: filename.clone(),
                    payload,
                }) {
                    recovery.snapshots.insert(
                        id,
                        Snapshot {
                            revision: Some(revision),
                            path: filename,
                        },
                    );
                }
            }
        });
    }
}

pub(super) fn tick(world: &mut World, mut next: Local<Duration>) {
    let elapsed = world.resource::<Time<Real>>().elapsed();
    if elapsed < *next {
        return;
    }
    *next = elapsed + INTERVAL;
    let directory = directory(world);
    Recovery::capture(world, &directory);
}

pub(super) fn recover_from_dialog(world: &mut World) -> Result<(), Box<dyn std::error::Error>> {
    let directory = directory(world);
    if !directory.is_dir() {
        return Err("No recovery snapshots are available for this project".into());
    }
    if let Some(path) = FileDialog::new()
        .set_title("Recover Scene")
        .set_directory(&directory)
        .add_filter("Scene recovery", &["recovery.ron", "ron"])
        .pick_file()
    {
        recover(world, &path)?;
        if path.parent() == Some(&directory)
            && let Some(session) = session_of(&path)
            && let Ok(lock) = SessionLock::acquire(&directory, session)
        {
            adopt(world, path, &directory);
            world.resource_mut::<Recovery>().adopted.push(lock);
        }
    }
    Ok(())
}

/// The `<time>-<process>` part of `<scene>-<time>-<process>-<tab>.recovery.ron`.
fn session_of(path: &Path) -> Option<&str> {
    let name = path.file_name()?.to_str()?.strip_suffix(".recovery.ron")?;
    let (rest, _tab) = name.rsplit_once('-')?;
    let (start, _process) = rest.rmatch_indices('-').nth(1)?;
    Some(&rest[start + 1..])
}

/// Snapshots left behind by sessions that are no longer running, oldest first.
fn crashed_snapshots(
    world: &World,
    directory: &Path,
) -> (Vec<(PathBuf, String)>, Vec<SessionLock>) {
    let project = project_path(world);
    let mut sessions: HashMap<String, Option<SessionLock>> = HashMap::new();
    let mut found = Vec::new();
    for entry in fs::read_dir(directory).into_iter().flatten().flatten() {
        let path = entry.path();
        let Some(session) = session_of(&path) else {
            continue;
        };
        if sessions
            .entry(session.to_owned())
            .or_insert_with(|| SessionLock::acquire(directory, session).ok())
            .is_none()
        {
            continue;
        }
        let Some(payload) = fs::read(&path)
            .ok()
            .and_then(|bytes| ron::de::from_bytes::<RecoveryFile>(&bytes).ok())
            .filter(|payload| payload.version == VERSION && payload.project == project)
        else {
            continue;
        };
        let name = payload
            .original
            .as_deref()
            .and_then(Path::file_name)
            .map_or_else(
                || "Untitled scene".to_owned(),
                |name| name.to_string_lossy().into_owned(),
            );
        let modified = entry.metadata().and_then(|data| data.modified()).ok();
        found.push((modified, path, name));
    }
    found.sort();
    (
        found
            .into_iter()
            .map(|(_, path, name)| (path, name))
            .collect(),
        sessions.into_values().flatten().collect(),
    )
}

/// After a crash, asks what to do with the unsaved scenes of the previous session.
pub(crate) fn offer(world: &mut World) {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult};

    if std::env::var_os(crate::dev::SCREENSHOT_ENV).is_some() {
        return;
    }
    let directory = directory(world);
    let (snapshots, locks) = crashed_snapshots(world, &directory);
    if snapshots.is_empty() {
        return;
    }
    let names: Vec<_> = snapshots.iter().map(|(_, name)| name.as_str()).collect();
    let choice = MessageDialog::new()
        .set_title("Recover unsaved scenes?")
        .set_description(format!(
            "The editor did not close normally. These scenes had unsaved changes:\n\n{}\n\n\
             Recovered scenes open in new tabs. The original files stay unchanged until you save.",
            names.join("\n")
        ))
        .set_buttons(MessageButtons::YesNoCancelCustom(
            "Recover".into(),
            "Discard".into(),
            "Later".into(),
        ))
        .show();
    match choice {
        MessageDialogResult::Custom(choice) if choice == "Recover" => {
            recover_all(world, snapshots, locks, &directory);
        }
        MessageDialogResult::Custom(choice) if choice == "Discard" => {
            for (path, _) in snapshots {
                if let Err(error) = fs::remove_file(&path) {
                    warn!("Could not remove {}: {error}", path.display());
                }
            }
        }
        _ => {}
    }
}

fn recover_all(
    world: &mut World,
    snapshots: Vec<(PathBuf, String)>,
    locks: Vec<SessionLock>,
    directory: &Path,
) {
    for (path, name) in snapshots {
        match recover(world, &path) {
            Ok(()) => adopt(world, path, directory),
            Err(error) => crate::console::report(
                world,
                format!("Could not recover {name} from {}: {error}", path.display()),
            ),
        }
    }
    world.resource_mut::<Recovery>().adopted.extend(locks);
}

/// Makes the active tab the owner of the snapshot it was recovered from. The file is updated
/// with further edits, and removed once the tab is saved or closed.
fn adopt(world: &mut World, path: PathBuf, directory: &Path) {
    let documents = world.resource::<SceneDocuments>();
    let tab = &documents.tabs[documents.active];
    let (id, revision) = (tab.id, tab.history.generation());
    let mut recovery = world.resource_mut::<Recovery>();
    recovery
        .worker
        .get_or_insert_with(|| Worker::start(directory));
    recovery.snapshots.insert(
        id,
        Snapshot {
            revision: Some(revision),
            path,
        },
    );
}

fn recover(world: &mut World, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let payload: RecoveryFile = ron::de::from_bytes(&fs::read(path)?)?;
    if payload.version != VERSION {
        return Err("This scene recovery snapshot uses an unsupported format".into());
    }
    if payload.project != project_path(world) {
        return Err("This scene recovery snapshot belongs to a different project".into());
    }
    let previous = scene_entities(world);
    let order = open(world, payload.original.as_deref(), payload.scene.as_bytes())?;
    suspend_active(world, &previous);
    add_tab(world, None);
    world.resource_mut::<RootOrder>().entities = order;
    let mut documents = world.resource_mut::<SceneDocuments>();
    let index = documents.active;
    let tab = &mut documents.tabs[index];
    tab.recovered_from = payload.original;
    tab.recovered = true;
    tab.history.mark_recovered();
    Ok(())
}

fn project_path(world: &World) -> Option<PathBuf> {
    let root = &world.get_resource::<ProjectRoot>()?.0;
    Some(root.canonicalize().unwrap_or_else(|_| root.clone()))
}

fn directory(world: &World) -> PathBuf {
    // The snapshot also stores the full project path.
    let scope = project_path(world).map_or_else(
        || "standalone".to_owned(),
        |path| crate::workspace::project_key(&path),
    );
    crate::workspace::state_dir().join("recovery").join(scope)
}

enum Job {
    Write {
        id: u64,
        revision: u64,
        path: PathBuf,
        payload: RecoveryFile,
    },
    Remove(PathBuf),
}

struct Worker {
    session: String,
    sender: Option<Sender<Job>>,
    failures: Mutex<Receiver<(u64, u64)>>,
    handle: Option<JoinHandle<()>>,
    _lock: Option<SessionLock>,
}

impl Worker {
    fn start(directory: &Path) -> Self {
        let (sender, jobs) = mpsc::channel::<Job>();
        let (failure_sender, failures) = mpsc::channel();
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let session = format!("{}-{}", timestamp.as_nanos(), std::process::id());
        let lock = SessionLock::acquire(directory, &session)
            .inspect_err(|error| warn!("Could not lock scene recovery: {error}"))
            .ok();
        let handle = thread::spawn(move || {
            for job in jobs {
                let result = match job {
                    Job::Write {
                        id,
                        revision,
                        path,
                        payload,
                    } => {
                        let parent = path.parent().unwrap_or(Path::new("."));
                        let result = ron::ser::to_string(&payload)
                            .map_err(io::Error::other)
                            .and_then(|data| {
                                fs::create_dir_all(parent)?;
                                write_temp(&path, data.as_bytes())
                            })
                            .and_then(|temp| {
                                temp.persist(&path).map(|_| ()).map_err(|err| err.error)
                            });
                        if result.is_err() {
                            let _ = failure_sender.send((id, revision));
                        }
                        result
                    }
                    Job::Remove(path) => match fs::remove_file(path) {
                        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
                        result => result,
                    },
                };
                if let Err(err) = result {
                    warn!("Scene recovery storage error: {err}");
                }
            }
        });
        Self {
            session,
            sender: Some(sender),
            failures: Mutex::new(failures),
            handle: Some(handle),
            _lock: lock,
        }
    }

    fn take_failures(&mut self) -> Vec<(u64, u64)> {
        self.failures.get_mut().unwrap().try_iter().collect()
    }

    fn send(&self, job: Job) -> bool {
        self.sender
            .as_ref()
            .is_some_and(|sender| sender.send(job).is_ok())
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.sender.take();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        editing::Selection,
        scene_edit::{SceneEdit, step_history},
        scene_file::{FileAction, SceneFilePlugin, save_tab},
    };

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), SceneFilePlugin))
            .init_resource::<WorldInstanceSpawner>()
            .init_resource::<Selection>();
        app
    }

    #[test]
    fn snapshots_recover_an_inactive_dirty_tab_without_overwriting_its_scene() {
        let files = tempfile::tempdir().unwrap();
        let original = files.path().join("Original.scn.ron");
        let directory = files.path().join("recovery");
        let mut editor = app();
        let world = editor.world_mut();
        let parent = world.spawn((Name::new("Before"), Transform::IDENTITY)).id();
        let child = world
            .spawn((Name::new("Nested"), Transform::IDENTITY, ChildOf(parent)))
            .id();
        save_tab(world, &original).unwrap();
        let before = fs::read(&original).unwrap();
        assert!(SceneEdit::Rename(vec![parent], "Edited".into()).commit(world));
        FileAction::New.apply(world).unwrap();
        let active =
            SceneEdit::spawn(world, None, (Name::new("Other tab"), Transform::IDENTITY)).unwrap();
        let initial = *world.get::<Transform>(active).unwrap();
        TransformPreview::begin(world, active, initial, None);
        TransformPreview::update(world, active, Transform::from_xyz(9., 0., 0.));
        Recovery::capture(world, &directory);
        assert_eq!(
            world.get::<Transform>(active),
            Some(&Transform::from_xyz(9., 0., 0.))
        );
        assert_eq!(world.get::<ChildOf>(child).unwrap().parent(), parent);
        drop(editor); // Finish the background write without the normal close cleanup.

        assert_eq!(fs::read(&original).unwrap(), before);
        let mut snapshots = fs::read_dir(&directory).unwrap();
        let snapshot = snapshots.next().unwrap().unwrap().path();
        assert!(session_of(&snapshot).is_some());
        assert!(
            snapshots.next().is_none(),
            "the active preview must not be saved"
        );
        let mut restarted = app();
        let world = restarted.world_mut();
        recover(world, &snapshot).unwrap();
        let documents = world.resource::<SceneDocuments>();
        let recovered = &documents.tabs[documents.active];
        assert!(recovered.path.is_none());
        assert!(recovered.history.is_dirty());
        assert_eq!(recovered.title(), "Original.scn.ron (recovered)");
        let roots = &world.resource::<RootOrder>().entities;
        assert_eq!(roots.len(), 1);
        assert_eq!(world.get::<Name>(roots[0]).unwrap().as_str(), "Edited");
        let children = world.get::<Children>(roots[0]).unwrap();
        assert_eq!(world.get::<Name>(children[0]).unwrap().as_str(), "Nested");
    }

    #[test]
    fn crashed_sessions_are_offered_once_and_their_files_follow_the_tab() {
        let files = tempfile::tempdir().unwrap();
        let directory = files.path().join("recovery");
        let mut crashed = app();
        let world = crashed.world_mut();
        SceneEdit::spawn(world, None, (Name::new("Lost"), Transform::IDENTITY)).unwrap();
        Recovery::capture(world, &directory);

        // Another editor leaves the snapshots of a running session alone.
        let mut editor = app();
        editor.init_resource::<crate::console::ConsoleLog>();
        let world = editor.world_mut();
        assert!(crashed_snapshots(world, &directory).0.is_empty());
        drop(crashed);
        let (snapshots, locks) = crashed_snapshots(world, &directory);
        assert_eq!(snapshots.len(), 1);
        let file = snapshots[0].0.clone();
        recover_all(world, snapshots, locks, &directory);
        assert!(crashed_snapshots(app().world(), &directory).0.is_empty());

        let entity = world.resource::<RootOrder>().entities[0];
        let before = fs::read(&file).unwrap();
        assert!(SceneEdit::Rename(vec![entity], "Found".into()).commit(world));
        Recovery::capture(world, &directory);
        save_tab(world, &files.path().join("saved.scn.ron")).unwrap();
        SceneEdit::Rename(vec![entity], "Again".into()).commit(world);
        Recovery::capture(world, &directory);
        assert!(!before.is_empty());
        Recovery::clean_on_exit(world);
        drop(editor);
        assert!(!file.exists());
        assert!(fs::read_dir(&directory).unwrap().next().is_none());
    }

    #[test]
    fn returning_to_the_saved_revision_removes_the_queued_snapshot() {
        let files = tempfile::tempdir().unwrap();
        let mut editor = app();
        let world = editor.world_mut();
        SceneEdit::spawn(world, None, Transform::IDENTITY).unwrap();
        Recovery::capture(world, files.path());
        step_history(world, false);
        Recovery::capture(world, files.path());
        drop(editor);
        assert!(fs::read_dir(files.path()).unwrap().next().is_none());
    }
}
