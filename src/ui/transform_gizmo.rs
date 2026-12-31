//! Screen-space handles for editing scene selections in any viewport.

use std::f32::consts::TAU;

use bevy::{
    feathers::{
        controls::{FeathersNumberInput, NumberInputValue},
        palette,
    },
    math::Affine3A,
    picking::{
        events::{PointerClick, PointerDrag, PointerDragStart, PointerPress},
        hover::Hovered,
    },
    prelude::*,
    transform::TransformSystems,
    ui::{UiGlobalTransform, UiSystems, widget::ViewportNode},
    ui_widgets::{Button, ValueChange},
    window::WindowFocused,
};

use crate::{
    editing::{SceneFilter, Selection},
    editor_camera::viewport_ray,
    scene_edit::TransformPreview,
    scene_instance::InstanceMember,
    scene_selection::{MeshPicker, click_target},
};

use super::{
    icons,
    style::{colors, icon_sq, ink, label},
    viewport::ViewportSlot,
};

const AXES: [Vec3; 3] = [Vec3::X, Vec3::Y, Vec3::Z];
const AXIS_COLORS: [Color; 3] = [palette::X_AXIS, palette::Y_AXIS, palette::Z_AXIS];
/// Handles with these indices move in the plane across axis 0, 1 or 2.
const PLANES: std::ops::Range<usize> = 3..6;
/// This handle scales all axes alike.
const UNIFORM: usize = 6;
const RADIUS: f32 = 64.0;
const RING_SEGMENTS: usize = 40;
const MOVE_STEP: f32 = 0.5;
const FLAT_STEP: f32 = 16.0;
/// How far the pointer has to move before it drags an object by its body.
const BODY_THRESHOLD: f32 = 4.0;
const ROTATE_STEP: f32 = 15.0;
const SCALE_STEP: f32 = 0.1;

#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) enum Tool {
    #[default]
    Select,
    Move,
    Rotate,
    Scale,
    /// Paints the selected tilemap, see [`super::tiles`].
    Paint,
}

#[derive(Resource)]
pub(crate) struct Tools {
    tool: Tool,
    snap: bool,
    local_axes: bool,
    center_pivot: bool,
    move_step: f32,
    /// The step in 2D views, in pixels.
    flat_step: f32,
    rotate_step: f32,
    scale_step: f32,
    drag: Option<Drag>,
}

impl Default for Tools {
    fn default() -> Self {
        Self {
            tool: Tool::Select,
            snap: false,
            local_axes: false,
            center_pivot: false,
            move_step: MOVE_STEP,
            flat_step: FLAT_STEP,
            rotate_step: ROTATE_STEP,
            scale_step: SCALE_STEP * 100.0,
            drag: None,
        }
    }
}

impl Tools {
    pub(crate) fn flat_step(&self) -> f32 {
        self.flat_step
    }

    /// Whether objects in 2D views can be dragged without a handle.
    pub(crate) fn drags_objects(&self, keys: &ButtonInput<KeyCode>) -> bool {
        matches!(self.tool, Tool::Select | Tool::Move)
            && !keys.any_pressed([
                KeyCode::ShiftLeft,
                KeyCode::ShiftRight,
                KeyCode::ControlLeft,
                KeyCode::ControlRight,
                KeyCode::SuperLeft,
                KeyCode::SuperRight,
                KeyCode::AltLeft,
                KeyCode::AltRight,
            ])
    }

    pub(crate) fn is(&self, tool: Tool) -> bool {
        self.tool == tool
    }

    /// Whether the pointer does something else than selecting.
    pub(crate) fn is_pointer_used(&self) -> bool {
        self.tool == Tool::Paint
            || self
                .drag
                .as_ref()
                .is_some_and(|drag| drag.body == Some(true))
    }

    fn step(&self, flat: bool) -> f32 {
        match self.tool {
            Tool::Select | Tool::Move | Tool::Paint if flat => self.flat_step,
            Tool::Select | Tool::Move | Tool::Paint => self.move_step,
            Tool::Rotate => self.rotate_step,
            Tool::Scale => self.scale_step,
        }
    }
}

struct Drag {
    selection: Selection,
    handle: Entity,
    targets: Vec<DragTarget>,
    pointer: Vec2,
    kind: DragKind,
    pivot: Vec3,
    basis: Quat,
    /// In a 2D view, where objects snap to the grid instead of by steps from their old place.
    flat: bool,
    /// For a drag without a handle, whether the pointer has moved far enough.
    body: Option<bool>,
}

