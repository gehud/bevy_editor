//! What is above and below the columns of the Assets panel.

use bevy::{
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    text::EditableText,
    ui::UiGlobalTransform,
    ui_widgets::{
        Activate, Button, Slider, SliderRange, SliderStep, SliderThumb, SliderValue, TrackClick,
        ValueChange,
    },
};
use bevy_editor_runtime::asset_file::AssetFile;

use super::{
    AssetBrowserState,
    catalog::{Catalog, Folder},
    favorites::{Favorite, TILE_SIZES, TILE_STEP},
    items::Key,
    keys::{rename_favorite, target_folder},
    search::{TYPES, toggle_type},
};
use crate::ui::{
    asset_files::{FolderTarget, MarkedAssets, drop_on_folder, new_folder},
    context_menu::{menu_item, open_items},
    icons,
    inspector::{asset_kinds, create_asset, create_scene_asset, import_files, import_folder},
    style::{HoverBackground, colors, icon_sq, ink, label},
    widgets::search_field,
};

const HEIGHT: f32 = 24.0;

/// The container of the search field.
#[derive(Component, Clone, Default)]
pub(super) struct AssetFilter;

/// The path of the open folder, or where a search looks.
#[derive(Component, Clone, Default)]
pub(super) struct PathBar;

#[derive(Component, Clone, Default)]
pub(super) struct FooterText;

#[derive(Component, Clone, Default)]
pub(super) struct SizeSlider;

/// The part of the slider that moves, in the area that it moves in.
#[derive(Component, Clone, Default)]
pub(super) struct SizeThumb;

#[derive(Component, Clone, Copy, Default, PartialEq)]
pub(super) enum Tool {
    #[default]
    Create,
    Types,
    Save,
    Embedded,
}

/// A button with an icon.
fn tool(icon: &'static str, tool: Tool) -> impl Scene {
    bsn! {
        Button
        TabIndex(0)
        tool
        Node {
            height: px(HEIGHT),
            min_width: px(HEIGHT),
            padding: UiRect::horizontal(px(5)),
            column_gap: px(3),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        on(use_tool)
        Children [ @icon_sq(icon, 15.0, ink::E6) Pickable::IGNORE ]
    }
}

pub(super) fn toolbar() -> impl Scene {
    bsn! {
        Node {
            height: px(34),
            flex_shrink: 0.0,
            padding: UiRect::axes(px(6), px(5)),
            align_items: AlignItems::Center,
            column_gap: px(5),
            border: UiRect::bottom(px(1)),
        }
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            @tool(icons::PLUS, Tool::Create)
            --
            @search_field("Search...", icons::SEARCH, 15.0, ink::B1B1)
            AssetFilter
            Node { flex_grow: 1.0, min_width: px(60) }
            --
            @tool(icons::SHAPES, Tool::Types)
            --
            @tool(icons::STAR, Tool::Save)
            --
            @tool(icons::EYE, Tool::Embedded)
            Children [ @label("embedded", ink::E6) Pickable::IGNORE ]
        ]
    }
}

pub(super) fn path_bar() -> impl Scene {
    bsn! {
        PathBar
        Node {
            height: px(26),
            flex_shrink: 0.0,
            padding: UiRect::horizontal(px(6)),
            align_items: AlignItems::Center,
            overflow: Overflow::clip(),
            border: UiRect::bottom(px(1)),
        }
        BorderColor::all(colors::PANEL_BORDER)
    }
}

/// The path of the selected entry, and the size of the tiles.
pub(super) fn footer() -> impl Scene {
    let start = *TILE_SIZES.start() - TILE_STEP;
    let (range, step) = (
        SliderRange::new(start, *TILE_SIZES.end()),
        SliderStep(TILE_STEP),
    );
    bsn! {
        Node {
            height: px(24),
            flex_shrink: 0.0,
            padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center,
            column_gap: px(12),
            border: UiRect::top(px(1)),
        }
        BorderColor::all(colors::PANEL_BORDER)
        Children [
            Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
            Children [ @label("", ink::B9B9) FooterText Pickable::IGNORE ]
            --
            // Screen readers use the text before a slider as its name. This one has none of its own.
            Slider { track_click: TrackClick::Snap }
            SizeSlider
            TabIndex(0)
            SliderValue(start)
            range
            step
            on(change_size)
            Node {
                width: px(110),
                height: px(16),
                flex_shrink: 0.0,
                align_items: AlignItems::Center,
            }
            Children [
                Node { width: percent(100), height: px(2), border_radius: BorderRadius::all(px(1)) }
                BackgroundColor(colors::ITEM_BG_ACTIVE)
                Pickable::IGNORE
                --
                Node {
                    position_type: PositionType::Absolute,
                    left: px(0),
                    right: px(10),
                    top: px(3),
                    height: px(10),
                }
                Pickable::IGNORE
                Children [
                    SliderThumb
                    SizeThumb
                    Node {
                        position_type: PositionType::Absolute,
                        width: px(10),
                        height: px(10),
                        border_radius: BorderRadius::MAX,
                    }
                    BackgroundColor(ink::B9B9)
                    HoverBackground { normal: ink::B9B9, hover: ink::F2F2 }
                ]
            ]
        ]
    }
}

