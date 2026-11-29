//! Project asset changes and their on-disk scene references.

use std::{
    any::TypeId,
    collections::BTreeSet,
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, LoadFromPath, UntypedHandle},
    prelude::*,
};

use crate::{
    ProjectRoot,
    project::PROJECT_ASSET_SOURCE,
    scene_file::{SceneDocuments, rewrite_asset_paths},
};

type Error = Box<dyn std::error::Error>;

pub(crate) struct AssetPathChange {
    server: AssetServer,
    source: PathBuf,
    destination: Option<PathBuf>,
    matched: bool,
    reloaded: BTreeSet<String>,
}

impl AssetPathChange {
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
        self.reloaded.insert(new.to_string());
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
        self.server.load_from_path_erased(type_id, path)
    }
}

pub(crate) fn asset_root(project: &ProjectRoot) -> io::Result<PathBuf> {
    project.0.join("assets").canonicalize()
}

/// Resolve regular paths under the project root and reject symlinked ancestors.
pub(crate) fn asset_file(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    if path.file_name().is_none()
        || path
            .components()
            .any(|part| !matches!(part, Component::Normal(_)))
        || path
            .to_str()
            .is_none_or(|path| path.contains(['#', ':', '\\']))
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
    files: Vec<FileChange>,
    pub(crate) documents: Vec<PathBuf>,
    pub(crate) open_tabs: Vec<u64>,
    reload: BTreeSet<String>,
}

impl AssetChange {
    pub(crate) fn prepare(
        world: &World,
        source: &Path,
        destination: Option<&Path>,
    ) -> Result<Self, Error> {
        let project = world
            .get_resource::<ProjectRoot>()
            .ok_or("No project is open")?;
        let root = asset_root(project)?;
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

        let tabs = world.resource::<SceneDocuments>();
        if tabs.tabs.iter().any(|tab| tab.history.is_dirty()) {
            return Err("Save or close unsaved scene edits before changing project assets".into());
        }

        let mut documents = Vec::new();
        let mut files = Vec::new();
        let mut paths = BTreeSet::new();
        collect_scenes(&project.0.canonicalize()?, &mut paths)?;
        paths.extend(tabs.tabs.iter().filter_map(|tab| tab.path.clone()));
        let mut mapper = AssetPathChange {
            server: world.resource::<AssetServer>().clone(),
            source: source.into(),
            destination: destination.map(Path::to_owned),
            matched: false,
            reloaded: BTreeSet::new(),
        };

        let mut moved_data = data.clone();
        for path in paths {
            if path == from && to.is_none() {
                continue;
            }
            let original = read_regular(&path)?.ok_or("A scene disappeared during indexing")?;
            mapper.matched = false;
            let rewritten = rewrite_asset_paths(world, &original, &mut mapper)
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
                    files.push(FileChange {
                        path,
                        before: Some(original),
                        after: Some(bytes),
                    });
                }
            }
        }
        let open_tabs = tabs
            .tabs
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
        Ok(Self {
            files,
            documents,
            open_tabs,
            reload: mapper.reloaded,
        })
    }

    pub(crate) fn commit(self, server: &AssetServer) -> Result<(), Error> {
        commit_files(self.files)?;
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

fn collect_scenes(root: &Path, paths: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            let name = entry.file_name();
            if !name.to_string_lossy().starts_with('.') && name != "target" {
                collect_scenes(&entry.path(), paths)?;
            }
        } else if kind.is_file() && is_scene(&entry.path()) {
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
            let mut file = tempfile::NamedTempFile::new_in(parent)?;
            file.write_all(bytes)?;
            file.as_file().sync_all()?;
            Ok(file)
        })
        .transpose()
}

fn replace(path: &Path, file: Option<tempfile::NamedTempFile>, exists: bool) -> io::Result<()> {
    match (file, exists) {
        (Some(file), true) => {
            file.persist(path)?;
        }
        (Some(file), false) => {
            file.persist_noclobber(path)?;
        }
        (None, true) => fs::remove_file(path)?,
        (None, false) => {}
    }
    Ok(())
}

fn commit_files(changes: Vec<FileChange>) -> Result<(), Error> {
    let mut ready = Vec::new();
    for change in changes {
        let backup = stage(&change.path, change.before.as_deref())?;
        let replacement = stage(&change.path, change.after.as_deref())?;
        ready.push((change, backup, replacement));
    }
    let mut applied: Vec<(PathBuf, Option<tempfile::NamedTempFile>, bool)> = Vec::new();
    for (change, backup, replacement) in ready {
        let result = (|| {
            if read_regular(&change.path)? != change.before {
                return Err(io::Error::other(format!(
                    "{} changed on disk",
                    change.path.display()
                )));
            }
            replace(&change.path, replacement, change.before.is_some())
        })();
        if let Err(error) = result {
            let mut failures = Vec::new();
            for (path, backup, exists) in applied.into_iter().rev() {
                if let Err(error) = replace(&path, backup, exists) {
                    failures.push(format!("{}: {error}", path.display()));
                }
            }
            if failures.is_empty() {
                return Err(error.into());
            }
            return Err(format!("{error}. Rollback failed for {}", failures.join(", ")).into());
        }
        applied.push((change.path, backup, change.after.is_some()));
    }
    Ok(())
}
