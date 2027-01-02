//! The Assets pane: a folder tree and active folder grid for project and embedded assets.

mod catalog;
mod inspection;
mod thumbnails;

use std::{
    any::TypeId,
    collections::{BTreeMap, BTreeSet, HashSet},
    path::Path,
};

use bevy::{
    asset::{AssetPath, io::embedded::EMBEDDED},
    input_focus::tab_navigation::TabIndex,
    picking::events::{PointerClick, PointerState},
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
};
use bevy_editor_runtime::{material::is_material, shape::is_shape};

use self::catalog::{Entry, EntryKind, Folder, Source, refresh_catalog};
pub(super) use self::inspection::AssetDetails;
pub(crate) use self::inspection::register_asset_inspection_source;
use self::inspection::{DetailsLoader, TILE_THUMBNAIL};
pub(super) use self::inspection::{Inspections, inspection_request, reload_asset_inspection};
use self::thumbnails::{Subject, ThumbnailSlot};
pub(super) use self::{catalog::Catalog, thumbnails::Thumbnails};
use super::{
    asset_files::{
        BrowserItem, FolderTarget, MarkedAssets, drop_on_folder, empty_space_menu, folder_menu,
        mark_item, selects_more,
    },
    icons,
    inspector::{
        AssetTarget, activate_asset, asset_menu, create_scene_asset, import_source,
        new_asset_button, select_asset,
    },
    style::{HoverBackground, colors, icon_sq, ink, label},
    widgets::{search_field, wide_button},
};
use crate::{
    project::PROJECT_ASSET_SOURCE,
    project_assets::RootPath,
    scene_file::open_tab,
    scene_instance::{SceneAsset, scene_asset_file},
};

pub(super) fn compatible_assets(
    catalog: &Catalog,
    inspections: &mut Inspections,
    asset_type: std::any::TypeId,
) -> (Vec<AssetPath<'static>>, bool) {
    let mut paths = Vec::new();
    let mut pending = false;
    for path in catalog
        .0
        .values()
        .filter_map(|entries| entries.as_ref().ok())
        .flatten()
        .filter_map(Entry::asset_path)
    {
        if let Some(details) = inspections.get(path) {
            if details.root_type_id == asset_type {
                paths.push(path.clone());
            }
            paths.extend(
                details
                    .labels
                    .iter()
                    .filter(|(_, _, ty)| *ty == asset_type)
                    .map(|(label, _, _)| path.clone().with_label(label.clone())),
            );
        } else {
            pending |= inspections.pending(path);
        }
    }
    paths.sort_by_cached_key(|path| {
        (
            path.source().as_str() != Some(crate::project::PROJECT_ASSET_SOURCE),
            path.to_string(),
        )
    });
    (paths, pending)
}

/// Entries shown for a folder before **Show more** is pressed. This also limits how many files
/// are loaded to inspect them.
const PAGE: usize = 200;

pub(super) struct AssetBrowserPlugin;

impl Plugin for AssetBrowserPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AssetBrowserState>()
            .init_resource::<Catalog>()
            .init_resource::<Thumbnails>()
            .init_asset::<AssetDetails>()
            .init_asset_loader::<DetailsLoader>()
            .add_systems(Startup, scene_drag_preview.spawn())
            .add_systems(
                Update,
                (
                    refresh_catalog,
                    read_filter,
                    sync_browser.run_if(browser_can_rebuild),
                    thumbnails::update,
                )
                    .chain(),
            )
            .add_systems(Update, update_scene_drag_preview);
    }
}

type DraggedEntry = Or<(With<AssetTarget>, With<BrowserItem>)>;

/// Inspection and catalog results arrive asynchronously. Keep the pressed source
/// entity alive until picking has delivered its drop.
fn browser_can_rebuild(state: Res<PointerState>, assets: Query<(), DraggedEntry>) -> bool {
    !state.pointer_buttons.values().any(|button| {
        button
            .pressing
            .keys()
            .chain(button.dragging.keys())
            .any(|e| assets.contains(*e))
    })
}

#[derive(Component, Clone, Default)]
struct SceneDragPreview;

