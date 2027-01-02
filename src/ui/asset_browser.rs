//! The Assets panel: the folders and files of the project, and what the editor and plugins embed.
//!
//! - A click selects, and a double-click opens. Ctrl+click and Shift+click select more.
//! - With two columns, the other one shows what is in the open folder.
//! - A search covers all asset folders. `t:Material` finds assets of a type, also in other files.
//! - The favorites above the tree are searches and folders.
//! - Each column takes the keys as a whole, like the Scene Tree. See [`keys`].

mod catalog;
mod favorites;
mod inspection;
mod items;
mod keys;
mod search;
mod thumbnails;
mod toolbar;
mod view;

use std::collections::{BTreeMap, BTreeSet, HashSet};

use accesskit::{NodeId, Role};
use bevy::{
    a11y::AccessibilityNode,
    asset::AssetPath,
    feathers::focus::FocusIndicator,
    input_focus::{InputFocus, tab_navigation::TabIndex},
    picking::{cursor::EntityCursor, events::PointerState},
    prelude::*,
    ui_widgets::{ScrollArea, ScrollIntoView},
    window::SystemCursorIcon,
};

pub(super) use self::inspection::AssetDetails;
pub(crate) use self::inspection::register_asset_inspection_source;
pub(super) use self::inspection::{Inspections, inspection_request, reload_asset_inspection};
pub(super) use self::{
    catalog::{Catalog, Folder, Rescan},
    favorites::Layout,
    items::Key,
    keys::{Select, open_asset, show_in_panel, target_folder},
    thumbnails::{Sources, Subject, Thumbnails, stage},
    view::stem,
};
use self::{
    catalog::{Entry, refresh_catalog},
    favorites::{BUILT_IN, Favorite},
    inspection::DetailsLoader,
    items::Line,
    keys::{click_space, press_key},
    search::{FileTypes, Search},
    toolbar::{AssetFilter, PathBar},
    view::{Look, TILE_GAP, View},
};
pub(crate) use self::{favorites::AssetsView, keys::press_assets_key};
use super::{
    asset_files::{BrowserItem, FolderTarget, MarkedAssets, drop_on_folder},
    hierarchy::{RowEntity, SceneTreeState},
    inspector::AssetTarget,
    style::{colors, ink, label},
    widgets::RenameField,
};
use crate::{project::PROJECT_ASSET_SOURCE, project_assets::RootPath, workspace::Workspace};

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
            .init_resource::<keys::LastClick>()
            .init_resource::<ShownItems>()
            .init_resource::<Catalog>()
            .init_resource::<Rescan>()
            .init_resource::<Thumbnails>()
            .init_asset::<AssetDetails>()
            .init_asset_loader::<DetailsLoader>()
            .add_systems(PreStartup, restore_view)
            .add_systems(Startup, scene_drag_preview.spawn())
            .add_systems(
                Update,
                (
                    refresh_catalog,
                    toolbar::sync_search,
                    sync_browser.run_if(browser_can_rebuild),
                    thumbnails::update,
                    (toolbar::update_footer, toolbar::update_tools),
                    (reveal, count_columns, point_at_current),
                )
                    .chain(),
            )
            .add_systems(Update, update_scene_drag_preview);
    }
}

fn restore_view(workspace: Option<Res<Workspace>>, mut state: ResMut<AssetBrowserState>) {
    if let Some(workspace) = workspace {
        state.view = workspace.assets_view();
    }
}

