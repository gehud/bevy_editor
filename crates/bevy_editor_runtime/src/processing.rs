//! Runs Bevy's asset processor for the files of a project that need it: those whose `.meta` file
//! names a processor, and those whose extension has a default processor.
//!
//! Exported games contain the results, and not this module.

use std::{
    collections::{BTreeMap, BTreeSet, HashMap},
    fs::{self, File, TryLockError},
    io,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use bevy::{
    asset::{
        AssetPath,
        io::{
            AssetReader, AssetReaderError, AssetSourceBuilder, AssetSourceEvent, AssetSourceId,
            AssetWatcher, AssetWriter, AssetWriterError, ErasedAssetReader, ErasedAssetWriter,
            PathStream, Reader, VecReader, Writer,
            file::{FileAssetReader, FileAssetWriter},
        },
        meta::{AssetActionMinimal, AssetMetaMinimal, ProcessedInfoMinimal},
        processor::{AssetProcessor, FileTransactionLogFactory, ProcessStatus, ProcessorState},
    },
    ecs::system::RunSystemOnce,
    prelude::*,
    tasks::{
        IoTaskPool, block_on,
        futures_lite::{StreamExt, stream},
    },
};

use crate::{
    imported::{IMPORTED_FOLDER, ImportedReader, development_folder, results_of, sidecar},
    project::{PROJECT_ASSET_SOURCE, ProjectResult, ProjectSettings},
    texture::{TextureProcessor, TextureSettings},
};

/// Change this when `TextureProcessor` gives other results. All files are then processed again.
const VERSION: &str = "1";

/// The name of an asset root, and a path in it.
type Key = (String, PathBuf);

/// Tells the processor about a file in one asset root.
type SendEvent = Box<dyn Fn(AssetSourceEvent) + Send>;

/// The asset processor of the project. Absent if the project does not process assets, or if another
/// program does.
#[derive(Resource, Clone)]
pub struct Processing(Arc<Shared>);

struct Shared {
    project: PathBuf,
    /// The assets folders, relative to the project.
    roots: BTreeMap<String, PathBuf>,
    /// The folder with the results.
    folder: PathBuf,
    /// Other programs cannot process into the same folder while this is open.
    _lock: File,
    processor: OnceLock<AssetProcessor>,
    /// Import settings for files that have none for the processor. Paths are relative to the project.
    automatic: RwLock<HashMap<PathBuf, Vec<u8>>>,
    events: Mutex<HashMap<String, SendEvent>>,
    last_event: Mutex<Option<Instant>>,
    /// The files with a result, and the files that were read to make it.
    results: Mutex<BTreeMap<Key, Vec<AssetPath<'static>>>>,
    /// Whether all files were looked at once.
    started: AtomicBool,
    /// Results that changed since then.
    changed: Mutex<BTreeSet<Key>>,
}

fn lock<T>(value: &Mutex<T>) -> MutexGuard<'_, T> {
    value.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Names the root of a path. The default source is the project's assets folder.
fn key(path: &AssetPath) -> Key {
    let root = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
    (root.to_owned(), path.path().to_owned())
}

impl Processing {
    /// Prepares the asset sources of a project. Add `AssetPlugin` with [`Self::asset_plugin`] next,
    /// and then call [`Self::connect`]. Returns `None` if another program processes the assets into
    /// the same folder.
    pub fn new(
        app: &mut App,
        project: &Path,
        settings: &ProjectSettings,
        folder: &Path,
    ) -> io::Result<Option<Self>> {
        let Some(lock) = open_folder(project, folder)? else {
            return Ok(None);
        };
        let roots: BTreeMap<_, _> = settings
            .asset_roots
            .iter()
            .map(|(name, root)| (name.clone(), root.path.clone()))
            .collect();
        let mut results = BTreeMap::new();
        for root in roots.keys() {
            find_results(
                &results_of(folder, root),
                Path::new(""),
                &mut |path, meta| {
                    results.insert((root.clone(), path), read_dependencies(&meta));
                },
            )?;
        }
        let shared = Arc::new(Shared {
            project: project.to_owned(),
            roots,
            folder: folder.to_owned(),
            _lock: lock,
            processor: OnceLock::new(),
            automatic: default(),
            events: default(),
            last_event: default(),
            results: Mutex::new(results),
            started: AtomicBool::new(false),
            changed: default(),
        });
        for (name, path) in &shared.roots {
            let assets = project.join(path);
            app.register_asset_source(name.clone(), source(&shared, name, &assets));
        }
        let assets = project.join(&shared.roots[PROJECT_ASSET_SOURCE]);
        let default = shared.clone();
        app.register_asset_source(
            AssetSourceId::Default,
            AssetSourceBuilder::new(move || Box::new(FileAssetReader::new(&assets)))
                .with_processed_reader(move || Box::new(DefaultReader(default.clone()))),
        );
        Ok(Some(Self(shared)))
    }

    /// The results for development. They are shared by the editor and the game.
    pub fn for_development(
        app: &mut App,
        project: &Path,
        settings: &ProjectSettings,
    ) -> io::Result<Option<Self>> {
        Self::new(app, project, settings, &development_folder(project))
    }

    pub fn asset_plugin() -> AssetPlugin {
        AssetPlugin {
            mode: AssetMode::Processed,
            use_asset_processor_override: Some(true),
            watch_for_changes_override: Some(false),
            ..default()
        }
    }

    /// Call this after `AssetPlugin` is added, and before anything loads assets.
    pub fn connect(self, app: &mut App) {
        let processor = app.world().resource::<AssetProcessor>().clone();
        let log = FileTransactionLogFactory {
            file_path: self.0.folder.join("log"),
        };
        if let Err(error) = processor.data().set_log_factory(Box::new(log)) {
            error!("{error}");
        }
        let shared = self.0.clone();
        let data = processor.data().clone();
        IoTaskPool::get()
            .spawn(async move {
                data.wait_until_finished().await;
                shared.started.store(true, Ordering::Release);
            })
            .detach();
        let _ = self.0.processor.set(processor);
        app.register_asset_processor(TextureProcessor)
            .insert_resource(self);
    }

    /// Compresses textures that have no processor of their own. Paths are relative to the project.
    pub fn compress(&self, textures: impl IntoIterator<Item = (PathBuf, TextureSettings)>) {
        let textures = textures
            .into_iter()
            .map(|(path, settings)| (path, settings.meta()))
            .collect();
        *(self.0.automatic.write()).unwrap_or_else(PoisonError::into_inner) = textures;
    }

    /// Processes everything now, in an app that does not run.
    pub fn run(&self, world: &mut World) -> ProjectResult<()> {
        world
            .run_system_once(AssetProcessor::start)
            .map_err(|error| error.to_string())?;
        if let Some(processor) = self.0.processor.get() {
            block_on(processor.data().wait_until_finished());
        }
        Ok(())
    }

    /// The result for a file, whose path is relative to the project. `None` if the file needs no
    /// processing. Waits until the file is processed.
    pub fn result(&self, file: &Path) -> Option<Result<PathBuf, String>> {
        let (root, path) = self.0.roots.iter().find_map(|(name, folder)| {
            let path = file.strip_prefix(folder).ok()?;
            self.0.is_processed(name, path).then_some((name, path))
        })?;
        let asset = AssetPath::from_path_buf(path.to_owned()).with_source(root.clone());
        let processor = self.0.processor.get()?;
        Some(
            match block_on(processor.data().wait_until_processed(asset)) {
                ProcessStatus::Processed => Ok(results_of(&self.0.folder, root).join(path)),
                _ => Err(format!("{} could not be processed.", file.display())),
            },
        )
    }

    /// Tells the processor that a file was added, changed or removed. Returns whether the asset has
    /// to be loaded again later, when [`Self::take_changed`] returns it, instead of now.
    pub fn file_changed(&self, asset: &AssetPath) -> bool {
        let file = key(asset);
        let Some(folder) = self.0.roots.get(&file.0) else {
            return false;
        };
        let exists = self.0.project.join(folder).join(&file.1).is_file();
        if exists && self.0.is_processed(&file.0, &file.1) {
            self.0.send(&file, AssetSourceEvent::ModifiedAsset);
            return true;
        }
        let had_result = lock(&self.0.results).contains_key(&file);
        if had_result {
            self.0.send(&file, AssetSourceEvent::RemovedAsset);
        }
        self.0.process_users(&file, |_| true);
        had_result
    }

    /// The assets whose result changed since the last call.
    pub fn take_changed(&self) -> Vec<AssetPath<'static>> {
        std::mem::take(&mut *lock(&self.0.changed))
            .into_iter()
            .map(|(root, path)| AssetPath::from_path_buf(path).with_source(root))
            .collect()
    }

    /// Whether files are waiting to be processed.
    pub fn is_busy(&self) -> bool {
        // The processor takes a moment to notice an event.
        let waits = lock(&self.0.last_event)
            .is_some_and(|event| event.elapsed() < Duration::from_millis(250));
        waits
            || (self.0.processor.get()).is_some_and(|processor| {
                block_on(processor.get_state()) != ProcessorState::Finished
            })
    }

    /// Processes files that changed since their result was made, without waiting for the editor to
    /// notice the change.
    pub fn find_changes(&self) {
        let modified = |path: &Path| fs::metadata(path).and_then(|file| file.modified()).ok();
        for (root, folder) in &self.0.roots {
            let assets = self.0.project.join(folder);
            let results = results_of(&self.0.folder, root);
            let mut changed = Vec::new();
            find_files(&assets, Path::new(""), &mut |path| {
                if !self.0.is_processed(root, &path) {
                    return;
                }
                let file = assets.join(&path);
                let newest = modified(&file).max(modified(&sidecar(&file)));
                if modified(&results.join(sidecar(&path))) < newest {
                    changed.push((root.clone(), path));
                }
            });
            for file in changed {
                self.0.send(&file, AssetSourceEvent::ModifiedAsset);
            }
        }
    }

    /// Makes all results again, for example after the code of a processor changed.
    pub fn restart(&self) -> io::Result<()> {
        let export = export_folder(&self.0.project);
        if export.is_dir()
            && let Some(_lock) = open_folder(&self.0.project, &export)?
        {
            clear_folder(&export)?;
        }
        let files: Vec<Key> = lock(&self.0.results).keys().cloned().collect();
        for file in &files {
            self.0.send(file, AssetSourceEvent::RemovedAsset);
            self.0.send(file, AssetSourceEvent::ModifiedAsset);
        }
        // Files that could not be processed before have no result.
        self.find_changes();
        Ok(())
    }
}

