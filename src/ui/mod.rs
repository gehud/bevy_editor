//! The editor window's user interface, built with `bevy_feathers`.
//!
//! Panels live in a docking layout ([`dock`]) that starts out as the "Bevy Editor" Figma
//! design:
//!
//! ```text
//! ┌ title bar ──────────────────────────────────────────────────────────────┐
//! │ Scene Tree    │ main viewport              │ viewport │ Components      │
//! │               │                            ├──────────┤ (inspector)     │
//! │               │                            │ viewport │                 │
//! │               ├────────────────────────────┴──────────┤                 │
//! │               │ Assets                                │                 │
//! └ status bar ─────────────────────────────────────────────────────────────┘
//! ```

mod accessibility;
mod animator;
mod asset_browser;
mod asset_files;
mod asset_uses;
mod axis_gizmo;
mod canvas;
mod changes;
mod console_panel;
mod context_menu;
pub(crate) mod dock;
mod export;
mod game_debug;
mod help;
mod hierarchy;
mod history;
pub mod icons;
mod inspector;
mod live_panel;
mod new_entity;
pub(crate) mod panels;
pub(crate) mod picker;
pub(crate) mod project_menu;
mod project_settings;
mod scale;
mod scene_icons;
mod scrollbars;
mod shortcuts;
pub(crate) mod start;
mod status_bar;
mod style;
mod text_fields;
mod tiles;
mod timeline;
mod title_bar;
mod transform_gizmo;
mod view_menu;
mod viewport;
mod widgets;
mod window_frame;

use bevy::{
    feathers::{
        FeathersPlugins,
        dark_theme::create_dark_theme,
        theme::{SemanticToken, ThemeProps, UiTheme},
    },
    input_focus::tab_navigation::TabGroup,
    picking::{
        events::{PointerDragDrop, PointerState},
        hover::HoverMap,
    },
    prelude::*,
    ui::{UiGlobalTransform, widget::ViewportNode},
};

use crate::extensions::EditorAppExt;
use crate::{scene_edit::RootOrder, scene_file::handle_window_close, scene_instance::SceneAsset};
use hierarchy::SceneTreeState;
use style::colors;

pub(crate) use accessibility::{focus_menu_bar, focus_next_panel};
pub(crate) use animator::delete as delete_animator_part;
#[cfg(test)]
pub(crate) use asset_browser::spawn_focused_assets_panel;
pub(crate) use asset_browser::{
    AssetBrowserState, AssetsView, press_assets_key, register_asset_inspection_source,
    show_project_assets,
};
pub(crate) use asset_files::{
    add_favorite, delete_assets, duplicate_assets, mark, move_assets, new_folder, rename_asset,
    show_asset_folder,
};
pub(crate) use asset_uses::{find_uses, report_assets};
pub(crate) use context_menu::open_for_selection as open_context_menu;
pub(crate) use export::{Export, open as open_export};
pub(crate) use help::show_about;
pub(crate) use hierarchy::SceneTreeRows;
pub(crate) use hierarchy::{
    delete_selection, rename_selection, select_all, toggle_selected_visibility,
};
pub(crate) use inspector::selected_file;
pub use inspector::{InspectorPreview, PreviewTarget, ValueEditorContext, refresh_preview};
pub(crate) use inspector::{InspectorState, InspectorView, SimplePreview};
pub(crate) use inspector::{
    extract_scene, import_files, import_folder, new_asset, new_variant, pick_component,
    read_import_settings, show_asset, unpack_link,
};
pub(crate) use new_entity::{PRESETS, pick_new_entity};
pub(crate) use project_menu::{
    EditorRoot, check_scenes, process_assets, reset_dock, show_console, show_panel,
};
pub(crate) use project_settings::{
    open as open_project_settings, settings_draft, store_extension_settings,
};
pub(crate) use scale::{
    larger as larger_interface, reset as reset_interface, smaller as smaller_interface,
    valid as valid_scale,
};
pub(crate) use shortcuts::open as open_shortcuts;
pub(crate) use style::colors as editor_colors;
pub(crate) use tiles::{paint_tiles, toggle_animation_preview};
pub(crate) use timeline::{
    copy as copy_keys, delete as delete_keys, paste as paste_keys, play as play_animation,
};
pub(crate) use transform_gizmo::{Tool, Tools, set_tool, toggle_local_axes, toggle_snapping};
pub(crate) use view_menu::toggle_wireframe;
pub(crate) use viewport::add_viewport;
pub use viewport::{ViewportSlot, register_demo_assets, spawn_demo_scene};
pub(crate) use widgets::{DialogButton, dialog_button, dialog_layer, dialog_text, dialog_title};