/// Inspection and catalog results arrive asynchronously. Keep the pressed source
/// entity alive until picking has delivered its drop, and the field while a name is typed.
fn browser_can_rebuild(
    state: Res<PointerState>,
    items: Query<(), With<BrowserItem>>,
    browser: Res<AssetBrowserState>,
    fields: Query<Entity, With<RenameField>>,
    parents: Query<&ChildOf>,
) -> bool {
    let pressed = state.pointer_buttons.values().any(|button| {
        button
            .pressing
            .keys()
            .chain(button.dragging.keys())
            .any(|entity| items.contains(*entity))
    });
    let typing = browser.renaming.is_some()
        && fields.iter().any(|field| {
            parents
                .iter_ancestors(field)
                .any(|parent| items.contains(parent))
        });
    !pressed && !typing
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

/// Names what is dragged: assets, or objects that are about to become a scene.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn update_scene_drag_preview(
    state: Res<PointerState>,
    assets: Query<(Option<&AssetTarget>, Option<&BrowserItem>), Without<RowEntity>>,
    rows: Query<(), With<RowEntity>>,
    tree: Res<SceneTreeState>,
    folders: Query<&bevy::picking::hover::Hovered, With<FolderTarget>>,
    names: Query<&Name>,
    marks: Res<MarkedAssets>,
    preview: Single<(&mut Node, &mut Text), With<SceneDragPreview>>,
) {
    let (mut node, mut text) = preview.into_inner();
    let drag = state
        .pointer_buttons
        .iter()
        .filter(|((_, button), _)| *button == PointerButton::Primary)
        .flat_map(|(_, button)| &button.dragging)
        .find_map(|(entity, drag)| {
            if rows.contains(*entity) {
                // The Scene Tree shows its own targets.
                let over_folder = folders.iter().any(|hovered| hovered.0);
                let [first, others @ ..] = tree.dragged()? else {
                    return None;
                };
                let name = names.get(*first).map_or("Object", |name| name.as_str());
                let name = match others.len() {
                    0 => format!("New scene: {name}"),
                    others => format!("New scene: {name} and {others} more"),
                };
                return over_folder.then_some((name, drag.latest_pos));
            }
            let (asset, item) = assets.get(*entity).ok()?;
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

#[derive(Component, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum AssetColumn {
    Tree,
    /// The open folder, or what a search finds.
    #[default]
    Folder,
}

#[derive(Resource)]
pub(crate) struct AssetBrowserState {
    view: AssetsView,
    folder: Folder,
    expanded: BTreeSet<Folder>,
    expanded_files: HashSet<AssetPath<'static>>,
    favorites_closed: bool,
    search: Search,
    /// The search was not typed, so the field does not have it yet.
    write_search: bool,
    /// How many entries to show, for folders where the user asked for more.
    limits: BTreeMap<Folder, usize>,
    /// The entry whose name is a text field, and where. Both columns can show it.
    renaming: Option<(Key, AssetColumn)>,
    /// The entry to scroll to.
    reveal: Option<Key>,
}

impl Default for AssetBrowserState {
    fn default() -> Self {
        Self {
            view: AssetsView::default(),
            folder: Folder::project(),
            expanded: [Folder::project()].into(),
            expanded_files: HashSet::new(),
            favorites_closed: false,
            search: Search::default(),
            write_search: false,
            limits: BTreeMap::new(),
            renaming: None,
            reveal: None,
        }
    }
}

impl AssetBrowserState {
    #[cfg(test)]
    pub(crate) fn with_view(view: AssetsView) -> Self {
        Self { view, ..default() }
    }

    #[cfg(test)]
    pub(super) fn first_favorite_folder(&self) -> Option<Folder> {
        self.view.favorites.first()?.folder()
    }

    pub(crate) fn view(&self) -> &AssetsView {
        &self.view
    }

    pub(super) fn layout(&self) -> Layout {
        self.view.layout
    }

    pub(super) fn set_layout(&mut self, layout: Layout) {
        self.view.layout = layout;
    }

    /// Whether the folders and their contents have a column each.
    fn is_split(&self) -> bool {
        self.view.layout == Layout::TwoColumns
    }

    fn limit(&self, folder: &Folder) -> usize {
        self.limits.get(folder).copied().unwrap_or(PAGE)
    }

    fn is_expanded(&self, key: &Key) -> bool {
        match key {
            Key::Favorites => !self.favorites_closed,
            Key::Favorite(_) => false,
            Key::Folder(folder) => self.expanded.contains(folder),
            Key::Asset(path) => self.expanded_files.contains(path),
        }
    }

    fn shows_folder(&self, key: &Key) -> bool {
        self.search.is_empty() && matches!(key, Key::Folder(folder) if *folder == self.folder)
    }

    /// Opens a folder, and ends a search.
    fn show(&mut self, folder: Folder) {
        if !self.search.is_empty() {
            self.set_search(Search::default());
        }
        let mut ancestor = if self.is_split() {
            folder.parent()
        } else {
            Some(folder.clone())
        };
        while let Some(folder) = ancestor {
            ancestor = folder.parent();
            self.expanded.insert(folder);
        }
        if self.folder != folder {
            self.folder = folder;
            self.limits.clear();
        }
    }

    fn set_search(&mut self, search: Search) {
        self.write_search |= self.search.text != search.text;
        self.search = search;
        self.limits.clear();
    }

    /// The user typed a search.
    fn type_search(&mut self, text: String) {
        self.search.text = text;
        if self.search.is_empty() {
            self.search.scope = None;
        }
        self.limits.clear();
    }

    /// Those of the editor, then those of the user.
    fn favorites(&self) -> impl Iterator<Item = Favorite> + '_ {
        let built_in = BUILT_IN.iter().map(|(name, text)| {
            let mut favorite = Favorite::of_search(&Search {
                text: (*text).to_owned(),
                scope: None,
            });
            favorite.name = (*name).to_owned();
            favorite
        });
        built_in.chain(self.view.favorites.iter().cloned())
    }

    fn own_favorite(&self, index: usize) -> Option<usize> {
        let own = index.checked_sub(BUILT_IN.len())?;
        (own < self.view.favorites.len()).then_some(own)
    }

    /// Adds a search or a folder, and lets the user name a search.
    fn add_favorite(&mut self, favorite: Favorite) {
        let name_it = !favorite.is_folder();
        self.favorites_closed = false;
        self.view.favorites.push(favorite);
        let key = Key::Favorite(BUILT_IN.len() + self.view.favorites.len() - 1);
        self.reveal = Some(key.clone());
        if name_it {
            self.renaming = Some((key, AssetColumn::Tree));
        }
    }

    pub(super) fn add_favorite_folder(&mut self, folder: Folder) {
        let favorite = Favorite::of_folder(&folder);
        let known = self
            .view
            .favorites
            .iter()
            .any(|other| other.is_folder() && other.folder().as_ref() == Some(&folder));
        if !known {
            self.add_favorite(favorite);
        }
    }

    fn remove_favorite(&mut self, index: usize) {
        if let Some(own) = self.own_favorite(index) {
            self.view.favorites.remove(own);
        }
    }

    /// Ends the renaming of a favorite.
    pub(super) fn name_favorite(&mut self, index: usize, name: &str) {
        if let Some(own) = self.own_favorite(index) {
            self.view.favorites[own].name = name.to_owned();
        }
    }

    pub(super) fn start_renaming(&mut self, key: Key, column: AssetColumn) {
        self.renaming = Some((key, column));
    }

    /// Returns whether the entry was being renamed.
    pub(super) fn stop_renaming(&mut self, key: &Key) -> bool {
        if !(self.renaming.as_ref()).is_some_and(|(other, _)| other == key) {
            return false;
        }
        self.renaming = None;
        true
    }

    /// Follows folders that were moved or renamed.
    pub(super) fn follow(&mut self, to: impl Fn(&Folder) -> Option<Folder>) {
        for favorite in &mut self.view.favorites {
            favorite.moved(&to);
        }
        if let Some(folder) = to(&self.folder) {
            self.folder = folder;
        }
        let expanded = std::mem::take(&mut self.expanded);
        self.expanded = expanded
            .into_iter()
            .map(|folder| to(&folder).unwrap_or(folder))
            .collect();
    }
}

/// What the columns list, from top to bottom.
#[derive(Resource, Default)]
pub(super) struct ShownItems {
    tree: Vec<ShownItem>,
    folder: Vec<ShownItem>,
    keys: [Vec<Key>; 2],
    /// Whether the folder shows tiles, and how many fit next to each other.
    tiles: bool,
    columns: usize,
}

struct ShownItem {
    depth: usize,
    openable: bool,
}

impl ShownItems {
    pub(super) fn of(&self, column: AssetColumn) -> &[Key] {
        &self.keys[column as usize]
    }

    fn items(&self, column: AssetColumn) -> &[ShownItem] {
        match column {
            AssetColumn::Tree => &self.tree,
            AssetColumn::Folder => &self.folder,
        }
    }

    fn openable(&self, column: AssetColumn, index: usize) -> bool {
        self.items(column)[index].openable
    }

    /// The entry that an entry is under.
    fn parent(&self, column: AssetColumn, index: usize) -> Option<usize> {
        let items = self.items(column);
        let depth = items[index].depth;
        items[..index].iter().rposition(|item| item.depth < depth)
    }

    fn set(&mut self, column: AssetColumn, lines: &[Line]) {
        let items = lines.iter().filter_map(|line| match line {
            Line::Item(item) => Some(item),
            _ => None,
        });
        let (shown, keys) = items
            .map(|item| {
                let shown = ShownItem {
                    depth: item.depth,
                    openable: item.expanded.is_some(),
                };
                (shown, item.key.clone())
            })
            .unzip();
        match column {
            AssetColumn::Tree => self.tree = shown,
            AssetColumn::Folder => self.folder = shown,
        }
        self.keys[column as usize] = keys;
    }
}

fn column_node(role: Role, name: &str) -> AccessibilityNode {
    let mut node = accesskit::Node::new(role);
    node.set_label(name);
    node.set_multiselectable();
    AccessibilityNode(node)
}

pub(super) fn asset_browser_content() -> impl Scene {
    let tree = column_node(Role::Tree, "Project");
    let folder = column_node(Role::ListBox, "Assets");
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            min_width: px(0),
            flex_direction: FlexDirection::Column,
        }
        Children [
            @toolbar::toolbar()
            --
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                min_width: px(0),
            }
            Children [
                AssetColumn::Tree
                Name::new("Assets Tree")
                ScrollArea
                TabIndex(0)
                FocusIndicator
                tree
                on(click_space)
                on(press_key)
                Node {
                    width: percent(30),
                    min_height: px(0),
                    flex_shrink: 0.0,
                    padding: UiRect::all(px(4)),
                    overflow: Overflow::scroll_y(),
                    flex_direction: FlexDirection::Column,
                    row_gap: px(1),
                }
                --
                ColumnSplitter
                EntityCursor::System(SystemCursorIcon::EwResize)
                on(drag_splitter)
                Node {
                    width: px(5), flex_shrink: 0.0, justify_content: JustifyContent::Center,
                }
                Children [
                    Node { width: px(1) }
                    BackgroundColor(colors::PANEL_BORDER)
                    Pickable::IGNORE
                ]
                --
                FolderSide
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    min_height: px(0),
                    flex_direction: FlexDirection::Column,
                }
                Children [
                    @toolbar::path_bar()
                    --
                    AssetColumn::Folder
                    Name::new("Assets Active Folder")
                    ScrollArea
                    TabIndex(0)
                    FocusIndicator
                    folder
                    on(click_space)
                    on(press_key)
                    on(drop_on_folder)
                    Node {
                        flex_grow: 1.0,
                        flex_basis: px(0),
                        min_width: px(0),
                        min_height: px(0),
                        padding: UiRect::all(px(SIDE_PADDING)),
                        overflow: Overflow::scroll_y(),
                        align_content: AlignContent::FlexStart,
                    }
                ]
            ]
            --
            @toolbar::footer()
        ]
    }
}

