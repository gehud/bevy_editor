//! What the two columns of the Assets panel list.

use std::collections::{BTreeSet, HashSet};

use bevy::{
    asset::{AssetPath, io::embedded::EMBEDDED},
    prelude::*,
};

use super::{
    AssetBrowserState, Layout,
    catalog::{Catalog, Entry, EntryKind, Folder},
    inspection::{FileLabels, Inspections},
};
use crate::project_assets::RootPath;

/// What an entry of the panel stands for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(in crate::ui) enum Key {
    /// The heading above the favorites.
    Favorites,
    Favorite(usize),
    Folder(Folder),
    /// A file, or an asset in a file.
    Asset(AssetPath<'static>),
}

impl Default for Key {
    fn default() -> Self {
        Self::Folder(Folder::default())
    }
}

impl Key {
    /// The file or folder of the project that commands can change.
    pub(in crate::ui) fn path(&self) -> Option<RootPath> {
        let path = match self {
            Self::Folder(folder) => folder.editable()?,
            Self::Asset(path) if path.label().is_none() => {
                let source = path.source().as_str()?;
                if source == EMBEDDED {
                    return None;
                }
                RootPath::new(source, path.path())
            }
            _ => return None,
        };
        // The asset folders themselves stay where they are.
        (path.path.file_name().is_some()).then_some(path)
    }

    pub(in crate::ui) fn new(path: RootPath, folder: bool) -> Self {
        if folder {
            Self::Folder(path.into())
        } else {
            Self::Asset(path.asset())
        }
    }

    /// The folder that lists this.
    pub(super) fn parent(&self) -> Option<Folder> {
        match self {
            Self::Favorites | Self::Favorite(_) => None,
            Self::Folder(folder) => folder.parent(),
            Self::Asset(path) => {
                let parent = path.path().parent()?;
                Some(RootPath::new(path.source().as_str()?, parent).into())
            }
        }
    }
}

/// A line of the tree, or a tile.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Item {
    pub key: Key,
    pub name: String,
    pub depth: usize,
    /// Whether what is in it is shown too. `None` if there is nothing in it.
    pub expanded: Option<bool>,
    /// The type of an asset, once the file is loaded.
    pub kind: Option<&'static str>,
    /// Shown dimmed, because it does not exist.
    pub missing: bool,
}

impl Item {
    pub(super) fn named(name: String, key: Key) -> Self {
        Self {
            key,
            name,
            depth: 0,
            expanded: None,
            kind: None,
            missing: false,
        }
    }

    pub(super) fn new(entry: &Entry) -> Self {
        let key = match &entry.kind {
            EntryKind::Folder(folder) => Key::Folder(folder.clone()),
            EntryKind::File(path) => Key::Asset(path.clone()),
        };
        Self::named(entry.name.clone(), key)
    }

    /// Whether this is an asset in a file.
    pub(super) fn is_label(&self) -> bool {
        matches!(&self.key, Key::Asset(path) if path.label().is_some())
    }
}

/// An entry of a column.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum Line {
    Item(Item),
    Message(String, usize),
    /// The button after the last shown entry of a long folder, and how many it hides.
    More(Folder, usize, usize),
}

fn listing<'a>(catalog: &'a Catalog, folder: &Folder) -> Result<&'a [Entry], &'static str> {
    match catalog.0.get(folder) {
        Some(Ok(entries)) => Ok(entries),
        Some(Err(message)) => Err(message),
        None => Err("Loading assets…"),
    }
}

/// The assets in a file, if it is open.
fn labels(path: &AssetPath<'static>, details: &FileLabels, depth: usize) -> Vec<Line> {
    let labels = details.labels.iter();
    labels
        .map(|(name, kind, _)| {
            let key = Key::Asset(path.clone().with_label(name.clone()));
            Line::Item(Item {
                depth,
                kind: Some(kind),
                ..Item::named(format!("#{name}"), key)
            })
        })
        .collect()
}

/// A file with what is known about it, and the assets in it if it is open.
pub(super) fn add_file(
    mut item: Item,
    open: &HashSet<AssetPath<'static>>,
    inspections: &mut Inspections,
    lines: &mut Vec<Line>,
) {
    let Key::Asset(path) = item.key.clone() else {
        return lines.push(Line::Item(item));
    };
    if path.label().is_some() {
        return lines.push(Line::Item(item));
    }
    let Some(details) = inspections.get(&path) else {
        return lines.push(Line::Item(item));
    };
    let depth = item.depth + 1;
    item.kind = Some(details.root_type);
    let expanded = open.contains(&path);
    item.expanded = (!details.labels.is_empty()).then_some(expanded);
    lines.push(Line::Item(item));
    if expanded {
        lines.extend(labels(&path, details, depth));
    }
}