/// Theme tokens the editor adds on top of the feathers dark theme.
pub mod tokens {
    use bevy::feathers::theme::ThemeToken;

    /// Placeholder text in search and filter fields.
    pub const PLACEHOLDER: ThemeToken = ThemeToken::new_static("editor.text.placeholder");
}

/// Where something dropped into a viewport goes: on the ground, or in the plane of a 2D view.
pub(crate) fn drop_point(ray: Ray3d, flat: bool) -> Vec3 {
    if flat {
        return ray.origin.truncate().extend(0.0);
    }
    let distance = ray
        .intersect_plane(Vec3::ZERO, InfinitePlane3d::new(Vec3::Y))
        .unwrap_or(10.0);
    ray.get_point(distance)
}

/// Makes a sprite of an image that is dropped into a 2D viewport.
fn drop_image(
    drop: On<PointerDragDrop>,
    assets: Query<&inspector::AssetTarget>,
    viewports: Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    flat: Query<(), With<Camera2d>>,
    server: Res<AssetServer>,
    mut commands: Commands,
) {
    let (Ok(asset), Ok((viewport, node, transform))) =
        (assets.get(drop.dropped), viewports.get(drop.entity))
    else {
        return;
    };
    if drop.button != PointerButton::Primary
        || !asset_browser::is_image(&asset.0)
        || !viewport.camera.is_some_and(|camera| flat.contains(camera))
    {
        return;
    }
    let position = drop.pointer.position;
    let Some(ray) =
        crate::editor_camera::viewport_ray(position, viewport, node, transform, &cameras)
    else {
        return;
    };
    let name = asset.0.path().file_stem().unwrap_or_default();
    let bundle = (
        Name::new(name.to_string_lossy().into_owned()),
        Sprite::from_image(server.load(asset.0.clone())),
        Transform::from_translation(drop_point(ray, true)),
    );
    commands.queue(move |world: &mut World| {
        if let Err(error) = crate::scene_edit::SceneEdit::spawn(world, None, bundle) {
            crate::dialog::message(world, "Cannot add the sprite", error);
        }
    });
}

/// Picking delivers the same drop event to rows, empty tree space, and viewport slots.
fn drop_scene_asset(
    mut drop: On<PointerDragDrop>,
    sources: Query<&SceneAsset>,
    rows: Query<&hierarchy::RowEntity>,
    viewports: Query<(), With<ViewportSlot>>,
    mut picker: crate::scene_selection::MeshPicker,
    mut commands: Commands,
) {
    if drop.button != PointerButton::Primary {
        return;
    }
    let Ok(asset) = sources.get(drop.dropped) else {
        return;
    };
    drop.propagate(false);
    let parent = rows.get(drop.entity).ok().map(|row| row.0);
    let mut position = Vec3::ZERO;
    if viewports.contains(drop.entity) {
        let Some(place) = picker.place(drop.entity, drop.pointer.position) else {
            return;
        };
        position = place;
    }
    let asset = asset.clone();
    commands.queue(move |world: &mut World| {
        if let Err(err) = asset.instantiate(world, parent, position) {
            crate::dialog::message(world, "Cannot place the scene", err.to_string());
        } else if let Some(parent) = parent {
            world.resource_mut::<SceneTreeState>().expand(parent);
        }
    });
}