fn change_size(change: On<ValueChange<f32>>, mut state: ResMut<AssetBrowserState>) {
    // Only whole steps build the tiles again.
    let size = (change.value / TILE_STEP).round() * TILE_STEP;
    let size = if size < *TILE_SIZES.start() {
        0.0
    } else {
        size
    };
    if state.view.tile_size != size {
        state.view.tile_size = size;
    }
}

/// Keeps the slider and the footer up to date.
pub(super) fn update_footer(
    state: Res<AssetBrowserState>,
    marks: Res<MarkedAssets>,
    mut text: Single<&mut Text, With<FooterText>>,
    slider: Single<(Entity, &SliderValue, &SliderRange, &mut Node), With<SizeSlider>>,
    mut thumb: Single<&mut Node, (With<SizeThumb>, Without<SizeSlider>)>,
    mut commands: Commands,
) {
    if !state.is_changed() && !marks.is_changed() {
        return;
    }
    let described = match marks.keys().len() {
        0 | 1 => marks.current().map_or_else(String::new, |key| match key {
            Key::Favorites => String::new(),
            Key::Favorite(index) => {
                let favorite = state.favorites().nth(*index);
                favorite.map_or_else(String::new, |favorite| {
                    let folder = favorite.folder().map(|folder| folder.to_string());
                    let parts = [favorite.search.clone(), folder.unwrap_or_default()];
                    parts.join(" ").trim().to_owned()
                })
            }
            Key::Folder(folder) => folder.to_string(),
            Key::Asset(path) => path.to_string(),
        }),
        count => format!("{count} selected"),
    };
    if text.0 != described {
        text.0 = described;
    }
    let (entity, value, range, mut node) = slider.into_inner();
    let size = state.view.tile().unwrap_or(range.start());
    if value.0 != size {
        commands.entity(entity).insert(SliderValue(size));
    }
    let left = percent(range.thumb_position(size) * 100.0);
    if thumb.left != left {
        thumb.left = left;
    }
    // A single column has no tiles.
    let display = if state.is_split() {
        Display::Flex
    } else {
        Display::None
    };
    if node.display != display {
        node.display = display;
    }
}

/// Reads the search field, and writes searches from elsewhere into it.
pub(super) fn sync_search(
    mut inputs: Query<(Entity, &mut EditableText)>,
    parents: Query<&ChildOf>,
    filters: Query<(), With<AssetFilter>>,
    mut state: ResMut<AssetBrowserState>,
) {
    let write = state.write_search;
    for (input, mut text) in &mut inputs {
        if !write && !text.is_changed() {
            continue;
        }
        let of_panel = |parent| filters.contains(parent);
        if !parents.iter_ancestors(input).any(of_panel) {
            continue;
        }
        if write {
            text.editor_mut().set_text(&state.search.text);
            state.bypass_change_detection().write_search = false;
        } else {
            let typed = text.value().to_string();
            if state.search.text != typed {
                state.type_search(typed);
            }
        }
    }
}