const SIDE_PADDING: f32 = 6.0;

/// The right part of the panel.
#[derive(Component, Clone, Default)]
struct FolderSide;

/// The line between the columns, which can be dragged.
#[derive(Component, Clone, Default)]
struct ColumnSplitter;

type SplitterOnly = (
    With<ColumnSplitter>,
    Without<FolderSide>,
    Without<AssetColumn>,
);

fn drag_splitter(
    mut drag: On<PointerDrag>,
    parents: Query<&ChildOf>,
    areas: Query<&ComputedNode>,
    mut columns: Query<(&AssetColumn, &mut Node)>,
    mut state: ResMut<AssetBrowserState>,
) {
    /// The smallest width of a column.
    const SMALLEST: f32 = 80.0;
    drag.propagate(false);
    let Ok(area) = parents
        .get(drag.entity)
        .and_then(|parent| areas.get(parent.parent()))
    else {
        return;
    };
    let width = area.size().x * area.inverse_scale_factor;
    if drag.button != PointerButton::Primary || width <= 0.0 {
        return;
    }
    // This changes nothing in the columns, so they stay as they are.
    let view = &mut state.bypass_change_detection().view;
    let smallest = (SMALLEST / width).min(0.5);
    view.tree_width = (view.tree_width + drag.delta.x / width).clamp(smallest, 1.0 - smallest);
    for (column, mut node) in &mut columns {
        if *column == AssetColumn::Tree {
            node.width = view.tree_percent();
        }
    }
}

