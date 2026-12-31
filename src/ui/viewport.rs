//! Viewport panels: a tool bar above a live view of the edited scene.
//!
//! Each view is a UI node showing the output of its own editor camera
//! (see [`crate::editor_camera`]).

use bevy::{prelude::*, ui_widgets::Button};

use super::axis_gizmo::axis_gizmo;
use super::transform_gizmo::{self, GizmoOption, Tool, tool_button};
use crate::{
    extensions::{CommandPlace, Extensions},
    ui::icons,
};

use super::{
    dock::{DockLayout, DropZone, PanelId},
    panels::{Panels, VIEWPORTS},
    style::{HoverBackground, colors, hex, icon, icon_sq, ink, label},
    title_bar::{CommandButton, run_command},
    widgets::vertical_divider,
};

/// Marks the node that displays viewport `index` (0 = main view).
#[derive(Component, Clone, Copy, Default)]
pub struct ViewportSlot(pub u8);

/// A viewport panel with a tool bar above a live 3D view.
///
/// Extensions add `overlays` to the view and `buttons` to the tool bar.
pub fn viewport_content(
    index: u8,
    overlays: Vec<Box<dyn Scene>>,
    buttons: Vec<Box<dyn Scene>>,
) -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            width: percent(100),
            flex_direction: FlexDirection::Column,
        }
        Children [
            @viewport_toolbar(index, buttons)
            --
            // The 3D view; the axis gizmo sits in its top-right corner.
            Node {
                flex_grow: 1.0,
                min_height: px(0),
                width: percent(100),
                flex_direction: FlexDirection::Column,
                align_items: AlignItems::End,
                padding: UiRect::axes(px(12), px(11)),
                overflow: Overflow::clip(),
            }
            ViewportSlot(index)
            on(super::drop_scene_asset)
            on(super::drop_material)
            on(super::drop_image)
            on(transform_gizmo::begin_body_drag)
            on(transform_gizmo::drag_handle)
            on(super::tiles::begin_stroke)
            on(super::tiles::continue_stroke)
            on(crate::scene_selection::pick_scene)
            on(crate::scene_selection::start_area)
            on(crate::scene_selection::drag_area)
            on(crate::scene_selection::finish_area)
            Children [ @axis_gizmo() -- {overlays} ]
        ]
    }
}

/// A button for each command that extensions put in the tool bar.
pub(super) fn command_buttons(extensions: &Extensions) -> Vec<Box<dyn Scene>> {
    extensions
        .placed(|place| matches!(place, CommandPlace::ViewportToolbar { .. }))
        .map(|(place, command)| -> Box<dyn Scene> {
            let content: Box<dyn Scene> = match place {
                CommandPlace::ViewportToolbar { icon: Some(path) } => {
                    Box::new(icon_sq(path, 16.0, ink::AFAF))
                }
                _ => Box::new(label(command.title.clone(), ink::DCDC)),
            };
            let action = CommandButton(command.run);
            Box::new(bsn! {
                Button
                Node {
                    height: px(18),
                    min_width: px(18),
                    padding: UiRect::horizontal(px(3)),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::Center,
                    border_radius: BorderRadius::all(px(3)),
                    flex_shrink: 0.0,
                }
                HoverBackground { normal: Color::NONE, hover: colors::TOGGLE_ACTIVE_BG }
                action
                on(run_command)
                Children [ @{content} Pickable::IGNORE ]
            })
        })
        .collect()
}

fn viewport_toolbar(index: u8, buttons: Vec<Box<dyn Scene>>) -> impl Scene {
    bsn! {
        Node {
            height: px(30),
            width: percent(100),
            flex_shrink: 0.0,
            padding: UiRect { left: px(6), right: px(8) },
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            border: UiRect::all(px(1)),
            column_gap: px(5),
        }
        BackgroundColor(colors::WINDOW_BG)
        BorderColor { top: colors::PANEL_BORDER, bottom: colors::PANEL_BORDER, left: colors::PANEL_BORDER, right: colors::PANEL_BORDER }
        Children [
            Node { height: percent(100), min_width: px(0), column_gap: px(5), align_items: AlignItems::Center, overflow: Overflow::clip_x() }
            Children [
                @tool_button(Tool::Select, icon_sq(icons::SELECT_TOOL, 18.0, ink::E6))
                --
                @vertical_divider()
                --
                @tool_button(Tool::Move, icon_sq(icons::MOVE_3D, 18.0, ink::AFAF))
                --
                @tool_button(Tool::Rotate, icon_sq(icons::ROTATE_3D, 18.0, ink::AFAF))
                --
                @tool_button(Tool::Scale, icon(icons::SCALE_3D, 15.0, 14.5, ink::AFAF))
                --
                @vertical_divider()
                --
                @transform_gizmo::snap_button()
                --
                @transform_gizmo::snap_step(index)
                --
                @transform_gizmo::gizmo_option(GizmoOption::Axes, "World")
                --
                @transform_gizmo::gizmo_option(GizmoOption::Pivot, "Primary")
                --
                {buttons}
            ]
            --
            @super::view_menu::button(index)
        ]
    }
}