fn scene_drag_preview() -> impl Scene {
    bsn! {
        SceneDragPreview
        @label("", ink::E6)
        Node {
            position_type: PositionType::Absolute, display: Display::None,
            padding: UiRect::axes(px(7), px(4)), border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG_ACTIVE)
        GlobalZIndex(i32::MAX)
        Pickable::IGNORE
    }
}

fn update_scene_drag_preview(
    state: Res<PointerState>,
    assets: Query<(Option<&AssetTarget>, Option<&BrowserItem>)>,
    marks: Res<MarkedAssets>,
    preview: Single<(&mut Node, &mut Text), With<SceneDragPreview>>,
) {
    let (mut node, mut text) = preview.into_inner();
    let drag = state
        .pointer_buttons
        .iter()
        .filter(|((_, button), _)| *button == PointerButton::Primary)
        .flat_map(|(_, button)| &button.dragging)
        .find_map(|(e, drag)| {
            let (asset, item) = assets.get(*e).ok()?;
            Some((marks.drag_name(asset, item)?, drag.latest_pos))
        });
    if let Some((name, position)) = drag {
        node.display = Display::Flex;
        node.left = px(position.x + 12.);
        node.top = px(position.y + 12.);
        if text.0 != name {
            text.0 = name;
        }
    } else if node.display != Display::None {
        node.display = Display::None;
    }
}

#[derive(Component, Clone, Copy, PartialEq, Eq)]
pub(super) enum AssetColumn {
    Tree,
    ActiveFolder,
}

#[derive(Default, Resource)]
pub(super) struct AssetBrowserState {
    hidden_column: Option<AssetColumn>,
    folder: Folder,
    expanded: BTreeSet<Folder>,
    expanded_files: HashSet<AssetPath<'static>>,
    filter: String,
    /// How many entries to show, for folders where the user asked for more.
    limits: BTreeMap<Folder, usize>,
}

impl AssetBrowserState {
    pub(super) fn shows_column(&self, column: AssetColumn) -> bool {
        self.hidden_column != Some(column)
    }

    /// The open folder, or the project's assets folder if files cannot be added to the open one.
    pub(super) fn target_folder(&self) -> RootPath {
        let folder = self.folder.editable();
        folder.unwrap_or_else(|| RootPath::new(PROJECT_ASSET_SOURCE, ""))
    }

    fn limit(&self, folder: &Folder) -> usize {
        self.limits.get(folder).copied().unwrap_or(PAGE)
    }

    pub(super) fn can_toggle_column(&self, column: AssetColumn) -> bool {
        self.hidden_column.is_none_or(|hidden| hidden == column)
    }

    pub(super) fn toggle_column(&mut self, column: AssetColumn) {
        if self.can_toggle_column(column) {
            self.hidden_column = self.shows_column(column).then_some(column);
        }
    }

    fn expand_path(&mut self, folder: Folder) {
        let mut ancestor = Some(folder);
        while let Some(folder) = ancestor {
            ancestor = folder.parent();
            self.expanded.insert(folder);
        }
    }
}

#[derive(Component, Clone, Default)]
struct AssetFilter;

#[derive(Component, Clone, Default)]
struct Breadcrumbs;

#[derive(Component, Clone)]
struct OpenFolder {
    folder: Folder,
    toggle: bool,
}