/// Sets the display of a node, and returns whether it is shown.
fn display(node: &mut Mut<Node>, shown: bool) -> bool {
    let display = if shown { Display::Flex } else { Display::None };
    if node.display != display {
        node.display = display;
    }
    shown
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn sync_browser(
    mut state: ResMut<AssetBrowserState>,
    catalog: Res<Catalog>,
    registry: Res<AppTypeRegistry>,
    mut inspections: Inspections,
    (mut shown, rescan): (ResMut<ShownItems>, Res<Rescan>),
    bar: Single<Entity, With<PathBar>>,
    mut side: Single<&mut Node, (With<FolderSide>, Without<AssetColumn>)>,
    mut splitter: Single<&mut Node, SplitterOnly>,
    mut columns: Query<(Entity, &AssetColumn, &mut Node, &mut ScrollPosition)>,
    mut previous: Local<Option<(Folder, Search)>>,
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
        let state = state.bypass_change_detection();
        state
            .expanded_files
            .retain(|path| catalog.contains_file(path));
    }
    // The open folder may be gone, unless it is new and the next scan finds it.
    while catalog.is_changed()
        && !rescan.0
        && !catalog.0.is_empty()
        && !catalog.0.contains_key(&state.folder)
        && !state.folder.is_root()
        && let Some(parent) = state.folder.parent()
    {
        state.folder = parent;
    }

    let searching = !state.search.is_empty();
    let split = state.is_split();
    display(&mut side, split || searching);
    display(&mut splitter, split);

    let crumbs = if searching {
        toolbar::scopes(&state, &catalog)
    } else {
        toolbar::breadcrumbs(&state.folder)
    };
    commands
        .entity(*bar)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {crumbs} ] });

    let current = (state.folder.clone(), state.search.clone());
    let other_folder = previous.as_ref() != Some(&current);
    *previous = Some(current);
    for (body, &column, mut node, mut scroll) in &mut columns {
        let (visible, lines, look) = match column {
            AssetColumn::Tree => {
                let visible = split || !searching;
                let width = if split {
                    state.view.tree_percent()
                } else {
                    percent(100)
                };
                if node.width != width {
                    node.width = width;
                }
                let lines = if visible {
                    items::tree(&state, &catalog, &mut inspections)
                } else {
                    Vec::new()
                };
                (display(&mut node, visible), lines, Look::Row)
            }
            AssetColumn::Folder => {
                if other_folder && state.reveal.is_none() {
                    scroll.0 = Vec2::ZERO;
                }
                let lines = if searching {
                    let types = FileTypes::read(&registry.read());
                    let hide = state.view.hide_embedded;
                    let found =
                        search::find(&state.search, hide, &catalog, &types, &mut inspections);
                    let mut lines =
                        items::page(found.items, &Folder::Sources, &state, &mut inspections);
                    if found.reading {
                        lines.push(Line::Message("Reading files…".into(), 0));
                    } else if lines.is_empty() {
                        lines.push(Line::Message("No matching assets".into(), 0));
                    }
                    lines
                } else if split {
                    let mut lines = items::open_folder(&state, &catalog, &mut inspections);
                    if lines.is_empty() {
                        lines.push(Line::Message("This folder is empty".into(), 0));
                    }
                    lines
                } else {
                    Vec::new()
                };
                let tile = state.view.tile().filter(|_| split);
                shown.tiles = tile.is_some();
                let (direction, wrap, gap) = match tile {
                    Some(_) => (FlexDirection::Row, FlexWrap::Wrap, px(TILE_GAP)),
                    None => (FlexDirection::Column, FlexWrap::NoWrap, px(1)),
                };
                if node.flex_direction != direction || node.row_gap != gap {
                    node.flex_direction = direction;
                    node.flex_wrap = wrap;
                    node.row_gap = gap;
                    node.column_gap = gap;
                }
                // Dropping next to the tiles means the open folder.
                let target = state.folder.editable().filter(|_| split && !searching);
                match target {
                    Some(folder) => commands.entity(body).insert(FolderTarget(folder)),
                    None => commands.entity(body).remove::<FolderTarget>(),
                };
                (true, lines, tile.map_or(Look::Row, Look::Tile))
            }
        };
        shown.set(column, &lines);
        let view = View {
            state: &state,
            column,
            look,
        };
        let scenes: Vec<_> = lines
            .into_iter()
            .map(|line| view.line(line, &mut inspections))
            .collect();
        let mut body = commands.entity(body);
        body.despawn_related::<Children>();
        if visible {
            body.apply_scene(bsn! { Children [ {scenes} ] });
        }
    }
}