/// Opens another viewport beside the largest one.
pub(crate) fn add_viewport(world: &mut World) {
    let panels = world.resource::<Panels>();
    let layout = world.resource::<DockLayout>();
    let is_viewport = |panel: &PanelId| panels.get(*panel).id == "viewport";
    let Some(panel) = panels
        .ids()
        .filter(is_viewport)
        .find(|panel| layout.leaf_of(*panel).is_none())
    else {
        let text = format!("All {VIEWPORTS} viewports are open.");
        return crate::dialog::message(world, "New Viewport", text);
    };
    let beside = panels
        .ids()
        .filter(is_viewport)
        .find_map(|panel| layout.leaf_of(panel))
        .unwrap_or_else(|| layout.first_leaf());
    let mut layout = world.resource_mut::<DockLayout>();
    layout.add_panel(panel, beside);
    layout.move_panel(panel, beside, DropZone::Right);
}

// Stable handles let a saved demo scene reference these assets across editor sessions.
const HEAD: Handle<Mesh> = bevy::asset::uuid_handle!("15560cf8-41df-45dd-878f-e144aca76c01");
const BODY: Handle<Mesh> = bevy::asset::uuid_handle!("15560cf8-41df-45dd-878f-e144aca76c02");
const TAIL: Handle<Mesh> = bevy::asset::uuid_handle!("15560cf8-41df-45dd-878f-e144aca76c03");
const MATERIAL: Handle<StandardMaterial> =
    bevy::asset::uuid_handle!("15560cf8-41df-45dd-878f-e144aca76c04");

pub fn register_demo_assets(
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<StandardMaterial>>,
) {
    meshes.insert(HEAD.id(), Sphere::new(0.55).into()).unwrap();
    meshes
        .insert(BODY.id(), Capsule3d::new(0.75, 1.6).into())
        .unwrap();
    meshes
        .insert(TAIL.id(), Cone::new(0.45, 1.6).into())
        .unwrap();
    materials
        .insert(
            MATERIAL.id(),
            StandardMaterial {
                base_color: hex(0x8FB3DE),
                perceptual_roughness: 0.6,
                ..default()
            },
        )
        .unwrap();
}

pub fn spawn_demo_scene(mut commands: Commands) {
    commands.spawn((
        Name::new("Directional Light"),
        DirectionalLight {
            illuminance: 8_000.0,
            ..default()
        },
        Transform::from_xyz(4.0, 8.0, 6.0).looking_at(Vec3::ZERO, Vec3::Y),
    ));

    commands.spawn((
        Name::new("Stanford Dragon"),
        Transform::default(),
        Visibility::default(),
        children![
            (
                Name::new("Head"),
                Mesh3d(HEAD),
                MeshMaterial3d(MATERIAL),
                Transform::from_xyz(-1.4, 1.9, 0.2),
            ),
            (
                Name::new("Body"),
                Mesh3d(BODY),
                MeshMaterial3d(MATERIAL),
                Transform::from_xyz(0.0, 1.0, 0.0)
                    .with_rotation(Quat::from_rotation_z(std::f32::consts::FRAC_PI_2 * 0.6)),
            ),
            (
                Name::new("Tail"),
                Mesh3d(TAIL),
                MeshMaterial3d(MATERIAL),
                Transform::from_xyz(1.5, 0.45, -0.3)
                    .with_rotation(Quat::from_rotation_z(-std::f32::consts::FRAC_PI_2)),
            ),
        ],
    ));
}
