use std::{
    collections::HashMap,
    env, fs, io,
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
    quitting: bool,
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
                let worker = recovery.worker.get_or_insert_with(Worker::start);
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
                let filename =
                    directory.join(format!("{name}-{}-{id}.recovery.ron", worker.session));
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
        .set_directory(directory)
        .add_filter("Scene recovery", &["recovery.ron", "ron"])
        .pick_file()
    {
        recover(world, &path)?;
    }
    Ok(())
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
    let scope = project_path(world).map_or_else(
        || "standalone".to_owned(),
        |path| {
            // Use a stable FNV-1a folder key. The snapshot also stores the full project path.
            let mut hash = 0xcbf29ce484222325u64;
            for byte in path.as_os_str().as_encoded_bytes() {
                hash = (hash ^ u64::from(*byte)).wrapping_mul(0x100000001b3);
            }
            format!("{hash:016x}")
        },
    );
    base.unwrap_or_else(env::temp_dir)
        .join("bevy-editor")
        .join("recovery")
        .join(scope)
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
}

impl Worker {
    fn start() -> Self {
        let (sender, jobs) = mpsc::channel::<Job>();
        let (failure_sender, failures) = mpsc::channel();
        let timestamp = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap_or_default();
        let session = format!("{}-{}", timestamp.as_nanos(), std::process::id());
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
