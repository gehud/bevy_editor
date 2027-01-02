//! Project asset changes and their on-disk scene references.

mod code;
pub(crate) mod gltf;
mod shaders;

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
    reflect::TypeRegistry,
};

use bevy_editor_runtime::asset_file::AssetFile;

pub(crate) use code::Mention;
use code::{Code, CodeChange};
use shaders::{Shaders, is_shader};

use crate::{
    ProjectRoot,
    extensions::Importer,
    project::{
        PROJECT_ASSET_SOURCE, PROJECT_FILE, ProjectSettings, UpdateReferences, is_left_out,
        settings_text,
    },
    scene_file::{SceneDocuments, rewrite_asset_paths},
};

type Error = Box<dyn std::error::Error>;

/// A file or folder in one of the project's asset folders.
#[derive(Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct RootPath {
    /// The name of the asset folder.
    pub root: String,
    /// Relative to the asset folder.
    pub path: PathBuf,
}

impl RootPath {
    pub(crate) fn new(root: impl Into<String>, path: impl Into<PathBuf>) -> Self {
        Self {
            root: root.into(),
            path: path.into(),
        }
    }

    /// The file that an asset is in. `None` for assets of the engine and of plugins.
    pub(crate) fn of(asset: &AssetPath, settings: Option<&ProjectSettings>) -> Option<Self> {
        let root = asset.source().as_str()?;
        let known = root == PROJECT_ASSET_SOURCE
            || settings.is_some_and(|settings| settings.asset_roots.contains_key(root));
        known.then(|| Self::new(root, asset.path()))
    }

    pub(crate) fn asset(&self) -> AssetPath<'static> {
        asset_path(&self.path).with_source(self.root.clone())
    }

    pub(crate) fn join(&self, path: impl AsRef<Path>) -> Self {
        Self::new(self.root.clone(), self.path.join(path))
    }

    pub(crate) fn parent(&self) -> Option<Self> {
        Some(Self::new(self.root.clone(), self.path.parent()?))
    }

    /// The path of this from `folder`, if it is in there.
    pub(crate) fn inside(&self, folder: &Self) -> Option<&Path> {
        let same = self.root == folder.root;
        self.path.strip_prefix(&folder.path).ok().filter(|_| same)
    }
}

impl std::fmt::Display for RootPath {
    fn fmt(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        write!(formatter, "{}", self.asset())
    }
}

/// The project's asset folders by their names, as canonical paths.
#[derive(Clone, Default)]
pub(crate) struct Roots(BTreeMap<String, PathBuf>);

impl Roots {
    pub(crate) fn read(
        project: &ProjectRoot,
        settings: Option<&ProjectSettings>,
    ) -> io::Result<Self> {
        let project = project.0.canonicalize()?;
        let defaults = ProjectSettings::default();
        let roots = &settings.unwrap_or(&defaults).asset_roots;
        let roots = roots.iter().map(|(name, root)| {
            let folder = project.join(&root.path);
            let folder = match folder.canonicalize() {
                // References into a missing folder are still found.
                Err(error)
                    if error.kind() == io::ErrorKind::NotFound && name != PROJECT_ASSET_SOURCE =>
                {
                    folder
                }
                result => result?,
            };
            Ok((name.clone(), folder))
        });
        Ok(Self(roots.collect::<io::Result<_>>()?))
    }

    pub(crate) fn names(&self) -> impl Iterator<Item = &String> {
        self.0.keys()
    }

    pub(crate) fn folder(&self, name: &str) -> Result<&Path, Error> {
        let folder = self.0.get(name).map(PathBuf::as_path);
        folder.ok_or_else(|| format!("The project has no asset folder named {name}").into())
    }

    /// The full path of a file or folder, which may not exist yet. See [`asset_file`].
    pub(crate) fn full(&self, path: &RootPath) -> Result<PathBuf, Error> {
        asset_file(self.folder(&path.root)?, &path.path)
    }

    /// The full path of an asset. The default source is the project's assets folder.
    fn file(&self, asset: &AssetPath) -> Option<PathBuf> {
        let name = asset.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
        Some(self.0.get(name)?.join(asset.path()))
    }

    /// The place of a full, canonical path. If one asset folder is inside of another, the inner one
    /// counts.
    pub(crate) fn find(&self, file: &Path) -> Option<RootPath> {
        self.0
            .iter()
            .filter_map(|(name, folder)| Some((name, folder, file.strip_prefix(folder).ok()?)))
            .max_by_key(|(name, folder, _)| {
                (folder.components().count(), *name == PROJECT_ASSET_SOURCE)
            })
            .map(|(name, _, path)| RootPath::new(name, path))
    }

    /// The place of a file that may not exist yet, but its folder must. Paths from file pickers can
    /// be written differently from canonical ones, on Windows especially.
    pub(crate) fn locate(&self, path: &Path) -> Result<RootPath, Error> {
        let name = path.file_name().ok_or("Choose a file")?;
        let folder = path.parent().ok_or("Choose a file")?.canonicalize()?;
        let place = self.find(&folder.join(name));
        Ok(place.ok_or("Choose a place inside one of the project's asset folders")?)
    }

    fn collect_files(
        &self,
        paths: &mut BTreeSet<PathBuf>,
        matches: &dyn Fn(&Path) -> bool,
    ) -> io::Result<()> {
        (self.0.values())
            .filter(|folder| folder.is_dir())
            .try_for_each(|folder| collect_files(folder, paths, matches))
    }
}

pub(crate) struct AssetPathChange {
    paths: HashMap<Uuid, AssetPath<'static>>,
    roots: Roots,
    /// Where files go, as full paths. `None` means that the file is deleted.
    moves: BTreeMap<PathBuf, Option<PathBuf>>,
    matched: bool,
    replaced: bool,
    /// Every path that was looked at.
    seen: Vec<AssetPath<'static>>,
}

impl AssetPathChange {
    fn new(roots: Roots, moves: BTreeMap<PathBuf, Option<PathBuf>>) -> Self {
        Self {
            roots,
            paths: HashMap::new(),
            moves,
            matched: false,
            replaced: false,
            seen: Vec::new(),
        }
    }

