//! The browser's directory snapshot, indexed on Bevy's I/O task pool.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant, SystemTime},
};

use bevy::{
    asset::{
        AssetPath,
        io::{ErasedAssetReader, embedded::EMBEDDED},
    },
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready, futures_lite::StreamExt},
};

use bevy_editor_runtime::processing::Processing;

use crate::{ProjectRoot, project::PROJECT_ASSET_SOURCE, project_assets::RootPath};

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::ui) enum Source {
    Project,
    Embedded,
    Named(String),
}

impl Source {
    pub(super) fn from_name(name: &str) -> Self {
        match name {
            PROJECT_ASSET_SOURCE => Self::Project,
            EMBEDDED => Self::Embedded,
            name => Self::Named(name.into()),
        }
    }

    /// The start of asset paths.
    fn name(&self) -> &str {
        match self {
            Self::Project => PROJECT_ASSET_SOURCE,
            Self::Embedded => EMBEDDED,
            Self::Named(name) => name,
        }
    }
}

#[derive(Clone, Debug, Default, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(in crate::ui) enum Folder {
    #[default]
    Sources,
    Asset(Source, PathBuf),
}

impl From<RootPath> for Folder {
    fn from(folder: RootPath) -> Self {
        Self::Asset(Source::from_name(&folder.root), folder.path)
    }
}

/// How a folder is written in a file: `project://models`.
impl std::fmt::Display for Folder {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Sources => Ok(()),
            Self::Asset(source, path) => {
                let path = crate::project_assets::asset_path(path);
                write!(formatter, "{}://{path}", source.name())
            }
        }
    }
}

impl Folder {
    /// Reads what `Display` writes.
    pub(super) fn parse(text: &str) -> Self {
        match text.split_once("://") {
            Some((source, path)) => Self::Asset(Source::from_name(source), path.into()),
            None => Self::Sources,
        }
    }

    pub(super) fn project() -> Self {
        Self::Asset(Source::Project, PathBuf::new())
    }

    pub(super) fn is_embedded(&self) -> bool {
        matches!(self, Self::Asset(Source::Embedded, _))
    }

    /// Whether this is an asset folder itself, not a folder in one.
    pub(super) fn is_root(&self) -> bool {
        matches!(self, Self::Asset(_, path) if path.as_os_str().is_empty())
    }