#[derive(Component, Clone)]
struct ToggleFile(AssetPath<'static>);

pub(super) fn asset_browser_content() -> impl Scene {
    let tree = AssetColumn::Tree;
    let active_folder = AssetColumn::ActiveFolder;
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            min_width: px(0),
            flex_direction: FlexDirection::Column,
        }
        Children [
            Node {
                height: px(34),
                flex_shrink: 0.0,
                padding: UiRect::axes(px(6), px(4)),
                align_items: AlignItems::Center,
                column_gap: px(6),
            }
            Children [
                Breadcrumbs
                Node {
                    flex_grow: 1.0,
                    min_width: px(0),
                    align_items: AlignItems::Center,
                    overflow: Overflow::clip(),
                }
                --
                @wide_button(icons::FILE, "New Scene…")
                Node { flex_grow: 0.0, width: Val::Auto }
                TabIndex(0)
                on(create_scene_asset)
                --
                @wide_button(icons::FILE, "New Asset…")
                Node { flex_grow: 0.0, width: Val::Auto }
                TabIndex(0)
                on(new_asset_button)
                --
                @wide_button(icons::FILE, "Import…")
                Node { flex_grow: 0.0, width: Val::Auto }
                TabIndex(0)
                on(import_source)
                --
                @search_field("Search...", icons::SEARCH, 15.0, ink::B1B1)
                AssetFilter
                Node { width: percent(35), max_width: px(200), min_width: px(72) }
            ]
            --
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                min_width: px(0),
            }
            Children [
                tree
                Name::new("Assets Tree")
                ScrollArea
                Node {
                    width: percent(30),
                    max_width: px(280),
                    min_height: px(0),
                    padding: UiRect::all(px(6)),
                    border: UiRect::right(px(1)),
                    overflow: Overflow::scroll_y(),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(3),
                }
                BorderColor::all(colors::PANEL_BORDER)
                --
                active_folder
                Name::new("Assets Active Folder")
                on(empty_space_menu)
                ScrollArea
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    padding: UiRect::all(px(6)),
                    overflow: Overflow::scroll_y(),
                    align_content: AlignContent::FlexStart,
                    flex_wrap: FlexWrap::Wrap,
                    row_gap: px(3),
                    column_gap: px(3),
                }
            ]
        ]
    }
}

fn read_filter(
    inputs: Query<(Entity, &EditableText), Changed<EditableText>>,
    parents: Query<&ChildOf>,
    filters: Query<(), With<AssetFilter>>,
    mut state: ResMut<AssetBrowserState>,
) {
    for (input, text) in &inputs {
        if parents
            .iter_ancestors(input)
            .any(|parent| filters.contains(parent))
        {
            let filter = text.value().to_string().trim().to_lowercase();
            if state.filter != filter {
                state.filter = filter;
                state.limits.clear();
            }
        }
    }
}

fn open_folder(
    event: On<Activate>,
    actions: Query<&OpenFolder>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<AssetBrowserState>,
) {
    if selects_more(Some(&keys)) {
        return;
    }
    let Ok(OpenFolder { folder, toggle }) = actions.get(event.entity) else {
        return;
    };
    if *toggle {
        if !state.expanded.remove(folder) {
            state.expanded.insert(folder.clone());
        }
    } else {
        state.folder = folder.clone();
        state.expand_path(folder.clone());
        state.limits.clear();
    }
}

#[derive(Component, Clone)]
struct ShowMore(Folder);