    /// Prepares for the next file.
    fn reset(&mut self) {
        self.paths.clear();
        self.seen.clear();
        self.matched = false;
        self.replaced = false;
    }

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
        // Without moves this only looks for paths, so any text may have one.
        self.moves.is_empty() || self.moves.keys().any(|source| may_mention(bytes, source))
    }

    pub(crate) fn has_replacement(&self) -> bool {
        self.replaced
    }

    pub(crate) fn rewrite(&mut self, path: &AssetPath<'static>) -> Option<AssetPath<'static>> {
        self.seen.push(path.clone());
        let destination = self.moves.get(&self.roots.file(path)?)?;
        self.matched = true;
        let destination = destination.as_deref()?;
        // Paths keep their source if the file stays in the same asset folder.
        let source = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
        let inside = self.roots.0.get(source);
        let inside = inside.and_then(|folder| destination.strip_prefix(folder).ok());
        let mut new = match inside {
            Some(inside) => asset_path(inside).with_source(path.source().clone_owned()),
            None => self.roots.find(destination)?.asset(),
        };
        self.replaced = true;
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

/// The asset path of a file in an assets folder. It has forward slashes on every system.
pub(crate) fn asset_path(file: impl AsRef<Path>) -> AssetPath<'static> {
    let file = file.as_ref();
    if file.has_root() {
        return AssetPath::from_path_buf(file.to_owned());
    }
    let parts: Vec<_> = file.iter().map(|part| part.to_string_lossy()).collect();
    AssetPath::from_path_buf(parts.join("/").into())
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
        return Err("Choose a regular asset path inside the asset folder".into());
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
    importers: &[Importer],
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
    // The folders have to exist until their files are copied.
    let mut converted = Vec::new();
    if !importers.is_empty() {
        for (source, target) in std::mem::take(&mut files) {
            let Some(importer) = importers.iter().find(|importer| importer.accepts(&source)) else {
                files.push((source, target));
                continue;
            };
            let output = tempfile::tempdir()?;
            importer
                .import(&source, output.path())
                .map_err(|error| format!("{}: {error}", source.display()))?;
            let count = files.len();
            let folder = target.parent().unwrap_or(Path::new(""));
            files_to_import(output.path(), folder, &mut files)?;
            if files.len() == count {
                return Err(format!("{}: The importer made no files", source.display()).into());
            }
            converted.push(output);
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

/// A checked move or deletion of files and folders, ready to be applied.
pub(crate) struct AssetChange {
    /// Files whose contents change.
    files: Vec<StagedChange>,
    /// Files that move, or are deleted, as they are.
    renames: Vec<(PathBuf, Option<PathBuf>)>,
    /// Folders to create, parents first.
    new_folders: Vec<PathBuf>,
    /// Folders to remove, parents first.
    old_folders: Vec<PathBuf>,
    /// Assets by their full paths.
    moves: BTreeMap<PathBuf, Option<PathBuf>>,
    roots: Roots,
    project: PathBuf,
    tabs: Vec<DocumentState>,
    /// Scenes, asset files and settings that refer to the assets.
    pub(crate) documents: Vec<PathBuf>,
    pub(crate) models: Vec<PathBuf>,
    /// Files that could not be parsed, but do not mention the assets.
    pub(crate) unreadable: Vec<PathBuf>,
    /// Shaders that import the assets.
    pub(crate) shaders: Vec<PathBuf>,
    /// Shaders whose imports the user has to change.
    pub(crate) shaders_by_hand: Vec<PathBuf>,
    /// Lines of Rust code that get new paths.
    pub(crate) code: Vec<Mention>,
    /// Lines of Rust code that may refer to the assets, and stay as they are.
    pub(crate) code_by_hand: Vec<Mention>,
    /// What is changed along with the assets.
    pub(crate) updates: UpdateReferences,
    pub(crate) open_tabs: Vec<u64>,
    reload: BTreeSet<String>,
    /// Whether deleted assets are still referred to.
    pub(crate) blocked: bool,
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
    roots: Roots,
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
            roots: Roots::read(&project, world.get_resource::<ProjectSettings>())?,
            project,
            registry: world.resource::<AppTypeRegistry>().clone(),
            tabs,
        })
    }

    /// Checks a move of files and folders to new paths, or their deletion where the new path is
    /// `None`.
    pub(crate) fn prepare(
        self,
        changes: &[(RootPath, Option<RootPath>)],
    ) -> Result<AssetChange, Error> {
        let roots = self.roots;
        let project = self.project.0.canonicalize()?;
        let Expanded {
            moves,
            mut renames,
            new_folders,
            old_folders,
        } = expand(&roots, changes, &self.registry.read())?;
        let deleting = moves.values().any(Option::is_none);
        let moving = |path: &Path| moves.get(path);
        let asset = |path: &Path| -> Result<AssetPath<'static>, Error> {
            let place = roots.find(path).ok_or("The file is in no asset folder")?;
            Ok(place.asset())
        };

        let mut settings = ProjectSettings::load(&project).map_err(|error| error as Error)?;
        let updates = settings.update_references;
        let tabs = &self.tabs;
        let mut documents = Vec::new();
        let mut unreadable = Vec::new();
        // Destinations and updates are written before any old file is removed.
        let mut files = Vec::new();
        let mut removed = Vec::new();
        let mut reload = BTreeSet::new();
        let mut paths = BTreeSet::new();
        collect_files(&project, &mut paths, &|path| {
            is_scene(path) || AssetFile::find(&self.registry.read(), path).is_some()
        })?;
        paths.extend(tabs.iter().filter_map(|tab| tab.path.clone()));
        roots.collect_files(&mut paths, &gltf::is_model)?;
        let mut models = Vec::new();
        let mut mapper = AssetPathChange::new(roots.clone(), moves.clone());
        let mut rewritten_files = BTreeSet::new();
        for path in paths {
            let target = moving(&path);
            if target == Some(&None) {
                continue;
            }
            let original = read_regular(&path)?.ok_or("A file disappeared during indexing")?;
            mapper.reset();
            let is_model = gltf::is_model(&path);
            let format = AssetFile::find(&self.registry.read(), &path);
            let result = if is_model {
                let new = target.and_then(Option::as_ref).unwrap_or(&path);
                gltf::rewrite(&original, &asset(&path)?, &asset(new)?, &mut mapper)
            } else if let Some(format) = &format {
                rewrite_asset_file(format, &self.registry, &original, &mut mapper)
            } else {
                rewrite_asset_paths(&self.registry, &original, &mut mapper)
            };
            let rewritten = match result {
                Ok(rewritten) => rewritten,
                // A moved model needs its own relative paths updated.
                Err(error)
                    if (updates.assets || deleting)
                        && ((is_model && target.is_some()) || mapper.may_be_in(&original)) =>
                {
                    return Err(format!("Could not index {}: {error}", path.display()).into());
                }
                Err(_) => {
                    let list = match mapper.may_be_in(&original) {
                        true => &mut documents,
                        false => &mut unreadable,
                    };
                    list.push(path);
                    continue;
                }
            };
            let outdated = rewritten.is_some();
            let rewritten = rewritten.filter(|_| updates.assets);
            // Without updates, a moved model loses the files next to it.
            if (mapper.matched && (deleting || outdated)) || (outdated && rewritten.is_none()) {
                let list = if is_model {
                    &mut models
                } else {
                    &mut documents
                };
                list.push(path.clone());
            }
            let Some(bytes) = rewritten else {
                continue;
            };
            if let Some(Some(target)) = target {
                rewritten_files.insert(path.clone());
                files.push(FileChange {
                    path: target.clone(),
                    before: None,
                    after: Some(bytes),
                });
                removed.push(FileChange {
                    path,
                    before: Some(original),
                    after: None,
                });
            } else {
                if let Ok(asset) = asset(&path) {
                    reload.insert(asset.to_string());
                }
                files.push(FileChange {
                    path,
                    before: Some(original),
                    after: Some(bytes),
                });
            }
        }

        if let Some(startup) = &settings.startup_scene
            && let Some(target) = moving(&project.join(startup))
        {
            let path = project.join(PROJECT_FILE);
            documents.push(path.clone());
            if let Some(target) = target.as_ref().filter(|_| updates.assets)
                && let Ok(target) = target.strip_prefix(&project)
            {
                let parts: Vec<_> = target.iter().map(|part| part.to_string_lossy()).collect();
                settings.startup_scene = Some(parts.join("/").into());
                let text = settings_text(&settings).map_err(|error| error as Error)?;
                files.push(FileChange {
                    before: read_regular(&path)?,
                    after: Some(text.into_bytes()),
                    path,
                });
            }
        }

        let mut importers = Vec::new();
        let mut shaders_by_hand = Vec::new();
        if moves.keys().any(|path| is_shader(path)) {
            let mut paths = BTreeSet::new();
            roots.collect_files(&mut paths, &is_shader)?;
            let shaders = Shaders {
                roots: &roots,
                moves: &moves,
                files: &paths,
            };
            for path in &paths {
                let original = fs::read(path)?;
                let Ok(text) = std::str::from_utf8(&original) else {
                    continue;
                };
                let change = shaders.change(path, text);
                if change.by_hand || (!updates.shaders && change.text.is_some()) {
                    shaders_by_hand.push(path.clone());
                } else if change.uses {
                    importers.push(path.clone());
                }
                let Some(new) = change.text.filter(|_| updates.shaders) else {
                    continue;
                };
                let after = Some(new.into_bytes());
                if let Some(Some(target)) = moving(path) {
                    rewritten_files.insert(path.clone());
                    files.push(FileChange {
                        path: target.clone(),
                        before: None,
                        after,
                    });
                    removed.push(FileChange {
                        path: path.clone(),
                        before: Some(original),
                        after: None,
                    });
                } else {
                    if let Ok(asset) = asset(path) {
                        reload.insert(asset.to_string());
                    }
                    files.push(FileChange {
                        path: path.clone(),
                        before: Some(original),
                        after,
                    });
                }
            }
        }

        let CodeChange {
            files: code_files,
            changed: code,
            by_hand: code_by_hand,
        } = Code::read(&project)?.change(&mut mapper, &moves, &old_folders, updates.code);
        files.extend(
            code_files
                .into_iter()
                .map(|(path, before, after)| FileChange {
                    path,
                    before: Some(before.into_bytes()),
                    after: Some(after.into_bytes()),
                }),
        );

        renames.retain(|(from, _)| !rewritten_files.contains(from));
        files.extend(removed);
        let open_tabs = tabs
            .iter()
            .filter(|tab| {
                tab.path.as_ref().is_some_and(|path| {
                    (updates.assets && documents.contains(path)) || moving(path).is_some()
                })
            })
            .map(|tab| tab.id)
            .collect();
        let blocked = deleting && (!documents.is_empty() || !models.is_empty());
        let files = if blocked {
            Vec::new()
        } else {
            stage_changes(files)?
        };
        Ok(AssetChange {
            files,
            renames,
            new_folders,
            old_folders,
            moves,
            roots,
            project: self.project.0,
            tabs: self.tabs,
            documents,
            models,
            unreadable,
            shaders: importers,
            shaders_by_hand,
            code,
            code_by_hand,
            updates,
            open_tabs,
            reload,
            blocked,
        })
    }
}

