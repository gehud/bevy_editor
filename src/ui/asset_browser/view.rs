//! The rows and tiles of the Assets panel.

use std::{any::TypeId, path::Path};

use accesskit::Role;
use bevy::{
    a11y::AccessibilityNode,
    asset::AssetPath,
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    ui_widgets::{Activate, Button},
};
use bevy_editor_runtime::{material::is_material, shape::is_shape};

use super::{
    AssetBrowserState, AssetColumn, MaterialEntry, PAGE,
    catalog::Folder,
    inspection::{FileLabels, Inspections},
    items::{Item, Key, Line},
    keys::{Select, click_item, toggle_item},
    thumbnails::{Subject, ThumbnailSlot},
};
use crate::{
    project_assets::is_scene,
    scene_instance::SceneAsset,
    ui::{
        accessibility::KeyClicks,
        asset_files::{BrowserItem, FolderTarget, drop_on_favorites, drop_on_folder, rename_item},
        icons,
        inspector::AssetTarget,
        style::{HoverBackground, colors, icon_sq, ink, label},
        widgets::{FieldRenamed, rename_field},
    },
};

pub(super) const ROW_HEIGHT: f32 = 24.0;
const INDENT: f32 = 14.0;
/// The space around the picture of a tile.
const TILE_PADDING: f32 = 5.0;
const NAME_HEIGHT: f32 = 18.0;
pub(super) const TILE_GAP: f32 = 4.0;

/// The width of a tile with a picture of this size.
pub(super) fn tile_width(size: f32) -> f32 {
    size + 2.0 * TILE_PADDING
}

/// The part of a file name that a rename starts with selected, and that copies number.
pub(in crate::ui) fn stem(name: &str) -> &str {
    let first = name.char_indices().skip(1).find(|(_, ch)| *ch == '.');
    let Some((first, _)) = first else {
        return name;
    };
    // `walk.anim.ron` has an extension of two parts, and `v1.2.png` has not.
    let extension = name[first + 1..].split('.');
    let whole = extension.clone().all(|part| {
        part.starts_with(|ch: char| ch.is_ascii_alphabetic())
            && part
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
    });
    if whole {
        &name[..first]
    } else {
        name.rfind('.').map_or(name, |last| &name[..last])
    }
}

/// How entries are shown.
#[derive(Clone, Copy)]
pub(super) enum Look {
    Row,
    /// With the size of the picture.
    Tile(f32),
}

pub(super) struct View<'a> {
    pub state: &'a AssetBrowserState,
    pub column: AssetColumn,
    pub look: Look,
}