/// The entry of the Assets panel that the preview is for.
#[derive(Component)]
struct PreviewOf(Entity);

/// Shows a scene at the pointer while it is dragged over a viewport.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn preview_dragged_scene(
    pointers: Res<PointerState>,
    hovered: Res<HoverMap>,
    parents: Query<&ChildOf>,
    viewports: Query<(), With<ViewportSlot>>,
    sources: Query<&SceneAsset>,
    mut picker: crate::scene_selection::MeshPicker,
    mut previews: Query<(Entity, &PreviewOf, &mut Transform, &mut Visibility)>,
    mut commands: Commands,
) {
    let drag = pointers
        .pointer_buttons
        .iter()
        .filter(|((_, button), _)| *button == PointerButton::Primary)
        .find_map(|((pointer, _), state)| {
            state.dragging.iter().find_map(|(&source, drag)| {
                let asset = sources.get(source).ok()?;
                Some((pointer, source, asset, drag.latest_pos))
            })
        });
    let place = drag.and_then(|(pointer, _, _, position)| {
        // Icons and handles are children of the viewport.
        let viewport = hovered
            .get(pointer)?
            .keys()
            .flat_map(|&entity| std::iter::once(entity).chain(parents.iter_ancestors(entity)))
            .find(|&entity| viewports.contains(entity))?;
        picker.place(viewport, position)
    });
    for (preview, source, mut transform, mut visibility) in &mut previews {
        if drag.is_none_or(|drag| drag.1 != source.0) {
            commands.entity(preview).despawn();
            continue;
        }
        // It stays loaded while the pointer is somewhere else.
        visibility.set_if_neq(match place {
            Some(_) => Visibility::Inherited,
            None => Visibility::Hidden,
        });
        if let Some(place) = place {
            transform.set_if_neq(Transform::from_translation(place));
        }
        return;
    }
    if let Some((_, source, asset, _)) = drag
        && let Some(place) = place
    {
        let asset = asset.clone();
        commands.queue(move |world: &mut World| {
            let preview = asset.preview(world, Transform::from_translation(place));
            world.entity_mut(preview).insert(PreviewOf(source));
        });
    }
}

/// Gives the material to the object under the pointer or the tree row.
fn drop_material(
    drop: On<PointerDragDrop>,
    materials: Query<&inspector::AssetTarget, With<asset_browser::MaterialEntry>>,
    rows: Query<&hierarchy::RowEntity>,
    mut picker: crate::scene_selection::MeshPicker,
    mut commands: Commands,
) {
    if drop.button != PointerButton::Primary {
        return;
    }
    let Ok(material) = materials.get(drop.dropped) else {
        return;
    };
    let target = rows.get(drop.entity).ok().map(|row| row.0).or_else(|| {
        let hits = picker.hits(drop.entity, drop.pointer.position)?;
        hits.first().copied()
    });
    let Some(target) = target else {
        return;
    };
    let path = material.0.clone();
    commands.queue(move |world: &mut World| {
        if let Err(error) = crate::material::assign(world, target, path) {
            crate::dialog::message(world, "Cannot assign the material", error);
        }
    });
}

pub struct EditorUiPlugin;