/// The left column: the favorites, and the folders. With one column, the files are here too.
pub(super) fn tree(
    state: &AssetBrowserState,
    catalog: &Catalog,
    inspections: &mut Inspections,
) -> Vec<Line> {
    let mut lines = Vec::new();
    let open = !state.favorites_closed;
    lines.push(Line::Item(Item {
        expanded: Some(open),
        ..Item::named("Favorites".into(), Key::Favorites)
    }));
    if open {
        for (index, favorite) in state.favorites().enumerate() {
            lines.push(Line::Item(Item {
                depth: 1,
                missing: !catalog.0.is_empty()
                    && favorite
                        .folder()
                        .is_some_and(|folder| !catalog.0.contains_key(&folder)),
                ..Item::named(favorite.name.clone(), Key::Favorite(index))
            }));
        }
    }
    add_folder(&Folder::Sources, 0, state, catalog, inspections, &mut lines);
    lines
}

fn add_folder(
    folder: &Folder,
    depth: usize,
    state: &AssetBrowserState,
    catalog: &Catalog,
    inspections: &mut Inspections,
    lines: &mut Vec<Line>,
) {
    let files = state.view.layout == Layout::OneColumn;
    let entries = match listing(catalog, folder) {
        Ok(entries) => entries,
        Err(message) => {
            if files || *folder == Folder::Sources {
                lines.push(Line::Message(message.into(), depth));
            }
            return;
        }
    };
    let entries: Vec<_> = entries
        .iter()
        .filter(|entry| files || entry.folder().is_some())
        .filter(|entry| {
            !(state.view.hide_embedded && entry.folder().is_some_and(Folder::is_embedded))
        })
        .collect();
    let limit = state.limit(folder);
    for entry in entries.iter().take(limit) {
        let mut item = Item::new(entry);
        item.depth = depth;
        let Some(inner) = entry.folder() else {
            add_file(item, &state.expanded_files, inspections, lines);
            continue;
        };
        let full = match catalog.0.get(inner) {
            Some(Ok(entries)) if files => !entries.is_empty(),
            Some(Ok(entries)) => entries.iter().any(|entry| entry.folder().is_some()),
            _ => files,
        };
        let expanded = state.expanded.contains(inner);
        item.expanded = full.then_some(expanded);
        lines.push(Line::Item(item));
        if full && expanded {
            add_folder(inner, depth + 1, state, catalog, inspections, lines);
        }
    }
    if entries.len() > limit {
        lines.push(Line::More(folder.clone(), entries.len() - limit, depth));
    }
}

/// The right column: what is in the open folder.
pub(super) fn open_folder(
    state: &AssetBrowserState,
    catalog: &Catalog,
    inspections: &mut Inspections,
) -> Vec<Line> {
    let items = match listing(catalog, &state.folder) {
        Ok(entries) => entries.iter().map(Item::new).collect(),
        Err(message) => return vec![Line::Message(message.into(), 0)],
    };
    page(items, &state.folder, state, inspections)
}

/// The first entries, with the assets in those that are open.
pub(super) fn page(
    items: Vec<Item>,
    folder: &Folder,
    state: &AssetBrowserState,
    inspections: &mut Inspections,
) -> Vec<Line> {
    let limit = state.limit(folder);
    let hidden = items.len().saturating_sub(limit);
    let mut lines = Vec::new();
    for item in items.into_iter().take(limit) {
        add_file(item, &state.expanded_files, inspections, &mut lines);
    }
    if hidden > 0 {
        lines.push(Line::More(folder.clone(), hidden, 0));
    }
    lines
}

/// Opens or closes a folder in the tree, and optionally all folders in it.
pub(super) fn set_expanded(
    expanded: &mut BTreeSet<Folder>,
    folder: &Folder,
    open: bool,
    all: bool,
    catalog: &Catalog,
) {
    let inside = catalog
        .0
        .keys()
        .filter(|other| all && folder.contains(other));
    for folder in std::iter::once(folder).chain(inside) {
        if open {
            expanded.insert(folder.clone());
        } else {
            expanded.remove(folder);
        }
    }
}