/// Shows which tools are on, and which have nothing to do.
pub(super) fn update_tools(
    state: Res<AssetBrowserState>,
    tools: Query<(Ref<Tool>, &Children)>,
    mut icons: Query<(&mut bevy_ui_svg::SvgIcon, &mut ImageNode)>,
    server: Res<AssetServer>,
) {
    for (tool, children) in &tools {
        if !state.is_changed() && !tool.is_added() {
            continue;
        }
        let (on, usable) = match *tool {
            Tool::Create => (false, true),
            Tool::Types => (state.search.query().has_types(), true),
            Tool::Save => (false, !state.search.is_empty()),
            Tool::Embedded => (false, true),
        };
        let color = match (on, usable) {
            (true, _) => colors::INSTANCE,
            (_, true) => ink::E6,
            (_, false) => ink::DIM.with_alpha(0.5),
        };
        for &child in children {
            let Ok((mut icon, mut image)) = icons.get_mut(child) else {
                continue;
            };
            if image.color != color {
                image.color = color;
            }
            if *tool == Tool::Embedded {
                let path = if state.view.hide_embedded {
                    icons::EYE_OFF
                } else {
                    icons::EYE
                };
                if icon.svg.path().is_none_or(|old| old.to_string() != path) {
                    icon.svg = server.load(path);
                }
            }
        }
    }
}

fn use_tool(
    activate: On<Activate>,
    tools: Query<(&Tool, &ComputedNode, &UiGlobalTransform)>,
    mut commands: Commands,
) {
    let Ok((&tool, node, transform)) = tools.get(activate.entity) else {
        return;
    };
    let anchor = Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    );
    commands.queue(move |world: &mut World| match tool {
        Tool::Create => open_create_menu(world, anchor),
        Tool::Types => open_type_menu(world, anchor),
        Tool::Save => save_search(world),
        Tool::Embedded => {
            let mut state = world.resource_mut::<AssetBrowserState>();
            state.view.hide_embedded = !state.view.hide_embedded;
            let hidden = state.view.hide_embedded;
            if hidden && state.folder.is_embedded() {
                state.show(Folder::project());
            }
            if hidden && state.search.scope.as_ref().is_some_and(Folder::is_embedded) {
                state.search.scope = None;
            }
        }
    });
}

fn open_create_menu(world: &mut World, anchor: Rect) {
    let writable = target_folder(world).is_some();
    let kinds: Vec<(&'static str, AssetFile)> = {
        let registry = world.resource::<AppTypeRegistry>().read();
        let kinds = asset_kinds(&registry).into_iter();
        kinds
            .filter_map(|kind| Some((kind.name, kind.file?)))
            .collect()
    };
    let mut items = vec![
        menu_item("Folder", writable, new_folder),
        menu_item("Scene", writable, create_scene_asset),
    ];
    items.extend(kinds.into_iter().map(|(name, file)| {
        let shown = shown_type(name);
        menu_item(shown, writable, move |world| {
            let value = (file.default)();
            create_asset(world, &file, value.as_ref(), &format!("New {shown}"));
        })
    }));
    items.push(menu_item("Import Files…", writable, import_files));
    items.push(menu_item("Import Folder…", writable, import_folder));
    open_items(world, anchor, items);
}

