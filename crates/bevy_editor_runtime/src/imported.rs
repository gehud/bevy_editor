//! Reads the results of the asset processor.
//!
//! Bevy's asset processor converts files as their `.meta` files say. The results go to a folder of
//! their own, under the same paths. Files that need no processing have no result there, and are read
//! from the assets folder.

use std::{
    collections::BTreeSet,
    path::{Path, PathBuf},
};

use bevy::{
    asset::io::{
        AssetReader, AssetReaderError, AssetSourceBuilder, ErasedAssetReader, PathStream, Reader,
        file::FileAssetReader,
    },
    prelude::*,
    tasks::futures_lite::{StreamExt, stream},
};

/// The folder of the project with all results.
pub const IMPORTED_FOLDER: &str = "imported_assets";

/// The results that the editor and the game use during development.
pub fn development_folder(project: &Path) -> PathBuf {
    project.join(IMPORTED_FOLDER).join("development")
}

/// The results for the files of an asset root, in a folder with results.
pub(crate) fn results_of(folder: &Path, root: &str) -> PathBuf {
    folder.join("files").join(root)
}

pub(crate) fn sidecar(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(".meta");
    name.into()
}

/// Reads the result of a file if there is one, and else the file itself.
pub(crate) struct ImportedReader {
    results: PathBuf,
    result_reader: FileAssetReader,
    source_reader: FileAssetReader,
}

impl ImportedReader {
    pub fn new(assets: &Path, results: &Path) -> Self {
        Self {
            results: results.to_owned(),
            result_reader: FileAssetReader::new(results),
            source_reader: FileAssetReader::new(assets),
        }
    }

    fn reader(&self, path: &Path) -> &dyn ErasedAssetReader {
        // The import settings are written last.
        if self.results.join(sidecar(path)).is_file() {
            &self.result_reader
        } else {
            &self.source_reader
        }
    }
}

impl AssetReader for ImportedReader {
    async fn read<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.reader(path).read(path).await
    }

    async fn read_meta<'a>(&'a self, path: &'a Path) -> Result<impl Reader + 'a, AssetReaderError> {
        self.reader(path).read_meta(path).await
    }

    async fn read_directory<'a>(
        &'a self,
        path: &'a Path,
    ) -> Result<Box<PathStream>, AssetReaderError> {
        let mut found = BTreeSet::new();
        let mut exists = path == Path::new("");
        let readers: [&dyn ErasedAssetReader; 2] = [&self.source_reader, &self.result_reader];
        for reader in readers {
            match reader.read_directory(path).await {
                Ok(mut files) => {
                    exists = true;
                    while let Some(file) = files.next().await {
                        found.insert(file);
                    }
                }
                Err(AssetReaderError::NotFound(_)) => {}
                // The asset processor would stop at an error, and all assets would wait for it.
                Err(error) => {
                    exists = true;
                    error!("Could not read the folder {}: {error}", path.display());
                }
            }
        }
        if exists {
            Ok(Box::new(stream::iter(found)))
        } else {
            Err(AssetReaderError::NotFound(path.into()))
        }
    }

    async fn is_directory<'a>(&'a self, path: &'a Path) -> Result<bool, AssetReaderError> {
        let source = AssetReader::is_directory(&self.source_reader, path).await;
        let result = AssetReader::is_directory(&self.result_reader, path).await;
        // A link to a file that does not exist is an error, but not a folder.
        Ok(path == Path::new("") || matches!(source, Ok(true)) || matches!(result, Ok(true)))
    }
}

/// A source with the results that another program makes, such as the editor for the game.
pub(crate) fn source(assets: PathBuf, results: PathBuf) -> AssetSourceBuilder {
    AssetSourceBuilder::new(move || Box::new(ImportedReader::new(&assets, &results)))
}
