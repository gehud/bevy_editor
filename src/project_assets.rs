//! Project asset changes and their on-disk scene references.

mod gltf;

use std::{
    any::TypeId,
    collections::{BTreeSet, HashMap},
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, HandleReference, LoadFromPath, UntypedHandle, uuid::Uuid},
    prelude::*,
};

use crate::{
    ProjectRoot,
    project::{PROJECT_ASSET_SOURCE, ProjectSettings},
    scene_file::{SceneDocuments, rewrite_asset_paths},
};

type Error = Box<dyn std::error::Error>;

pub(crate) struct AssetPathChange {
    paths: HashMap<Uuid, AssetPath<'static>>,
    source: PathBuf,
    destination: Option<PathBuf>,
    matched: bool,
}

impl AssetPathChange {
    /// Index through Bevy's handle deserializer without starting loads for paths
    /// that may only exist after commit. Restore the paths to Bevy's serialized
    /// handle references using the temporary UUIDs allocated during decoding.
    pub(crate) fn restore_paths(&self, mut text: String) -> Result<String, ron::Error> {
        for (&uuid, path) in &self.paths {
            let marker = ron::to_string(&HandleReference::Uuid(uuid))?;
            let reference = ron::to_string(&HandleReference::Path(path.clone()))?;
            text = text.replace(&marker, &reference);
        }
        Ok(text)
    }

    pub(crate) fn has_replacement(&self) -> bool {
        self.matched && self.destination.is_some()
    }
    pub(crate) fn rewrite(&mut self, path: &AssetPath<'static>) -> Option<AssetPath<'static>> {
        if path.source().as_str() != Some(PROJECT_ASSET_SOURCE) || path.path() != self.source {
            return None;
        }
        self.matched = true;
        let mut new =
            AssetPath::from_path_buf(self.destination.clone()?).with_source(PROJECT_ASSET_SOURCE);
        if let Some(label) = path.label() {
            new = new.with_label(label.to_owned());
        }
        Some(new)
    }
}

impl LoadFromPath for AssetPathChange {
    fn load_from_path_erased(
        &mut self,
        type_id: TypeId,
        path: AssetPath<'static>,
    ) -> UntypedHandle {
        let path = self.rewrite(&path).unwrap_or(path);
        let uuid = Uuid::new_v4();
        self.paths.insert(uuid, path);
        UntypedHandle::Uuid { type_id, uuid }
    }
}

pub(crate) fn asset_root(
    project: &ProjectRoot,
    settings: Option<&ProjectSettings>,
) -> io::Result<PathBuf> {
    project.assets(settings).canonicalize()
}

/// Resolve regular paths under the project root and reject symlinked ancestors.
pub(crate) fn asset_file(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    if path.file_name().is_none()
        || path.components().any(|part| match part {
            Component::Normal(name) => name
                .to_str()
                .is_none_or(|name| name.contains(['#', ':', '\\'])),
            _ => true,
        })
        || path.extension().is_some_and(|ext| ext == "meta")
    {
        return Err("Choose a regular asset path inside the project assets folder".into());
    }
    let full = root.join(path);
    let parent = full.parent().ok_or("Missing asset directory")?;
    if parent.canonicalize()? != parent {
        return Err("The asset directory contains a symbolic link".into());
    }
    Ok(full)
}

pub(crate) fn create_scene(world: &World, path: &Path) -> Result<(), Error> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().ok_or("Missing asset folder")?)?;
    let text = DynamicWorld::default().serialize(&world.resource::<AppTypeRegistry>().read())?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}

pub(crate) struct AssetChange {
    files: Vec<StagedChange>,
    project: PathBuf,
    tabs: Vec<DocumentState>,
    pub(crate) documents: Vec<PathBuf>,
    pub(crate) models: Vec<PathBuf>,
    pub(crate) open_tabs: Vec<u64>,
    reload: BTreeSet<String>,
}

#[derive(PartialEq)]
struct DocumentState {
    id: u64,
    path: Option<PathBuf>,
    generation: u64,
    dirty: bool,
}

fn document_state(world: &World) -> Vec<DocumentState> {
    world
        .resource::<SceneDocuments>()
        .tabs
        .iter()
        .map(|tab| DocumentState {
            id: tab.id,
            path: tab.path.clone(),
            generation: tab.history.generation(),
            dirty: tab.history.is_dirty(),
        })
        .collect()
}

pub(crate) struct AssetChangeContext {
    project: ProjectRoot,
    root: PathBuf,
    registry: AppTypeRegistry,
    tabs: Vec<DocumentState>,
}