/// The files that a change of files and folders affects.
#[derive(Default)]
struct Expanded {
    /// Assets by their full paths.
    moves: BTreeMap<PathBuf, Option<PathBuf>>,
    /// All files, with their settings files, by their full paths.
    renames: Vec<(PathBuf, Option<PathBuf>)>,
    new_folders: Vec<PathBuf>,
    old_folders: Vec<PathBuf>,
}

fn expand(
    roots: &Roots,
    changes: &[(RootPath, Option<RootPath>)],
    registry: &TypeRegistry,
) -> Result<Expanded, Error> {
    let format = |path: &Path| AssetFile::find(registry, path).map(|file| file.type_id);
    let mut all = Expanded::default();
    let mut targets = BTreeSet::new();
    let changes = changes
        .iter()
        .map(|(from, to)| {
            let to = to.as_ref().map(|to| roots.full(to)).transpose()?;
            Ok((from, roots.full(from)?, to))
        })
        .collect::<Result<Vec<_>, Error>>()?;
    for (source, from, to) in &changes {
        // A folder includes what is in it.
        if changes
            .iter()
            .any(|(_, other, _)| other != from && from.starts_with(other))
        {
            continue;
        }
        if let Some(to) = to {
            let exists = |path: &Path| fs::symlink_metadata(path).is_ok();
            if exists(to) || exists(&sidecar(to)) || !targets.insert(to) {
                return Err(format!("{} already exists", to.display()).into());
            }
        }
        let kind = fs::symlink_metadata(from).map_err(|error| format!("{source}: {error}"))?;
        if kind.is_dir() {
            if let Some((name, _)) = roots.0.iter().find(|(_, root)| root.starts_with(from)) {
                return Err(format!(
                    "{source} has the asset folder {name} in it. Change its place in Project Settings."
                )
                .into());
            }
            if to.as_ref().is_some_and(|to| to.starts_with(from)) {
                return Err(format!("{source} cannot be moved into itself").into());
            }
            let root = roots.folder(&source.root)?;
            expand_folder(root, from, to.as_deref(), &mut all)?;
        } else if kind.is_file() {
            if to.as_ref().is_some_and(|to| {
                from.extension() != to.extension()
                    || is_scene(from) != is_scene(to)
                    || format(from) != format(to)
            }) {
                return Err("Keep the asset's file extension".into());
            }
            all.moves.insert(from.clone(), to.clone());
            if fs::symlink_metadata(sidecar(from)).is_ok() {
                all.renames
                    .push((sidecar(from), to.as_deref().map(sidecar)));
            }
            all.renames.push((from.clone(), to.clone()));
        } else {
            return Err(format!("{source} is not a regular file").into());
        }
    }
    Ok(all)
}

/// Adds a folder, given by its full path, and everything in it.
fn expand_folder(
    root: &Path,
    source: &Path,
    destination: Option<&Path>,
    all: &mut Expanded,
) -> Result<(), Error> {
    all.old_folders.push(source.to_owned());
    all.new_folders.extend(destination.map(Path::to_owned));
    for entry in fs::read_dir(source)? {
        let entry = entry?;
        let from = entry.path();
        let to = destination.map(|path| path.join(entry.file_name()));
        let kind = entry.file_type()?;
        if kind.is_dir() {
            expand_folder(root, &from, to.as_deref(), all)?;
        } else if kind.is_file() {
            all.renames.push((from.clone(), to.clone()));
            if from.extension().is_none_or(|ext| ext != "meta") {
                asset_file(root, from.strip_prefix(root)?)?;
                all.moves.insert(from, to);
            }
        } else {
            return Err(format!("{} is not a regular file", from.display()).into());
        }
    }
    Ok(())
}

impl AssetChange {
    /// Where a file goes, by its full path. `Some(None)` means that it is deleted.
    pub(crate) fn target(&self, path: &Path) -> Option<Option<PathBuf>> {
        self.moves.get(path).cloned()
    }

    pub(crate) fn file_count(&self) -> usize {
        self.moves.len()
    }

    /// Deletes files for good.
    pub(crate) fn commit(self, world: &World) -> Result<(), Error> {
        self.commit_with(world, None)
    }