/// The button after the last shown entry of a long folder.
fn more_button(folder: &Folder, hidden: usize, indent: f32) -> Box<dyn Scene> {
    let action = ShowMore(folder.clone());
    let title = format!("Show more ({hidden} hidden)");
    Box::new(bsn! {
        Button
        TabIndex(0)
        action
        Node {
            height: px(24),
            flex_shrink: 0.0,
            margin: UiRect::left(px(indent)),
            padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center,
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

fn toggle_file(
    event: On<Activate>,
    files: Query<&ToggleFile>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<AssetBrowserState>,
) {
    if selects_more(Some(&keys)) {
        return;
    }
    let Ok(ToggleFile(path)) = files.get(event.entity) else {
        return;
    };
    if !state.expanded_files.remove(path) {
        state.expanded_files.insert(path.clone());
    }
}

fn sync_browser(
    mut state: ResMut<AssetBrowserState>,
    catalog: Res<Catalog>,
    mut inspections: Inspections,
    breadcrumbs: Single<(Entity, Option<&Children>), With<Breadcrumbs>>,
    mut columns: Query<(
        Entity,
        &AssetColumn,
        &mut Node,
        &mut ScrollPosition,
        Option<&Children>,
    )>,
    mut previous: Local<Option<(Folder, bool)>>,
    mut commands: Commands,
) {
    if !state.is_changed()
        && !catalog.is_changed()
        && !inspections.is_changed()
        && previous.is_some()
    {
        return;
    }
    if catalog.is_changed() {
        inspections.retain_files(&catalog);
        state
            .expanded_files
            .retain(|path| catalog.contains_file(path));
    }
    while let Some(parent) = state.folder.parent() {
        if catalog.0.contains_key(&state.folder) {
            break;
        }
        state.folder = parent;
    }

    let show_folder = state.shows_column(AssetColumn::ActiveFolder);
    let folder_changed = previous
        .as_ref()
        .is_none_or(|(folder, _)| *folder != state.folder);
    let current = (state.folder.clone(), show_folder);
    if previous.as_ref() != Some(&current) {
        let (crumbs, old_crumbs) = breadcrumbs.into_inner();
        for &child in old_crumbs.into_iter().flatten() {
            commands.entity(child).despawn();
        }
        if show_folder {
            let crumbs_list = breadcrumb_scenes(&state.folder);
            commands
                .entity(crumbs)
                .apply_scene(bsn! { Children [ {crumbs_list} ] });
        }
        *previous = Some(current);
    }

    for (body, &column, mut node, mut scroll, old_entries) in &mut columns {
        if column == AssetColumn::ActiveFolder && folder_changed {
            scroll.0 = Vec2::ZERO;
        }
        let visible = state.shows_column(column);
        let display = if visible {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        for &child in old_entries.into_iter().flatten() {
            commands.entity(child).despawn();
        }
        if !visible {
            continue;
        }
        let mut scenes = Vec::new();
        match column {
            AssetColumn::Tree => {
                let (width, max_width, border) = if show_folder {
                    (percent(30), px(280), px(1))
                } else {
                    (percent(100), Val::Auto, px(0))
                };
                if node.width != width {
                    node.width = width;
                    node.max_width = max_width;
                    node.border.right = border;
                }
                tree_rows(
                    &Folder::Sources,
                    &state,
                    &catalog,
                    &mut inspections,
                    0,
                    &mut scenes,
                );
            }
            AssetColumn::ActiveFolder => {
                folder_tiles(&state, &catalog, &mut inspections, &mut scenes)
            }
        }
        if scenes.is_empty() {
            let message = if state.filter.is_empty() {
                "This folder is empty"
            } else {
                "No matching assets"
            };
            scenes.push(Box::new(label(message, ink::DIM)));
        }
        commands
            .entity(body)
            .apply_scene(bsn! { Children [ {scenes} ] });
    }
}

fn breadcrumb_scenes(path_end: &Folder) -> Vec<Box<dyn Scene>> {
    let mut path = vec![path_end.clone()];
    while let Some(parent) = path.last().and_then(Folder::parent) {
        path.push(parent);
    }
    let mut scenes: Vec<Box<dyn Scene>> = Vec::new();
    for (index, folder) in path.into_iter().rev().enumerate() {
        if index > 0 {
            scenes.push(Box::new(label(" / ", ink::DIM)));
        }
        let name = folder.name();
        let color = if &folder == path_end {
            ink::EBEB
        } else {
            ink::C8C8
        };
        scenes.push(Box::new(bsn! {
            @folder_button(folder, false)
            Node {
                height: px(24),
                padding: UiRect::horizontal(px(4)),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            Children [ @label(name, color) Pickable::IGNORE ]
        }));
    }
    scenes
}

fn listing<'a>(catalog: &'a Catalog, folder: &Folder) -> Result<&'a [Entry], &'static str> {
    match catalog.0.get(folder) {
        Some(Ok(entries)) => Ok(entries),
        Some(Err(message)) => Err(message),
        None => Err("Loading assets…"),
    }
}

fn tree_rows(
    folder: &Folder,
    state: &AssetBrowserState,
    catalog: &Catalog,
    inspections: &mut Inspections,
    depth: usize,
    scenes: &mut Vec<Box<dyn Scene>>,
) {
    let filtering = !state.filter.is_empty();
    let entries = match listing(catalog, folder) {
        Ok(entries) => entries,
        Err(message) => {
            if !filtering {
                let indent = depth as f32 * 16.0 + 6.0;
                scenes.push(Box::new(bsn! {
                    @label(message, ink::DIM)
                    Node { padding: UiRect::left(px(indent)), flex_shrink: 0.0 }
                }));
            }
            return;
        }
    };
    let parent = folder;
    let limit = state.limit(parent);
    let mut shown = 0;
    for (position, entry) in entries.iter().enumerate() {
        if shown == limit {
            let hidden = entries.len() - position;
            scenes.push(more_button(parent, hidden, depth as f32 * 16.0 + 6.0));
            break;
        }
        let folder = entry.folder();
        let matches = !filtering || entry.name.to_lowercase().contains(&state.filter);
        if !matches && folder.is_none() {
            continue;
        }
        let index = scenes.len();
        let active = folder == Some(&state.folder);
        let file = entry.asset_path();
        let details = file.and_then(|path| inspections.get(path));
        let expanded = if let Some(folder) = folder {
            Some(filtering || state.expanded.contains(folder))
        } else {
            details
                .filter(|details| !details.labels.is_empty())
                .zip(file)
                .map(|(_, path)| state.expanded_files.contains(path))
        };
        let root_type = details.map(|details| details.root_type);
        scenes.push(Box::new(tree_row(
            entry, active, depth, expanded, matches, root_type,
        )));
        if expanded == Some(true) {
            if let Some(folder) = folder {
                tree_rows(folder, state, catalog, inspections, depth + 1, scenes);
            } else if let Some((details, file)) = details.zip(file) {
                for (name, kind, _) in &details.labels {
                    let path = file.clone().with_label(name.clone());
                    scenes.push(Box::new(label_row(depth + 1, path, kind)));
                }
            }
        }
        if !matches && scenes.len() == index + 1 {
            scenes.pop();
        } else {
            shown += 1;
        }
    }
}

fn tree_row(
    entry: &Entry,
    active: bool,
    depth: usize,
    expanded: Option<bool>,
    matches: bool,
    root_type: Option<&'static str>,
) -> impl Scene {
    let button = entry_button(entry, expanded.is_some());
    let background = if active { colors::ITEM_BG } else { Color::NONE };
    let chevron = if expanded == Some(true) {
        icons::CHEVRON_DOWN
    } else {
        icons::CHEVRON_RIGHT
    };
    let left = depth as f32 * 16.0 + 6.0;
    let color = if matches { ink::E6 } else { ink::DIM };
    let name = entry.name.clone();
    let icon = asset_icon(entry, false);
    let chevron_visibility = if expanded.is_some() {
        Visibility::Inherited
    } else {
        Visibility::Hidden
    };
    let disclosure: Box<dyn Scene> = if let Some(folder) = entry.folder() {
        let toggle = folder_button(folder.clone(), true);
        Box::new(bsn! {
            @{toggle}
            Node { width: px(15), height: px(15), flex_shrink: 0.0 }
            Children [ @icon_sq(chevron, 15.0, ink::C8C8) Pickable::IGNORE ]
        })
    } else {
        Box::new(bsn! {
            @icon_sq(chevron, 15.0, ink::C8C8) chevron_visibility Pickable::IGNORE
        })
    };
    let type_label = root_type.map(|kind| bsn! { @label(kind, ink::DIM) Pickable::IGNORE });
    bsn! {
        @{button}
        Node {
            height: px(24),
            flex_shrink: 0.0,
            padding: UiRect { left: px(left), right: px(6) },
            column_gap: px(5),
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(5)),
            overflow: Overflow::clip(),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE }
        Children [
            @{disclosure}
            --
            @icon_sq(icon, 15.0, color) Pickable::IGNORE
            --
            @label(name, color) Pickable::IGNORE
            Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
            --
            @{type_label}
        ]
    }
}

fn label_target(path: AssetPath<'static>, kind: &str) -> Box<dyn Scene> {
    if kind == "WorldAsset" {
        let asset = SceneAsset::World(path.clone());
        let target = AssetTarget(path);
        Box::new(
            bsn! { asset target @crate::ui::accessibility::clickable() on(select_asset) on(asset_menu) },
        )
    } else if kind == "StandardMaterial" {
        let target = AssetTarget(path);
        Box::new(bsn! { Button TabIndex(0) target MaterialEntry on(activate_asset) on(asset_menu) })
    } else {
        let target = AssetTarget(path);
        Box::new(bsn! { Button TabIndex(0) target on(activate_asset) on(asset_menu) })
    }
}

fn label_row(depth: usize, path: AssetPath<'static>, kind: &'static str) -> impl Scene {
    let name = format!("#{}", path.label().unwrap_or_default());
    let target = label_target(path, kind);
    let left = depth as f32 * 16.0 + 46.0;
    bsn! {
        Node {
            min_height: px(24),
            flex_shrink: 0.0,
            padding: UiRect { left: px(left), right: px(6) },
            align_items: AlignItems::Center,
            column_gap: px(5),
        }
        @{target}
        HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
        Children [
            @label(name, ink::E6)
            TextLayout { linebreak: LineBreak::WordOrCharacter }
            Node { flex_grow: 1.0, min_width: px(0) }
            Pickable::IGNORE
            --
            @label(kind, ink::DIM) Pickable::IGNORE
        ]
    }
}

fn folder_tiles(
    state: &AssetBrowserState,
    catalog: &Catalog,
    inspections: &mut Inspections,
    scenes: &mut Vec<Box<dyn Scene>>,
) {
    let entries = match listing(catalog, &state.folder) {
        Ok(entries) => entries,
        Err(message) => {
            scenes.push(Box::new(label(message, ink::DIM)));
            return;
        }
    };
    let entries: Vec<_> = entries
        .iter()
        .filter(|entry| {
            state.filter.is_empty() || entry.name.to_lowercase().contains(&state.filter)
        })
        .collect();
    let limit = state.limit(&state.folder);
    for &entry in entries.iter().take(limit) {
        let file = entry.asset_path();
        let details = file.and_then(|path| inspections.get(path));
        let icon = asset_icon(entry, true);
        let image = details
            .and_then(|details| Some((details.tile_thumbnail.clone()?, details.dimensions?)));
        let art = match (
            image,
            file.zip(details)
                .and_then(|(path, details)| thumbnail_slot(path, details)),
        ) {
            (Some((image, size)), _) => image_art(image, size),
            (None, Some(slot)) => rendered_art(icon, slot),
            (None, None) => icon_art(icon),
        };
        let details = details.filter(|details| !details.labels.is_empty());
        let expanded = details
            .zip(file)
            .map(|(_, path)| state.expanded_files.contains(path));
        let button = entry_button(entry, expanded.is_some());
        let root = tile(entry.name.clone(), art, button, expanded, None);
        if let Some((details, file)) = details.zip(file).filter(|_| expanded == Some(true)) {
            let children: Vec<Box<dyn Scene>> = details
                .labels
                .iter()
                .map(|(name, kind, _)| {
                    let path = file.clone().with_label(name.clone());
                    let child = tile(
                        format!("#{name}"),
                        match label_subject(kind) {
                            Some(subject) => {
                                let path = file.clone().with_label(name.clone());
                                rendered_art(
                                    labeled_asset_icon(kind),
                                    ThumbnailSlot { path, subject },
                                )
                            }
                            None => icon_art(labeled_asset_icon(kind)),
                        },
                        Some(label_target(path, kind)),
                        None,
                        Some(kind),
                    );
                    Box::new(child) as Box<dyn Scene>
                })
                .collect();
            scenes.push(Box::new(expanded_tiles(root, children)));
        } else {
            scenes.push(Box::new(root));
        }
    }
    if entries.len() > limit {
        scenes.push(more_button(&state.folder, entries.len() - limit, 0.0));
    }
}

/// Opens the `many` folder of the project's assets, for the benchmark.
pub(crate) fn show_project_assets(world: &mut World) {
    show_folder(world, RootPath::new(PROJECT_ASSET_SOURCE, "many"));
}

pub(super) fn show_folder(world: &mut World, folder: RootPath) {
    let folder = Folder::Asset(Source::from_name(&folder.root), folder.path);
    if world.resource::<AssetBrowserState>().folder == folder {
        return;
    }
    let mut state = world.resource_mut::<AssetBrowserState>();
    state.expand_path(folder.clone());
    state.folder = folder;
}

fn folder_button(folder: Folder, toggle: bool) -> impl Scene {
    let target = folder.editable().map(|path| {
        let target = FolderTarget(path);
        bsn! { target on(drop_on_folder) }
    });
    let action = OpenFolder { folder, toggle };
    bsn! {
        Button
        TabIndex(0)
        action
        BackgroundColor(Color::NONE)
        HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG }
        on(open_folder)
        @{target}
    }
}

/// The file or folder of the project that an entry stands for.
fn browser_item(entry: &Entry) -> Option<BrowserItem> {
    let (path, folder) = match &entry.kind {
        EntryKind::Folder(folder) => (folder.editable()?, true),
        EntryKind::File(path) => {
            let source = path
                .source()
                .as_str()
                .filter(|source| *source != EMBEDDED)?;
            (RootPath::new(source, path.path()), false)
        }
    };
    // The asset folders themselves stay where they are.
    (path.path != Path::new("")).then_some(BrowserItem { path, folder })
}

fn entry_button(entry: &Entry, expandable: bool) -> Option<Box<dyn Scene>> {
    let button = entry_action(entry, expandable)?;
    let Some(item) = browser_item(entry) else {
        return Some(button);
    };
    Some(Box::new(
        bsn! { @{button} item on(mark_item) on(folder_menu) },
    ))
}

fn entry_action(entry: &Entry, expandable: bool) -> Option<Box<dyn Scene>> {
    match &entry.kind {
        EntryKind::Folder(folder) => Some(Box::new(folder_button(folder.clone(), false))),
        EntryKind::File(path) if crate::project_assets::is_scene(path.path()) => {
            let asset = SceneAsset::Dynamic(path.clone());
            let path = AssetTarget(path.clone());
            Some(Box::new(
                bsn! { asset path @crate::ui::accessibility::clickable() on(open_scene_asset) on(select_asset) on(asset_menu) },
            ))
        }
        EntryKind::File(path) if is_material(path.path()) => {
            let path = AssetTarget(path.clone());
            Some(Box::new(bsn! {
                Button TabIndex(0) path MaterialEntry on(activate_asset) on(asset_menu)
            }))
        }
        EntryKind::File(path) if expandable => {
            let action = ToggleFile(path.clone());
            let path = AssetTarget(path.clone());
            Some(Box::new(bsn! {
                Button
                TabIndex(0)
                action
                path
                on(activate_asset) on(asset_menu)
                on(toggle_file)
            }))
        }
        EntryKind::File(path) => {
            let path = AssetTarget(path.clone());
            Some(Box::new(
                bsn! { Button TabIndex(0) path on(activate_asset) on(asset_menu) },
            ))
        }
    }
}

pub(super) fn is_image(path: &AssetPath) -> bool {
    let extension = path
        .path()
        .extension()
        .and_then(|extension| extension.to_str());
    path.label().is_none()
        && extension.is_some_and(|extension| {
            const IMAGES: [&str; 9] = [
                "png", "jpg", "jpeg", "webp", "bmp", "tga", "ktx2", "dds", "gif",
            ];
            IMAGES.contains(&extension.to_lowercase().as_str())
        })
}

/// Marks entries that can be dropped on an object to give it the material.
#[derive(Component, Clone, Default)]
pub(super) struct MaterialEntry;

fn open_scene_asset(event: On<PointerClick>, assets: Query<&SceneAsset>, mut commands: Commands) {
    if event.button == PointerButton::Primary
        && event.count == 2
        && let Ok(SceneAsset::Dynamic(path)) = assets.get(event.entity)
    {
        let path = path.clone();
        commands.queue(move |world: &mut World| {
            if let Some(file) = scene_asset_file(world, &path) {
                open_tab(world, &file);
            }
        });
    }
}

fn expanded_tiles(root: impl Scene, children: Vec<Box<dyn Scene>>) -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            flex_shrink: 0.0,
            flex_wrap: FlexWrap::Wrap,
            row_gap: px(3),
            column_gap: px(3),
            border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor(colors::WINDOW_BG)
        Children [
            @{root}
            --
            {children}
        ]
    }
}

fn icon_art(icon: &'static str) -> Box<dyn Scene> {
    Box::new(bsn! { @icon_sq(icon, 30.0, ink::C8C8) Pickable::IGNORE })
}

fn image_art(image: Handle<Image>, size: UVec2) -> Box<dyn Scene> {
    let scale = (TILE_THUMBNAIL as f32 / size.max_element() as f32).min(1.0);
    let width = px(size.x as f32 * scale);
    let height = px(size.y as f32 * scale);
    Box::new(bsn! {
        ImageNode { image: {image} }
        Node { width, height, flex_shrink: 0.0 }
        Pickable::IGNORE
    })
}

/// An icon that a picture replaces once it is rendered.
fn rendered_art(icon: &'static str, slot: ThumbnailSlot) -> Box<dyn Scene> {
    let icon = icon_art(icon);
    let size = px(TILE_THUMBNAIL as f32);
    Box::new(bsn! {
        slot
        Node {
            width: size,
            height: size,
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        Pickable::IGNORE
        Children [ @{icon} ]
    })
}

/// What to render for a file, if there is something to see.
fn thumbnail_slot(
    path: &AssetPath<'static>,
    details: &inspection::FileLabels,
) -> Option<ThumbnailSlot> {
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
        _ => None,
    }
}

fn tile(
    name: String,
    art: Box<dyn Scene>,
    button: Option<Box<dyn Scene>>,
    expanded: Option<bool>,
    kind: Option<&'static str>,
) -> impl Scene {
    let background = if expanded == Some(true) {
        colors::ITEM_BG
    } else {
        Color::NONE
    };
    let hover = button.as_ref().map(|_| {
        bsn! { HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE } }
    });
    let chevron = expanded.map(|expanded| {
        let icon = if expanded {
            icons::CHEVRON_DOWN
        } else {
            icons::CHEVRON_RIGHT
        };
        bsn! {
            @icon_sq(icon, 15.0, ink::C8C8)
            Node { position_type: PositionType::Absolute, top: px(13), right: px(5) }
            Pickable::IGNORE
        }
    });
    let type_label = kind.map(|kind| bsn! { @label(kind, ink::DIM) Pickable::IGNORE });
    bsn! {
        @{button}
        @{hover}
        Node {
            width: px(108),
            max_width: percent(100),
            height: px(88),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            align_items: AlignItems::Center,
            row_gap: px(3),
            padding: UiRect::all(px(5)),
            border_radius: BorderRadius::all(px(5)),
            overflow: Overflow::clip(),
        }
        BackgroundColor(background)
        Children [
            @{art}
            --
            @label(name, ink::C8C8)
            TextLayout { linebreak: LineBreak::WordOrCharacter, justify: Justify::Center }
            Node { max_width: percent(100), overflow: Overflow::clip() }
            Pickable::IGNORE
            --
            @{type_label}
            --
            @{chevron}
        ]
    }
}

fn labeled_asset_icon(kind: &str) -> &'static str {
    match kind {
        "WorldAsset" => icons::SQUARES_OVERLAPPING,
        "Mesh" | "GltfMesh" => icons::BOX,
        "Image" => icons::FILE_IMAGE,
        "StandardMaterial" | "GltfMaterial" => icons::CIRCLE_FILLED,
        _ => icons::FILE,
    }
}

fn asset_icon(entry: &Entry, large: bool) -> &'static str {
    if entry.folder().is_some() {
        return icons::FOLDER_FILLED;
    }
    if is_material(Path::new(&entry.name)) {
        return icons::CIRCLE_FILLED;
    }
    if is_shape(Path::new(&entry.name)) {
        return if large { icons::BOX_LARGE } else { icons::BOX };
    }
    match Path::new(&entry.name)
        .extension()
        .and_then(|ext| ext.to_str())
    {
        Some("gltf" | "glb") if large => icons::BOX_LARGE,
        Some("gltf" | "glb") => icons::BOX,
        Some("png" | "jpg" | "jpeg" | "svg" | "webp" | "ktx2") => icons::FILE_IMAGE,
        _ => icons::FILE,
    }
}