struct DragTarget {
    entity: Entity,
    initial: Transform,
    parent: Option<Entity>,
    parent_world: Affine3A,
    global: Affine3A,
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
    Plane {
        origin: Vec3,
        normal: Dir3,
        axes: [Vec3; 2],
        start: Vec3,
    },
    Scale {
        axis: usize,
        offset: Vec2,
    },
    ScaleAll,
}

#[derive(Clone, Copy)]
enum RotationMotion {
    Ring { origin: Vec3, start: Vec3 },
    Tangent(Vec2),
}

#[derive(Component, Clone, Copy, Default)]
pub(super) struct HandleSegment {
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

#[derive(Component, Clone, Copy, Default)]
struct SnapStep(u8);

pub(super) fn install(app: &mut App) {
    app.init_resource::<Tools>()
        .add_systems(Update, finish_drag.before(crate::commands::dispatch))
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
        super::accessibility::KeyClicks
        on(pick_tool)
        Children [ @{icon} ]
    }
}

fn change_tools(world: &mut World, change: impl FnOnce(&mut Tools)) {
    let mut tools = world.resource_mut::<Tools>();
    change(&mut tools);
    if tools.drag.take().is_some() {
        TransformPreview::finish(world, false);
    }
}

pub(crate) fn set_tool(world: &mut World, tool: Tool) {
    change_tools(world, |tools| tools.tool = tool);
}

pub(crate) fn toggle_snapping(world: &mut World) {
    change_tools(world, |tools| tools.snap = !tools.snap);
}

pub(crate) fn toggle_local_axes(world: &mut World) {
    change_tools(world, |tools| tools.local_axes = !tools.local_axes);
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
        super::accessibility::KeyClicks
        on(toggle_snap)
        Children [ @icon_sq(icons::MAGNET, 14.0, ink::E6) ]
    }
}

pub(super) fn snap_step(index: u8) -> impl Scene {
    let step = SnapStep(index);
    bsn! {
        @FeathersNumberInput
        Node { width: px(47), height: px(18), flex_shrink: 0.0 }
        NumberInputValue::F32(MOVE_STEP)
        step
        on(change_snap_step)
    }
}

/// Whether the viewport of a toolbar is 2D.
fn is_flat(
    step: &SnapStep,
    viewports: &Query<(&ViewportSlot, &ViewportNode)>,
    flat: &Query<(), With<Camera2d>>,
) -> bool {
    let camera = viewports
        .iter()
        .find_map(|(slot, node)| (slot.0 == step.0).then_some(node.camera).flatten());
    camera.is_some_and(|camera| flat.contains(camera))
}

fn change_snap_step(
    event: On<ValueChange<f32>>,
    steps: Query<&SnapStep>,
    viewports: Query<(&ViewportSlot, &ViewportNode)>,
    flat: Query<(), With<Camera2d>>,
    mut tools: ResMut<Tools>,
) {
    if !event.is_final || !event.value.is_finite() || event.value <= 0.0 {
        return;
    }
    let flat = steps
        .get(event.source)
        .is_ok_and(|step| is_flat(step, &viewports, &flat));
    match tools.tool {
        Tool::Select | Tool::Move | Tool::Paint if flat => tools.flat_step = event.value,
        Tool::Select | Tool::Move | Tool::Paint => tools.move_step = event.value,
        Tool::Rotate => tools.rotate_step = event.value,
        Tool::Scale => tools.scale_step = event.value,
    }
}

#[derive(Component, Clone, Copy)]
pub(super) enum GizmoOption {
    Axes,
    Pivot,
}

pub(super) fn gizmo_option(option: GizmoOption, initial: &'static str) -> impl Scene {
    bsn! {
        Button
        Node {
            height: px(18), padding: UiRect::horizontal(px(4)), align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(3)), flex_shrink: 0.0
        }
        BackgroundColor(colors::ITEM_BG)
        option
        super::accessibility::KeyClicks
        on(toggle_gizmo_option)
        Children [ @label(initial, ink::B9B9) Pickable::IGNORE ]
    }
}

