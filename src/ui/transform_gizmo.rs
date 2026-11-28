//! Screen-space handles for editing the primary scene selection in any viewport.

use std::f32::consts::TAU;

use bevy::{
    feathers::palette,
    picking::{
        events::{PointerClick, PointerDrag, PointerPress},
        hover::Hovered,
    },
    prelude::*,
    transform::TransformSystems,
    ui::{UiGlobalTransform, UiSystems, widget::ViewportNode},
    ui_widgets::Button,
    window::WindowFocused,
};

use crate::{
    editing::{SceneFilter, Selection},
    editor_camera::viewport_ray,
    scene_edit::TransformPreview,
};

use super::{
    icons,
    style::{colors, icon_sq, ink, label},
};

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const AXIS_COLORS: [Color; 3] = [palette::X_AXIS, palette::Y_AXIS, palette::Z_AXIS];
const RADIUS: f32 = 64.0;
const RING_SEGMENTS: usize = 40;
const MOVE_STEP: f32 = 0.5;
const ROTATE_STEP: f32 = 15.0;
const SCALE_STEP: f32 = 0.1;

#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum Tool {
    #[default]
    Select,
    Move,
    Rotate,
    Scale,
}

#[derive(Resource, Default)]
struct Tools {
    tool: Tool,
    snap: bool,
    drag: Option<Drag>,
}

#[derive(Clone, Copy)]
struct Drag {
    target: Entity,
    handle: Entity,
    parent: Option<Entity>,
    initial: Transform,
    pointer: Vec2,
    kind: DragKind,
}

#[derive(Clone, Copy)]
enum DragKind {
    Move {
        origin: Vec3,
        axis: Vec3,
        plane: Dir3,
        start: f32,
    },
    Rotate {
        axis: Dir3,
        motion: RotationMotion,
    },
    Scale {
        axis: usize,
        offset: Vec2,
    },
}

#[derive(Clone, Copy)]
enum RotationMotion {
    Ring { origin: Vec3, start: Vec3 },
    Tangent(Vec2),
}

#[derive(Component, Clone, Copy, Default)]
struct HandleSegment {
    tool: Tool,
    axis: usize,
    start: Vec3,
    end: Vec3,
    width: f32,
}

#[derive(Component, Clone, Default)]
struct ScreenSegment(Vec2);

#[derive(Component, Clone, Default)]
struct SnapButton;

#[derive(Component, Clone, Default)]
struct SnapStep;

pub(super) fn install(app: &mut App) {
    app.init_resource::<Tools>()
        .add_systems(
            Update,
            finish_drag.before(super::hierarchy::scene_tree_shortcuts),
        )
        .add_systems(
            PostUpdate,
            (position_handles, update_toolbar)
                .after(TransformSystems::Propagate)
                .before(UiSystems::Layout),
        );
}