impl View<'_> {
    pub(super) fn line(&self, line: Line, inspections: &mut Inspections) -> Box<dyn Scene> {
        match line {
            Line::Message(text, depth) => {
                let indent = depth as f32 * INDENT + 6.0;
                Box::new(bsn! {
                    @label(text, ink::DIM)
                    Node { margin: UiRect::axes(px(indent), px(4)), flex_shrink: 0.0 }
                    Pickable::IGNORE
                })
            }
            Line::More(folder, hidden, depth) => more_button(folder, hidden, depth),
            Line::Item(item) => match self.look {
                Look::Row => self.row(item),
                Look::Tile(size) => self.tile(item, size, inspections),
            },
        }
    }

    /// The name, or the field that changes it.
    fn name(&self, item: &Item, shown: String, color: Color) -> Box<dyn Scene> {
        if (self.state.renaming.as_ref())
            .is_some_and(|(key, column)| *key == item.key && *column == self.column)
        {
            let selected = match &item.key {
                Key::Asset(_) => stem(&item.name).chars().count(),
                _ => item.name.chars().count(),
            };
            let key = item.key.clone();
            let field = rename_field(item.name.clone(), selected);
            return Box::new(bsn! {
                Node { flex_grow: 1.0, min_width: px(0) }
                on(move |mut renamed: On<FieldRenamed>, mut commands: Commands| {
                    renamed.propagate(false);
                    let (key, name) = (key.clone(), renamed.name.clone());
                    commands.queue(move |world: &mut World| rename_item(world, key, name));
                })
                Children [ @{field} ]
            });
        }
        Box::new(bsn! { @label(shown, color) Pickable::IGNORE })
    }

    /// What an entry does, whatever it looks like.
    fn behavior(&self, item: &Item, background: Color) -> Box<dyn Scene> {
        let role = match self.column {
            AssetColumn::Tree => Role::TreeItem,
            AssetColumn::Folder => Role::ListBoxOption,
        };
        let mut node = accesskit::Node::new(role);
        node.set_label(item.name.clone());
        node.set_level(item.depth + 1);
        if let Some(expanded) = item.expanded {
            node.set_expanded(expanded);
        }
        let node = AccessibilityNode(node);
        let entry = BrowserItem {
            key: item.key.clone(),
            column: self.column,
            background,
        };
        let target = target(item);
        Box::new(bsn! {
            Button
            KeyClicks
            entry
            node
            on(click_item)
            @{target}
            BackgroundColor(background)
            HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE }
        })
    }

    fn row(&self, item: Item) -> Box<dyn Scene> {
        // The tree marks the folder that the other column shows.
        let open = self.column == AssetColumn::Tree
            && self.state.shows_folder(&item.key)
            && self.state.is_split();
        let behavior = self.behavior(&item, if open { colors::ITEM_BG } else { Color::NONE });
        let color = if item.missing { ink::DIM } else { ink::E6 };
        let disclosure: Box<dyn Scene> = match item.expanded {
            Some(expanded) => {
                let icon = chevron(expanded);
                let toggle = Toggle(item.key.clone(), self.column);
                Box::new(bsn! {
                    Button
                    toggle
                    on(toggle_item)
                    Node { width: px(15), height: px(ROW_HEIGHT), flex_shrink: 0.0, align_items: AlignItems::Center }
                    Children [ @icon_sq(icon, 15.0, ink::C8C8) Pickable::IGNORE ]
                })
            }
            None => Box::new(bsn! {
                Node { width: px(15), flex_shrink: 0.0 }
                Pickable::IGNORE
            }),
        };
        let icon = match &item.key {
            Key::Favorite(index)
                if (self.state.favorites().nth(*index))
                    .is_some_and(|favorite| favorite.is_folder()) =>
            {
                icons::FOLDER_FILLED
            }
            _ => icon(&item, false),
        };
        let left = item.depth as f32 * INDENT + 2.0;
        let name = self.name(&item, item.name.clone(), color);
        // The icon tells it for folders and favorites.
        let kind = item.kind.map(|kind| {
            bsn! { @label(kind, ink::DIM) Node { flex_shrink: 0.0 } Pickable::IGNORE }
        });
        Box::new(bsn! {
            @{behavior}
            Node {
                height: px(ROW_HEIGHT),
                width: percent(100),
                flex_shrink: 0.0,
                padding: UiRect { left: px(left), right: px(6) },
                column_gap: px(4),
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(4)),
                overflow: Overflow::clip(),
            }
            Children [
                @{disclosure}
                --
                @icon_sq(icon, 15.0, color) Pickable::IGNORE
                --
                Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
                Pickable::IGNORE
                Children [ @{name} ]
                --
                @{kind}
            ]
        })
    }

    fn tile(&self, item: Item, size: f32, inspections: &mut Inspections) -> Box<dyn Scene> {
        // What is in an open file follows it on the same background.
        let inside = item.is_label() && item.depth > 0;
        let background = if inside || item.expanded == Some(true) {
            colors::WINDOW_BG
        } else {
            Color::NONE
        };
        let behavior = self.behavior(&item, background);
        let art = art(&item, size, inspections);
        let toggle = item.expanded.map(|expanded| {
            let toggle = Toggle(item.key.clone(), self.column);
            // It opens to the right, where the assets in the file follow.
            let icon = if expanded {
                icons::CHEVRON_LEFT
            } else {
                icons::CHEVRON_RIGHT
            };
            bsn! {
                Button
                toggle
                on(toggle_item)
                Node {
                    position_type: PositionType::Absolute,
                    right: px(-TILE_PADDING + 1.0),
                    top: px(size / 2.0 - 8.0),
                    width: px(16),
                    height: px(16),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border_radius: BorderRadius::MAX,
                }
                BackgroundColor(colors::ITEM_BG_ACTIVE)
                HoverBackground { normal: colors::ITEM_BG_ACTIVE, hover: colors::TOGGLE_ACTIVE_BG }
                Children [ @icon_sq(icon, 12.0, ink::E6) Pickable::IGNORE ]
            }
        });
        let name = self.name(&item, shorten(&item.name, size), ink::DDD);
        Box::new(bsn! {
            @{behavior}
            Node {
                width: px(tile_width(size)),
                height: px(size + NAME_HEIGHT + 2.0 * TILE_PADDING),
                flex_shrink: 0.0,
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::Center,
                padding: UiRect::all(px(TILE_PADDING)),
                border_radius: BorderRadius::all(px(4)),
            }
            Children [
                Node {
                    width: px(size),
                    height: px(size),
                    flex_shrink: 0.0,
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                }
                Pickable::IGNORE
                Children [ @{art} -- @{toggle} ]
                --
                Node {
                    width: percent(100),
                    height: px(NAME_HEIGHT),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    overflow: Overflow::clip(),
                }
                Pickable::IGNORE
                Children [ @{name} ]
            ]
        })
    }
}