fn toggle_gizmo_option(
    event: On<PointerClick>,
    options: Query<&GizmoOption>,
    mut tools: ResMut<Tools>,
    mut commands: Commands,
) {
    if event.button != PointerButton::Primary {
        return;
    }
    match options.get(event.entity) {
        Ok(GizmoOption::Axes) => tools.local_axes = !tools.local_axes,
        Ok(GizmoOption::Pivot) => tools.center_pivot = !tools.center_pivot,
        Err(_) => return,
    }
    if tools.drag.take().is_some() {
        commands.queue(|world: &mut World| TransformPreview::finish(world, false));
    }
}

fn toggle_snap(click: On<PointerClick>, mut tools: ResMut<Tools>) {
    if click.button == PointerButton::Primary {
        tools.snap = !tools.snap;
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn update_toolbar(
    tools: Res<Tools>,
    mut buttons: Query<(&Tool, &mut BackgroundColor)>,
    mut snap_buttons: Query<&mut BackgroundColor, (With<SnapButton>, Without<Tool>)>,
    steps: Query<(Entity, &NumberInputValue, &SnapStep)>,
    viewports: Query<(&ViewportSlot, &ViewportNode)>,
    flat: Query<(), With<Camera2d>>,
    options: Query<(&GizmoOption, &Children)>,
    mut labels: Query<&mut Text>,
    mut commands: Commands,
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
    for (entity, current, toolbar) in &steps {
        let step = NumberInputValue::F32(tools.step(is_flat(toolbar, &viewports, &flat)));
        if *current != step {
            commands.entity(entity).insert(step);
        }
    }
    for (option, children) in &options {
        let Ok(mut label) = labels.get_mut(children[0]) else {
            continue;
        };
        let text = match option {
            GizmoOption::Axes if tools.local_axes => "Local",
            GizmoOption::Axes => "World",
            GizmoOption::Pivot if tools.center_pivot => "Center",
            GizmoOption::Pivot => "Primary",
        };
        if label.0 != text {
            text.clone_into(&mut label.0);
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
        // A square between the two axes of the plane.
        let plane = PLANES.start + index;
        let (start, end) = (u * 0.28 + v * 0.38, u * 0.48 + v * 0.38);
        handles.push(segment(Tool::Move, plane, start, end, 12.0));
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
    let center = Vec3::ONE * 0.01;
    handles.push(segment(Tool::Scale, UNIFORM, -center, center, 14.0));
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
            BackgroundColor({handle_color(axis)})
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

/// Whether a handle does something useful in a 2D view.
fn is_flat_handle(handle: &HandleSegment) -> bool {
    match handle.tool {
        Tool::Rotate => handle.axis == 2,
        _ => matches!(handle.axis, 0 | 1 | UNIFORM) || handle.axis == PLANES.start + 2,
    }
}

/// Project normalized handle geometry independently for each viewport.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn position_handles(
    tools: Res<Tools>,
    selection: Res<Selection>,
    selected: Targets,
    viewports: Query<(&ViewportNode, &ComputedNode, &Children)>,
    cameras: Cameras,
    flat: Query<(), With<Camera2d>>,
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
    let frame = target.map(|(_, target, _)| gizmo_frame(&tools, &selection, &selected, target));
    for (viewport, computed, children) in &viewports {
        let projection = frame.and_then(|(origin, basis)| {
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
            let center = project(origin)?;
            let probe = camera_transform.translation().distance(origin).max(1.0);
            let up = project(origin + *camera_transform.up() * probe)?;
            let scale = RADIUS * probe / (up - center).length();
            scale
                .is_finite()
                .then_some(move |point| project(origin + basis * point * scale))
        });

        let flat = viewport.camera.is_some_and(|camera| flat.contains(camera));
        let highlighted_axis = children.iter().find_map(|child| {
            let (handle, _, _, _, _, hovered) = handles.get(child).ok()?;
            (handle.tool == tools.tool
                && tools
                    .drag
                    .as_ref()
                    .map_or(hovered.0, |drag| drag.handle == child))
            .then_some(handle.axis)
        });
        for &child in children {
            let Ok((handle, mut screen, mut node, mut transform, fill, _)) = handles.get_mut(child)
            else {
                continue;
            };
            let endpoints = projection
                .filter(|_| tools.tool == handle.tool && (!flat || is_flat_handle(handle)))
                .and_then(|project| Some((project(handle.start)?, project(handle.end)?)));
            let endpoints = if handle.axis == UNIFORM {
                // Always a small square, from whatever side it is seen.
                endpoints.map(|(start, end)| {
                    let middle = (start + end) / 2.0;
                    (middle - Vec2::X * 7.0, middle + Vec2::X * 7.0)
                })
            } else {
                endpoints
            };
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
                    handle_color(handle.axis)
                }));
            }
        }
    }
}