    /// Gives deleted files and folders to the trash of the system, from the places where it can put
    /// them back. If it takes none of them, nothing changes and the error is a [`TrashError`].
    pub(crate) fn commit_to_trash(self, world: &World, trash: Trash) -> Result<(), Error> {
        self.commit_with(world, Some(trash))
    }

    fn commit_with(self, world: &World, trash: Option<Trash>) -> Result<(), Error> {
        if document_state(world) != self.tabs
            || world
                .get_resource::<ProjectRoot>()
                .is_none_or(|project| project.0 != self.project)
        {
            return Err(
                "Open scene documents changed during indexing. Retry the asset operation.".into(),
            );
        }
        if self.blocked {
            return Err("The project asset still has references".into());
        }
        let mut renames = self.renames.clone();
        let mut trashed = Vec::new();
        if trash.is_some() {
            renames.retain(|(_, to)| to.is_some());
            trashed = self.trashed()?;
        }
        let throw = || trash.map_or(Ok(()), |trash| throw_away(&trashed, trash));
        let mut created: Vec<&Path> = Vec::new();
        let result = self
            .new_folders
            .iter()
            .try_for_each(|folder| {
                fs::create_dir(folder)?;
                created.push(folder);
                Ok(())
            })
            .and_then(|()| commit_files(self.files, &renames, &self.roots, throw));
        if let Err(error) = result {
            for folder in created.into_iter().rev() {
                let _ = fs::remove_dir(folder);
            }
            return Err(error);
        }
        // Those of deleted folders are in the trash already.
        for folder in self
            .old_folders
            .iter()
            .rev()
            .filter(|folder| folder.exists())
        {
            // Something may have been added to the folder since it was read.
            if let Err(error) = fs::remove_dir(folder) {
                warn!("Could not remove {}: {error}", folder.display());
            }
        }
        let server = world.resource::<AssetServer>();
        for path in self.reload {
            server.reload(AssetPath::parse(&path).without_label().into_owned());
        }
        Ok(())
    }
}

/// Moves a file or folder to the trash of the system.
pub(crate) type Trash<'a> = &'a dyn Fn(&Path) -> Result<(), String>;

/// The system did not take the files.
#[derive(Debug)]
pub(crate) struct TrashError(pub String);

impl std::fmt::Display for TrashError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.0)
    }
}

impl std::error::Error for TrashError {}

/// Why files were not deleted.
enum Stopped {
    /// All of them are still there.
    AtStart(String),
    /// Some of them are gone.
    Partly(String),
}

fn throw_away(paths: &[PathBuf], trash: Trash) -> Result<(), Stopped> {
    for (index, path) in paths.iter().enumerate() {
        let Err(error) = trash(path) else {
            continue;
        };
        let error = format!("{}: {error}", path.display());
        if index == 0 {
            return Err(Stopped::AtStart(error));
        }
        let names = |paths: &[PathBuf]| {
            let paths = paths.iter().map(|path| path.display().to_string());
            paths.collect::<Vec<_>>().join("\n")
        };
        return Err(Stopped::Partly(format!(
            "{error}\n\nAlready in the trash:\n{}\n\nStill there:\n{}",
            names(&paths[..index]),
            names(&paths[index..])
        )));
    }
    Ok(())
}

impl AssetChange {
    /// The deleted folders, and the deleted files in no such folder.
    fn trashed(&self) -> Result<Vec<PathBuf>, Error> {
        let deleted: BTreeSet<&Path> = self
            .renames
            .iter()
            .filter(|(_, to)| to.is_none())
            .map(|(from, _)| from.as_path())
            .collect();
        if deleted.is_empty() && !self.new_folders.is_empty() {
            return Ok(Vec::new());
        }
        let mut trashed: Vec<PathBuf> = Vec::new();
        for folder in &self.old_folders {
            if trashed.iter().any(|other| folder.starts_with(other)) {
                continue;
            }
            // A folder goes as a whole, so nothing may be in it that was not checked.
            let mut files = BTreeSet::new();
            collect_files(folder, &mut files, &|_| true)?;
            if let Some(new) = files.iter().find(|file| !deleted.contains(file.as_path())) {
                return Err(format!("{} is new. Delete the folder again.", new.display()).into());
            }
            trashed.push(folder.clone());
        }
        let folders = trashed.clone();
        let files = self.renames.iter().filter(|(_, to)| to.is_none());
        let files = files.map(|(from, _)| from);
        trashed.extend(
            files
                .filter(|file| !folders.iter().any(|folder| file.starts_with(folder)))
                .cloned(),
        );
        Ok(trashed)
    }
}

/// Which files refer to which assets, by their absolute paths.
#[derive(Default)]
pub(crate) struct AssetUses {
    roots: Roots,
    /// The files that refer to each asset, which may not exist.
    users: BTreeMap<PathBuf, BTreeSet<PathBuf>>,
    /// The files in the project's asset folders.
    files: BTreeSet<PathBuf>,
    /// Files that could not be read, so their references are unknown.
    pub unreadable: Vec<PathBuf>,
    code: Code,
}

impl AssetUses {
    /// Prepares a scan of all scenes, asset files and glTF models, to run in the background.
    pub fn scan(world: &World) -> Result<impl FnOnce() -> Result<Self, String> + use<>, Error> {
        let project = world
            .get_resource::<ProjectRoot>()
            .ok_or("No project is open")?
            .clone();
        let roots = Roots::read(&project, world.get_resource::<ProjectSettings>())?;
        let registry = world.resource::<AppTypeRegistry>().clone();
        let project = project.0.canonicalize()?;
        Ok(move || {
            let read = || -> Result<Self, Error> {
                let mut uses = Self::read(&project, roots, &registry)?;
                uses.code = Code::read(&project)?;
                Ok(uses)
            };
            read().map_err(|error| error.to_string())
        })
    }

    /// Scans a project right away. `project` must be canonical.
    pub fn of_project(
        project: &Path,
        settings: &ProjectSettings,
        registry: &AppTypeRegistry,
    ) -> crate::project::ProjectResult<Self> {
        let roots = Roots::read(&ProjectRoot(project.to_owned()), Some(settings))
            .map_err(|error| error.to_string())?;
        Self::read(project, roots, registry).map_err(|error| error.to_string().into())
    }

    fn read(project: &Path, roots: Roots, registry: &AppTypeRegistry) -> Result<Self, Error> {
        let mut uses = Self { roots, ..default() };
        uses.roots.collect_files(&mut uses.files, &|_| true)?;
        let mut sources = BTreeSet::new();
        collect_files(project, &mut sources, &|path| {
            is_scene(path) || AssetFile::find(&registry.read(), path).is_some()
        })?;
        sources.extend(
            uses.files
                .iter()
                .filter(|file| gltf::is_model(file))
                .cloned(),
        );
        for file in sources {
            let mut mapper = AssetPathChange::new(Roots::default(), BTreeMap::new());
            let bytes = fs::read(&file)?;
            let format = AssetFile::find(&registry.read(), &file);
            let result = if gltf::is_model(&file) {
                let path = uses
                    .roots
                    .find(&file)
                    .ok_or("Missing asset folder")?
                    .asset();
                gltf::rewrite(&bytes, &path, &path, &mut mapper)
            } else if let Some(format) = &format {
                rewrite_asset_file(format, registry, &bytes, &mut mapper)
            } else {
                rewrite_asset_paths(registry, &bytes, &mut mapper)
            };
            if result.is_err() {
                uses.unreadable.push(file);
                continue;
            }
            for path in mapper.seen {
                let Some(target) = uses.roots.file(&path) else {
                    continue;
                };
                let target = target.canonicalize().unwrap_or(target);
                uses.users.entry(target).or_default().insert(file.clone());
            }
        }
        Ok(uses)
    }

