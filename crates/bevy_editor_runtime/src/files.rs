//! Where a game finds its settings and assets: in folders, in `.pak` files next to the program, or
//! in the program itself. Paths are relative to the project in all of them.

use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet},
    fs::{self, File},
    io::{self, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Component, Path, PathBuf},
    sync::Arc,
};

use bevy::{
    asset::io::{
        AssetReader, AssetReaderError, AssetSourceBuilder, PathStream, Reader, SliceReader,
        VecReader,
    },
    prelude::*,
    tasks::futures_lite::stream,
};

use crate::project::{AssetRoot, PROJECT_FILE, ProjectSettings, is_other_project};

/// The files that an export with packed assets has. Others, such as a patch, can lie next to it.
pub const PACK_FILE: &str = "assets.pak";
const PACK_EXTENSION: &str = "pak";
const MAGIC: &[u8; 8] = b"BEVYPAK1";

#[cfg(embedded_pack)]
const EMBEDDED: Option<&[u8]> = Some(include_bytes!(env!("BEVY_EDITOR_EMBEDDED_PACK")));
#[cfg(not(embedded_pack))]
const EMBEDDED: Option<&[u8]> = None;

/// All places that a game reads files from. The first place that has a file wins.
#[derive(Clone)]
pub struct GameFiles(Arc<[Place]>);

enum Place {
    Folder(PathBuf),
    Pack(Pack),
}

impl GameFiles {
    /// The files of a project that is not exported.
    pub fn folder(root: &Path) -> Self {
        Self([Place::Folder(root.to_owned())].into())
    }

    /// The files of an exported game: packs, then the program, then the folder. The pack with the
    /// last name in the alphabet comes first, so a pack can replace files of another one.
    pub fn exported(folder: &Path) -> io::Result<Self> {
        Self::with_embedded(folder, EMBEDDED.map(PackData::Program))
    }

    /// The files of an exported game whose embedded assets are still in a file.
    pub fn exported_with(folder: &Path, embedded: Option<&Path>) -> io::Result<Self> {
        Self::with_embedded(folder, embedded.map(|path| PackData::File(path.to_owned())))
    }

    fn with_embedded(folder: &Path, embedded: Option<PackData>) -> io::Result<Self> {
        let mut places = Vec::new();
        for path in packs(folder)?.into_iter().rev() {
            places.push(Place::Pack(Pack::open(PackData::File(path))?));
        }
        if let Some(data) = embedded {
            places.push(Place::Pack(Pack::open(data)?));
        }
        places.push(Place::Folder(folder.to_owned()));
        Ok(Self(places.into()))
    }

    /// Whether a folder has the files of an exported game. The program itself may have them all.
    pub fn is_exported(folder: &Path) -> bool {
        folder.join(PROJECT_FILE).is_file() || packs(folder).is_ok_and(|packs| !packs.is_empty())
    }

    pub fn has_embedded() -> bool {
        EMBEDDED.is_some()
    }

    fn only_folder(&self) -> Option<&Path> {
        match &*self.0 {
            [Place::Folder(folder)] => Some(folder),
            _ => None,
        }
    }