impl Plugin for EditorUiPlugin {
    fn build(&self, app: &mut App) {
        transform_gizmo::install(app);
        scene_icons::install(app);
        app.insert_resource(bevy::pbr::wireframe::WireframeConfig {
            default_color: Color::srgb(0.05, 0.05, 0.08),
            ..default()
        })
        .add_plugins(bevy::pbr::wireframe::WireframePlugin::default())
        .register_viewport_tool("bevy.camera-preview", |index| {
            if index == 0 {
                view_menu::preview()
            } else {
                Vec::new()
            }
        })
        .add_systems(
            Update,
            (view_menu::update_labels, view_menu::exclude_helpers),
        )
        .add_systems(
            PostUpdate,
            (view_menu::follow_scene_cameras, view_menu::update_preview)
                .before(bevy::transform::TransformSystems::Propagate)
                .before(bevy::ui::UiSystems::Prepare),
        );
        // The cameras of the scene do not render here, so they stay as they are saved.
        bevy_editor_runtime::environment::add_systems::<
            Or<(
                With<crate::editor_camera::EditorCamera>,
                With<view_menu::PreviewCamera>,
                With<canvas::CanvasCamera>,
            )>,
        >(app);
        // Icons come first, so that the gizmo stays on top of them.
        app.register_viewport_tool("bevy.icons", |_| scene_icons::layer())
            .register_viewport_tool("bevy.transform", |_| transform_gizmo::handles());
        crate::commands::register(
            &mut app
                .world_mut()
                .resource_mut::<crate::extensions::Extensions>(),
        );
        inspector::register_extensions(app);
        app.register_editor_panel("bevy.history", "History", history::content);
        changes::register(app);
        timeline::register(app);
        animator::register(app);
        tiles::register(app);
        canvas::register(app);
        bevy_editor_runtime::sprites::add_systems(app);
        bevy_editor_runtime::tilemap::add_systems(app);
        app.add_plugins((FeathersPlugins, bevy_ui_svg::SvgPlugin, dock::DockPlugin))
            .add_plugins((
                asset_browser::AssetBrowserPlugin,
                scrollbars::ScrollbarsPlugin,
                accessibility::AccessibilityPlugin,
            ))
            .add_systems(Update, preview_dragged_scene)
            .init_resource::<accessibility::PanelToFocus>()
            .add_systems(Update, accessibility::focus_panel)
            .insert_resource(UiTheme(editor_theme()))
            .add_systems(
                PreStartup,
                (panels::restore_layout, inspector::restore_view),
            )
            .init_resource::<window_frame::WindowMaximized>()
            .init_resource::<hierarchy::SceneTreeState>()
            .init_resource::<console_panel::ConsoleView>()
            .init_resource::<live_panel::LiveView>()
            .init_resource::<inspector::InspectorState>()
            .init_resource::<inspector::Target>()
            .init_resource::<inspector::PreviewState>()
            .init_resource::<inspector::AssetSelection>()
            .init_resource::<inspector::ImportQueue>()
            .init_resource::<asset_files::MarkedAssets>()
            .add_systems(
                Startup,
                (
                    setup_ui_camera,
                    hierarchy::setup_drop_indicator,
                    editor_root.spawn(),
                ),
            )
            .add_systems(
                PostUpdate,
                (axis_gizmo::update_axis_gizmos.before(bevy::ui::UiSystems::Layout),),
            )
            .add_systems(
                Update,
                (
                    style::update_hover_backgrounds,
                    (scale::apply, text_fields::fit, style::size_menu_items),
                    title_bar::sync_menus,
                    (shortcuts::capture, picker::update, history::update),
                    (project_menu::init_settings_fields, export::update),
                    (console_panel::read_filter, console_panel::update).chain(),
                    title_bar::update_scene_tabs,
                    title_bar::update_game_controls,
                    game_debug::refresh,
                    (
                        live_panel::read_filter,
                        live_panel::follow_selection,
                        live_panel::update_toolbar,
                        live_panel::update_entities,
                        live_panel::update_components,
                        live_panel::refresh_values,
                    )
                        .chain(),
                    (
                        asset_uses::update,
                        crate::dialog::update,
                        crate::dialog::init_prompt,
                    ),
                    (
                        status_bar::update_project_label,
                        status_bar::update_branch,
                        status_bar::update_problem_counts,
                    ),
                    handle_window_close,
                    (
                        crate::commands::dispatch.run_if(accepts_shortcuts),
                        hierarchy::cancel_lost_drag,
                        hierarchy::read_scene_tree_filter,
                        RootOrder::sync,
                        hierarchy::sync_scene_tree,
                        widgets::init_rename_fields,
                    )
                        .chain(),
                    (
                        inspector::cancel_lost_field_preview,
                        inspector::read_inspector_filter,
                        (asset_files::finish, asset_files::finish_copies),
                        inspector::import_dropped_files,
                        inspector::finish_source_import,
                        inspector::follow_target,
                        (
                            inspector::sync_import_settings,
                            inspector::refresh_settings_buttons,
                        )
                            .chain(),
                        (asset_files::follow_selection, asset_files::show_marks).chain(),
                        (inspector::sync_asset_fields, crate::asset_file::sync).chain(),
                        (
                            inspector::refresh_asset_status,
                            inspector::update_preview,
                            inspector::render_preview_models,
                            inspector::turn_preview_models,
                            inspector::fit_images,
                        )
                            .chain(),
                        (inspector::show_filter, inspector::sync_inspector).chain(),
                        inspector::refresh_inspector_fields,
                        inspector::update_custom_fields,
                        inspector::refresh_mixed_values,
                        inspector::refresh_asset_picker,
                    )
                        .chain(),
                    (
                        window_frame::sync_window_maximized,
                        (
                            title_bar::update_maximize_icon,
                            window_frame::toggle_resize_handles,
                            window_frame::toggle_window_outline,
                        ),
                    )
                        .chain(),
                ),
            );
    }
}