    /// The files that each file refers to, whether they exist or not.
    pub fn used_by_file(&self) -> BTreeMap<&Path, BTreeSet<&Path>> {
        let mut result: BTreeMap<&Path, BTreeSet<&Path>> = BTreeMap::new();
        for (asset, users) in &self.users {
            for user in users {
                result.entry(user).or_default().insert(asset);
            }
        }
        result
    }

    /// The files that refer to an asset.
    pub fn of(&self, asset: &RootPath) -> Vec<&Path> {
        let file = self.roots.file(&asset.asset());
        let users = file.and_then(|file| self.users.get(&file));
        users.into_iter().flatten().map(PathBuf::as_path).collect()
    }

    /// The lines of Rust code that may refer to an asset.
    pub fn in_code(&self, asset: &RootPath) -> Vec<Mention> {
        let file = self.roots.file(&asset.asset());
        file.map_or_else(Vec::new, |file| {
            self.code.mentions(&self.roots, &[&file], &[])
        })
    }

    /// The shaders that import a shader.
    pub fn importers(&self, asset: &RootPath) -> Vec<&Path> {
        let Some(file) = self
            .roots
            .file(&asset.asset())
            .filter(|file| is_shader(file))
        else {
            return Vec::new();
        };
        let files = self
            .files
            .iter()
            .filter(|file| is_shader(file))
            .cloned()
            .collect();
        let shaders = Shaders {
            roots: &self.roots,
            moves: &[(file, None)].into(),
            files: &files,
        };
        let uses = |path: &&PathBuf| {
            let text = fs::read_to_string(path);
            is_shader(path) && text.is_ok_and(|text| shaders.change(path, &text).uses)
        };
        self.files
            .iter()
            .filter(uses)
            .map(PathBuf::as_path)
            .collect()
    }

    /// The assets nothing refers to. Scenes are left out, because they are used on their own.
    pub fn unused(&self) -> Vec<RootPath> {
        self.files
            .iter()
            .filter(|file| {
                !is_scene(file)
                    && file.extension().is_none_or(|ext| ext != "meta")
                    && !self.users.contains_key(*file)
            })
            .filter_map(|file| self.roots.find(file))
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

/// Changes the assets that an asset file refers to. Returns `None` if nothing changed.
fn rewrite_asset_file(
    file: &AssetFile,
    registry: &AppTypeRegistry,
    bytes: &[u8],
    mapper: &mut AssetPathChange,
) -> Result<Option<Vec<u8>>, Error> {
    let registry = registry.read();
    let asset = file.decode(&registry, bytes, mapper)?;
    if !mapper.has_replacement() {
        return Ok(None);
    }
    let text = mapper.restore_paths(file.encode(&registry, asset.as_ref())?)?;
    Ok(Some(text.into_bytes()))
}

pub(crate) use bevy_editor_runtime::check::is_scene;

pub(crate) fn collect_files(
    root: &Path,
    paths: &mut BTreeSet<PathBuf>,
    matches: &dyn Fn(&Path) -> bool,
) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        if kind.is_dir() {
            if !is_left_out(&entry.path()) {
                collect_files(&entry.path(), paths, matches)?;
            }
        } else if kind.is_file() && matches(&entry.path()) {
            paths.insert(entry.path());
        }
    }
    Ok(())
}

pub(crate) fn sidecar(path: &Path) -> PathBuf {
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
            // The folder of a moved file may not exist yet.
            let parent = path
                .ancestors()
                .skip(1)
                .find(|folder| folder.is_dir())
                .ok_or_else(|| io::Error::other("Missing asset folder"))?;
            let mut file = tempfile::Builder::new()
                .prefix(".bevy-editor-asset-")
                .tempfile_in(parent)?;
            // Temporary files are private, but the one that they replace may not be.
            if let Ok(old) = fs::metadata(path) {
                file.as_file().set_permissions(old.permissions())?;
            }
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

type Applied = Vec<(FileChange, Option<tempfile::NamedTempFile>)>;

/// Writes the changed files, then moves the others. If a step fails, everything is put back.
fn commit_files(
    ready: Vec<StagedChange>,
    renames: &[(PathBuf, Option<PathBuf>)],
    roots: &Roots,
    throw: impl FnOnce() -> Result<(), Stopped>,
) -> Result<(), Error> {
    let mut applied = Applied::new();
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
            return Err(failure(error, restore(applied)));
        }
        applied.push((change, backup));
    }

    // Deleted files wait here until everything else has worked. Each asset folder has its own, because
    // files cannot be renamed to another drive.
    let mut trash = BTreeMap::new();
    for (from, _) in renames.iter().filter(|(_, to)| to.is_none()) {
        let Some(root) = roots.find(from).map(|place| place.root) else {
            let error = io::Error::other(format!("{} is in no asset folder", from.display()));
            return Err(failure(error, restore(applied)));
        };
        if trash.contains_key(&root) {
            continue;
        }
        let folder = tempfile::Builder::new()
            .prefix(".bevy-editor-asset-")
            .tempdir_in(&roots.0[&root]);
        match folder {
            Ok(folder) => trash.insert(root, folder),
            Err(error) => return Err(failure(error, restore(applied))),
        };
    }
    let mut moved = Vec::new();
    for (index, (from, to)) in renames.iter().enumerate() {
        let to = to.clone().unwrap_or_else(|| {
            let place = roots.find(from).unwrap_or_default();
            trash[&place.root].path().join(index.to_string())
        });
        if let Err(error) = rename(from, &to) {
            let error = io::Error::other(format!("{}: {error}", from.display()));
            let mut failures = Vec::new();
            for (from, to) in moved.into_iter().rev() {
                if let Err(error) = rename(to, from) {
                    failures.push(format!("{}: {error}", Path::display(from)));
                }
            }
            if !failures.is_empty() {
                for folder in trash.into_values() {
                    let kept = folder.keep();
                    failures.push(format!("deleted files are in {}", kept.display()));
                }
            }
            failures.extend(restore(applied));
            return Err(failure(error, failures));
        }
        moved.push((from, to));
    }
    match throw() {
        Ok(()) => Ok(()),
        Err(Stopped::Partly(error)) => Err(error.into()),
        Err(Stopped::AtStart(error)) => {
            let mut failures = Vec::new();
            for (from, to) in moved.into_iter().rev() {
                if let Err(error) = rename(to, from) {
                    failures.push(format!("{}: {error}", Path::display(from)));
                }
            }
            failures.extend(restore(applied));
            if failures.is_empty() {
                return Err(TrashError(error).into());
            }
            Err(failure(io::Error::other(error), failures))
        }
    }
}