type Targets<'w, 's> = Query<
    'w,
    's,
    (
        &'static Transform,
        &'static GlobalTransform,
        Option<&'static ChildOf>,
    ),
    // Generated parts of a linked scene can only be moved through their instance.
    (SceneFilter, Without<crate::scene_instance::InstanceMember>),
>;

fn gizmo_frame(
    tools: &Tools,
    selection: &Selection,
    targets: &Targets,
    primary: &GlobalTransform,
) -> (Vec3, Quat) {
    let pivot = if tools.center_pivot {
        let (sum, count) = selection
            .entities()
            .iter()
            .filter_map(|&entity| targets.get(entity).ok())
            .fold((Vec3::ZERO, 0), |(sum, count), (_, global, _)| {
                (sum + global.translation(), count + 1)
            });
        sum / count.max(1) as f32
    } else {
        primary.translation()
    };
    let determinant = primary.affine().matrix3.determinant();
    let basis = if tools.local_axes && determinant.is_finite() && determinant != 0.0 {
        primary.rotation()
    } else {
        Quat::IDENTITY
    };
    (pivot, basis)
}

fn drag_targets(
    selection: &Selection,
    targets: &Targets,
    parents: &Query<&ChildOf>,
    globals: &Query<&GlobalTransform>,
) -> Vec<DragTarget> {
    selection
        .entities()
        .iter()
        .copied()
        .filter(|&entity| {
            !parents
                .iter_ancestors(entity)
                .any(|ancestor| selection.contains(ancestor) && targets.contains(ancestor))
        })
        .filter_map(|entity| {
            let (initial, global, parent) = targets.get(entity).ok()?;
            let parent = parent.map(ChildOf::parent);
            let parent_world = parent
                .and_then(|id| globals.get(id).ok())
                .map_or(Affine3A::IDENTITY, GlobalTransform::affine);
            (parent_world.matrix3.determinant().abs() > f32::EPSILON).then_some(DragTarget {
                entity,
                initial: *initial,
                parent,
                parent_world,
                global: global.affine(),
            })
        })
        .collect()
}

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
fn begin_drag(
    mut press: On<PointerPress>,
    handles: Query<(&HandleSegment, &ScreenSegment, &ChildOf)>,
    selection: Res<Selection>,
    viewports: Viewports,
    cameras: Cameras,
    flat: Query<(), With<Camera2d>>,
    targets: Targets,
    parents: Query<&ChildOf>,
    globals: Query<&GlobalTransform>,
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
    let Ok((_, global, _)) = targets.get(target) else {
        return;
    };
    let Ok((viewport, node, transform)) = viewports.get(viewport.parent()) else {
        return;
    };
    if handle.tool != tools.tool {
        return;
    }
    let pointer = press.pointer.position;
    let (pivot, basis) = gizmo_frame(&tools, &selection, &targets, global);
    let axis = basis * AXES[handle.axis % 3];
    let kind = match handle.tool {
        Tool::Select | Tool::Paint => return,
        Tool::Move if PLANES.contains(&handle.axis) => {
            let Some(ray) = viewport_ray(pointer, viewport, node, transform, &cameras) else {
                return;
            };
            let Ok(normal) = Dir3::new(basis * AXES[handle.axis - PLANES.start]) else {
                return;
            };
            let Some(distance) = ray.intersect_plane(pivot, InfinitePlane3d::new(normal)) else {
                return;
            };
            DragKind::Plane {
                origin: pivot,
                normal,
                axes: plane_axes(handle.axis).map(|axis| basis * AXES[axis]),
                start: ray.get_point(distance),
            }
        }
        Tool::Scale if handle.axis == UNIFORM => DragKind::ScaleAll,
        Tool::Move => {
            let Some(ray) = viewport_ray(pointer, viewport, node, transform, &cameras) else {
                return;
            };
            let origin = pivot;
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
            let origin = pivot;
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
    let group = drag_targets(&selection, &targets, &parents, &globals);
    if group.is_empty() {
        return;
    }
    let preview = group
        .iter()
        .map(|target| (target.entity, target.initial, target.parent))
        .collect();
    tools.drag = Some(Drag {
        selection: selection.clone(),
        handle: press.entity,
        targets: group,
        pointer,
        kind,
        pivot,
        basis,
        flat: viewport.camera.is_some_and(|camera| flat.contains(camera)),
        body: None,
    });
    commands.queue(move |world: &mut World| TransformPreview::begin_group(world, preview));
}

/// Moves an object of a 2D view by its body.
#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
pub(super) fn begin_body_drag(
    event: On<PointerDragStart>,
    mut picker: MeshPicker,
    viewports: Viewports,
    cameras: Cameras,
    (parents, globals, targets): (Query<&ChildOf>, Query<&GlobalTransform>, Targets),
    members: Query<&InstanceMember>,
    (keys, mouse): (Res<ButtonInput<KeyCode>>, Res<ButtonInput<MouseButton>>),
    mut selection: ResMut<Selection>,
    mut tools: ResMut<Tools>,
    mut commands: Commands,
) {
    if event.button != PointerButton::Primary
        || event.original_event_target() != event.entity
        || mouse.any_pressed([MouseButton::Right, MouseButton::Middle])
        || tools.drag.is_some()
        || !tools.drags_objects(&keys)
    {
        return;
    }
    let pointer = event.pointer.position;
    let hits = picker.grab(event.entity, pointer);
    let Some(&first) = hits.first() else {
        return;
    };
    // A selected object can be moved although another one covers it.
    let root = |entity| members.get(entity).ok().map(|member| member.root);
    let covered = hits.iter().any(|&hit| {
        std::iter::successors(Some(hit), |&part| root(part))
            .any(|entity| selection.contains(entity))
    });
    if !covered {
        let target = click_target(first, &selection, root);
        selection.select(target);
    }
    let Ok((viewport, node, transform)) = viewports.get(event.entity) else {
        return;
    };
    let (Some(ray), Some(primary)) = (
        viewport_ray(pointer, viewport, node, transform, &cameras),
        selection
            .primary()
            .and_then(|entity| globals.get(entity).ok()),
    ) else {
        return;
    };
    let group = drag_targets(&selection, &targets, &parents, &globals);
    if group.is_empty() {
        return;
    }
    let pivot = primary.translation();
    let preview = group
        .iter()
        .map(|target| (target.entity, target.initial, target.parent))
        .collect();
    tools.drag = Some(Drag {
        selection: selection.clone(),
        handle: event.entity,
        targets: group,
        pointer,
        kind: DragKind::Plane {
            origin: pivot,
            normal: Dir3::Z,
            axes: [Vec3::X, Vec3::Y],
            start: ray.origin.truncate().extend(pivot.z),
        },
        pivot,
        basis: Quat::IDENTITY,
        flat: true,
        body: Some(false),
    });
    commands.queue(move |world: &mut World| TransformPreview::begin_group(world, preview));
}

/// The axes of a plane handle.
fn plane_axes(handle: usize) -> [usize; 2] {
    let across = handle - PLANES.start;
    [(across + 1) % 3, (across + 2) % 3]
}

fn handle_color(handle: usize) -> Color {
    match handle {
        UNIFORM => ink::E6,
        handle if PLANES.contains(&handle) => AXIS_COLORS[handle - PLANES.start].with_alpha(0.75),
        handle => AXIS_COLORS[handle],
    }
}

/// How far to move along the axes for the pointer to move this far.
///
/// `grid` is the place of the object if it should snap to multiples of the step. Without it, the
/// object moves by whole steps.
fn plane_offset(
    moved: Vec3,
    axes: [Vec3; 2],
    step: f32,
    enabled: bool,
    grid: Option<Vec3>,
) -> Vec3 {
    axes.into_iter()
        .map(|axis| axis * snap_from(moved.dot(axis), step, enabled, grid.map(|at| at.dot(axis))))
        .sum()
}

fn snap_from(moved: f32, step: f32, enabled: bool, start: Option<f32>) -> f32 {
    let start = start.unwrap_or(0.0);
    if enabled {
        snap(start + moved, step, true) - start
    } else {
        moved
    }
}

fn axis_position(ray: Ray3d, origin: Vec3, axis: Vec3, plane: Dir3) -> Option<f32> {
    let distance = ray.intersect_plane(origin, InfinitePlane3d::new(plane))?;
    Some((ray.get_point(distance) - origin).dot(axis))
}

pub(super) fn drag_handle(
    mut event: On<PointerDrag>,
    mut tools: ResMut<Tools>,
    selection: Res<Selection>,
    handles: Query<&ChildOf, With<HandleSegment>>,
    viewports: Viewports,
    cameras: Cameras,
    mut commands: Commands,
) {
    if event.button != PointerButton::Primary {
        return;
    }
    if tools
        .drag
        .as_ref()
        .is_none_or(|drag| drag.handle != event.entity)
    {
        // On a handle, but its drag has ended.
        if handles.contains(event.entity) {
            event.propagate(false);
        }
        return;
    }
    event.propagate(false);
    let tools = &mut *tools;
    let Some(drag) = tools.drag.as_mut() else {
        return;
    };
    if *selection != drag.selection {
        return;
    }
    let parent = handles
        .get(event.entity)
        .map_or(event.entity, ChildOf::parent);
    let Ok((viewport, node, ui_transform)) = viewports.get(parent) else {
        return;
    };
    if !viewport
        .camera
        .and_then(|camera| cameras.get(camera).ok())
        .is_some_and(|(camera, _)| camera.is_active)
    {
        return;
    }
    let pointer = event.pointer.position;
    let displacement = pointer - drag.pointer;
    if let Some(moved) = &mut drag.body {
        *moved |= displacement.length() >= BODY_THRESHOLD;
        if !*moved {
            return;
        }
    }
    let drag = &*drag;
    let grid = (drag.flat && drag.basis == Quat::IDENTITY).then_some(drag.pivot);
    let move_step = if drag.flat {
        tools.flat_step
    } else {
        tools.move_step
    };
    let delta = match drag.kind {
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
            let grid = grid.map(|at| at.dot(axis));
            let distance = snap_from(position - start, move_step, tools.snap, grid);
            Affine3A::from_translation(axis * distance)
        }
        DragKind::Plane {
            origin,
            normal,
            axes,
            start,
        } => {
            let Some(point) = viewport_ray(pointer, viewport, node, ui_transform, &cameras)
                .and_then(|ray| {
                    let distance = ray.intersect_plane(origin, InfinitePlane3d::new(normal))?;
                    Some(ray.get_point(distance))
                })
            else {
                return;
            };
            let offset = plane_offset(point - start, axes, move_step, tools.snap, grid);
            Affine3A::from_translation(offset)
        }
        DragKind::ScaleAll => {
            let change = (displacement.x - displacement.y) / RADIUS;
            let factor = 1.0 + snap(change, tools.scale_step / 100.0, tools.snap);
            let factor = factor.max(0.001);
            // Depth is the drawing order in 2D.
            let depth = if drag.flat { 1.0 } else { factor };
            around_pivot(
                Affine3A::from_scale(Vec3::new(factor, factor, depth)),
                drag.pivot,
            )
        }
        DragKind::Rotate { axis, motion } => {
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
            let radians = snap(radians, tools.rotate_step.to_radians(), tools.snap);
            around_pivot(
                Affine3A::from_quat(Quat::from_axis_angle(*axis, radians)),
                drag.pivot,
            )
        }
        DragKind::Scale { axis, offset } => {
            let change = displacement.dot(offset) / offset.length_squared();
            let factor = 1.0 + snap(change, tools.scale_step / 100.0, tools.snap);
            let mut scale = Vec3::ONE;
            scale[axis] = factor.max(0.001);
            around_pivot(
                Affine3A::from_quat(drag.basis)
                    * Affine3A::from_scale(scale)
                    * Affine3A::from_quat(drag.basis.inverse()),
                drag.pivot,
            )
        }
    };
    let Some(changes) = apply_group_delta(
        &drag.targets,
        delta,
        matches!(drag.kind, DragKind::Move { .. } | DragKind::Plane { .. }),
    ) else {
        return;
    };
    commands.queue(move |world: &mut World| TransformPreview::update_group(world, changes));
}

fn apply_group_delta(
    targets: &[DragTarget],
    delta: Affine3A,
    translate_only: bool,
) -> Option<Vec<(Entity, Transform)>> {
    targets
        .iter()
        .map(|target| {
            let transform = if translate_only {
                Transform {
                    translation: target.initial.translation
                        + target
                            .parent_world
                            .inverse()
                            .transform_vector3(delta.translation.into()),
                    ..target.initial
                }
            } else if delta == Affine3A::IDENTITY {
                target.initial
            } else {
                let local = target.parent_world.inverse() * delta * target.global;
                let determinant = local.matrix3.determinant();
                if !determinant.is_finite() || determinant == 0.0 {
                    return None;
                }
                let (scale, rotation, translation) = local.to_scale_rotation_translation();
                Transform {
                    translation,
                    rotation,
                    scale,
                }
            };
            (transform.translation.is_finite()
                && transform.rotation.is_finite()
                && transform.scale.is_finite())
            .then_some((target.entity, transform))
        })
        .collect()
}

fn around_pivot(delta: Affine3A, pivot: Vec3) -> Affine3A {
    Affine3A::from_translation(pivot) * delta * Affine3A::from_translation(-pivot)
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
    let Some(drag) = tools.drag.as_ref() else {
        return;
    };
    let cancel = keys.just_pressed(KeyCode::Escape)
        || focus_lost
        || *selection != drag.selection
        || !(drag.body.is_some() || handles.contains(drag.handle));
    if cancel || !mouse.pressed(MouseButton::Left) {
        tools.drag = None;
        let commit = !cancel && mouse.just_released(MouseButton::Left);
        commands.queue(move |world: &mut World| TransformPreview::finish(world, commit));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;

    #[test]
    fn selected_children_inherit_group_delta_once() {
        let mut world = World::new();
        let parent = world.spawn(Transform::default()).id();
        let child = world
            .spawn((Transform::from_xyz(2.0, 0.0, 0.0), ChildOf(parent)))
            .id();
        let sibling = world.spawn(Transform::default()).id();
        let mut selection = Selection::default();
        selection.add(parent);
        selection.add(child);
        selection.add(sibling);
        world.insert_resource(selection);
        world.init_resource::<crate::scene_file::SceneDocuments>();

        let changes = world
            .run_system_once(
                |selection: Res<Selection>,
                 targets: Targets,
                 parents: Query<&ChildOf>,
                 globals: Query<&GlobalTransform>| {
                    let group = drag_targets(&selection, &targets, &parents, &globals);
                    apply_group_delta(&group, Affine3A::from_translation(Vec3::X), true).unwrap()
                },
            )
            .unwrap();
        assert_eq!(
            changes
                .iter()
                .map(|&(entity, _)| entity)
                .collect::<Vec<_>>(),
            [parent, sibling]
        );
        TransformPreview::begin_group(
            &mut world,
            vec![
                (parent, Transform::default(), None),
                (sibling, Transform::default(), None),
            ],
        );
        TransformPreview::update_group(&mut world, changes);
        TransformPreview::finish(&mut world, true);
        let parent_world = world.get::<Transform>(parent).unwrap();
        let child_local = world.get::<Transform>(child).unwrap();
        assert_eq!(
            parent_world.transform_point(child_local.translation),
            Vec3::X * 3.0
        );
        crate::scene_edit::step_history(&mut world, false);
        assert_eq!(
            world.get::<Transform>(parent).unwrap().translation,
            Vec3::ZERO
        );
        assert_eq!(
            world.get::<Transform>(sibling).unwrap().translation,
            Vec3::ZERO
        );
        assert_eq!(
            world.get::<Transform>(child).unwrap().translation,
            Vec3::X * 2.0
        );
    }

    #[test]
    fn plane_drags_snap_along_both_axes_only() {
        let axes = plane_axes(PLANES.start + 1).map(|axis| AXES[axis]);
        assert_eq!(axes, [Vec3::Z, Vec3::X]);
        let moved = Vec3::new(1.3, 9.0, -0.6);
        assert_eq!(
            plane_offset(moved, axes, 0.5, false, None),
            Vec3::new(1.3, 0.0, -0.6)
        );
        assert_eq!(
            plane_offset(moved, axes, 0.5, true, None),
            Vec3::new(1.5, 0.0, -0.5)
        );
        // On the grid, the place is a whole number of steps and not the distance.
        let start = Vec3::new(3.0, 7.0, 0.0);
        let moved = Vec3::new(20.0, 4.0, 0.0);
        let offset = plane_offset(moved, [Vec3::X, Vec3::Y], 16.0, true, Some(start));
        assert_eq!(start + offset, Vec3::new(16.0, 16.0, 0.0));
    }
}
