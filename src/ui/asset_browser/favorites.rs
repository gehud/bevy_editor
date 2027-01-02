//! Saved searches and folders above the tree, and the other choices that are kept for a project.

use bevy::prelude::{Val, percent};
use serde::{Deserialize, Serialize};

use super::{catalog::Folder, search::Search};

/// How the panel is divided.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(in crate::ui) enum Layout {
    /// A tree of folders and files.
    OneColumn,
    /// A tree of folders, and what is in the open one.
    #[default]
    TwoColumns,
}

/// A saved search, or a folder if there is no text to search for.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct Favorite {
    pub(super) name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub(super) search: String,
    /// The folder, or where to search.
    #[serde(skip_serializing_if = "String::is_empty")]
    folder: String,
}

/// The first favorites. They cannot be changed.
pub(super) const BUILT_IN: [(&str, &str); 3] = [
    ("All Materials", "t:Material"),
    ("All Models", "t:Model"),
    ("All Scenes", "t:Scene"),
];

impl Favorite {
    pub(super) fn of_search(search: &Search) -> Self {
        let text = search.text.trim();
        Self {
            name: text.into(),
            search: text.into(),
            folder: search.scope.iter().map(Folder::to_string).collect(),
        }
    }

    pub(super) fn of_folder(folder: &Folder) -> Self {
        Self {
            name: folder.name(),
            search: String::new(),
            folder: folder.to_string(),
        }
    }

    pub(super) fn is_folder(&self) -> bool {
        self.search.is_empty()
    }

    pub(super) fn folder(&self) -> Option<Folder> {
        (!self.folder.is_empty()).then(|| Folder::parse(&self.folder))
    }

    pub(super) fn search(&self) -> Search {
        Search {
            text: self.search.clone(),
            scope: self.folder(),
        }
    }

    /// Follows a folder to another place.
    pub(super) fn moved(&mut self, to: impl FnOnce(&Folder) -> Option<Folder>) {
        let Some(old) = self.folder() else {
            return;
        };
        if let Some(new) = to(&old) {
            if self.is_folder() && self.name == old.name() {
                self.name = new.name();
            }
            self.folder = new.to_string();
        }
    }
}

/// The sizes of the pictures on tiles.
pub(super) const TILE_SIZES: std::ops::RangeInclusive<f32> = 40.0..=128.0;
/// One step of the slider. Below the smallest tile, the folder is a list.
pub(super) const TILE_STEP: f32 = 8.0;

/// The choices that are kept in the workspace file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct AssetsView {
    pub(super) layout: Layout,
    /// The size of the pictures, or 0 for a list.
    pub(super) tile_size: f32,
    /// The part of the panel that the left column takes.
    pub(super) tree_width: f32,
    pub(super) hide_embedded: bool,
    /// Those of the user.
    pub(super) favorites: Vec<Favorite>,
}

impl Default for AssetsView {
    fn default() -> Self {
        Self {
            layout: Layout::default(),
            tile_size: 64.0,
            tree_width: 0.3,
            hide_embedded: false,
            favorites: Vec::new(),
        }
    }
}

impl AssetsView {
    /// How wide the left column is, in percent.
    pub(super) fn tree_percent(&self) -> Val {
        percent((self.tree_width.clamp(0.1, 0.9) * 1000.0).round() / 10.0)
    }

    /// `None` for a list.
    pub(super) fn tile(&self) -> Option<f32> {
        // The file can be edited by hand.
        let size = self.tile_size.min(*TILE_SIZES.end());
        (size >= *TILE_SIZES.start()).then_some(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn favorites_follow_their_folder() {
        let folder = Folder::parse("project://props");
        let mut favorite = Favorite::of_folder(&folder);
        assert_eq!(favorite.folder(), Some(folder.clone()));
        favorite.moved(|old| (*old == folder).then(|| Folder::parse("project://things")));
        assert_eq!(favorite.name, "things");
        assert_eq!(favorite.folder(), Some(Folder::parse("project://things")));

        // A name that the user gave stays.
        favorite.name = "Mine".into();
        favorite.moved(|_| Some(Folder::parse("extra://a b/c")));
        assert_eq!(favorite.name, "Mine");
        assert_eq!(favorite.folder(), Some(Folder::parse("extra://a b/c")));
    }

    #[test]
    fn choices_are_read_with_defaults() {
        let view: AssetsView = ron::from_str("(hide_embedded: true)").unwrap();
        assert!(view.hide_embedded);
        assert_eq!(view.tile(), Some(64.0));
        assert_eq!(view.layout, Layout::TwoColumns);
        assert_eq!(view.tree_percent(), percent(30));
        // The file can be edited by hand, and both columns stay reachable.
        let wide = AssetsView {
            tree_width: 7.0,
            ..AssetsView::default()
        };
        assert_eq!(wide.tree_percent(), percent(90));

        let mut view = AssetsView {
            tile_size: 0.0,
            ..view
        };
        assert_eq!(view.tile(), None);
        view.favorites.push(Favorite::of_search(&Search {
            text: " t:Mesh ".into(),
            scope: Some(Folder::parse("project://props")),
        }));
        let text = ron::to_string(&view).unwrap();
        assert_eq!(ron::from_str::<AssetsView>(&text).unwrap(), view);
    }
}
