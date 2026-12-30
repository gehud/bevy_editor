//! Project asset changes and their on-disk scene references.

mod gltf;

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet, HashMap},
    fs,
    io::{self, Write},
    path::{Component, Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, HandleReference, LoadFromPath, UntypedHandle, uuid::Uuid},
    prelude::*,
};

use bevy_editor_runtime::material::{self, is_material};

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
    /// Every path that was looked at.
    seen: Vec<AssetPath<'static>>,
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

    pub(crate) fn may_be_in(&self, bytes: &[u8]) -> bool {
        may_mention(bytes, &self.source)
    }

    pub(crate) fn has_replacement(&self) -> bool {
        self.matched && self.destination.is_some()
    }
    pub(crate) fn rewrite(&mut self, path: &AssetPath<'static>) -> Option<AssetPath<'static>> {
        self.seen.push(path.clone());
        // The default source is the project's asset folder too.
        if !matches!(path.source().as_str(), None | Some(PROJECT_ASSET_SOURCE))
            || path.path() != self.source
        {
            return None;
        }
        self.matched = true;
        let mut new = AssetPath::from_path_buf(self.destination.clone()?)
            .with_source(path.source().clone_owned());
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

/// The path of a file inside `root`, a canonical folder. The file may not exist yet, but its folder
/// must. Paths from file pickers can be written differently from canonical ones, on Windows
/// especially.
pub(crate) fn relative_to(root: &Path, path: &Path) -> Result<PathBuf, Error> {
    let name = path.file_name().ok_or("Choose a file")?;
    let folder = path.parent().ok_or("Choose a file")?.canonicalize()?;
    let relative = folder
        .strip_prefix(root)
        .map_err(|_| "Choose a place inside the project's assets folder")?;
    Ok(relative.join(name))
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

/// Copies files and folders into a folder of the project, with the files glTF models refer to.
/// Returns the copied files. Existing files are never replaced, and a failed import leaves nothing
/// behind.
pub(crate) fn import(
    sources: &[PathBuf],
    root: &Path,
    folder: &Path,
) -> Result<Vec<PathBuf>, Error> {
    let mut files = Vec::new();
    for source in sources {
        let name = source.file_name().ok_or("The source has no name")?;
        let target = folder.join(name);
        if source.is_dir() {
            if root.starts_with(source.canonicalize()?) {
                return Err(format!("{} contains the project", source.display()).into());
            }
            files_to_import(source, &target, &mut files)?;
        } else {
            files.push((source.clone(), target));
        }
    }
    let copied = files.iter().map(|(_, target)| target.clone()).collect();
    let mut needed = Vec::new();
    for (source, relative) in files.iter().filter(|(source, _)| gltf::is_model(source)) {
        let from = source.parent().unwrap_or(Path::new(""));
        let to = relative.parent().unwrap_or(Path::new(""));
        let binary = source.extension().is_some_and(|ext| ext == "glb");
        for path in gltf::dependencies(&fs::read(source)?, binary)? {
            let file = from.join(&path);
            if !file.is_file() {
                return Err(
                    format!("{} needs {path}, which does not exist", source.display()).into(),
                );
            }
            let target = normalize(&to.join(&path)).ok_or_else(|| {
                format!(
                    "{} needs {path}, which would be outside the assets folder. \
                     Import it into a deeper folder, or import the folder that has both.",
                    source.display()
                )
            })?;
            needed.push((file, target));
        }
    }
    files.extend(needed);
    // Models come last, so the files they refer to exist when they load.
    files.sort_by_key(|(source, _)| gltf::is_model(source));

    let mut staged: Vec<(tempfile::NamedTempFile, PathBuf)> = Vec::new();
    let mut planned = HashMap::new();
    let mut conflicts = BTreeSet::new();
    for (from, to) in files {
        let is_settings = to.extension().is_some_and(|ext| ext == "meta");
        let checked = if is_settings {
            to.with_extension("")
        } else {
            to.clone()
        };
        // Checks the folder too, so it has to exist.
        fs::create_dir_all(root.join(&to).parent().ok_or("Missing asset folder")?)?;
        asset_file(root, &checked)?;
        let target = root.join(&to);
        let bytes = fs::read(&from)?;
        if let Some(other) = planned.insert(target.clone(), from.clone()) {
            if fs::read(other)? != bytes {
                conflicts.insert(to);
            }
            continue;
        }
        match read_regular(&target)? {
            Some(existing) if existing == bytes => {}
            Some(_) => {
                conflicts.insert(to);
            }
            None => staged.extend(stage(&target, Some(&bytes))?.map(|file| (file, target))),
        }
    }
    if !conflicts.is_empty() {
        let mut names: Vec<_> = conflicts
            .iter()
            .take(10)
            .map(|path| path.display().to_string())
            .collect();
        if conflicts.len() > names.len() {
            names.push(format!("and {} more", conflicts.len() - names.len()));
        }
        return Err(format!(
            "The project already has other files with these names:\n{}\n\nNothing was imported.",
            names.join("\n")
        )
        .into());
    }
    let mut created: Vec<PathBuf> = Vec::new();
    for (file, target) in staged {
        if let Err((error, _)) = replace(&target, Some(file), false) {
            for path in created {
                let _ = fs::remove_file(path);
            }
            return Err(format!("Could not create {}: {error}", target.display()).into());
        }
        created.push(target);
    }
    Ok(copied)
}

/// Lists the files of a folder with their place in the project. Hidden files and links are left
/// out.
fn files_to_import(
    folder: &Path,
    target: &Path,
    files: &mut Vec<(PathBuf, PathBuf)>,
) -> io::Result<()> {
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = target.join(entry.file_name());
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if kind.is_dir() {
            files_to_import(&entry.path(), &target, files)?;
        } else if kind.is_file() {
            files.push((entry.path(), target));
        }
    }
    Ok(())
}

/// Resolves `.` and `..` without touching the disk. Fails for paths that leave the folder.
fn normalize(path: &Path) -> Option<PathBuf> {
    let mut result = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => result.push(name),
            Component::CurDir => {}
            Component::ParentDir => {
                if !result.pop() {
                    return None;
                }
            }
            _ => return None,
        }
    }
    Some(result)
}