/// Opens or closes an entry.
#[derive(Component, Clone, Default)]
pub(super) struct Toggle(pub Key, pub AssetColumn);

fn chevron(expanded: bool) -> &'static str {
    if expanded {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    }
}

/// Cuts a name that is too long for a tile. The text has no exact size here, but the tile clips
/// what is left over.
fn shorten(name: &str, size: f32) -> String {
    const LETTER: f32 = 6.8;
    let fits = (tile_width(size) / LETTER) as usize;
    if name.chars().count() <= fits {
        return name.to_owned();
    }
    // The dots are as wide as two letters.
    let start: String = name.chars().take(fits.saturating_sub(2)).collect();
    format!("{}…", start.trim_end())
}

/// What makes an entry something to drop, or a place to drop on.
fn target(item: &Item) -> Box<dyn Scene> {
    match &item.key {
        Key::Favorites | Key::Favorite(_) => Box::new(bsn! { on(drop_on_favorites) }),
        Key::Folder(folder) => match folder.editable() {
            Some(path) => {
                let target = FolderTarget(path);
                Box::new(bsn! { target on(drop_on_folder) })
            }
            None => Box::new(bsn! {}),
        },
        Key::Asset(path) => {
            let asset = AssetTarget(path.clone());
            if item.is_label() && item.kind == Some("WorldAsset") {
                let scene = SceneAsset::World(path.clone());
                Box::new(bsn! { asset scene })
            } else if !item.is_label() && is_scene(path.path()) {
                let scene = SceneAsset::Dynamic(path.clone());
                Box::new(bsn! { asset scene })
            } else if let Some(scene) = &item.scene {
                let scene = SceneAsset::Model(scene.clone());
                Box::new(bsn! { asset scene })
            } else if is_material(path.path()) || item.kind == Some("StandardMaterial") {
                Box::new(bsn! { asset MaterialEntry })
            } else {
                Box::new(bsn! { asset })
            }
        }
    }
}

#[derive(Component, Clone)]
struct ShowMore(Folder);