pub(super) fn tool_button(tool: Tool, icon: impl Scene) -> impl Scene {
    bsn! {
        Button
        Node {
            width: px(18),
            height: px(18),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor(Color::NONE)
        tool
        on(pick_tool)
        Children [ @{icon} ]
    }
}

fn pick_tool(
    click: On<PointerClick>,
    buttons: Query<&Tool>,
    mut tools: ResMut<Tools>,
    mut commands: Commands,
) {
    if click.button == PointerButton::Primary
        && let Ok(&tool) = buttons.get(click.entity)
    {
        tools.tool = tool;
        if tools.drag.take().is_some() {
            commands.queue(|world: &mut World| TransformPreview::finish(world, false));
        }
    }
}

pub(super) fn snap_button() -> impl Scene {
    bsn! {
        Button
        Node {
            height: px(18),
            padding: UiRect::horizontal(px(2)),
            align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor(colors::ITEM_BG)
        SnapButton
        on(toggle_snap)
        Children [ @icon_sq(icons::MAGNET, 14.0, ink::E6) ]
    }
}

pub(super) fn snap_step() -> impl Scene {
    bsn! {
        Node {
            min_width: px(40),
            height: px(18),
            padding: UiRect::horizontal(px(4)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
        }
        Children [
            @label("", ink::B9B9)
            SnapStep
        ]
    }
}

fn toggle_snap(click: On<PointerClick>, mut tools: ResMut<Tools>) {
    if click.button == PointerButton::Primary {
        tools.snap = !tools.snap;
    }
}

fn update_toolbar(
    tools: Res<Tools>,
    mut buttons: Query<(&Tool, &mut BackgroundColor)>,
    mut snap_buttons: Query<&mut BackgroundColor, (With<SnapButton>, Without<Tool>)>,
    mut steps: Query<&mut Text, With<SnapStep>>,
) {
    for (tool, mut background) in &mut buttons {
        let color = if *tool == tools.tool {
            colors::TOGGLE_ACTIVE_BG
        } else {
            Color::NONE
        };
        background.set_if_neq(BackgroundColor(color));
    }
    let snap_bg = if tools.snap {
        colors::TOGGLE_ACTIVE_BG
    } else {
        colors::ITEM_BG
    };
    for mut background in &mut snap_buttons {
        background.set_if_neq(BackgroundColor(snap_bg));
    }
    let step = match tools.tool {
        Tool::Select => "",
        Tool::Move => "0.50",
        Tool::Rotate => "15°",
        Tool::Scale => "10%",
    };
    for mut text in &mut steps {
        if text.0 != step {
            step.clone_into(&mut text.0);
        }
    }
}

pub(super) fn handles() -> Vec<Box<dyn Scene>> {
    let mut handles = Vec::new();
    for (index, axis) in AXES.into_iter().enumerate() {
        for tool in [Tool::Move, Tool::Scale] {
            handles.push(segment(tool, index, axis * 0.16, axis * 0.88, 3.0));
            let (start, end, width) = if tool == Tool::Move {
                (0.82, 1.0, 8.0)
            } else {
                (0.87, 1.0, 10.0)
            };
            handles.push(segment(tool, index, axis * start, axis * end, width));
        }
        let u = AXES[(index + 1) % 3];
        let v = AXES[(index + 2) % 3];
        let ring = |step: usize| {
            let angle = step as f32 * TAU / RING_SEGMENTS as f32;
            u * angle.cos() + v * angle.sin()
        };
        for step in 0..RING_SEGMENTS {
            handles.push(segment(
                Tool::Rotate,
                index,
                ring(step),
                ring(step + 1),
                3.0,
            ));
        }
    }
    handles
}

fn segment(tool: Tool, axis: usize, start: Vec3, end: Vec3, width: f32) -> Box<dyn Scene> {
    let segment = HandleSegment {
        tool,
        axis,
        start,
        end,
        width,
    };
    let radius = if tool == Tool::Rotate { 0.0 } else { 2.0 };
    Box::new(bsn! {
        Node {
            position_type: PositionType::Absolute,
            display: Display::None,
            align_items: AlignItems::Center,
        }
        UiTransform::IDENTITY
        ZIndex(1)
        Hovered
        ScreenSegment
        segment
        on(begin_drag)
        on(drag_handle)
        Children [
            Node { width: percent(100), height: px(width), border_radius: BorderRadius::all(px(radius)) }
            BackgroundColor({AXIS_COLORS[axis]})
            Pickable::IGNORE
        ]
    })
}

type Viewports<'w, 's> = Query<
    'w,
    's,
    (
        &'static ViewportNode,
        &'static ComputedNode,
        &'static UiGlobalTransform,
    ),
>;
type Cameras<'w, 's> = Query<'w, 's, (&'static Camera, &'static GlobalTransform)>;

/// Project normalized handle geometry independently for each viewport.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn position_handles(
    tools: Res<Tools>,
    selection: Res<Selection>,
    selected: Query<(&Transform, &GlobalTransform, Option<&ChildOf>), SceneFilter>,
    globals: Query<&GlobalTransform>,
    viewports: Query<(&ViewportNode, &ComputedNode, &Children)>,
    cameras: Cameras,
    mut handles: Query<(
        &HandleSegment,
        &mut ScreenSegment,
        &mut Node,
        &mut UiTransform,
        &Children,
        &Hovered,
    )>,
    mut fills: Query<&mut BackgroundColor>,
) {
    let target = selection
        .primary()
        .and_then(|entity| selected.get(entity).ok());
    for (viewport, computed, children) in &viewports {
        let projection = target.and_then(|(local, target, parent)| {
            let (camera, camera_transform) = cameras.get(viewport.camera?).ok()?;
            let size = computed.size() * computed.inverse_scale_factor();
            if !camera.is_active || size.min_element() <= 0.0 {
                return None;
            }
            let ratio = size / camera.logical_viewport_size()?;
            let project = move |point| {
                camera
                    .world_to_viewport(camera_transform, point)
                    .ok()
                    .map(|point| point * ratio)
            };
            let origin = target.translation();
            let center = project(origin)?;
            let probe = camera_transform.translation().distance(origin).max(1.0);
            let up = project(origin + *camera_transform.up() * probe)?;
            let scale = RADIUS * probe / (up - center).length();
            let parent = parent.and_then(|parent| globals.get(parent.parent()).ok());
            let basis = if tools.tool == Tool::Scale {
                Mat3::from_cols_array_2d(&AXES.map(|axis| {
                    let axis = local.rotation * axis;
                    parent
                        .map_or(axis, |parent| parent.affine().transform_vector3(axis))
                        .normalize_or_zero()
                        .to_array()
                }))
            } else {
                Mat3::IDENTITY
            };
            scale
                .is_finite()
                .then_some(move |point| project(origin + basis * point * scale))
        });

        let highlighted_axis = children.iter().find_map(|child| {
            let (handle, _, _, _, _, hovered) = handles.get(child).ok()?;
            (handle.tool == tools.tool && tools.drag.map_or(hovered.0, |drag| drag.handle == child))
                .then_some(handle.axis)
        });
        for &child in children {
            let Ok((handle, mut screen, mut node, mut transform, fill, _)) = handles.get_mut(child)
            else {
                continue;
            };
            let endpoints = projection
                .filter(|_| tools.tool == handle.tool)
                .and_then(|project| Some((project(handle.start)?, project(handle.end)?)));
            let Some((start, end)) = endpoints else {
                node.set_if_neq(Node {
                    display: Display::None,
                    ..node.clone()
                });
                continue;
            };
            let offset = end - start;
            let length = offset.length();
            let width = length
                + if handle.tool == Tool::Rotate {
                    1.0
                } else {
                    0.0
                };
            let hit_height = handle.width.max(9.0);
            let corner = (start + end - Vec2::new(width, hit_height)) * 0.5;
            let display = if length >= 1.0 {
                Display::Flex
            } else {
                Display::None
            };
            node.set_if_neq(Node {
                display,
                left: px(corner.x),
                top: px(corner.y),
                width: px(width),
                height: px(hit_height),
                ..node.clone()
            });
            let rotation = Rot2::radians(offset.y.atan2(offset.x));
            transform.set_if_neq(UiTransform {
                rotation,
                ..UiTransform::IDENTITY
            });
            let offset = if handle.tool == Tool::Scale {
                offset / (handle.end - handle.start).length()
            } else {
                offset
            };
            screen.0 = offset;

            if let Ok(mut color) = fills.get_mut(fill[0]) {
                color.set_if_neq(BackgroundColor(if highlighted_axis == Some(handle.axis) {
                    Color::WHITE
                } else {
                    AXIS_COLORS[handle.axis]
                }));
            }
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
fn begin_drag(
    mut press: On<PointerPress>,
    handles: Query<(&HandleSegment, &ScreenSegment, &ChildOf)>,
    selection: Res<Selection>,
    viewports: Viewports,
    cameras: Cameras,
    targets: Query<(&Transform, &GlobalTransform, Option<&ChildOf>), SceneFilter>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut tools: ResMut<Tools>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary
        || mouse.any_pressed([MouseButton::Right, MouseButton::Middle])
    {
        return;
    }
    press.propagate(false);
    let Ok((handle, screen, viewport)) = handles.get(press.entity) else {
        return;
    };
    let Some(target) = selection.primary() else {
        return;
    };
    let Ok((&initial, global, parent)) = targets.get(target) else {
        return;
    };
    let Ok((viewport, node, transform)) = viewports.get(viewport.parent()) else {
        return;
    };
    if handle.tool != tools.tool {
        return;
    }
    let pointer = press.pointer.position;
    let axis = AXES[handle.axis];
    let kind = match handle.tool {
        Tool::Select => return,
        Tool::Move => {
            let Some(ray) = viewport_ray(pointer, viewport, node, transform, &cameras) else {
                return;
            };
            let origin = global.translation();
            let Ok(plane) = Dir3::new(*ray.direction - axis * ray.direction.dot(axis)) else {
                return;
            };
            let Some(start) = axis_position(ray, origin, axis, plane) else {
                return;
            };
            DragKind::Move {
                origin,
                axis,
                plane,
                start,
            }
        }
        Tool::Rotate => {
            let Ok(axis) = Dir3::new(axis) else { return };
            let origin = global.translation();
            let motion = viewport_ray(pointer, viewport, node, transform, &cameras)
                .filter(|ray| ray.direction.dot(*axis).abs() > 0.2)
                .and_then(|ray| ring_direction(ray, origin, axis))
                .map_or(
                    RotationMotion::Tangent(screen.0.normalize_or_zero()),
                    |start| RotationMotion::Ring { origin, start },
                );
            DragKind::Rotate { axis, motion }
        }
        Tool::Scale => DragKind::Scale {
            axis: handle.axis,
            offset: screen.0,
        },
    };
    let parent = parent.map(ChildOf::parent);
    tools.drag = Some(Drag {
        target,
        handle: press.entity,
        parent,
        initial,
        pointer,
        kind,
    });
    commands
        .queue(move |world: &mut World| TransformPreview::begin(world, target, initial, parent));
}

fn axis_position(ray: Ray3d, origin: Vec3, axis: Vec3, plane: Dir3) -> Option<f32> {
    let distance = ray.intersect_plane(origin, InfinitePlane3d::new(plane))?;
    Some((ray.get_point(distance) - origin).dot(axis))
}

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
fn drag_handle(
    mut event: On<PointerDrag>,
    tools: Res<Tools>,
    selection: Res<Selection>,
    handles: Query<&ChildOf, With<HandleSegment>>,
    viewports: Viewports,
    cameras: Cameras,
    globals: Query<&GlobalTransform>,
    mut commands: Commands,
) {
    if event.button != PointerButton::Primary {
        return;
    }
    event.propagate(false);
    let Some(drag) = tools.drag.filter(|drag| drag.handle == event.entity) else {
        return;
    };
    if selection.primary() != Some(drag.target) {
        return;
    }
    let Ok(parent) = handles.get(event.entity) else {
        return;
    };
    let Ok((viewport, node, ui_transform)) = viewports.get(parent.parent()) else {
        return;
    };
    if !viewport
        .camera
        .and_then(|camera| cameras.get(camera).ok())
        .is_some_and(|(camera, _)| camera.is_active)
    {
        return;
    }
    let parent = drag
        .parent
        .and_then(|parent| globals.get(parent).ok())
        .copied()
        .unwrap_or_default();
    let pointer = event.pointer.position;
    let displacement = pointer - drag.pointer;
    let mut transform = drag.initial;
    match drag.kind {
        DragKind::Move {
            origin,
            axis,
            plane,
            start,
        } => {
            let Some(ray) = viewport_ray(pointer, viewport, node, ui_transform, &cameras) else {
                return;
            };
            let Some(position) = axis_position(ray, origin, axis, plane) else {
                return;
            };
            let distance = snap(position - start, MOVE_STEP, tools.snap);
            let delta = parent.affine().inverse().transform_vector3(axis * distance);
            if delta.is_finite() {
                transform.translation = drag.initial.translation + delta;
            }
        }
        DragKind::Rotate { axis, motion } => {
            let Ok(local_axis) = Dir3::new(parent.affine().inverse().transform_vector3(*axis))
            else {
                return;
            };
            let radians = match motion {
                RotationMotion::Ring { origin, start } => {
                    let Some(direction) =
                        viewport_ray(pointer, viewport, node, ui_transform, &cameras)
                            .and_then(|ray| ring_direction(ray, origin, axis))
                    else {
                        return;
                    };
                    axis.dot(start.cross(direction)).atan2(start.dot(direction))
                }
                // A nearly edge-on ring has no stable intersection with the pointer ray.
                RotationMotion::Tangent(tangent) => displacement.dot(tangent) / RADIUS,
            };
            let radians = snap(radians, ROTATE_STEP.to_radians(), tools.snap);
            transform.rotation =
                (Quat::from_axis_angle(*local_axis, radians) * drag.initial.rotation).normalize();
        }
        DragKind::Scale { axis, offset } => {
            let change = displacement.dot(offset) / offset.length_squared();
            let factor = 1.0 + snap(change, SCALE_STEP, tools.snap);
            if factor.is_finite() {
                let initial = drag.initial.scale[axis];
                transform.scale[axis] = if initial == 0.0 {
                    factor - 1.0
                } else {
                    initial * factor.max(0.001)
                };
            }
        }
    }
    commands
        .queue(move |world: &mut World| TransformPreview::update(world, drag.target, transform));
}

fn ring_direction(ray: Ray3d, origin: Vec3, axis: Dir3) -> Option<Vec3> {
    let distance = ray.intersect_plane(origin, InfinitePlane3d::new(axis))?;
    (ray.get_point(distance) - origin).try_normalize()
}

fn snap(value: f32, step: f32, enabled: bool) -> f32 {
    if enabled {
        (value / step).round() * step
    } else {
        value
    }
}

fn finish_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut window_focus: MessageReader<WindowFocused>,
    selection: Res<Selection>,
    handles: Query<(), With<HandleSegment>>,
    mut tools: ResMut<Tools>,
    mut commands: Commands,
) {
    let focus_lost = window_focus.read().any(|event| !event.focused);
    let Some(drag) = tools.drag else {
        return;
    };
    let cancel = keys.just_pressed(KeyCode::Escape)
        || focus_lost
        || selection.primary() != Some(drag.target)
        || !handles.contains(drag.handle);
    if cancel || !mouse.pressed(MouseButton::Left) {
        tools.drag = None;
        let commit = !cancel && mouse.just_released(MouseButton::Left);
        commands.queue(move |world: &mut World| TransformPreview::finish(world, commit));
    }
}