/// Moves a file, and refuses to replace another one.
fn rename(from: impl AsRef<Path>, to: impl AsRef<Path>) -> io::Result<()> {
    if fs::symlink_metadata(&to).is_ok() {
        return Err(io::Error::other("The destination already exists"));
    }
    fs::rename(from, to)
}

fn failure(error: io::Error, failures: Vec<String>) -> Error {
    if failures.is_empty() {
        return error.into();
    }
    format!("{error}. Rollback failed for {}", failures.join(", ")).into()
}

/// Undoes written changes, and returns what could not be undone.
fn restore(applied: Applied) -> Vec<String> {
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
    failures
}

#[cfg(test)]
mod tests {
    use super::*;

    use crate::extensions::{EditorAppExt, Extensions};
    use bevy::world_serialization::{DynamicEntity, WorldSerializationPlugin};

    impl From<&str> for RootPath {
        fn from(path: &str) -> Self {
            let path = AssetPath::parse(path);
            let root = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
            Self::new(root, path.path())
        }
    }

    #[test]
    fn move_rewrites_labeled_scene_handles_and_relative_gltf_dependencies() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir_all(assets.join("models")).unwrap();
        fs::create_dir_all(assets.join("new")).unwrap();
        let source = assets.join("models/model.gltf");
        let destination = assets.join("new/model.gltf");
        let document = assets.join("test.bsn");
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
            .prepare(&[("models/model.gltf".into(), Some("new/model.gltf".into()))])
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
            .prepare(&[("models/mesh.bin".into(), None)])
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
        let material = assets.join("wall.mat");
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
        bevy_editor_runtime::material::register(&mut app);
        let world = app.world();
        let prepare = |from: &str, to: Option<&str>| {
            AssetChangeContext::capture(world)
                .unwrap()
                .prepare(&[(from.into(), to.map(RootPath::from))])
        };
        let deletion = prepare("old.png", None).unwrap();
        assert!(deletion.commit(world).is_err());
        let change = prepare("old.png", Some("new.png")).unwrap();
        assert_eq!(change.documents, [material.canonicalize().unwrap()]);
        change.commit(world).unwrap();
        let text = fs::read_to_string(&material).unwrap();
        assert!(text.contains(r#"Path("project://new.png")"#) && text.contains("metallic: 0.5"));
        assert!(prepare("wall.mat", Some("wall.ron")).is_err());

        fs::write(assets.join("spare.png"), b"image").unwrap();
        fs::write(assets.join("spare.png.meta"), b"settings").unwrap();
        fs::write(
            assets.join("ship.gltf"),
            br#"{"images":[{"uri":"new.png"},{"uri":"gone.png"}]}"#,
        )
        .unwrap();
        fs::write(assets.join("broken.mat"), b"(metallic: [)").unwrap();
        let uses = AssetUses::scan(world).unwrap()().unwrap();
        let names = |paths: Vec<&Path>| -> Vec<_> {
            let names = paths.iter().filter_map(|path| path.file_name()?.to_str());
            names.map(str::to_owned).collect()
        };
        assert_eq!(names(uses.of(&"new.png".into())), ["ship.gltf", "wall.mat"]);
        assert_eq!(
            uses.unused(),
            ["broken.mat", "ship.gltf", "spare.png", "wall.mat"].map(RootPath::from)
        );
        assert_eq!(
            names(uses.missing().map(|(path, _)| path).collect()),
            ["gone.png"]
        );
        assert_eq!(uses.unreadable.len(), 1);
    }

    #[test]
    fn moves_update_paths_with_and_without_the_project_source() {
        let roots = [("project", "/game/assets"), ("art", "/game/art")];
        let roots = Roots(roots.map(|(name, path)| (name.into(), path.into())).into());
        let moves = [
            ("/game/assets/a.png", "/game/assets/b/c.png"),
            ("/game/assets/x.png", "/game/art/x.png"),
            ("/game/art/y.png", "/game/art/z.png"),
        ];
        let moves = moves.map(|(from, to)| (from.into(), Some(to.into())));
        let mut change = AssetPathChange::new(roots, moves.into());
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
        assert_eq!(rewrite("x.png#A").as_deref(), Some("art://x.png#A"));
        assert_eq!(rewrite("art://y.png").as_deref(), Some("art://z.png"));
        assert_eq!(rewrite("art://a.png"), None);
    }

    #[test]
    fn importers_make_files_in_place_of_the_source() {
        let mut app = App::new();
        app.register_importer(&["level"], |file, output| {
            fs::create_dir(output.join("parts"))?;
            fs::write(output.join("parts/a.txt"), fs::read(file)?)?;
            Ok(())
        })
        .register_importer(&["empty"], |_, _| Ok(()));
        let importers = &app.world().resource::<Extensions>().importers;
        let folder = tempfile::tempdir().unwrap();
        let assets = folder.path().join("assets");
        fs::create_dir(&assets).unwrap();
        let assets = assets.canonicalize().unwrap();
        let import = |name: &str| {
            let file = folder.path().join(name);
            fs::write(&file, "data").unwrap();
            super::import(&[file], &assets, Path::new("levels"), importers)
        };
        assert_eq!(
            import("one.level").unwrap(),
            [Path::new("levels/parts/a.txt")]
        );
        assert_eq!(
            fs::read(assets.join("levels/parts/a.txt")).unwrap(),
            b"data"
        );
        assert!(!assets.join("levels/one.level").exists());
        assert!(import("two.empty").is_err());
        assert_eq!(
            import("three.txt").unwrap(),
            [Path::new("levels/three.txt")]
        );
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
            super::import(&sources, &assets, Path::new(folder), &[])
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
    fn references_in_shaders_and_code_are_updated_unless_the_settings_say_no() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
        write("assets/fx/noise.wesl", "fn fbm() {}");
        write("assets/fx/main.wesl", "import super::noise::fbm;");
        write("assets/fx/a.png", "image");
        write("assets/lib/b.png", "image");
        let code = "load(\"project://fx/a.png#X\");\n// \"project://fx/a.png\"\n\
                    load(\"fx/a.png\"); f(\"ü project://fx/a.png\");\n\
                    include_bytes!(\"../assets/fx/a.png\");\n\
                    format!(\"project://fx/{name}.png\");\nload(\"project://lib/b.png\");\n";
        write("src/main.rs", code);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let file = root.join("src/main.rs");
            fs::set_permissions(file, fs::Permissions::from_mode(0o644)).unwrap();
        }

        let mut app = App::new();
        crate::project::register_asset_source(&mut app, &root);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<SceneDocuments>()
            .insert_resource(ProjectRoot(root.clone()));
        let world = app.world();
        let prepare = |changes: &[(&str, Option<&str>)]| {
            let changes: Vec<_> = changes
                .iter()
                .map(|(from, to)| ((*from).into(), to.map(RootPath::from)))
                .collect();
            let context = AssetChangeContext::capture(world).unwrap();
            context.prepare(&changes).unwrap()
        };
        let moves = [
            ("fx/noise.wesl", Some("lib/noise.wesl")),
            ("fx/a.png", Some("lib/a.png")),
        ];
        let lines = |mentions: &[Mention]| -> Vec<usize> {
            mentions.iter().map(|mention| mention.line).collect()
        };

        let uses = AssetUses::scan(world).unwrap()().unwrap();
        assert_eq!(lines(&uses.in_code(&"fx/a.png".into())), [1, 3, 4, 5]);
        let importers = uses.importers(&"fx/noise.wesl".into());
        assert_eq!(importers, [root.join("assets/fx/main.wesl")]);

        write(
            PROJECT_FILE,
            "(update_references: (shaders: false, code: false))",
        );
        let change = prepare(&moves);
        assert!(change.code.is_empty() && change.shaders.is_empty());
        assert_eq!(lines(&change.code_by_hand), [1, 3, 4, 5]);
        assert_eq!(change.shaders_by_hand.len(), 1);
        assert_eq!(change.files.len(), 0);

        // Deleting is possible, because code may not mean the file at all.
        let deletion = prepare(&[("fx/a.png", None)]);
        assert!(!deletion.blocked && deletion.code.is_empty());
        assert_eq!(deletion.code_by_hand.len(), 4);

        fs::remove_file(root.join(PROJECT_FILE)).unwrap();
        let change = prepare(&moves);
        assert_eq!(lines(&change.code), [1]);
        assert_eq!(lines(&change.code_by_hand), [3, 4, 5]);
        assert_eq!((change.shaders.len(), change.shaders_by_hand.len()), (1, 0));
        change.commit(world).unwrap();
        assert_eq!(
            read("assets/fx/main.wesl"),
            "import super::super::lib::noise::fbm;"
        );
        assert_eq!(
            read("src/main.rs"),
            code.replacen("project://fx/a.png", "project://lib/a.png", 1)
        );
        assert!(root.join("assets/lib/a.png").is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(root.join("src/main.rs"))
                .unwrap()
                .permissions();
            assert_eq!(mode.mode() & 0o777, 0o644);
        }

        // Code that changed since the question is not overwritten.
        let change = prepare(&[("lib/a.png", Some("fx/a.png"))]);
        write("src/main.rs", "// new");
        assert!(change.commit(world).is_err());
        assert_eq!(read("src/main.rs"), "// new");
        assert!(root.join("assets/lib/a.png").is_file());
    }