impl AssetChangeContext {
    pub(crate) fn capture(world: &World) -> Result<Self, Error> {
        let project = world
            .get_resource::<ProjectRoot>()
            .ok_or("No project is open")?
            .clone();
        let tabs = document_state(world);
        if tabs.iter().any(|tab| tab.dirty) {
            return Err("Save or close unsaved scene edits before changing project assets".into());
        }
        Ok(Self {
            root: asset_root(&project, world.get_resource::<ProjectSettings>())?,
            project,
            registry: world.resource::<AppTypeRegistry>().clone(),
            tabs,
        })
    }

    pub(crate) fn prepare(
        self,
        source: &Path,
        destination: Option<&Path>,
    ) -> Result<AssetChange, Error> {
        let root = self.root;
        let from = asset_file(&root, source)?;
        let to = destination
            .map(|path| asset_file(&root, path))
            .transpose()?;
        let data = read_regular(&from)?.ok_or("The source file disappeared")?;
        if let Some(to) = &to
            && (read_regular(to)?.is_some() || read_regular(&sidecar(to))?.is_some())
        {
            return Err("An asset or metadata file already exists at the destination".into());
        }
        if destination.is_some_and(|to| {
            source.extension() != to.extension() || is_scene(source) != is_scene(to)
        }) {
            return Err("Keep the asset's file extension when moving it".into());
        }

        let tabs = &self.tabs;
        let mut documents = Vec::new();
        let mut files = Vec::new();
        let mut paths = BTreeSet::new();
        collect_files(&self.project.0.canonicalize()?, &mut paths, is_scene)?;
        paths.extend(tabs.iter().filter_map(|tab| tab.path.clone()));
        let mut reload = BTreeSet::new();
        let mut mapper = AssetPathChange {
            paths: HashMap::new(),
            source: source.into(),
            destination: destination.map(Path::to_owned),
            matched: false,
        };

        let mut moved_data = data.clone();
        for path in paths {
            if path == from && to.is_none() {
                continue;
            }
            let original = read_regular(&path)?.ok_or("A scene disappeared during indexing")?;
            mapper.matched = false;
            mapper.paths.clear();
            let rewritten = rewrite_asset_paths(&self.registry, &original, &mut mapper)
                .map_err(|error| format!("Could not index {}: {error}", path.display()))?;
            if mapper.matched || path == from {
                documents.push(path.clone());
            }
            if mapper.matched
                && let Some(bytes) = rewritten
            {
                if path == from {
                    moved_data = bytes;
                } else {
                    if let Ok(relative) = path.strip_prefix(&root) {
                        reload.insert(
                            AssetPath::from_path_buf(relative.to_owned())
                                .with_source(PROJECT_ASSET_SOURCE)
                                .to_string(),
                        );
                    }
                    files.push(FileChange {
                        path,
                        before: Some(original),
                        after: Some(bytes),
                    });
                }
            }
        }
        let mut model_paths = BTreeSet::new();
        collect_files(&root, &mut model_paths, gltf::is_model)?;
        let mut models = Vec::new();
        for path in model_paths {
            if path == from && to.is_none() {
                continue;
            }
            let relative = path.strip_prefix(&root)?;
            let asset =
                AssetPath::from_path_buf(relative.to_owned()).with_source(PROJECT_ASSET_SOURCE);
            let new_asset = if path == from {
                AssetPath::from_path_buf(destination.unwrap().to_owned())
                    .with_source(PROJECT_ASSET_SOURCE)
            } else {
                asset.clone()
            };
            let original = read_regular(&path)?.ok_or("A model disappeared during indexing")?;
            mapper.matched = false;
            let rewritten = gltf::rewrite(&original, &asset, &new_asset, &mut mapper)
                .map_err(|error| format!("Could not index {}: {error}", path.display()))?;
            if mapper.matched {
                models.push(path.clone());
            }
            if let Some(bytes) = rewritten {
                if path == from {
                    moved_data = bytes;
                } else if destination.is_some() {
                    reload.insert(asset.to_string());
                    files.push(FileChange {
                        path,
                        before: Some(original),
                        after: Some(bytes),
                    });
                }
            }
        }
        let open_tabs = tabs
            .iter()
            .filter_map(|tab| {
                tab.path
                    .as_ref()
                    .filter(|path| documents.contains(path) || **path == from)
                    .map(|_| tab.id)
            })
            .collect();
        // Stage destinations and document updates before removing the old asset.
        if let Some(to) = &to {
            files.push(FileChange {
                path: to.clone(),
                before: None,
                after: Some(moved_data),
            });
        }
        if let Some(meta) = read_regular(&sidecar(&from))? {
            if let Some(to) = &to {
                files.push(FileChange {
                    path: sidecar(to),
                    before: None,
                    after: Some(meta.clone()),
                });
            }
            files.push(FileChange {
                path: sidecar(&from),
                before: Some(meta),
                after: None,
            });
        }
        files.push(FileChange {
            path: from,
            before: Some(data),
            after: None,
        });
        let files = if destination.is_none() && (!documents.is_empty() || !models.is_empty()) {
            Vec::new()
        } else {
            stage_changes(files)?
        };
        Ok(AssetChange {
            files,
            documents,
            models,
            open_tabs,
            reload,
            project: self.project.0,
            tabs: self.tabs,
        })
    }
}