    /// Whether another folder is this one, or is in it.
    pub(super) fn contains(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Sources, _) => true,
            (Self::Asset(source, path), Self::Asset(other, inside)) => {
                source == other && inside.starts_with(path)
            }
            _ => false,
        }
    }

    pub(in crate::ui) fn name(&self) -> String {
        match self {
            Self::Sources => "Assets".into(),
            Self::Asset(source, path) => path.file_name().map_or_else(
                || source.name().to_owned(),
                |name| name.to_string_lossy().into_owned(),
            ),
        }
    }

    /// The place of a folder that can be changed: one that is not embedded in the editor.
    pub(in crate::ui) fn editable(&self) -> Option<RootPath> {
        match self {
            Self::Sources | Self::Asset(Source::Embedded, _) => None,
            Self::Asset(source, path) => Some(RootPath::new(source.name(), path.clone())),
        }
    }

    pub(super) fn parent(&self) -> Option<Self> {
        match self {
            Self::Sources => None,
            Self::Asset(source, path) => Some(path.parent().map_or(Self::Sources, |parent| {
                Self::Asset(source.clone(), parent.into())
            })),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(super) struct Entry {
    pub(super) name: String,
    pub(super) kind: EntryKind,
}

#[derive(Clone, PartialEq, Eq)]
pub(super) enum EntryKind {
    Folder(Folder),
    File(AssetPath<'static>),
}

impl Entry {
    fn directory(folder: Folder) -> Self {
        Self {
            name: folder.name(),
            kind: EntryKind::Folder(folder),
        }
    }

    fn file(path: PathBuf, source: &str) -> Self {
        Self {
            name: path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned(),
            kind: EntryKind::File(
                crate::project_assets::asset_path(path).with_source(source.to_owned()),
            ),
        }
    }

    pub(super) fn folder(&self) -> Option<&Folder> {
        match &self.kind {
            EntryKind::Folder(folder) => Some(folder),
            EntryKind::File(_) => None,
        }
    }

    pub(super) fn asset_path(&self) -> Option<&AssetPath<'static>> {
        match &self.kind {
            EntryKind::Folder(_) => None,
            EntryKind::File(path) => Some(path),
        }
    }

    fn sort_key(&self) -> (bool, &str, &Path) {
        let path = match &self.kind {
            EntryKind::Folder(Folder::Asset(_, path)) => path,
            EntryKind::Folder(Folder::Sources) => Path::new(""),
            EntryKind::File(path) => path.path(),
        };
        (self.folder().is_none(), &self.name, path)
    }
}

#[derive(Clone, Default, Resource, PartialEq, Eq)]
pub(in crate::ui) struct Catalog(pub(super) BTreeMap<Folder, Result<Vec<Entry>, &'static str>>);

impl Catalog {
    pub(super) fn contains_file(&self, path: &AssetPath) -> bool {
        let Some(source) = path.source().as_str().map(Source::from_name) else {
            return false;
        };
        let Some(parent) = path.path().parent() else {
            return false;
        };
        self.0
            .get(&Folder::Asset(source, parent.into()))
            .and_then(|listing| listing.as_ref().ok())
            .is_some_and(|entries| {
                entries
                    .iter()
                    .any(|entry| matches!(&entry.kind, EntryKind::File(file) if file == path))
            })
    }
}

/// Set after the editor has changed files itself, to show them at once.
#[derive(Resource, Default)]
pub(in crate::ui) struct Rescan(pub bool);

#[derive(Default)]
pub(super) struct Scan {
    project_assets: BTreeMap<Source, PathBuf>,
    next: Option<Instant>,
    full_scan: Option<Instant>,
    task: Option<Task<(Catalog, Snapshots)>>,
    snapshots: Snapshots,
    initialized: bool,
}

type Snapshots = BTreeMap<Source, Snapshot>;

#[derive(Clone, Default)]
struct Snapshot {
    files: BTreeMap<PathBuf, (SystemTime, u64)>,
    folders: BTreeMap<PathBuf, (SystemTime, Vec<PathBuf>)>,
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(super) fn refresh_catalog(
    project: Option<Res<ProjectRoot>>,
    settings: Option<Res<crate::project::ProjectSettings>>,
    server: Res<AssetServer>,
    mut scan: Local<Scan>,
    mut catalog: ResMut<Catalog>,
    mut thumbnails: ResMut<super::Thumbnails>,
    processing: Option<Res<Processing>>,
    mut rescan: ResMut<Rescan>,
    mut commands: Commands,
) {
    for path in processing
        .iter()
        .flat_map(|processing| processing.take_changed())
    {
        reload(&server, &mut thumbnails, &path);
    }
    let project_assets = match (project.as_deref(), settings.as_deref()) {
        (Some(root), Some(settings)) => settings
            .asset_roots
            .iter()
            .map(|(source, folder)| (Source::from_name(source), root.0.join(&folder.path)))
            .collect(),
        (Some(root), None) => [(Source::Project, root.assets(None))].into(),
        (None, _) => BTreeMap::new(),
    };
    if project_assets != scan.project_assets {
        scan.project_assets = project_assets;
        scan.task = None;
        scan.next = None;
        scan.snapshots.clear();
        scan.full_scan = None;
        scan.initialized = false;
    }
    if let Some((result, snapshots)) = scan.task.as_mut().and_then(check_ready) {
        if scan.initialized {
            for (source, snapshot) in &snapshots {
                let Some(old) = scan.snapshots.get(source) else {
                    continue;
                };
                let changed: BTreeSet<_> = snapshot
                    .files
                    .iter()
                    .filter(|(file, stamp)| old.files.get(*file) != Some(*stamp))
                    .map(|(file, _)| source_path(file))
                    .chain(
                        old.files
                            .keys()
                            .filter(|file| !snapshot.files.contains_key(*file))
                            .map(|file| source_path(file)),
                    )
                    .collect();
                for file in changed {
                    let path = crate::project_assets::asset_path(file.clone())
                        .with_source(source.name().to_owned());
                    // An asset that is processed first is loaded again when that is done.
                    if (processing.as_ref())
                        .is_some_and(|processing| processing.file_changed(&path))
                    {
                        continue;
                    }
                    if snapshot.files.contains_key(&file) {
                        // Errors of the renderer do not name the shader.
                        if file
                            .extension()
                            .is_some_and(|ext| ext == "wgsl" || ext == "wesl")
                        {
                            let line = format!("INFO Reloading shader {}", file.display());
                            commands.queue(move |world: &mut World| {
                                crate::console::append_log(world, &line);
                            });
                        }
                        reload(&server, &mut thumbnails, &path);
                    } else {
                        super::reload_asset_inspection(&server, &path);
                        thumbnails.file_changed(&path);
                    }
                }
            }
        }
        scan.initialized = true;
        scan.snapshots = snapshots;
        catalog.set_if_neq(result);
        scan.task = None;
    }
    let now = Instant::now();
    // A scan that runs already may have passed the folder before the change.
    if scan.task.is_none() && std::mem::take(&mut rescan.bypass_change_detection().0) {
        scan.next = None;
    }
    if scan.task.is_none() && scan.next.is_none_or(|next| now >= next) {
        let project_assets = scan.project_assets.clone();
        let server = server.clone();
        let full = scan.full_scan.is_none_or(|deadline| now >= deadline);
        let previous = (!full).then(|| (catalog.clone(), scan.snapshots.clone()));
        scan.task = Some(IoTaskPool::get().spawn(build_catalog(project_assets, server, previous)));
        if full {
            scan.full_scan = Some(now + Duration::from_secs(30));
        }
        scan.next = Some(now + Duration::from_secs(1));
    }
}

fn reload(server: &AssetServer, thumbnails: &mut super::Thumbnails, path: &AssetPath<'static>) {
    server.reload(path.clone());
    // Code of the game loads the same files without naming a source.
    if path.source().as_str() == Some(PROJECT_ASSET_SOURCE) {
        server.reload(crate::project_assets::asset_path(path.path()));
    }
    super::reload_asset_inspection(server, path);
    thumbnails.file_changed(path);
}

fn source_path(file: &Path) -> PathBuf {
    if file.extension().is_some_and(|ext| ext == "meta") {
        file.with_extension("")
    } else {
        file.to_owned()
    }
}

async fn build_catalog(
    project_assets: BTreeMap<Source, PathBuf>,
    server: AssetServer,
    previous: Option<(Catalog, Snapshots)>,
) -> (Catalog, Snapshots) {
    let mut snapshots = Snapshots::new();
    let mut catalog = Catalog::default();
    let project = Folder::project();
    let embedded = Folder::Asset(Source::Embedded, PathBuf::new());
    let mut sources = vec![Entry::directory(project.clone())];
    if !project_assets.contains_key(&Source::Project) {
        catalog.0.insert(project, Err("No project is open"));
    }
    for (source, root) in project_assets {
        if source != Source::Project {
            sources.push(Entry::directory(Folder::Asset(
                source.clone(),
                PathBuf::new(),
            )));
        }
        let mut snapshot = Snapshot::default();
        let previous = previous
            .as_ref()
            .and_then(|(catalog, old)| old.get(&source).map(|snapshot| (catalog, snapshot)));
        scan_project(&root, &source, &mut catalog, &mut snapshot, previous);
        snapshots.insert(source, snapshot);
    }
    sources.push(Entry::directory(embedded.clone()));
    catalog.0.insert(Folder::Sources, Ok(sources));
    if let Some((previous, _)) = previous {
        catalog.0.extend(
            previous
                .0
                .into_iter()
                .filter(|(folder, _)| matches!(folder, Folder::Asset(Source::Embedded, _))),
        );
    } else if let Ok(source) = server.get_source(EMBEDDED) {
        scan_embedded(source.reader(), &mut catalog).await;
    } else {
        catalog
            .0
            .insert(embedded, Err("Embedded asset source unavailable"));
    }
    (catalog, snapshots)
}

fn scan_project(
    root: &Path,
    source: &Source,
    catalog: &mut Catalog,
    snapshot: &mut Snapshot,
    previous: Option<(&Catalog, &Snapshot)>,
) {
    let mut pending = vec![PathBuf::new()];
    while let Some(path) = pending.pop() {
        let folder = Folder::Asset(source.clone(), path.clone());
        let directory = root.join(&path);
        let modified = fs::symlink_metadata(&directory)
            .ok()
            .filter(|metadata| metadata.is_dir())
            .and_then(|metadata| metadata.modified().ok());
        if let Some((old_catalog, old_snapshot)) = previous
            && let Some((stamp, files)) = old_snapshot.folders.get(&path)
            && Some(*stamp) == modified
            && let Some(Ok(entries)) = old_catalog.0.get(&folder)
        {
            pending.extend(entries.iter().filter_map(|entry| match entry.folder() {
                Some(Folder::Asset(_, path)) => Some(path.clone()),
                _ => None,
            }));
            for file in files {
                stamp_file(root, file, snapshot);
            }
            snapshot.folders.insert(path, (*stamp, files.clone()));
            catalog.0.insert(folder, Ok(entries.clone()));
            continue;
        }
        let children = match fs::read_dir(directory) {
            Ok(children) => children,
            Err(error) => {
                let message = if error.kind() == std::io::ErrorKind::NotFound {
                    "Folder does not exist"
                } else {
                    "Cannot read folder"
                };
                catalog.0.insert(folder, Err(message));
                continue;
            }
        };
        let mut entries = Vec::new();
        let mut files = Vec::new();
        for child in children.flatten() {
            let Ok(kind) = child.file_type() else {
                continue;
            };
            let name = child.file_name();
            if name.to_string_lossy().starts_with(".bevy-editor-asset-") {
                continue;
            }
            if kind.is_dir() {
                let path = path.join(name);
                entries.push(Entry::directory(Folder::Asset(
                    source.clone(),
                    path.clone(),
                )));
                pending.push(path);
            } else if kind.is_file() {
                let file = path.join(name);
                stamp_file(root, &file, snapshot);
                files.push(file.clone());
                if file.extension().is_none_or(|ext| ext != "meta") {
                    entries.push(Entry::file(file, source.name()));
                }
            }
        }
        if let Some(modified) = modified {
            snapshot.folders.insert(path, (modified, files));
        }
        save_listing(folder, entries, catalog);
    }
}

fn stamp_file(root: &Path, file: &Path, snapshot: &mut Snapshot) {
    if let Ok(metadata) = fs::symlink_metadata(root.join(file))
        && metadata.is_file()
        && let Ok(modified) = metadata.modified()
    {
        snapshot
            .files
            .insert(file.to_owned(), (modified, metadata.len()));
    }
}

async fn scan_embedded(reader: &dyn ErasedAssetReader, catalog: &mut Catalog) {
    let mut pending = vec![PathBuf::new()];
    while let Some(path) = pending.pop() {
        let Ok(mut children) = reader.read_directory(&path).await else {
            catalog.0.insert(
                Folder::Asset(Source::Embedded, path),
                Err("Cannot read embedded folder"),
            );
            continue;
        };
        let mut entries = Vec::new();
        while let Some(child) = children.next().await {
            if child.file_name().is_none() || child == Path::new(crate::assets::FOLDER) {
                continue;
            }
            if reader.is_directory(&child).await == Ok(true) {
                entries.push(Entry::directory(Folder::Asset(
                    Source::Embedded,
                    child.clone(),
                )));
                pending.push(child);
            } else {
                entries.push(Entry::file(child, EMBEDDED));
            }
        }
        save_listing(Folder::Asset(Source::Embedded, path), entries, catalog);
    }
}

fn save_listing(folder: Folder, mut entries: Vec<Entry>, catalog: &mut Catalog) {
    entries.sort_by(|a, b| a.sort_key().cmp(&b.sort_key()));
    catalog.0.insert(folder, Ok(entries));
}