/// The results for exported games, which also have textures that only the export compresses.
pub fn export_folder(project: &Path) -> PathBuf {
    project.join(IMPORTED_FOLDER).join("export")
}

/// Returns `None` if another program uses the folder.
fn open_folder(project: &Path, folder: &Path) -> io::Result<Option<File>> {
    fs::create_dir_all(folder)?;
    let ignore = project.join(IMPORTED_FOLDER).join(".gitignore");
    if folder.starts_with(project.join(IMPORTED_FOLDER)) && !ignore.exists() {
        fs::write(ignore, "# Made from the files in the assets folders.\n*\n")?;
    }
    let lock = File::create(folder.join("lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(TryLockError::WouldBlock) => return Ok(None),
        Err(TryLockError::Error(error)) => return Err(error),
    }
    let version = folder.join("version");
    if fs::read_to_string(&version).ok().as_deref() != Some(VERSION) {
        clear_folder(folder)?;
        fs::write(version, VERSION)?;
    }
    remove_folder(&folder.join("unfinished"))?;
    Ok(Some(lock))
}

fn clear_folder(folder: &Path) -> io::Result<()> {
    remove_folder(&folder.join("files"))?;
    ignore_missing(fs::remove_file(folder.join("log")))
}

fn remove_folder(folder: &Path) -> io::Result<()> {
    ignore_missing(fs::remove_dir_all(folder))
}

fn ignore_missing(result: io::Result<()>) -> io::Result<()> {
    match result {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Calls `found` for every file below a folder, except hidden ones and import settings. Folders that
/// cannot be read are left out.
fn find_files(root: &Path, folder: &Path, found: &mut dyn FnMut(PathBuf)) {
    let Ok(entries) = fs::read_dir(root.join(folder)) else {
        return;
    };
    for entry in entries.flatten() {
        let path = folder.join(entry.file_name());
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if entry.path().is_dir() {
            find_files(root, &path, found);
        } else if path.extension().is_none_or(|extension| extension != "meta") {
            found(path);
        }
    }
}

fn find_results(
    root: &Path,
    folder: &Path,
    found: &mut dyn FnMut(PathBuf, Vec<u8>),
) -> io::Result<()> {
    let mut files = Vec::new();
    find_files(root, folder, &mut |path| files.push(path));
    for path in files {
        match fs::read(root.join(sidecar(&path))) {
            Ok(meta) => found(path, meta),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// The files that were read to make a result.
fn read_dependencies(meta: &[u8]) -> Vec<AssetPath<'static>> {
    ron::de::from_bytes::<ProcessedInfoMinimal>(meta)
        .ok()
        .and_then(|meta| meta.processed_info)
        .map(|info| {
            let files = info.process_dependencies.into_iter();
            files
                .map(|file| file.path.without_label().into_owned())
                .collect()
        })
        .unwrap_or_default()
}

impl Shared {
    fn has_default_processor(&self, path: &Path) -> bool {
        self.processor.get().is_some_and(|processor| {
            AssetPath::from_path(path)
                .get_full_extension()
                .is_some_and(|extension| processor.get_default_processor(extension).is_some())
        })
    }

    /// The import settings that the project does not have in a file.
    fn automatic_settings(&self, root: &str, path: &Path) -> Option<Vec<u8>> {
        let file = self.roots.get(root)?.join(path);
        let automatic = self
            .automatic
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        automatic.get(&file).cloned()
    }

    fn is_processed(&self, root: &str, path: &Path) -> bool {
        let Some(folder) = self.roots.get(root) else {
            return false;
        };
        match fs::read(self.project.join(folder).join(sidecar(path))) {
            Ok(meta) => match ron::de::from_bytes::<AssetMetaMinimal>(&meta) {
                Ok(meta) => match meta.asset {
                    AssetActionMinimal::Process { .. } => true,
                    AssetActionMinimal::Load { .. } => {
                        self.automatic_settings(root, path).is_some()
                    }
                    AssetActionMinimal::Ignore => false,
                },
                // Loading the asset reports the problem.
                Err(_) => false,
            },
            Err(_) => {
                self.has_default_processor(path) || self.automatic_settings(root, path).is_some()
            }
        }
    }

    /// The settings to use in place of those in the file.
    fn replaced_settings(&self, root: &str, path: &Path) -> Option<Vec<u8>> {
        let settings = self.automatic_settings(root, path)?;
        let folder = self.roots.get(root)?;
        let own = match fs::read(self.project.join(folder).join(sidecar(path))) {
            Ok(meta) => ron::de::from_bytes::<AssetMetaMinimal>(&meta)
                .is_ok_and(|meta| matches!(meta.asset, AssetActionMinimal::Process { .. })),
            Err(_) => self.has_default_processor(path),
        };
        (!own).then_some(settings)
    }

    fn send(&self, file: &Key, event: fn(PathBuf) -> AssetSourceEvent) {
        *lock(&self.last_event) = Some(Instant::now());
        if let Some(send) = lock(&self.events).get(&file.0) {
            send(event(file.1.clone()));
        }
    }

    /// Processes the files again that were made with the help of another one.
    fn process_users(&self, file: &Key, uses: impl Fn(&AssetPath) -> bool) {
        let users: Vec<Key> = lock(&self.results)
            .iter()
            .filter(|(user, files)| {
                *user != file && files.iter().any(|path| uses(path) && key(path) == *file)
            })
            .map(|(user, _)| user.clone())
            .collect();
        for user in users {
            self.send(&user, AssetSourceEvent::ModifiedAsset);
        }
    }

    fn result_changed(&self, file: Key) {
        if self.started.load(Ordering::Acquire) {
            // Bevy does this itself for paths that name their source.
            self.process_users(&file, |path| path.source() == &AssetSourceId::Default);
            lock(&self.changed).insert(file);
        }
    }
}

fn source(shared: &Arc<Shared>, name: &str, assets: &Path) -> AssetSourceBuilder {
    let results = results_of(&shared.folder, name);
    let watched = (shared.clone(), name.to_owned());
    let written = (shared.clone(), name.to_owned(), results.clone());
    let read = (shared.clone(), name.to_owned(), assets.to_owned());
    let assets = assets.to_owned();
    AssetSourceBuilder::new(move || {
        let (shared, root, assets) = read.clone();
        let files = FileAssetReader::new(assets);
        Box::new(SourceReader {
            shared,
            root,
            files,
        })
    })
    .with_watcher(move |sender| {
        let (shared, root) = &watched;
        let send = move |event| {
            // Fails only when the app ends.
            let _ = sender.try_send(event);
        };
        lock(&shared.events).insert(root.clone(), Box::new(send));
        Some(Box::new(Watcher))
    })
    .with_processed_reader(move || Box::new(ImportedReader::new(&assets, &results)))
    .with_processed_writer(move |_| {
        let (shared, root, results) = written.clone();
        let unfinished = shared.folder.join("unfinished").join(&root);
        Some(Box::new(ResultWriter {
            unfinished: FileAssetWriter::new(&unfinished, false),
            files: FileAssetWriter::new(&results, false),
            unfinished_folder: unfinished,
            results,
            shared,
            root,
        }) as Box<dyn ErasedAssetWriter>)
    })
}

/// The editor finds changed files itself, and calls `Processing::file_changed`.
struct Watcher;

impl AssetWatcher for Watcher {}

/// Shows the processor only the files that need it.
struct SourceReader {
    shared: Arc<Shared>,
    root: String,
    files: FileAssetReader,
}

impl AssetReader for SourceReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        AssetReader::read(&self.files, path).await
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let reader: Box<dyn Reader> = match self.shared.replaced_settings(&self.root, path) {
            Some(settings) => Box::new(VecReader::new(settings)),
            None => ErasedAssetReader::read_meta(&self.files, path).await?,
        };
        Ok(reader)
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let mut entries = match AssetReader::read_directory(&self.files, path).await {
            Ok(entries) => entries,
            // The project can have no assets folder yet. The processor would stop at an error, and
            // all assets would wait for it. `ImportedReader` reports other errors.
            Err(_) => return Ok(Box::new(stream::empty())),
        };
        let mut found = Vec::new();
        while let Some(entry) = entries.next().await {
            let is_folder = AssetReader::is_directory(&self.files, &entry).await;
            if is_folder.unwrap_or(false) || self.shared.is_processed(&self.root, &entry) {
                found.push(entry);
            }
        }
        Ok(Box::new(stream::iter(found)))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let is_folder = AssetReader::is_directory(&self.files, path).await;
        Ok(path == Path::new("") || is_folder.unwrap_or(false))
    }
}

/// Paths without a source are those of the project's assets folder.
struct DefaultReader(Arc<Shared>);

impl DefaultReader {
    fn project(&self) -> Result<&dyn ErasedAssetReader, AssetReaderError> {
        let missing = |error: String| AssetReaderError::Io(io::Error::other(error).into());
        self.0
            .processor
            .get()
            .ok_or_else(|| missing("The asset processor has not started".into()))?
            .get_source(PROJECT_ASSET_SOURCE)
            .map_err(|error| missing(error.to_string()))?
            .processed_reader()
            .map_err(|error| missing(error.to_string()))
    }
}

impl AssetReader for DefaultReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.project()?.read(path).await
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.project()?.read_meta(path).await
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        self.project()?.read_directory(path).await
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        self.project()?.is_directory(path).await
    }
}

/// Puts results in their place only when they are complete, because games read them at any time.
struct ResultWriter {
    shared: Arc<Shared>,
    root: String,
    unfinished: FileAssetWriter,
    unfinished_folder: PathBuf,
    files: FileAssetWriter,
    results: PathBuf,
}

impl ResultWriter {
    fn finish(&self, path: &Path, meta: &[u8]) -> io::Result<()> {
        let settings = self.unfinished_folder.join(sidecar(path));
        fs::write(&settings, meta)?;
        let result = self.results.join(path);
        if let Some(folder) = result.parent() {
            fs::create_dir_all(folder)?;
        }
        fs::rename(self.unfinished_folder.join(path), &result)?;
        fs::rename(settings, sidecar(&result))
    }
}

impl AssetWriter for ResultWriter {
    async fn write<'a>(&'a self, path: &'a Path) -> Result<Box<Writer>, AssetWriterError> {
        AssetWriter::write(&self.unfinished, path).await
    }

    async fn write_meta<'a>(&'a self, path: &'a Path) -> Result<Box<Writer>, AssetWriterError> {
        AssetWriter::write_meta(&self.files, path).await
    }

    async fn write_meta_bytes<'a>(
        &'a self,
        path: &'a Path,
        bytes: &'a [u8],
    ) -> Result<(), AssetWriterError> {
        self.finish(path, bytes)?;
        let file = (self.root.clone(), path.to_owned());
        lock(&self.shared.results).insert(file.clone(), read_dependencies(bytes));
        self.shared.result_changed(file);
        Ok(())
    }

    async fn remove<'a>(&'a self, path: &'a Path) -> Result<(), AssetWriterError> {
        Ok(ignore_missing(fs::remove_file(self.results.join(path)))?)
    }

    async fn remove_meta<'a>(&'a self, path: &'a Path) -> Result<(), AssetWriterError> {
        ignore_missing(fs::remove_file(self.results.join(sidecar(path))))?;
        let file = (self.root.clone(), path.to_owned());
        let existed = lock(&self.shared.results).remove(&file).is_some();
        // Without a result, an asset that has to be processed cannot be loaded.
        if existed && !self.shared.is_processed(&self.root, path) {
            self.shared.result_changed(file);
        }
        Ok(())
    }

    async fn rename<'a>(&'a self, old: &'a Path, new: &'a Path) -> Result<(), AssetWriterError> {
        AssetWriter::rename(&self.files, old, new).await
    }

    async fn rename_meta<'a>(
        &'a self,
        old: &'a Path,
        new: &'a Path,
    ) -> Result<(), AssetWriterError> {
        AssetWriter::rename_meta(&self.files, old, new).await
    }

    async fn create_directory<'a>(&'a self, path: &'a Path) -> Result<(), AssetWriterError> {
        AssetWriter::create_directory(&self.files, path).await
    }

    async fn remove_directory<'a>(&'a self, path: &'a Path) -> Result<(), AssetWriterError> {
        AssetWriter::remove_directory(&self.files, path).await
    }

    async fn remove_empty_directory<'a>(&'a self, path: &'a Path) -> Result<(), AssetWriterError> {
        AssetWriter::remove_empty_directory(&self.files, path).await
    }

    async fn remove_assets_in_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<(), AssetWriterError> {
        remove_folder(&self.results.join(path))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use bevy::{
        asset::{
            AssetLoader, LoadContext,
            processor::{Process, ProcessContext, ProcessError},
        },
        image::{CompressedImageFormats, ImageLoader, ImageLoaderSettings},
        render::render_resource::TextureFormat,
        tasks::futures_lite::AsyncWriteExt,
    };

    use super::*;

    #[derive(Asset, TypePath)]
    struct Words(String);

    #[derive(TypePath)]
    struct WordsLoader;

    impl AssetLoader for WordsLoader {
        type Asset = Words;
        type Settings = ();
        type Error = BevyError;

        async fn load(
            &self,
            reader: &mut dyn Reader,
            _: &(),
            context: &mut LoadContext<'_>,
        ) -> Result<Words, BevyError> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            let mut text = String::from_utf8(bytes)?;
            if let Some(path) = text.strip_prefix("include ").map(|path| path.to_owned()) {
                text = String::from_utf8(context.read_asset_bytes(path).await?)?;
            }
            Ok(Words(text))
        }

        fn extensions(&self) -> &[&str] {
            &["txt", "loud"]
        }
    }

    /// Makes the text of a file upper case.
    #[derive(TypePath)]
    struct Loud;

    impl Process for Loud {
        type Settings = ();
        type OutputLoader = WordsLoader;

        async fn process(
            &self,
            context: &mut ProcessContext<'_>,
            _: &(),
            writer: &mut Writer,
        ) -> Result<(), ProcessError> {
            let words = context.load_source_asset::<WordsLoader>(&()).await?;
            let Words(text) = words.get().unwrap();
            if text == "broken" {
                return Err(ProcessError::AssetSaveError("This is broken".into()));
            }
            let text = text.to_uppercase();
            writer.write_all(text.as_bytes()).await.unwrap();
            Ok(())
        }
    }

    struct Project {
        folder: tempfile::TempDir,
        app: App,
    }

    fn write(project: &Path, path: &str, bytes: impl AsRef<[u8]>) {
        let path = project.join("assets").join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    fn app(prepare: impl FnOnce(&mut App) -> Option<Processing>) -> App {
        let mut app = App::new();
        let processing = prepare(&mut app);
        app.add_plugins((
            MinimalPlugins,
            match processing {
                Some(_) => Processing::asset_plugin(),
                None => default(),
            },
        ));
        if let Some(processing) = processing {
            processing.connect(&mut app);
        }
        app.init_asset::<Words>()
            .register_asset_loader(WordsLoader)
            .register_asset_processor(Loud)
            .set_default_asset_processor::<Loud>("loud");
        app
    }

    impl Project {
        fn new(files: &[(&str, &str)]) -> Self {
            let folder = tempfile::tempdir().unwrap();
            for (path, text) in files {
                write(folder.path(), path, text);
            }
            let app =
                app(|app| Processing::for_development(app, folder.path(), &default()).unwrap());
            assert!(app.world().contains_resource::<Processing>());
            Self { folder, app }
        }

        fn processing(&self) -> Processing {
            self.app.world().resource::<Processing>().clone()
        }

        /// Loads the changed assets again, as the editor does.
        fn update(&mut self) {
            self.app.update();
            let server = self.app.world().resource::<AssetServer>();
            for path in self.processing().take_changed() {
                server.reload(path.clone());
                server.reload(path.with_source(AssetSourceId::Default));
            }
            std::thread::sleep(Duration::from_millis(5));
        }

        fn wait_until_done(&mut self) {
            let deadline = Instant::now() + Duration::from_secs(20);
            while self.processing().is_busy() {
                assert!(Instant::now() < deadline);
                self.update();
            }
        }

        fn wait_for(&mut self, handle: &Handle<Words>, text: &str) {
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                self.update();
                let words = self.app.world().resource::<Assets<Words>>().get(handle);
                let found = words.map(|words| words.0.as_str());
                if found == Some(text) {
                    return;
                }
                assert!(Instant::now() < deadline, "{found:?} instead of {text}");
            }
        }

        fn load(&self, path: &str) -> Handle<Words> {
            self.app
                .world()
                .resource::<AssetServer>()
                .load(path.to_owned())
        }

        fn change(&self, path: &str, text: &str) -> bool {
            write(self.folder.path(), path, text);
            self.file_changed(path)
        }

        fn file_changed(&self, path: &str) -> bool {
            let path = AssetPath::from(path.to_owned()).with_source(PROJECT_ASSET_SOURCE);
            self.processing().file_changed(&path)
        }

        fn results(&self) -> Vec<String> {
            let folder = results_of(&development_folder(self.folder.path()), "project");
            let mut found = Vec::new();
            find_files(&folder, Path::new(""), &mut |path| {
                found.push(path.to_string_lossy().replace('\\', "/"));
            });
            found.sort();
            found
        }
    }

    const LOUD: &str =
        r#"(meta_format_version: "1.0", asset: Process(processor: "Loud", settings: ()))"#;

    #[test]
    fn only_files_that_need_it_are_processed() {
        let mut project = Project::new(&[
            ("plain.txt", "plain"),
            ("data.bin", "no loader"),
            ("deep/a.loud", "a"),
            ("b.txt", "b"),
            ("b.txt.meta", LOUD),
        ]);
        // These have no results, and cannot stop the processor.
        fs::create_dir(project.folder.path().join("assets/empty")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("nowhere", project.folder.path().join("assets/link.png"))
            .unwrap();
        for (path, text) in [
            ("project://plain.txt", "plain"),
            ("plain.txt", "plain"),
            ("project://deep/a.loud", "A"),
            ("deep/a.loud", "A"),
            ("project://b.txt", "B"),
        ] {
            let handle = project.load(path);
            project.wait_for(&handle, text);
        }
        assert_eq!(project.results(), ["b.txt", "deep/a.loud"]);
        let ignore = project.folder.path().join("imported_assets/.gitignore");
        assert!(fs::read_to_string(ignore).unwrap().contains('*'));

        // New files load at once, before the editor notices them.
        write(project.folder.path(), "new.txt", "new");
        let new = project.load("project://new.txt");
        project.wait_for(&new, "new");

        // A game that the editor starts reads the same results, and makes none.
        let folder = project.folder.path();
        let mut game = app(|app| {
            let settings = ProjectSettings::default();
            let processing = Processing::for_development(app, folder, &settings).unwrap();
            assert!(processing.is_none());
            crate::project::register_asset_sources(app, folder, &settings);
            None
        });
        let server = game.world().resource::<AssetServer>().clone();
        let handles = ["b.txt", "project://plain.txt"].map(|path| server.load::<Words>(path));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !handles.iter().all(|handle| server.is_loaded(handle)) {
            assert!(Instant::now() < deadline);
            game.update();
            std::thread::sleep(Duration::from_millis(5));
        }
        let words = game.world().resource::<Assets<Words>>();
        let found = handles.map(|handle| words.get(&handle).unwrap().0.as_str());
        assert_eq!(found, ["B", "plain"]);
    }

    #[test]
    fn changes_reach_the_results_and_the_files_made_from_them() {
        let mut project = Project::new(&[
            ("a.loud", "a"),
            ("part.txt", "part"),
            ("whole.loud", "include part.txt"),
            ("c.txt", "c"),
        ]);
        let [a, whole, c] = ["a.loud", "whole.loud", "c.txt"]
            .map(|path| project.load(&format!("project://{path}")));
        project.wait_for(&a, "A");
        project.wait_for(&whole, "PART");
        project.wait_for(&c, "c");
        project.wait_until_done();

        assert!(project.change("a.loud", "aa"));
        assert!(project.processing().is_busy());
        project.wait_for(&a, "AA");
        // The file itself is not processed, but another one contains it.
        assert!(!project.change("part.txt", "other"));
        project.wait_for(&whole, "OTHER");

        // Turning processing on and off for a file. The editor reports the asset, not its settings.
        write(project.folder.path(), "c.txt.meta", LOUD);
        assert!(project.file_changed("c.txt"));
        project.wait_for(&c, "C");
        fs::remove_file(project.folder.path().join("assets/c.txt.meta")).unwrap();
        assert!(project.file_changed("c.txt"));
        project.wait_for(&c, "c");
        assert_eq!(project.results(), ["a.loud", "whole.loud"]);

        // A change that nobody reported.
        std::thread::sleep(Duration::from_millis(20));
        write(project.folder.path(), "a.loud", "unseen");
        project.processing().find_changes();
        project.wait_for(&a, "UNSEEN");

        // A file that cannot be processed keeps its last result.
        assert!(project.change("a.loud", "broken"));
        project.wait_until_done();
        project.wait_for(&a, "UNSEEN");
        assert!(project.change("a.loud", "fixed"));
        project.wait_for(&a, "FIXED");

        let result =
            results_of(&development_folder(project.folder.path()), "project").join("a.loud");
        fs::write(&result, "old").unwrap();
        project.processing().restart().unwrap();
        project.wait_until_done();
        assert_eq!(fs::read_to_string(result).unwrap(), "FIXED");
    }

    #[test]
    fn textures_are_compressed_for_an_export() {
        const NAMES: [&str; 4] = ["color.png", "normal.png", "odd.png", "never.png"];

        let folder = tempfile::tempdir().unwrap();
        write(folder.path(), "broken.loud", "broken");
        write(folder.path(), "fine.loud", "fine");
        for (name, size) in NAMES.into_iter().zip([64, 32, 30, 64]) {
            let mut bytes = Cursor::new(Vec::new());
            image::RgbaImage::from_pixel(size, size, image::Rgba([200, 100, 50, 255]))
                .write_to(&mut bytes, image::ImageFormat::Png)
                .unwrap();
            write(folder.path(), name, bytes.into_inner());
        }
        let never = TextureSettings {
            compress: false,
            ..default()
        };
        write(folder.path(), "never.png.meta", never.meta());
        let mut app = app(|app| {
            let export = export_folder(folder.path());
            Processing::new(app, folder.path(), &default(), &export).unwrap()
        });
        app.add_plugins(ImagePlugin::default())
            .register_asset_loader(ImageLoader::new(CompressedImageFormats::BC));
        let processing = app.world().resource::<Processing>().clone();
        processing.compress(NAMES.map(|name| {
            let settings = TextureSettings {
                loader: ImageLoaderSettings {
                    is_srgb: name != "normal.png",
                    ..default()
                },
                ..default()
            };
            (Path::new("assets").join(name), settings)
        }));
        processing.run(app.world_mut()).unwrap();
        let result = |path: &str| processing.result(Path::new(path));
        assert!(result("assets/broken.loud").unwrap().is_err());
        let fine = result("assets/fine.loud").unwrap().unwrap();
        assert_eq!(fs::read_to_string(fine).unwrap(), "FINE");
        assert!(result("assets/none.png").is_none());

        let server = app.world().resource::<AssetServer>().clone();
        let handles = NAMES.map(|path| server.load::<Image>(path));
        let deadline = Instant::now() + Duration::from_secs(20);
        while !handles.iter().all(|handle| server.is_loaded(handle)) {
            assert!(Instant::now() < deadline);
            app.world_mut().run_schedule(PreUpdate);
            std::thread::sleep(Duration::from_millis(5));
        }
        app.world_mut().run_schedule(PostUpdate);
        app.world_mut().run_schedule(PreUpdate);
        let images = app.world().resource::<Assets<Image>>();
        let found = handles.map(|handle| {
            let texture = &images.get(&handle).unwrap().texture_descriptor;
            (texture.format, texture.size.width, texture.mip_level_count)
        });
        assert_eq!(
            found,
            [
                (TextureFormat::Bc7RgbaUnormSrgb, 64, 7),
                (TextureFormat::Bc7RgbaUnorm, 32, 6),
                (TextureFormat::Rgba8UnormSrgb, 30, 1),
                (TextureFormat::Rgba8UnormSrgb, 64, 1),
            ]
        );
    }
}