fn accepts_shortcuts(
    blockers: Query<(), With<widgets::BlocksShortcuts>>,
    dialogs: Option<Res<crate::dialog::Dialogs>>,
) -> bool {
    blockers.is_empty() && !crate::dialog::is_open(dialogs)
}

/// The feathers dark theme plus the editor's own tokens.
fn editor_theme() -> ThemeProps {
    let mut theme = create_dark_theme();
    let semantic = SemanticToken::new_static("editor.text.placeholder");
    theme
        .token_assignments
        .insert(tokens::PLACEHOLDER, semantic.clone());
    theme.semantic_base.insert(semantic, style::ink::DADA);
    for (token, name, color) in [
        (
            bevy::feathers::tokens::SCROLLBAR_BG,
            "editor.scrollbar",
            Color::NONE,
        ),
        (
            bevy::feathers::tokens::SCROLLBAR_THUMB,
            "editor.scrollbar.thumb",
            colors::SCROLLBAR,
        ),
        (
            bevy::feathers::tokens::SCROLLBAR_THUMB_HOVER,
            "editor.scrollbar.hover",
            style::ink::DIM,
        ),
    ] {
        let semantic = SemanticToken::new_static(name);
        theme.token_assignments.insert(token, semantic.clone());
        theme.semantic_base.insert(semantic, color);
    }
    theme
}

fn setup_ui_camera(mut commands: Commands) {
    commands.spawn((
        Name::new("UI Camera"),
        Camera2d,
        IsDefaultUiCamera,
        crate::editing::EditorOnly,
    ));
}

fn editor_root() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            // Without these the root grows to fit tall panel contents instead of the window.
            min_width: px(0),
            min_height: px(0),
            flex_direction: FlexDirection::Column,
            border: UiRect::all(px(1)),
        }
        BackgroundColor(colors::WINDOW_BG)
        BorderColor::all(colors::WINDOW_BORDER)
        project_menu::EditorRoot
        window_frame::WindowOutline
        TabGroup
        Children [
            @title_bar::title_bar()
            --
            // Editor area: the dock above a status bar.
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                width: percent(100),
                flex_direction: FlexDirection::Column,
                padding: UiRect::horizontal(px(4)),
            }
            Children [
                Node {
                    flex_grow: 1.0,
                    min_height: px(0),
                    width: percent(100),
                }
                dock::DockRoot
                --
                @status_bar::status_bar()
            ]
            --
            @window_frame::resize_handles()
        ]
    }
}