/// Whether a file that cannot be parsed might refer to `source`. Errs on the side of yes.
fn may_mention(bytes: &[u8], source: &Path) -> bool {
    let name = source
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or_default();
    // Other characters can be written in several escaped forms, so search for a plain part.
    let part = name
        .split(|ch: char| !ch.is_ascii_alphanumeric() && !matches!(ch, '.' | '_' | '-'))
        .max_by_key(|part| part.len())
        .unwrap_or_default();
    let contains = |text: &[u8]| bytes.windows(text.len()).any(|window| window == text);
    part.is_empty() || contains(part.as_bytes()) || contains(br"\u") || contains(br"\x")
}

pub(crate) struct AssetChange {
    files: Vec<StagedChange>,
    project: PathBuf,
    tabs: Vec<DocumentState>,
    pub(crate) documents: Vec<PathBuf>,
    pub(crate) models: Vec<PathBuf>,
    /// Files that could not be parsed, but do not mention the asset.
    pub(crate) unreadable: Vec<PathBuf>,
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
            source.extension() != to.extension()
                || is_scene(source) != is_scene(to)
                || is_material(source) != is_material(to)
        }) {
            return Err("Keep the asset's file extension when moving it".into());
        }

        let tabs = &self.tabs;
        let mut documents = Vec::new();
        let mut unreadable = Vec::new();
        let mut files = Vec::new();
        let mut paths = BTreeSet::new();
        collect_files(&self.project.0.canonicalize()?, &mut paths, |path| {
            is_scene(path) || is_material(path)
        })?;
        paths.extend(tabs.iter().filter_map(|tab| tab.path.clone()));
        let mut reload = BTreeSet::new();
        let mut mapper = AssetPathChange {
            paths: HashMap::new(),
            source: source.into(),
            destination: destination.map(Path::to_owned),
            matched: false,
            seen: Vec::new(),
        };

        let mut moved_data = data.clone();
        for path in paths {
            if path == from && to.is_none() {
                continue;
            }
            let original = read_regular(&path)?.ok_or("A file disappeared during indexing")?;
            mapper.matched = false;
            mapper.paths.clear();
            mapper.seen.clear();
            let result = if is_material(&path) {
                rewrite_material(&self.registry, &original, &mut mapper)
            } else {
                rewrite_asset_paths(&self.registry, &original, &mut mapper)
            };
            let rewritten = match result {
                Ok(rewritten) => rewritten,
                Err(error) if may_mention(&original, source) => {
                    return Err(format!("Could not index {}: {error}", path.display()).into());
                }
                Err(_) => {
                    mapper.matched = false;
                    unreadable.push(path.clone());
                    None
                }
            };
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
            let rewritten = match gltf::rewrite(&original, &asset, &new_asset, &mut mapper) {
                Ok(rewritten) => rewritten,
                // A moved model needs its own relative paths updated.
                Err(error) if path == from || may_mention(&original, source) => {
                    return Err(format!("Could not index {}: {error}", path.display()).into());
                }
                Err(_) => {
                    mapper.matched = false;
                    unreadable.push(path.clone());
                    None
                }
            };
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
            unreadable,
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

/// Which files refer to which assets, by their absolute paths.
#[derive(Default)]
pub(crate) struct AssetUses {
    root: PathBuf,
    /// The files that refer to each asset, which may not exist.
    users: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    /// The files in the project's assets folder.
    files: BTreeSet<PathBuf>,
    /// Files that could not be read, so their references are unknown.
    pub unreadable: Vec<PathBuf>,
}

impl AssetUses {
    /// Prepares a scan of all scenes, materials and glTF models, to run in the background.
    pub fn scan(world: &World) -> Result<impl FnOnce() -> Result<Self, String> + use<>, Error> {
        let project = world
            .get_resource::<ProjectRoot>()
            .ok_or("No project is open")?
            .clone();
        let settings = world
            .get_resource::<ProjectSettings>()
            .cloned()
            .unwrap_or_default();
        let root = asset_root(&project, Some(&settings))?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let project = project.0.canonicalize()?;
        Ok(move || {
            Self::read(&project, root, &settings, &registry).map_err(|error| error.to_string())
        })
    }

    fn read(
        project: &Path,
        root: PathBuf,
        settings: &ProjectSettings,
        registry: &AppTypeRegistry,
    ) -> Result<Self, Error> {
        let mut uses = Self { root, ..default() };
        collect_files(&uses.root, &mut uses.files, |_| true)?;
        let mut sources = BTreeSet::new();
        collect_files(project, &mut sources, |path| {
            is_scene(path) || is_material(path)
        })?;
        sources.extend(
            uses.files
                .iter()
                .filter(|file| gltf::is_model(file))
                .cloned(),
        );
        for file in sources {
            let mut mapper = AssetPathChange {
                paths: HashMap::new(),
                source: PathBuf::new(),
                destination: None,
                matched: false,
                seen: Vec::new(),
            };
            let bytes = fs::read(&file)?;
            let result = if gltf::is_model(&file) {
                let path = AssetPath::from_path_buf(file.strip_prefix(&uses.root)?.to_owned())
                    .with_source(PROJECT_ASSET_SOURCE);
                gltf::rewrite(&bytes, &path, &path, &mut mapper)
            } else if is_material(&file) {
                rewrite_material(registry, &bytes, &mut mapper)
            } else {
                rewrite_asset_paths(registry, &bytes, &mut mapper)
            };
            if result.is_err() {
                uses.unreadable.push(file);
                continue;
            }
            for path in mapper.seen {
                let source = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
                let Some(folder) = settings.asset_roots.get(source) else {
                    continue;
                };
                let target = project.join(folder).join(path.path());
                let target = target.canonicalize().unwrap_or(target);
                uses.users.entry(target).or_default().insert(file.clone());
            }
        }
        Ok(uses)
    }

    /// The files that refer to an asset, given relative to the assets folder.
    pub fn of(&self, asset: &Path) -> Vec<&Path> {
        let users = self.users.get(&self.root.join(asset));
        users.into_iter().flatten().map(PathBuf::as_path).collect()
    }

    /// The assets nothing refers to, relative to the assets folder. Scenes are left out, because
    /// they are used on their own.
    pub fn unused(&self) -> Vec<&Path> {
        self.files
            .iter()
            .filter(|file| {
                !is_scene(file)
                    && file.extension().is_none_or(|ext| ext != "meta")
                    && !self.users.contains_key(*file)
            })
            .filter_map(|file| file.strip_prefix(&self.root).ok())
            .collect()
    }

    /// Assets that do not exist, with the files that refer to them.
    pub fn missing(&self) -> impl Iterator<Item = (&Path, &BTreeSet<PathBuf>)> {
        self.users
            .iter()
            .filter(|(asset, _)| !asset.is_file())
            .map(|(asset, users)| (asset.as_path(), users))
    }
}

/// Changes the textures a material refers to. Returns `None` if nothing changed.
fn rewrite_material(
    registry: &AppTypeRegistry,
    bytes: &[u8],
    mapper: &mut AssetPathChange,
) -> Result<Option<Vec<u8>>, Error> {
    let registry = registry.read();
    let material = material::decode(&registry, bytes, mapper)?;
    if !mapper.has_replacement() {
        return Ok(None);
    }
    let text = mapper.restore_paths(material::encode(&registry, &material)?)?;
    Ok(Some(text.into_bytes()))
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
        assert_eq!(operation.documents, [document.canonicalize().unwrap()]);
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
        assert_eq!(deletion.models, [destination.canonicalize().unwrap()]);
        assert!(deletion.commit(world).is_err());
        assert!(assets.join("models/mesh.bin").exists());
    }

    #[test]
    fn moving_a_texture_updates_the_materials_that_use_it() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("old.png"), b"image").unwrap();
        let material = assets.join("wall.mat.ron");
        let before = r#"(base_color_texture: Some(Path("project://old.png")), metallic: 0.5)"#;
        fs::write(&material, before).unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>()
            .init_resource::<SceneDocuments>()
            .insert_resource(ProjectRoot(project.path().into()));
        let world = app.world();
        let prepare = |from: &str, to: Option<&str>| {
            AssetChangeContext::capture(world)
                .unwrap()
                .prepare(Path::new(from), to.map(Path::new))
        };
        let deletion = prepare("old.png", None).unwrap();
        assert!(deletion.commit(world).is_err());
        let change = prepare("old.png", Some("new.png")).unwrap();
        assert_eq!(change.documents, [material.canonicalize().unwrap()]);
        change.commit(world).unwrap();
        let text = fs::read_to_string(&material).unwrap();
        assert!(text.contains(r#"Path("project://new.png")"#) && text.contains("metallic: 0.5"));
        assert!(prepare("wall.mat.ron", Some("wall.ron")).is_err());

        fs::write(assets.join("spare.png"), b"image").unwrap();
        fs::write(assets.join("spare.png.meta"), b"settings").unwrap();
        fs::write(
            assets.join("ship.gltf"),
            br#"{"images":[{"uri":"new.png"},{"uri":"gone.png"}]}"#,
        )
        .unwrap();
        fs::write(assets.join("broken.mat.ron"), b"(metallic: [)").unwrap();
        let uses = AssetUses::scan(world).unwrap()().unwrap();
        let names = |paths: Vec<&Path>| -> Vec<_> {
            let names = paths.iter().filter_map(|path| path.file_name()?.to_str());
            names.map(str::to_owned).collect()
        };
        assert_eq!(
            names(uses.of(Path::new("new.png"))),
            ["ship.gltf", "wall.mat.ron"]
        );
        assert_eq!(
            names(uses.unused()),
            ["broken.mat.ron", "ship.gltf", "spare.png", "wall.mat.ron"]
        );
        assert_eq!(
            names(uses.missing().map(|(path, _)| path).collect()),
            ["gone.png"]
        );
        assert_eq!(uses.unreadable.len(), 1);
    }

    #[test]
    fn moves_update_paths_with_and_without_the_project_source() {
        let mut change = AssetPathChange {
            paths: HashMap::new(),
            source: "a.png".into(),
            destination: Some("b/c.png".into()),
            matched: false,
            seen: Vec::new(),
        };
        let mut rewrite = |path: &str| {
            let path = AssetPath::parse(path).into_owned();
            change.rewrite(&path).map(|path| path.to_string())
        };
        assert_eq!(rewrite("a.png").as_deref(), Some("b/c.png"));
        assert_eq!(
            rewrite("project://a.png#Label").as_deref(),
            Some("project://b/c.png#Label")
        );
        assert_eq!(rewrite("embedded://a.png"), None);
        assert_eq!(rewrite("other.png"), None);
    }

    #[test]
    fn import_copies_gltf_dependencies_and_never_replaces_files() {
        let files = tempfile::tempdir().unwrap();
        let external = files.path().join("external");
        let assets = files.path().join("assets");
        fs::create_dir_all(external.join("models")).unwrap();
        fs::create_dir_all(external.join("textures")).unwrap();
        fs::create_dir_all(&assets).unwrap();
        let assets = assets.canonicalize().unwrap();
        let model = external.join("models/ship.gltf");
        fs::write(
            &model,
            br#"{"buffers":[{"uri":"ship%20mesh.bin"}],"images":[{"uri":"../textures/hull.png"},{"uri":"data:image/png;base64,AA"}]}"#,
        )
        .unwrap();
        fs::write(external.join("models/ship mesh.bin"), b"mesh").unwrap();
        let import = |sources: &[&Path], folder: &str| {
            let sources: Vec<_> = sources.iter().map(|path| path.to_path_buf()).collect();
            super::import(&sources, &assets, Path::new(folder))
        };

        assert!(import(&[&model], "ships").is_err());
        assert!(!assets.join("ships/ship.gltf").exists());
        fs::write(external.join("textures/hull.png"), b"hull").unwrap();
        // The texture would be outside the project.
        assert!(import(&[&model], "").is_err());
        assert!(!assets.join("ship.gltf").exists());

        let copied = import(&[&model], "ships").unwrap();
        assert_eq!(copied, [Path::new("ships/ship.gltf")]);
        assert_eq!(
            fs::read(assets.join("ships/ship mesh.bin")).unwrap(),
            b"mesh"
        );
        assert_eq!(fs::read(assets.join("textures/hull.png")).unwrap(), b"hull");
        // Files that are the same are left alone.
        import(&[&model], "ships").unwrap();
        fs::write(assets.join("textures/hull.png"), b"edited").unwrap();
        assert!(import(&[&model], "other").is_err());
        assert_eq!(
            fs::read(assets.join("textures/hull.png")).unwrap(),
            b"edited"
        );
        assert!(!assets.join("other/ship.gltf").exists());

        // A folder keeps its structure, and the model finds its files in it.
        fs::write(external.join(".hidden"), b"").unwrap();
        fs::write(external.join("textures/hull.png.meta"), b"settings").unwrap();
        let sound = files.path().join("horn.ogg");
        fs::write(&sound, b"sound").unwrap();
        let mut copied = import(&[&external, &sound], "all").unwrap();
        copied.sort();
        let expected = [
            "all/external/models/ship mesh.bin",
            "all/external/models/ship.gltf",
            "all/external/textures/hull.png",
            "all/external/textures/hull.png.meta",
            "all/horn.ogg",
        ];
        assert_eq!(copied, expected.map(PathBuf::from));
        assert!(expected.iter().all(|path| assets.join(path).is_file()));
        assert!(import(&[files.path()], "").is_err());
    }

    #[test]
    fn unreadable_scene_blocks_only_assets_it_may_mention() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("free.png"), b"free").unwrap();
        fs::write(assets.join("used.png"), b"used").unwrap();
        let broken = assets.join("broken.scn.ron");
        fs::write(&broken, br#"(unknown: Path("project://used.png"))"#).unwrap();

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
        let prepare = |path: &str| {
            AssetChangeContext::capture(world)
                .unwrap()
                .prepare(Path::new(path), None)
        };
        assert!(prepare("used.png").is_err());
        let deletion = prepare("free.png").unwrap();
        assert_eq!(deletion.unreadable, [broken.canonicalize().unwrap()]);
        deletion.commit(world).unwrap();
        assert!(!assets.join("free.png").exists());
        assert!(assets.join("used.png").exists());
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