/// Scrolls to an entry once it has a place.
fn reveal(
    mut state: ResMut<AssetBrowserState>,
    items: Query<(Entity, &BrowserItem, &ComputedNode)>,
    mut commands: Commands,
) {
    let Some(key) = &state.reveal else {
        return;
    };
    let wanted = match key {
        // The tree shows the folder too, where it may be out of view.
        Key::Favorite(_) => AssetColumn::Tree,
        _ if state.is_split() && !matches!(key, Key::Folder(folder) if *folder == state.folder) => {
            AssetColumn::Folder
        }
        _ => AssetColumn::Tree,
    };
    let found = items
        .iter()
        .filter(|(_, item, node)| item.key == *key && node.size().y > 0.0)
        .max_by_key(|(_, item, _)| item.column == wanted);
    if let Some((entity, _, _)) = found {
        commands.trigger(ScrollIntoView { entity });
        state.bypass_change_detection().reveal = None;
    }
}

/// How many tiles are next to each other, for the arrow keys.
fn count_columns(
    state: Res<AssetBrowserState>,
    nodes: Query<(&AssetColumn, &ComputedNode)>,
    mut shown: ResMut<ShownItems>,
) {
    let Some(size) = state.view.tile() else {
        return;
    };
    for (column, node) in &nodes {
        if *column == AssetColumn::Folder {
            let width = node.size().x * node.inverse_scale_factor - 2.0 * SIDE_PADDING;
            let tile = view::tile_width(size) + TILE_GAP;
            shown.columns = ((width + TILE_GAP) / tile).max(1.0) as usize;
        }
    }
}