    #[test]
    fn references_in_assets_stay_if_the_settings_say_so() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        fs::create_dir(root.join("assets")).unwrap();
        fs::write(root.join("assets/a.png"), b"image").unwrap();
        let model = root.join("assets/ship.gltf");
        fs::write(&model, r#"{"images":[{"uri":"a.png"}]}"#).unwrap();
        fs::write(
            root.join(PROJECT_FILE),
            "(update_references: (assets: false))",
        )
        .unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, &root);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<SceneDocuments>()
            .insert_resource(ProjectRoot(root.clone()));
        let world = app.world();
        let prepare = |to: Option<&str>| {
            let context = AssetChangeContext::capture(world).unwrap();
            let change = ("a.png".into(), to.map(RootPath::from));
            context.prepare(&[change]).unwrap()
        };
        assert!(prepare(None).blocked);
        let change = prepare(Some("b.png"));
        assert_eq!(change.models, std::slice::from_ref(&model));
        change.commit(world).unwrap();
        assert!(root.join("assets/b.png").is_file());
        assert!(fs::read_to_string(&model).unwrap().contains("a.png"));
    }

    #[test]
    fn unreadable_scene_blocks_only_assets_it_may_mention() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir_all(&assets).unwrap();
        fs::write(assets.join("free.png"), b"free").unwrap();
        fs::write(assets.join("used.png"), b"used").unwrap();
        let broken = assets.join("broken.bsn");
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
                .prepare(&[(path.into(), None)])
        };
        assert!(prepare("used.png").is_err());
        let deletion = prepare("free.png").unwrap();
        assert_eq!(deletion.unreadable, [broken.canonicalize().unwrap()]);
        deletion.commit(world).unwrap();
        assert!(!assets.join("free.png").exists());
        assert!(assets.join("used.png").exists());
    }

    #[test]
    fn deleted_files_go_to_the_trash_from_their_places() {
        let project = tempfile::tempdir().unwrap();
        let root = project.path().canonicalize().unwrap();
        let assets = root.join("assets");
        fs::create_dir_all(assets.join("props/inner")).unwrap();
        for file in ["a.png", "a.png.meta", "props/b.png", "props/inner/c.png"] {
            fs::write(assets.join(file), file).unwrap();
        }
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, &root);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_resource::<SceneDocuments>()
            .insert_resource(ProjectRoot(root.clone()));
        let world = app.world();
        let prepare = |paths: &[&str]| {
            let changes: Vec<_> = paths.iter().map(|path| ((*path).into(), None)).collect();
            let context = AssetChangeContext::capture(world).unwrap();
            context.prepare(&changes).unwrap()
        };
        let thrown = std::cell::RefCell::new(Vec::new());
        // Takes files until there is this number of them.
        let trash = |limit: usize| {
            let thrown = &thrown;
            move |path: &Path| {
                if thrown.borrow().len() == limit {
                    return Err("full".to_owned());
                }
                assert!(path.exists());
                if path.is_dir() {
                    fs::remove_dir_all(path).unwrap();
                } else {
                    fs::remove_file(path).unwrap();
                }
                thrown.borrow_mut().push(path.to_owned());
                Ok(())
            }
        };

        // The trash takes nothing, so all stays.
        let error = prepare(&["a.png", "props"]).commit_to_trash(world, &trash(0));
        let error = error.unwrap_err();
        assert!(error.is::<TrashError>(), "{error}");
        for file in ["a.png", "a.png.meta", "props/b.png", "props/inner/c.png"] {
            assert_eq!(fs::read_to_string(assets.join(file)).unwrap(), file);
        }

        // It takes only the folder, which goes as one. The error says what is where.
        let error = prepare(&["a.png", "props"]).commit_to_trash(world, &trash(1));
        let error = error.unwrap_err();
        assert!(!error.is::<TrashError>());
        assert_eq!(thrown.take(), [assets.join("props")]);
        let error = error.to_string();
        let (gone, left) = error.split_once("Still there:").unwrap();
        assert!(gone.contains("Already in the trash:") && gone.contains("props"));
        assert!(left.contains("a.png") && !left.contains("props"));
        assert!(assets.join("a.png").exists());

        // Settings go with their file.
        let deletion = prepare(&["a.png"]);
        deletion.commit_to_trash(world, &trash(9)).unwrap();
        let mut files = thrown.take();
        files.sort();
        assert_eq!(files, [assets.join("a.png"), assets.join("a.png.meta")]);

        // Nothing that came after the question is deleted without one.
        fs::create_dir(assets.join("late")).unwrap();
        fs::write(assets.join("late/a.png"), "").unwrap();
        let deletion = prepare(&["late"]);
        fs::write(assets.join("late/new.png"), "").unwrap();
        assert!(deletion.commit_to_trash(world, &trash(9)).is_err());
        assert!(assets.join("late/new.png").exists());
        assert!(assets.join("late/a.png").exists());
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
        assert!(commit_files(staged, &[], &Roots::default(), || Ok(())).is_err());
        assert!(!destination.exists());
        assert_eq!(fs::read(document).unwrap(), b"old reference");
        assert_eq!(fs::read(source).unwrap(), b"external edit");
    }

    #[test]
    fn folders_move_with_everything_that_refers_to_them() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        let write = |path: &str, text: &str| {
            let path = assets.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let read = |path: &str| fs::read_to_string(assets.join(path)).unwrap();
        let empty = r#"(resources: {}, entities: {})"#;
        write("old/ship.gltf", r#"{"images":[{"uri":"tex/hull.png"}]}"#);
        write("old/tex/hull.png", "hull");
        write("old/tex/hull.png.meta", "settings");
        write("old/start.bsn", empty);
        write("spare.png", "spare");
        fs::create_dir(assets.join("old/empty")).unwrap();
        fs::create_dir(assets.join("parts")).unwrap();
        let wall = r#"(base_color_texture: Some(Path("project://old/tex/hull.png")))"#;
        write("wall.mat", wall);
        write("wreck.gltf", r#"{"images":[{"uri":"old/tex/hull.png"}]}"#);
        let settings = project.path().join(PROJECT_FILE);
        fs::write(
            &settings,
            r#"(startup_scene: Some("assets/old/start.bsn"))"#,
        )
        .unwrap();

        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
        ))
        .init_asset::<Image>()
        .init_asset::<StandardMaterial>()
        .register_asset_reflect::<Image>()
        .register_asset_reflect::<StandardMaterial>()
        .init_resource::<SceneDocuments>()
        .insert_resource(ProjectRoot(project.path().into()));
        bevy_editor_runtime::material::register(&mut app);
        let world = app.world();
        let prepare = |changes: &[(&str, Option<&str>)]| {
            let changes: Vec<_> = changes
                .iter()
                .map(|&(from, to)| (from.into(), to.map(RootPath::from)))
                .collect();
            AssetChangeContext::capture(world)
                .unwrap()
                .prepare(&changes)
        };
        assert!(prepare(&[("old", Some("old/tex/old"))]).is_err());
        assert!(prepare(&[("old", Some("parts"))]).is_err());
        assert!(
            prepare(&[
                ("spare.png", Some("x.png")),
                ("old/tex/hull.png", Some("x.png"))
            ])
            .is_err()
        );
        assert!(prepare(&[("old", None)]).unwrap().commit(world).is_err());

        // A failure at the last step puts everything back.
        let plan =
            prepare(&[("old", Some("new")), ("spare.png", Some("parts/spare.png"))]).unwrap();
        write("parts/spare.png", "in the way");
        assert!(plan.commit(world).is_err());
        assert_eq!(read("wall.mat"), wall);
        assert_eq!(read("old/tex/hull.png"), "hull");
        assert!(!assets.join("new").exists());
        fs::remove_file(assets.join("parts/spare.png")).unwrap();

        let plan = prepare(&[
            ("old", Some("new")),
            // Already part of the folder.
            ("old/tex/hull.png", Some("hull.png")),
            ("spare.png", Some("parts/spare.png")),
        ])
        .unwrap();
        assert_eq!(plan.file_count(), 4);
        plan.commit(world).unwrap();
        assert!(!assets.join("old").exists() && assets.join("new/empty").is_dir());
        assert_eq!(read("new/tex/hull.png.meta"), "settings");
        assert_eq!(read("parts/spare.png"), "spare");
        // Files that moved together keep their relative paths.
        assert_eq!(
            read("new/ship.gltf"),
            r#"{"images":[{"uri":"tex/hull.png"}]}"#
        );
        assert!(read("wall.mat").contains("project://new/tex/hull.png"));
        assert!(read("wreck.gltf").contains("new/tex/hull.png"));
        let startup = ProjectSettings::load(project.path()).unwrap().startup_scene;
        assert_eq!(startup, Some("assets/new/start.bsn".into()));

        prepare(&[("parts", None)]).unwrap().commit(world).unwrap();
        assert!(!assets.join("parts").exists());
        let left = fs::read_dir(&assets).unwrap().flatten();
        assert!(
            left.map(|entry| entry.file_name())
                .all(|name| !name.to_string_lossy().starts_with('.'))
        );
    }

    #[test]
    fn files_of_every_asset_folder_can_change_and_move_to_another_one() {
        let project = tempfile::tempdir().unwrap();
        let write = |path: &str, text: &str| {
            let path = project.path().join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let read = |path: &str| fs::read_to_string(project.path().join(path)).unwrap();
        write("art/tex/hull.png", "hull");
        write("art/tex/hull.png.meta", "settings");
        write("art/ship.gltf", r#"{"images":[{"uri":"tex/hull.png"}]}"#);
        write(
            "assets/wall.mat",
            r#"(base_color_texture: Some(Path("art://tex/hull.png")))"#,
        );
        let mut settings = ProjectSettings::default();
        let roots = [("art", "art"), ("deep", "art/deep"), ("gone", "gone")];
        let roots = roots.map(|(name, path)| (name.into(), path.into()));
        settings.asset_roots.extend(roots);
        write("art/deep/a.png", "a");

        let mut app = App::new();
        crate::project::register_asset_sources(&mut app, project.path(), &settings);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>()
            .init_resource::<SceneDocuments>()
            .insert_resource(settings)
            .insert_resource(ProjectRoot(project.path().into()));
        bevy_editor_runtime::material::register(&mut app);
        let world = app.world();
        let prepare = |from: &str, to: Option<&str>| {
            AssetChangeContext::capture(world)
                .unwrap()
                .prepare(&[(from.into(), to.map(RootPath::from))])
        };
        let change = |from: &str, to: Option<&str>| prepare(from, to)?.commit(world);

        change("art://tex/hull.png", Some("art://tex/skin.png")).unwrap();
        assert!(read("assets/wall.mat").contains("art://tex/skin.png"));
        assert!(read("art/ship.gltf").contains("\"tex/skin.png\""));

        // The model keeps finding its texture, whichever of them moves.
        change("art://tex/skin.png", Some("project://skin.png")).unwrap();
        assert_eq!(read("assets/skin.png.meta"), "settings");
        assert!(read("assets/wall.mat").contains("project://skin.png"));
        assert!(read("art/ship.gltf").contains("\"project://skin.png\""));
        change("art://ship.gltf", Some("project://ship.gltf")).unwrap();
        assert!(read("assets/ship.gltf").contains("project://skin.png"));
        let uses = AssetUses::scan(world).unwrap()().unwrap();
        assert_eq!(uses.of(&"skin.png".into()).len(), 2);
        // The inner asset folder counts.
        assert!(uses.unused().contains(&"deep://a.png".into()));

        // Moving or deleting an asset folder would break the settings.
        change("art://deep", Some("art://shallow")).unwrap_err();
        change("art://deep", None).unwrap_err();
        change("other://a.png", None).unwrap_err();
        change("project://skin.png", None).unwrap_err();
        change("art://tex", None).unwrap();
        assert!(!project.path().join("art/tex").exists());
        let left = fs::read_dir(project.path().join("art")).unwrap().flatten();
        assert_eq!(left.count(), 1);
    }
}
