//! Searches over all asset folders, by name and by type.

use std::{any::TypeId, collections::HashMap, path::Path};

use bevy::{prelude::*, reflect::TypeRegistry};
use bevy_editor_runtime::asset_file::AssetFile;

use super::{
    catalog::{Catalog, Entry, Folder},
    inspection::Inspections,
    items::{Item, Key},
};

/// What the search field says, and where to search.
#[derive(Clone, Default, PartialEq)]
pub(super) struct Search {
    pub text: String,
    /// The folder to search in. `None` searches all of them.
    pub scope: Option<Folder>,
}

impl Search {
    pub(super) fn is_empty(&self) -> bool {
        self.text.trim().is_empty()
    }

    pub(super) fn query(&self) -> Query {
        Query::parse(&self.text)
    }
}

/// The start of a word that names a type: `t:Material`.
const TYPE: &str = "t:";

/// The types in the menu of the search field, with the names of their Rust types. Types of the
/// project follow after them.
pub(super) const TYPES: [(&str, &str); 9] = [
    ("Folder", "Folder"),
    ("Scene", "DynamicWorld"),
    ("Model", "Gltf"),
    ("Material", "StandardMaterial"),
    ("Mesh", "Mesh"),
    ("Image", "Image"),
    ("Audio", "AudioSource"),
    ("Font", "Font"),
    ("Shader", "Shader"),
];

/// The words of a search, in lowercase.
#[derive(Debug, Default, PartialEq)]
pub(super) struct Query {
    /// A name has to contain all of these.
    words: Vec<String>,
    /// An asset has to be of one of these Rust types.
    types: Vec<String>,
}

impl Query {
    fn parse(text: &str) -> Self {
        let mut query = Self::default();
        for word in text.to_lowercase().split_whitespace() {
            match word.strip_prefix(TYPE) {
                // The name is still being typed.
                Some("") => {}
                Some(name) => {
                    let known = TYPES
                        .iter()
                        .find(|(shown, _)| shown.eq_ignore_ascii_case(name));
                    let name = known.map_or(name.to_owned(), |(_, name)| name.to_lowercase());
                    query.types.push(name);
                }
                None => query.words.push(word.to_owned()),
            }
        }
        query
    }

    fn has_name(&self, name: &str) -> bool {
        let name = name.to_lowercase();
        self.words.iter().all(|word| name.contains(word))
    }

    fn has_type(&self, name: &str) -> bool {
        self.types
            .iter()
            .any(|other| other.eq_ignore_ascii_case(name))
    }

    pub(super) fn has_types(&self) -> bool {
        !self.types.is_empty()
    }

    /// Whether a type of the menu is searched for.
    pub(super) fn asks_for(&self, rust_name: &str) -> bool {
        self.has_type(rust_name)
    }
}

/// Adds a type to the text of a search, or takes it out.
pub(super) fn toggle_type(text: &str, shown: &str) -> String {
    let word = format!("{TYPE}{shown}");
    let is_it = |other: &&str| other.eq_ignore_ascii_case(&word);
    let found = text.split_whitespace().any(|other| is_it(&other));
    let mut words: Vec<_> = text
        .split_whitespace()
        .filter(|word| !is_it(word))
        .collect();
    if !found {
        words.push(&word);
    }
    words.join(" ")
}