/// A column has the focus as a whole, so screen readers need to know which entry is meant.
fn point_at_current(
    mut columns: Query<(&AssetColumn, &mut AccessibilityNode), Without<BrowserItem>>,
    items: Query<(Entity, &BrowserItem)>,
    marks: Res<MarkedAssets>,
) {
    for (column, mut node) in &mut columns {
        let current = marks.current().filter(|_| marks.column() == *column);
        let item = current.and_then(|key| {
            items
                .iter()
                .find(|(_, item)| item.column == *column && item.key == *key)
        });
        let item = item.map(|(entity, _)| NodeId(entity.to_bits()));
        if node.active_descendant() == item {
            continue;
        }
        match item {
            Some(item) => node.set_active_descendant(item),
            None => node.clear_active_descendant(),
        }
    }
}

/// Whether one of the columns has the focus.
pub(super) fn has_focus(focus: &InputFocus, columns: &Query<(), With<AssetColumn>>) -> bool {
    focus.get().is_some_and(|entity| columns.contains(entity))
}

/// Opens the `many` folder of the project's assets, for the benchmark.
pub(crate) fn show_project_assets(world: &mut World) {
    show_folder(world, RootPath::new(PROJECT_ASSET_SOURCE, "many"));
}

/// A panel with nothing selected that has the focus.
#[cfg(test)]
pub(crate) fn spawn_focused_assets_panel(world: &mut World) -> Entity {
    world.init_resource::<crate::dialog::Dialogs>();
    world.init_resource::<MarkedAssets>();
    world.init_resource::<super::inspector::AssetSelection>();
    let panel = world.spawn(AssetColumn::Folder).id();
    let cause = bevy::input_focus::FocusCause::Navigated;
    world.resource_mut::<InputFocus>().set(panel, cause);
    panel
}

pub(super) fn show_folder(world: &mut World, folder: RootPath) {
    let folder = Folder::from(folder);
    if world.resource::<AssetBrowserState>().folder != folder {
        world.resource_mut::<AssetBrowserState>().show(folder);
    }
}

/// Selects a new file or folder, and lets the user type its name.
pub(super) fn show_new(world: &mut World, key: Key) {
    world.resource_mut::<Rescan>().0 = true;
    show_in_panel(world, &key);
    let split = world.resource::<AssetBrowserState>().is_split();
    let column = if split {
        AssetColumn::Folder
    } else {
        AssetColumn::Tree
    };
    keys::select(world, column, &key, Select::Only);
    let mut state = world.resource_mut::<AssetBrowserState>();
    state.reveal = Some(key.clone());
    state.renaming = Some((key, column));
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