    pub fn read(&self, path: &Path) -> io::Result<Cow<'static, [u8]>> {
        for place in &*self.0 {
            let found = match place {
                Place::Folder(folder) => match fs::read(folder.join(path)) {
                    Ok(bytes) => Some(bytes.into()),
                    Err(error) if is_missing(&error) => None,
                    Err(error) => return Err(error),
                },
                Place::Pack(pack) => pack.read(path)?,
            };
            if let Some(found) = found {
                return Ok(found);
            }
        }
        Err(io::ErrorKind::NotFound.into())
    }

    pub fn exists(&self, path: &Path) -> bool {
        self.0.iter().any(|place| match place {
            Place::Folder(folder) => folder.join(path).is_file(),
            Place::Pack(pack) => key(path).is_some_and(|key| pack.files.contains_key(&key)),
        })
    }

    /// Every file, except those in hidden folders, in build output and in other projects.
    pub fn list(&self) -> io::Result<BTreeSet<PathBuf>> {
        let mut found = BTreeSet::new();
        for place in &*self.0 {
            match place {
                Place::Folder(folder) => {
                    list_folder(folder, Path::new(""), &mut found)?;
                    // The files in packs are listed instead.
                    for pack in packs(folder)? {
                        found.remove(Path::new(pack.file_name().unwrap_or_default()));
                    }
                }
                Place::Pack(pack) => found.extend(pack.files.keys().map(PathBuf::from)),
            }
        }
        Ok(found)
    }

    /// The files and folders directly in a folder, or `None` if there is no such folder.
    fn children(&self, folder: &Path) -> io::Result<Option<BTreeSet<PathBuf>>> {
        let mut found = None;
        for place in &*self.0 {
            match place {
                Place::Folder(root) => {
                    let entries = match fs::read_dir(root.join(folder)) {
                        Ok(entries) => entries,
                        Err(error) if is_missing(&error) => continue,
                        Err(error) => return Err(error),
                    };
                    let found = found.get_or_insert_with(BTreeSet::new);
                    for entry in entries {
                        found.insert(folder.join(entry?.file_name()));
                    }
                }
                Place::Pack(pack) => {
                    let Some(mut prefix) = key(folder) else {
                        continue;
                    };
                    if !prefix.is_empty() {
                        prefix.push('/');
                    }
                    let inside = pack.files.range(prefix.clone()..);
                    for (path, _) in inside.take_while(|(path, _)| path.starts_with(&prefix)) {
                        let name = path[prefix.len()..].split('/').next().unwrap_or_default();
                        found
                            .get_or_insert_with(BTreeSet::new)
                            .insert(folder.join(name));
                    }
                }
            }
        }
        Ok(found)
    }

    /// Lets the asset server read the project's asset folders here. Call this before `AssetPlugin`
    /// is added.
    pub fn register_sources(&self, app: &mut App, settings: &ProjectSettings) {
        if let Some(folder) = self.only_folder() {
            return crate::project::register_asset_sources(app, folder, settings);
        }
        for (name, AssetRoot { path: root, .. }) in &settings.asset_roots {
            let source = || {
                let (files, root) = (self.clone(), root.clone());
                AssetSourceBuilder::new(move || {
                    Box::new(GameFilesReader {
                        files: files.clone(),
                        root: root.clone(),
                    })
                })
            };
            if name == crate::project::PROJECT_ASSET_SOURCE {
                app.register_asset_source(bevy::asset::io::AssetSourceId::Default, source());
            }
            app.register_asset_source(name.clone(), source());
        }
    }
}

fn is_missing(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
    )
}

fn packs(folder: &Path) -> io::Result<BTreeSet<PathBuf>> {
    let mut found = BTreeSet::new();
    for entry in fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == PACK_EXTENSION) && path.is_file() {
            found.insert(path);
        }
    }
    Ok(found)
}

fn list_folder(root: &Path, folder: &Path, found: &mut BTreeSet<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(root.join(folder))? {
        let entry = entry?;
        let name = entry.file_name();
        let path = folder.join(&name);
        let kind = entry.file_type()?;
        if kind.is_file() {
            found.insert(path);
        } else if kind.is_dir()
            && !name.to_string_lossy().starts_with('.')
            && name != "target"
            && !is_other_project(&entry.path())
        {
            list_folder(root, &path, found)?;
        }
    }
    Ok(())
}

/// The name of a file in a pack: with slashes, and without `.` and `..`.
fn key(path: &Path) -> Option<String> {
    let mut parts = Vec::new();
    for part in path.components() {
        match part {
            Component::Normal(part) => parts.push(part.to_str()?),
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    Some(parts.join("/"))
}

enum PackData {
    File(PathBuf),
    Program(&'static [u8]),
}

/// A pack is `MAGIC`, the length of the index, the index, and the contents of all files. The index
/// has the number of files, then for each the length of its name, the name, where its contents
/// start, and their length. Numbers are 64-bit little-endian.
struct Pack {
    data: PackData,
    /// The position in the pack and the length.
    files: BTreeMap<String, (u64, u64)>,
}

fn broken() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "This is not a complete pack")
}

fn number(reader: &mut impl Read) -> io::Result<u64> {
    let mut bytes = [0; 8];
    reader.read_exact(&mut bytes)?;
    Ok(u64::from_le_bytes(bytes))
}

impl Pack {
    fn open(data: PackData) -> io::Result<Self> {
        let (name, files) = match &data {
            PackData::File(path) => {
                let file = File::open(path)?;
                let size = file.metadata()?.len();
                (path.display().to_string(), Self::index(file, size))
            }
            PackData::Program(bytes) => (
                "the assets in the program".into(),
                Self::index(*bytes, bytes.len() as u64),
            ),
        };
        let files =
            files.map_err(|error| io::Error::new(error.kind(), format!("{name}: {error}")))?;
        Ok(Self { data, files })
    }

    fn index(mut data: impl Read, size: u64) -> io::Result<BTreeMap<String, (u64, u64)>> {
        let mut magic = [0; 8];
        data.read_exact(&mut magic)?;
        if &magic != MAGIC {
            return Err(broken());
        }
        let length = number(&mut data)?;
        let start = length.checked_add(16).ok_or_else(broken)?;
        // A damaged length must not reserve memory for more than the file has.
        if start > size {
            return Err(broken());
        }
        let mut index = Vec::new();
        data.take(length).read_to_end(&mut index)?;
        let mut index = index.as_slice();
        let mut files = BTreeMap::new();
        for _ in 0..number(&mut index)? {
            let length = usize::try_from(number(&mut index)?).map_err(|_| broken())?;
            let (name, rest) = index.split_at_checked(length).ok_or_else(broken)?;
            let name = str::from_utf8(name).map_err(|_| broken())?.to_owned();
            index = rest;
            let offset = number(&mut index)?.checked_add(start);
            let offset = offset.ok_or_else(broken)?;
            let length = number(&mut index)?;
            if offset.checked_add(length).is_none_or(|end| end > size) {
                return Err(broken());
            }
            files.insert(name, (offset, length));
        }
        Ok(files)
    }

    fn read(&self, path: &Path) -> io::Result<Option<Cow<'static, [u8]>>> {
        let Some(&(offset, length)) = key(path).and_then(|key| self.files.get(&key)) else {
            return Ok(None);
        };
        Ok(Some(match &self.data {
            PackData::File(pack) => {
                let mut file = File::open(pack)?;
                file.seek(SeekFrom::Start(offset))?;
                let mut bytes = Vec::with_capacity(length as usize);
                file.take(length).read_to_end(&mut bytes)?;
                if bytes.len() as u64 != length {
                    return Err(broken());
                }
                bytes.into()
            }
            // `open` checked that the range is inside.
            PackData::Program(bytes) => bytes[offset as usize..][..length as usize].into(),
        }))
    }
}