/// The types that files load as, where the extension tells.
#[derive(Default)]
pub(super) struct FileTypes(HashMap<&'static str, String>);

impl FileTypes {
    pub(super) fn read(registry: &TypeRegistry) -> Self {
        let mut types: HashMap<_, _> = [
            ("DynamicWorld", &["bsn"][..]),
            (
                "Image",
                &[
                    "png", "jpg", "jpeg", "webp", "bmp", "tga", "ktx2", "dds", "gif", "hdr", "exr",
                    "basis", "qoi", "tif", "tiff", "ico", "pnm", "ff",
                ],
            ),
            ("AudioSource", &["ogg", "oga", "spx", "wav", "mp3", "flac"]),
            ("Font", &["ttf", "otf"]),
            (
                "Shader",
                &["wgsl", "wesl", "glsl", "vert", "frag", "comp", "spv"],
            ),
            ("SvgFile", &["svg"]),
        ]
        .into_iter()
        .flat_map(|(name, extensions)| extensions.iter().map(move |ext| (*ext, name.to_owned())))
        .collect();
        for registration in registry.iter() {
            if let Some(file) = registration.data::<AssetFile>() {
                // The type of a file that an asset is made from is another one than that of the asset.
                let name = match registry.get_type_info(file.asset_type) {
                    Some(info) => info.type_path_table().short_path(),
                    None if file.asset_type == TypeId::of::<Mesh>() => "Mesh",
                    None => registration.type_info().type_path_table().short_path(),
                };
                types.insert(file.extension, name.to_owned());
            }
        }
        Self(types)
    }

    fn of(&self, path: &Path) -> Option<&str> {
        let name = path.file_name()?.to_str()?;
        // Extensions can have several parts, such as `.anim.ron`.
        name.match_indices('.').find_map(|(dot, _)| {
            let extension = name[dot + 1..].to_lowercase();
            self.0.get(extension.as_str()).map(String::as_str)
        })
    }
}

/// How many files are loaded at the same time to see what is in them.
const LOADING: usize = 16;

/// What was found, and whether files are still being read that may belong to it.
#[derive(Default)]
pub(super) struct Found {
    pub items: Vec<Item>,
    pub reading: bool,
}

/// Finds files and folders, and assets inside of files when a type is given.
pub(super) fn find(
    search: &Search,
    hide_embedded: bool,
    catalog: &Catalog,
    types: &FileTypes,
    inspections: &mut Inspections,
) -> Found {
    let query = search.query();
    let mut found = Found::default();
    let mut loading = 0;
    let mut entries: Vec<&Entry> = catalog
        .0
        .iter()
        .filter(|(folder, _)| **folder != Folder::Sources)
        .filter(|(folder, _)| !(hide_embedded && folder.is_embedded()))
        .filter(|(folder, _)| (search.scope.as_ref()).is_none_or(|scope| scope.contains(folder)))
        .filter_map(|(_, entries)| entries.as_ref().ok())
        .flatten()
        .collect();
    entries.sort_by_cached_key(|entry| (entry.folder().is_none(), entry.name.to_lowercase()));
    for entry in entries {
        let named = query.has_name(&entry.name);
        if query.types.is_empty() {
            if named {
                found.items.push(Item::new(entry));
            }
            continue;
        }
        let Some(path) = entry.asset_path() else {
            if named && query.has_type("Folder") {
                found.items.push(Item::new(entry));
            }
            continue;
        };
        if let Some(name) = types.of(path.path()) {
            if named && query.has_type(name) {
                found.items.push(Item::new(entry));
            }
            continue;
        }
        // Only loading it tells what it is, and what else is in it.
        if loading >= LOADING && !inspections.is_known(path) {
            found.reading = true;
            continue;
        }
        let Some(details) = inspections.get(path) else {
            if inspections.pending(path) {
                loading += 1;
                found.reading = true;
            }
            continue;
        };
        if named && query.has_type(details.root_type) {
            found.items.push(Item::new(entry));
        }
        for (label, kind, _) in &details.labels {
            if query.has_type(kind) && query.has_name(&format!("{}#{label}", entry.name)) {
                let path = path.clone().with_label(label.clone());
                found.items.push(Item {
                    kind: Some(kind),
                    ..Item::named(format!("#{label}"), Key::Asset(path))
                });
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_has_words_and_types() {
        let query = Query::parse("  Crate t:Material t:Weapon big t:");
        assert_eq!(query.words, ["crate", "big"]);
        assert_eq!(query.types, ["standardmaterial", "weapon"]);
        assert!(query.has_name("Big Crate.material"));
        assert!(!query.has_name("crate.material"));
        assert!(query.asks_for("StandardMaterial"));
        assert!(query.has_type("Weapon"));
        assert!(!query.has_type("Mesh"));
    }

    #[test]
    fn types_are_added_to_the_text_and_removed() {
        assert_eq!(toggle_type("crate", "Mesh"), "crate t:Mesh");
        assert_eq!(
            toggle_type("t:mesh crate  t:Image", "Mesh"),
            "crate t:Image"
        );
        assert_eq!(toggle_type("t:Mesh", "Mesh"), "");
    }

    #[test]
    fn extensions_tell_the_type_of_most_files() {
        let types = FileTypes::read(&TypeRegistry::new());
        assert_eq!(types.of(Path::new("a/Crate.PNG")), Some("Image"));
        assert_eq!(types.of(Path::new("v1.2.bsn")), Some("DynamicWorld"));
        assert_eq!(types.of(Path::new("ship.glb")), None);
        assert_eq!(types.of(Path::new("LICENSE")), None);
    }
}