fn more_button(folder: Folder, hidden: usize, depth: usize) -> Box<dyn Scene> {
    let action = ShowMore(folder);
    let title = format!("Show more ({hidden} hidden)");
    let indent = depth as f32 * INDENT + 6.0;
    Box::new(bsn! {
        Button
        TabIndex(0)
        action
        Node {
            height: px(ROW_HEIGHT),
            flex_shrink: 0.0,
            margin: UiRect::left(px(indent)),
            padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center,
            align_self: AlignSelf::FlexStart,
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        on(show_more)
        Children [ @label(title, ink::E6) Pickable::IGNORE ]
    })
}

fn show_more(event: On<Activate>, buttons: Query<&ShowMore>, mut state: ResMut<AssetBrowserState>) {
    if let Ok(ShowMore(folder)) = buttons.get(event.entity) {
        let limit = state.limit(folder) + PAGE;
        state.limits.insert(folder.clone(), limit);
    }
}

fn art(item: &Item, size: f32, inspections: &mut Inspections) -> Box<dyn Scene> {
    let icon = icon(item, true);
    let Key::Asset(path) = &item.key else {
        return icon_art(icon, size * 0.8);
    };
    let small = size * 0.55;
    if item.is_label() {
        return match item.kind.and_then(label_subject) {
            Some(subject) => {
                let path = path.clone();
                rendered_art(icon, size, ThumbnailSlot { path, subject })
            }
            None => icon_art(icon, small),
        };
    }
    let Some(details) = inspections.get(path) else {
        return icon_art(icon, small);
    };
    let image = if size <= 48.0 {
        &details.tile_thumbnail
    } else {
        &details.thumbnail
    };
    if let Some((image, dimensions)) = image.clone().zip(details.dimensions) {
        return image_art(image, dimensions, size);
    }
    match thumbnail_slot(path, details) {
        Some(slot) => rendered_art(icon, size, slot),
        None => icon_art(icon, small),
    }
}

fn icon_art(icon: &'static str, size: f32) -> Box<dyn Scene> {
    Box::new(bsn! { @icon_sq(icon, size, ink::C8C8) Pickable::IGNORE })
}

fn image_art(image: Handle<Image>, dimensions: UVec2, size: f32) -> Box<dyn Scene> {
    let longest = dimensions.max_element().max(1) as f32;
    let shown = dimensions.as_vec2() * size / longest;
    // A very flat picture is still one.
    let (width, height) = (px(shown.x.max(1.0)), px(shown.y.max(1.0)));
    Box::new(bsn! {
        ImageNode { image: {image} }
        Node { width, height, flex_shrink: 0.0 }
        Pickable::IGNORE
    })
}

/// An icon that a picture replaces once it is rendered.
fn rendered_art(icon: &'static str, size: f32, slot: ThumbnailSlot) -> Box<dyn Scene> {
    let icon = icon_art(icon, size * 0.55);
    Box::new(bsn! {
        slot
        Node {
            width: px(size),
            height: px(size),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        Pickable::IGNORE
        Children [ @{icon} ]
    })
}

/// What to render for a file, if there is something to see.
fn thumbnail_slot(path: &AssetPath<'static>, details: &FileLabels) -> Option<ThumbnailSlot> {
    let kind = details.root_type_id;
    let (path, subject) = if let Some(scene) = &details.preview_scene {
        (scene.clone(), Subject::Model)
    } else if kind == TypeId::of::<StandardMaterial>() {
        (path.clone(), Subject::Material)
    } else if kind == TypeId::of::<Mesh>() {
        (path.clone(), Subject::Mesh)
    } else if kind == TypeId::of::<DynamicWorld>() {
        (path.clone(), Subject::Scene)
    } else {
        return None;
    };
    Some(ThumbnailSlot { path, subject })
}

fn label_subject(kind: &str) -> Option<Subject> {
    match kind {
        "WorldAsset" => Some(Subject::Model),
        "StandardMaterial" => Some(Subject::Material),
        "Mesh" => Some(Subject::Mesh),
        _ => None,
    }
}

fn icon(item: &Item, large: bool) -> &'static str {
    let path = match &item.key {
        Key::Favorites => return icons::STAR,
        Key::Favorite(_) => return icons::SEARCH,
        Key::Folder(_) => return icons::FOLDER_FILLED,
        Key::Asset(path) => path,
    };
    if item.is_label() {
        return match item.kind {
            Some("WorldAsset") => icons::SQUARES_OVERLAPPING,
            Some("Mesh" | "GltfMesh") => icons::BOX,
            Some("Image") => icons::FILE_IMAGE,
            Some("StandardMaterial" | "GltfMaterial") => icons::CIRCLE_FILLED,
            _ => icons::FILE,
        };
    }
    let name = Path::new(&item.name);
    if is_material(path.path()) {
        return icons::CIRCLE_FILLED;
    }
    let extension = name.extension().and_then(|ext| ext.to_str());
    match extension {
        _ if is_shape(name) && large => icons::BOX_LARGE,
        _ if is_shape(name) => icons::BOX,
        Some("gltf" | "glb") if large => icons::BOX_LARGE,
        Some("gltf" | "glb") => icons::BOX,
        Some("png" | "jpg" | "jpeg" | "svg" | "webp" | "ktx2") => icons::FILE_IMAGE,
        _ => icons::FILE,
    }
}

/// How the modifier keys change what a click selects.
pub(super) fn selects(keys: &ButtonInput<KeyCode>) -> Select {
    use crate::ui::asset_files::{extends, toggles};
    if extends(keys) {
        Select::Range
    } else if toggles(keys) {
        Select::Toggle
    } else {
        Select::Only
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems_leave_out_the_whole_extension() {
        for (name, expected) in [
            ("crate.png", "crate"),
            ("walk.anim.ron", "walk"),
            ("v1.2.png", "v1.2"),
            ("v1.2 rock.png", "v1.2 rock"),
            ("LICENSE", "LICENSE"),
            (".gitignore", ".gitignore"),
        ] {
            assert_eq!(stem(name), expected);
        }
    }

    #[test]
    fn long_names_are_cut() {
        assert_eq!(shorten("crate.png", 64.0), "crate.png");
        assert_eq!(shorten("a very long name.png", 64.0), "a very l…");
    }
}