/// The name of a type as the menus show it: `Material` for `StandardMaterial`.
fn shown_type(name: &'static str) -> &'static str {
    let known = TYPES.iter().find(|(_, other)| *other == name);
    known.map_or(name, |(shown, _)| shown)
}

fn open_type_menu(world: &mut World, anchor: Rect) {
    let mut types: Vec<(String, String)> = TYPES
        .iter()
        .map(|(shown, name)| ((*shown).to_owned(), (*name).to_owned()))
        .collect();
    {
        let registry = world.resource::<AppTypeRegistry>().read();
        for kind in asset_kinds(&registry) {
            // Such files load as something else, which has a type of its own.
            if (kind.file.as_ref()).is_some_and(|file| file.asset_type != file.type_id) {
                continue;
            }
            let known = types
                .iter()
                .any(|(shown, name)| shown == kind.name || name == kind.name);
            if !known {
                types.push((kind.name.to_owned(), kind.name.to_owned()));
            }
        }
    }
    let query = world.resource::<AssetBrowserState>().search.query();
    let items = types
        .into_iter()
        .map(|(shown, name)| {
            let mark = if query.asks_for(&name) {
                "✓  "
            } else {
                "    "
            };
            menu_item(format!("{mark}{shown}"), true, move |world| {
                let mut state = world.resource_mut::<AssetBrowserState>();
                let mut search = state.search.clone();
                search.text = toggle_type(&search.text, &shown);
                state.set_search(search);
            })
        })
        .collect();
    open_items(world, anchor, items);
}

fn save_search(world: &mut World) {
    let mut state = world.resource_mut::<AssetBrowserState>();
    if state.search.is_empty() {
        return;
    }
    let favorite = Favorite::of_search(&state.search);
    state.add_favorite(favorite);
}

pub(super) fn favorite_menu(world: &mut World, index: usize, position: Vec2) {
    let own = world
        .resource::<AssetBrowserState>()
        .own_favorite(index)
        .is_some();
    let items = vec![
        menu_item("Rename", own, move |world| rename_favorite(world, index)),
        menu_item("Remove from Favorites", own, move |world| {
            world
                .resource_mut::<AssetBrowserState>()
                .remove_favorite(index);
        }),
    ];
    open_items(world, Rect::from_corners(position, position), items);
}

#[derive(Component, Clone)]
struct Crumb(Folder);

#[derive(Component, Clone)]
struct Scope(Option<Folder>);

fn bar_button(name: String, color: Color, background: Color) -> impl Scene {
    bsn! {
        Button
        TabIndex(0)
        Node {
            height: px(20),
            padding: UiRect::horizontal(px(5)),
            flex_shrink: 0.0,
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE }
        Children [ @label(name, color) Pickable::IGNORE ]
    }
}

/// The path of the open folder.
pub(super) fn breadcrumbs(open: &Folder) -> Vec<Box<dyn Scene>> {
    let mut path = vec![open.clone()];
    while let Some(parent) = path.last().and_then(Folder::parent) {
        path.push(parent);
    }
    let mut scenes: Vec<Box<dyn Scene>> = Vec::new();
    let folders = path
        .into_iter()
        .rev()
        .filter(|folder| *folder != Folder::Sources);
    for folder in folders {
        if !scenes.is_empty() {
            scenes.push(Box::new(
                bsn! { @icon_sq(icons::CHEVRON_RIGHT, 12.0, ink::DIM) Pickable::IGNORE },
            ));
        }
        let color = if folder == *open {
            ink::EBEB
        } else {
            ink::B9B9
        };
        let name = folder.name();
        let target = folder.editable().map(|path| {
            let target = FolderTarget(path);
            bsn! { target on(drop_on_folder) }
        });
        let crumb = Crumb(folder);
        scenes.push(Box::new(bsn! {
            @bar_button(name, color, Color::NONE)
            crumb
            on(open_crumb)
            @{target}
        }));
    }
    scenes
}

fn open_crumb(
    event: On<Activate>,
    crumbs: Query<&Crumb>,
    mut state: ResMut<AssetBrowserState>,
    mut marks: ResMut<MarkedAssets>,
) {
    if let Ok(Crumb(folder)) = crumbs.get(event.entity) {
        state.show(folder.clone());
        marks.clear();
    }
}

/// Where a search can look: everywhere, in one of the asset folders, or in the open folder.
pub(super) fn scopes(state: &AssetBrowserState, catalog: &Catalog) -> Vec<Box<dyn Scene>> {
    let roots = match catalog.0.get(&Folder::Sources) {
        Some(Ok(entries)) => entries.as_slice(),
        _ => &[],
    };
    let mut folders: Vec<_> = roots
        .iter()
        .filter_map(|entry| entry.folder())
        .filter(|folder| !(state.view.hide_embedded && folder.is_embedded()))
        .cloned()
        .collect();
    let scope = state.search.scope.as_ref();
    for folder in [Some(&state.folder), scope].into_iter().flatten() {
        if !folders.contains(folder) && *folder != Folder::Sources {
            folders.push(folder.clone());
        }
    }
    let mut scenes: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
        @label("Search in:", ink::DIM)
        Node { margin: UiRect::right(px(4)), flex_shrink: 0.0 }
        Pickable::IGNORE
    })];
    let all = std::iter::once((None, "All".to_owned()));
    let folders = folders.into_iter().map(|folder| {
        let name = folder.name();
        (Some(folder), name)
    });
    for (folder, name) in all.chain(folders) {
        let chosen = folder.as_ref() == scope;
        let (color, background) = if chosen {
            (ink::EBEB, colors::ITEM_BG_ACTIVE)
        } else {
            (ink::B9B9, Color::NONE)
        };
        let scope = Scope(folder);
        scenes.push(Box::new(bsn! {
            @bar_button(name, color, background)
            scope
            on(choose_scope)
        }));
    }
    scenes
}

fn choose_scope(event: On<Activate>, scopes: Query<&Scope>, mut state: ResMut<AssetBrowserState>) {
    if let Ok(Scope(folder)) = scopes.get(event.entity) {
        state.search.scope = folder.clone();
        state.limits.clear();
    }
}