/// Packs files whose paths are relative to `root`.
pub fn write_pack<'a>(
    pack: &Path,
    root: &Path,
    files: impl IntoIterator<Item = &'a Path>,
) -> io::Result<()> {
    let mut entries = Vec::new();
    for path in files {
        let name = key(path).ok_or_else(|| {
            let text = format!("{} cannot be packed", path.display());
            io::Error::new(io::ErrorKind::InvalidInput, text)
        })?;
        entries.push((name, root.join(path)));
    }
    let mut index = Vec::new();
    let put = |number: u64| number.to_le_bytes();
    index.extend(put(entries.len() as u64));
    let mut offset = 0;
    for (name, path) in &entries {
        let length = path.metadata()?.len();
        index.extend(put(name.len() as u64));
        index.extend(name.as_bytes());
        index.extend(put(offset));
        index.extend(put(length));
        offset += length;
    }
    let mut writer = BufWriter::new(File::create(pack)?);
    writer.write_all(MAGIC)?;
    writer.write_all(&(index.len() as u64).to_le_bytes())?;
    writer.write_all(&index)?;
    for (_, path) in &entries {
        io::copy(&mut File::open(path)?, &mut writer)?;
    }
    writer.flush()
}

/// Reads one of the asset folders.
struct GameFilesReader {
    files: GameFiles,
    root: PathBuf,
}

impl GameFilesReader {
    fn open(&self, path: &Path) -> Result<Box<dyn Reader>, AssetReaderError> {
        match self.files.read(&self.root.join(path)) {
            Ok(Cow::Borrowed(bytes)) => Ok(Box::new(SliceReader::new(bytes))),
            Ok(Cow::Owned(bytes)) => Ok(Box::new(VecReader::new(bytes))),
            Err(error) if is_missing(&error) => Err(AssetReaderError::NotFound(path.into())),
            Err(error) => Err(error.into()),
        }
    }
}

fn is_meta(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == "meta")
}

impl AssetReader for GameFilesReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.open(path)
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        let mut meta = path.as_os_str().to_owned();
        meta.push(".meta");
        self.open(Path::new(&meta))
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let found = self
            .files
            .children(&self.root.join(path))?
            .ok_or_else(|| AssetReaderError::NotFound(path.into()))?;
        let found: Vec<_> = found
            .into_iter()
            .filter(|path| !is_meta(path))
            .filter_map(|path| Some(path.strip_prefix(&self.root).ok()?.to_owned()))
            .collect();
        Ok(Box::new(stream::iter(found)))
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        Ok(self.files.children(&self.root.join(path))?.is_some())
    }
}

#[cfg(test)]
mod tests {
    use bevy::asset::LoadedFolder;

    use super::*;