impl AssetChange {
    pub(crate) fn commit(self, world: &World) -> Result<(), Error> {
        if document_state(world) != self.tabs
            || world
                .get_resource::<ProjectRoot>()
                .is_none_or(|project| project.0 != self.project)
        {
            return Err(
                "Open scene documents changed during indexing. Retry the asset operation.".into(),
            );
        }
        if self.files.is_empty() {
            return Err("The project asset still has references".into());
        }
        commit_files(self.files)?;
        let server = world.resource::<AssetServer>();
        for path in self.reload {
            server.reload(AssetPath::parse(&path).without_label().into_owned());
        }
        Ok(())
    }
}

fn is_scene(path: &Path) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.ends_with(".scn.ron") || name.ends_with(".scn"))
}

fn collect_files(
    root: &Path,
    paths: &mut BTreeSet<PathBuf>,
    matches: fn(&Path) -> bool,
) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with('.') && name != "target" {
                collect_files(&entry.path(), paths, matches)?;
            }
        } else if kind.is_file() && matches(&entry.path()) {
            paths.insert(entry.path());
        }
    }
    Ok(())
}

fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".meta");
    name.into()
}

fn read_regular(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => fs::read(path).map(Some),
        Ok(_) => Err(io::Error::other(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

struct FileChange {
    path: PathBuf,
    before: Option<Vec<u8>>,
    after: Option<Vec<u8>>,
}

fn stage(path: &Path, bytes: Option<&[u8]>) -> io::Result<Option<tempfile::NamedTempFile>> {
    bytes
        .map(|bytes| {
            let parent = path
                .parent()
                .ok_or_else(|| io::Error::other("Missing asset folder"))?;
            let mut file = tempfile::Builder::new()
                .prefix(".bevy-editor-asset-")
                .tempfile_in(parent)?;
            file.write_all(bytes)?;
            file.as_file().sync_all()?;
            Ok(file)
        })
        .transpose()
}

type ReplaceError = (io::Error, Option<tempfile::NamedTempFile>);

fn replace(
    path: &Path,
    file: Option<tempfile::NamedTempFile>,
    exists: bool,
) -> Result<(), ReplaceError> {
    if let Some(file) = file {
        let result = if exists {
            file.persist(path)
        } else {
            file.persist_noclobber(path)
        };
        return result
            .map(|_| ())
            .map_err(|error| (error.error, Some(error.file)));
    }
    if exists {
        fs::remove_file(path).map_err(|error| (error, None))?;
    }
    Ok(())
}

struct StagedChange {
    change: FileChange,
    backup: Option<tempfile::NamedTempFile>,
    replacement: Option<tempfile::NamedTempFile>,
}

fn stage_changes(changes: Vec<FileChange>) -> Result<Vec<StagedChange>, Error> {
    let mut ready = Vec::new();
    for change in changes {
        let backup = stage(&change.path, change.before.as_deref())?;
        let replacement = stage(&change.path, change.after.as_deref())?;
        ready.push(StagedChange {
            change,
            backup,
            replacement,
        });
    }
    Ok(ready)
}

fn commit_files(ready: Vec<StagedChange>) -> Result<(), Error> {
    let mut applied: Vec<(FileChange, Option<tempfile::NamedTempFile>)> = Vec::new();
    for StagedChange {
        change,
        backup,
        replacement,
    } in ready
    {
        let result = (|| {
            if read_regular(&change.path)? != change.before {
                return Err(io::Error::other(format!(
                    "{} changed on disk",
                    change.path.display()
                )));
            }
            replace(&change.path, replacement, change.before.is_some()).map_err(|(error, _)| error)
        })();
        if let Err(error) = result {
            let mut failures = Vec::new();
            for (change, backup) in applied.into_iter().rev() {
                let restored = match read_regular(&change.path) {
                    Ok(current) if current == change.after => {
                        replace(&change.path, backup, change.after.is_some())
                    }
                    Ok(_) => Err((io::Error::other("File changed during rollback"), backup)),
                    Err(error) => Err((error, backup)),
                };
                if let Err((error, backup)) = restored {
                    let mut problem = format!("{}: {error}", change.path.display());
                    if let Some(backup) = backup
                        && let Ok((_, path)) = backup.keep()
                    {
                        problem.push_str(&format!(" (original saved at {})", path.display()));
                    }
                    failures.push(problem);
                }
            }
            if failures.is_empty() {
                return Err(error.into());
            }
            return Err(format!("{error}. Rollback failed for {}", failures.join(", ")).into());
        }
        applied.push((change, backup));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

    #[test]
    fn move_rewrites_labeled_scene_handles_and_relative_gltf_dependencies() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir_all(assets.join("models")).unwrap();
        fs::create_dir_all(assets.join("new")).unwrap();
        let source = assets.join("models/model.gltf");
        let destination = assets.join("new/model.gltf");
        let document = assets.join("test.scn.ron");
        fs::write(
            &source,
            br#"{"asset":{"version":"2.0"},"buffers":[{"uri":"mesh.bin","byteLength":4}]}"#,
        )
        .unwrap();
        fs::write(assets.join("models/mesh.bin"), [1, 2, 3, 4]).unwrap();
        fs::write(sidecar(&source), b"metadata").unwrap();

        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
        ))
        .init_resource::<SceneDocuments>()
        .insert_resource(ProjectRoot(project.path().into()));
        let world = app.world();
        let server = world.resource::<AssetServer>();
        let mut scene = DynamicWorld::default();
        scene.entities.push(DynamicEntity {
            entity: Entity::from_bits(1),
            components: vec![
                Box::new(Transform::default()),
                Box::new(Name::new("project://models/model.gltf#Scene0")),
                Box::new(WorldAssetRoot(
                    server.load("project://models/model.gltf#Scene0"),
                )),
            ],
        });
        let text = scene
            .serialize(&world.resource::<AppTypeRegistry>().read())
            .unwrap();
        fs::write(&document, text).unwrap();

        let operation = AssetChangeContext::capture(world)
            .unwrap()
            .prepare(
                Path::new("models/model.gltf"),
                Some(Path::new("new/model.gltf")),
            )
            .unwrap();
        assert_eq!(operation.documents, std::slice::from_ref(&document));
        operation.commit(world).unwrap();
        assert!(!source.exists());
        assert_eq!(fs::read(sidecar(&destination)).unwrap(), b"metadata");
        let model = fs::read_to_string(&destination).unwrap();
        assert!(model.contains("../models/mesh.bin"));
        let scene = crate::scene_file::decode(world, &fs::read(&document).unwrap()).unwrap();
        let components = &scene.entities[0].components;
        let root = components
            .iter()
            .find_map(|value| value.try_downcast_ref::<WorldAssetRoot>())
            .unwrap();
        assert_eq!(
            root.0.path().unwrap().to_string(),
            "project://new/model.gltf#Scene0"
        );
        let name = components
            .iter()
            .find_map(|value| value.try_downcast_ref::<Name>())
            .unwrap();
        assert_eq!(name.as_str(), "project://models/model.gltf#Scene0");

        let deletion = AssetChangeContext::capture(world)
            .unwrap()
            .prepare(Path::new("models/mesh.bin"), None)
            .unwrap();
        assert_eq!(deletion.models, [destination]);
        assert!(deletion.commit(world).is_err());
        assert!(assets.join("models/mesh.bin").exists());
    }

    #[test]
    fn staged_write_rolls_back_when_a_later_file_changes() {
        let directory = tempfile::tempdir().unwrap();
        let destination = directory.path().join("new");
        let document = directory.path().join("document");
        let source = directory.path().join("old");
        fs::write(&source, b"old").unwrap();
        fs::write(&document, b"old reference").unwrap();
        let changes = vec![
            FileChange {
                path: destination.clone(),
                before: None,
                after: Some(b"old".to_vec()),
            },
            FileChange {
                path: document.clone(),
                before: Some(b"old reference".to_vec()),
                after: Some(b"new reference".to_vec()),
            },
            FileChange {
                path: source.clone(),
                before: Some(b"old".to_vec()),
                after: None,
            },
        ];
        let staged = stage_changes(changes).unwrap();
        fs::write(&source, b"external edit").unwrap();
        assert!(commit_files(staged).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(document).unwrap(), b"old reference");
        assert_eq!(fs::read(source).unwrap(), b"external edit");
    }
}