    fn write(root: &Path, path: &str, text: &str) {
        let path = root.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn text(files: &GameFiles, path: &str) -> String {
        String::from_utf8(files.read(Path::new(path)).unwrap().into_owned()).unwrap()
    }

    #[test]
    fn packs_replace_embedded_and_loose_files() {
        let folder = tempfile::tempdir().unwrap();
        let game = folder.path().join("game");
        let pack = |to: &Path, files: &[(&str, &str)]| {
            let source = tempfile::tempdir().unwrap();
            for (path, text) in files {
                write(source.path(), path, text);
            }
            let paths = files.iter().map(|(path, _)| Path::new(path));
            write_pack(to, source.path(), paths).unwrap();
        };
        write(&game, "assets/a", "loose");
        write(&game, "assets/d", "loose");
        assert!(!GameFiles::is_exported(&game));
        let embedded = folder.path().join("embedded");
        pack(
            &embedded,
            &[("assets/a", "program"), ("assets/c", "program")],
        );
        pack(
            &game.join(PACK_FILE),
            &[
                ("assets/a", "pack"),
                ("assets/b/empty", ""),
                ("assets/b/x", "pack"),
            ],
        );
        pack(&game.join("patch.pak"), &[("assets/b/x", "patch")]);
        assert!(GameFiles::is_exported(&game));

        let files = GameFiles::exported_with(&game, Some(&embedded)).unwrap();
        assert_eq!(text(&files, "assets/a"), "pack");
        assert_eq!(text(&files, "assets/b/x"), "patch");
        assert_eq!(text(&files, "assets/b/../b/./empty"), "");
        assert_eq!(text(&files, "assets/c"), "program");
        assert_eq!(text(&files, "assets/d"), "loose");
        for path in ["assets", "assets/none", "../assets/a", "assets/a/b"] {
            assert!(!files.exists(Path::new(path)), "{path}");
            assert!(files.read(Path::new(path)).is_err(), "{path}");
        }
        let all = ["a", "b/empty", "b/x", "c", "d"].map(|path| Path::new("assets").join(path));
        assert_eq!(files.list().unwrap(), all.into());
        let children = files.children(Path::new("assets")).unwrap().unwrap();
        assert_eq!(children.len(), 4);
        assert!(files.children(Path::new("assets/none")).unwrap().is_none());
        assert!(files.children(Path::new("asse")).unwrap().is_none());

        // The program's own copy has the same format.
        let bytes: &'static [u8] = fs::read(&embedded).unwrap().leak();
        let program = Pack::open(PackData::Program(bytes)).unwrap();
        let found = program.read(Path::new("assets/c")).unwrap().unwrap();
        assert!(matches!(found, Cow::Borrowed(b"program")));
        // No damaged pack is read past its end.
        for length in 0..bytes.len() {
            assert!(Pack::open(PackData::Program(&bytes[..length])).is_err());
        }
    }

    #[derive(Asset, TypePath)]
    struct Text(String);

    #[derive(Default, TypePath)]
    struct TextLoader;

    impl bevy::asset::AssetLoader for TextLoader {
        type Asset = Text;
        type Settings = ();
        type Error = BevyError;

        async fn load(
            &self,
            reader: &mut dyn Reader,
            _: &(),
            _: &mut bevy::asset::LoadContext<'_>,
        ) -> Result<Text, BevyError> {
            let mut bytes = Vec::new();
            reader.read_to_end(&mut bytes).await?;
            Ok(Text(String::from_utf8(bytes)?))
        }

        fn extensions(&self) -> &[&str] {
            &["txt"]
        }
    }

    #[test]
    fn the_asset_server_reads_packs() {
        let folder = tempfile::tempdir().unwrap();
        let source = tempfile::tempdir().unwrap();
        write(source.path(), "assets/deep/a.txt", "a");
        write(source.path(), "assets/deep/b.txt", "b");
        let paths = ["assets/deep/a.txt", "assets/deep/b.txt"].map(Path::new);
        write_pack(&folder.path().join(PACK_FILE), source.path(), paths).unwrap();
        let files = GameFiles::exported(folder.path()).unwrap();
        let mut app = App::new();
        files.register_sources(&mut app, &ProjectSettings::default());
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Text>()
            .init_asset_loader::<TextLoader>();
        let server = app.world().resource::<AssetServer>().clone();
        let named: Handle<Text> = server.load("project://deep/a.txt");
        let default: Handle<Text> = server.load("deep/b.txt");
        let all: Handle<LoadedFolder> = server.load_folder("deep");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while !(server.is_loaded(&named)
            && server.is_loaded(&default)
            && server.is_loaded_with_dependencies(&all))
        {
            assert!(std::time::Instant::now() < deadline);
            assert!(!server.load_state(&named).is_failed());
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        app.update();
        let texts = app.world().resource::<Assets<Text>>();
        assert_eq!(texts.get(&named).unwrap().0, "a");
        assert_eq!(texts.get(&default).unwrap().0, "b");
        let folders = app.world().resource::<Assets<LoadedFolder>>();
        assert_eq!(folders.get(&all).unwrap().handles.len(), 2);
    }
}
