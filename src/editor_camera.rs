//! Editor cameras: one per viewport panel, separate from any camera in the edited scene.
//!
//! Controls, while the pointer is over a viewport:
//!
//! | Input                       | Action                                         |
//! |-----------------------------|------------------------------------------------|
//! | Hold right mouse button     | Fly: mouse looks around, W/A/S/D move, Q/E down/up |
//! | Shift (while flying)        | Move faster                                    |
//! | Scroll (while flying)       | Change flying speed                            |
//! | Hold middle mouse button    | Pan                                            |
//! | Alt + left mouse button     | Orbit around the selection                     |
//! | Scroll                      | Dolly in perspective, zoom in orthographic    |
//! | F                           | Frame the selected entities                    |
//!
//! In a 2D view the right button pans too, and scrolling zooms at the pointer.
//!
//! While flying or panning the cursor is hidden and locked, and keyboard focus is taken from
//! any text field so W/A/S/D don't type into it.

use std::iter;

use bevy::{
    camera::{
        RenderTarget, RenderTargetInfo, ScalingMode,
        primitives::Aabb,
        visibility::{RenderLayers, update_frusta},
    },
    ecs::system::SystemParam,
    input::mouse::{AccumulatedMouseMotion, AccumulatedMouseScroll, MouseScrollUnit},
    input_focus::InputFocus,
    picking::{hover::HoverMap, pointer::PointerId},
    platform::collections::HashSet,
    prelude::*,
    render::render_resource::TextureFormat,
    ui::{
        UiGlobalTransform, UiSystems,
        widget::{ViewportNode, update_viewport_render_target_size},
    },
    window::{CursorGrabMode, CursorOptions, PrimaryWindow},
};

use crate::{
    editing::{EditorOnly, SceneFilter, Selection},
    flat_view::FLAT_LAYER,
    grid::GRID_LAYER,
    scene_selection::OUTLINE_LAYER,
    ui::ViewportSlot,
};

/// Background of the 3D views.
const CLEAR_COLOR: Color = Color::srgb_u8(0x3B, 0x3B, 0x3B);
/// Starting positions of viewports 0, 1, 2…; all look at [`LOOK_AT`].
const START_POSITIONS: [Vec3; 3] = [
    Vec3::new(-5.5, 3.2, 6.5),
    Vec3::new(-6.5, 3.0, 5.0),
    Vec3::new(-6.5, 1.5, 5.0),
];
const LOOK_AT: Vec3 = Vec3::new(0.0, 0.8, 0.0);

/// Radians of rotation per pixel of mouse motion.
const LOOK_SENSITIVITY: f32 = 0.003;
/// Default flying speed, in units per second.
const DEFAULT_SPEED: f32 = 5.0;
const SPEED_RANGE: std::ops::RangeInclusive<f32> = 0.05..=500.0;
/// Speed multiplier while Shift is held.
const BOOST: f32 = 3.0;
/// Flying speed changes by this factor per scroll line.
const SPEED_STEP: f32 = 1.1;
/// Distance moved per scroll line when not flying, as a fraction of the flying speed.
const DOLLY_PER_LINE: f32 = 0.1;
/// Pan distance per pixel of mouse motion, as a fraction of the flying speed.
const PAN_PER_PIXEL: f32 = 0.002;
/// Pixels per "line" for touchpads and other pixel-precise scroll devices.
const PIXELS_PER_LINE: f32 = 100.0;
const ORTHOGRAPHIC_ZOOM_STEP: f32 = 1.15;
const ORTHOGRAPHIC_HEIGHT: std::ops::RangeInclusive<f32> = 0.001..=100_000.0;
const FRAME_MARGIN: f32 = 1.2;

pub struct EditorCameraPlugin;

impl Plugin for EditorCameraPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<Navigation>()
            .add_systems(
                Update,
                (
                    attach_viewport_cameras,
                    apply_view_settings,
                    (
                        begin_end_navigation,
                        fly,
                        pan,
                        orbit,
                        dolly,
                        frame_selection,
                    )
                        .chain(),
                ),
            )
            // After layout, so a viewport that just became visible renders in the same frame
            // instead of showing an empty image for one frame. Must run before cascades are
            // built, which skip inactive cameras: a camera activated after them would be
            // extracted this frame without cascades, and `prepare_lights` panics on the miss.
            .add_systems(
                PostUpdate,
                pause_hidden_cameras
                    .after(UiSystems::Layout)
                    .before(bevy::light::SimulationLightSystems::UpdateDirectionalLightCascades),
            )
            .add_systems(
                PostUpdate,
                sync_viewport_camera_targets
                    .after(update_viewport_render_target_size)
                    .before(update_frusta),
            );
    }
}

/// A camera owned by the editor (one per viewport), as opposed to a camera in the edited scene.
#[derive(Component)]
pub struct EditorCamera;

/// How a viewport shows the scene.
#[derive(Component, Clone)]
pub(crate) struct ViewSettings {
    /// Light from all sides, for scenes without lights.
    pub bright: bool,
    pub grid: bool,
    pub icons: bool,
    /// The scene camera that the viewport looks through.
    pub through: Option<Entity>,
    /// The view to return to afterwards.
    pub free: Option<(Transform, Projection)>,
    /// Shows sprites and other 2D objects from the front, instead of the 3D scene.
    pub flat: bool,
    /// The place of the 3D view while this one is 2D, and the other way around.
    other: Option<(Transform, Projection)>,
}

impl Default for ViewSettings {
    fn default() -> Self {
        Self {
            bright: false,
            grid: true,
            icons: true,
            through: None,
            free: None,
            flat: false,
            other: None,
        }
    }
}

fn is_free(views: &Query<&ViewSettings>, camera: Entity) -> bool {
    views.get(camera).is_ok_and(|view| view.through.is_none())
}

fn apply_view_settings(
    mut views: Query<(Entity, &ViewSettings, &mut RenderLayers), Changed<ViewSettings>>,
    mut commands: Commands,
) {
    for (camera, settings, mut layers) in &mut views {
        let mut shown = RenderLayers::default().with(OUTLINE_LAYER);
        if settings.grid {
            shown = shown.with(GRID_LAYER);
        }
        if settings.flat {
            shown = shown.with(FLAT_LAYER);
        }
        layers.set_if_neq(shown);
        if settings.bright {
            commands.entity(camera).insert(AmbientLight {
                brightness: 1500.0,
                ..default()
            });
        } else {
            commands.entity(camera).remove::<AmbientLight>();
        }
    }
}

/// Orientation and speed of an editor camera. Yaw and pitch are kept here, rather than
/// derived from the transform each frame, so looking around never accumulates roll.
#[derive(Component)]
pub struct FlyCamera {
    pub yaw: f32,
    pub pitch: f32,
    /// Flying speed in units per second.
    pub speed: f32,
    orbit_distance: f32,
    perspective: PerspectiveProjection,
}

impl FlyCamera {
    fn from_transform(transform: &Transform) -> Self {
        let (yaw, pitch, _roll) = transform.rotation.to_euler(EulerRot::YXZ);
        Self {
            yaw,
            pitch,
            speed: DEFAULT_SPEED,
            orbit_distance: DEFAULT_ORBIT_DISTANCE,
            perspective: PerspectiveProjection::default(),
        }
    }

    fn rotation(&self) -> Quat {
        Quat::from_euler(EulerRot::YXZ, self.yaw, self.pitch, 0.0)
    }
}

/// Largest pitch magnitude: just short of straight up/down, so yaw stays well defined.
const MAX_PITCH: f32 = std::f32::consts::FRAC_PI_2 - 0.001;
/// Orbit distance used by [`look_along`] when the view doesn't hit the ground.
const DEFAULT_ORBIT_DISTANCE: f32 = 10.0;

/// Snap to an orthographic axis while keeping the view centered on its previous pivot.
pub(crate) fn look_along(
    transform: &mut Transform,
    fly: &mut FlyCamera,
    projection: &mut Projection,
    direction: Vec3,
) {
    let forward = *transform.forward();
    match projection {
        Projection::Perspective(perspective) => {
            let ground_distance = (forward.y < -0.01)
                .then_some(-transform.translation.y / forward.y)
                .filter(|distance| (0.1..1000.0).contains(distance));
            fly.orbit_distance = ground_distance.unwrap_or(DEFAULT_ORBIT_DISTANCE);
            fly.perspective = perspective.clone();
            let scale =
                orthographic_height(2.0 * fly.orbit_distance * (perspective.fov * 0.5).tan());
            *projection = Projection::Orthographic(OrthographicProjection {
                scale,
                far: perspective.far.max(fly.orbit_distance * 2.0),
                scaling_mode: ScalingMode::FixedVertical {
                    viewport_height: 1.0,
                },
                ..OrthographicProjection::default_3d()
            });
        }
        Projection::Orthographic(_) => {}
        Projection::Custom(_) => return,
    }
    let pivot = transform.translation + forward * fly.orbit_distance;
    let direction = direction.normalize();
    let pitch = direction.y.asin();
    // Top/bottom views keep +X to the right. Keep the exact axis rotation until fly starts.
    fly.yaw = if direction.x.abs() > 1e-4 || direction.z.abs() > 1e-4 {
        (-direction.x).atan2(-direction.z)
    } else {
        0.0
    };
    fly.pitch = pitch.clamp(-MAX_PITCH, MAX_PITCH);
    transform.rotation = Quat::from_euler(EulerRot::YXZ, fly.yaw, pitch, 0.0);
    transform.translation = pivot - *transform.forward() * fly.orbit_distance;
}

fn orthographic_height(height: f32) -> f32 {
    height.clamp(*ORTHOGRAPHIC_HEIGHT.start(), *ORTHOGRAPHIC_HEIGHT.end())
}

fn resume_perspective(transform: &mut Transform, fly: &FlyCamera, projection: &mut Projection) {
    let Projection::Orthographic(ortho) = projection else {
        return;
    };
    let distance =
        (ortho.scale / (2.0 * (fly.perspective.fov * 0.5).tan())).max(fly.perspective.near * 2.0);
    transform.translation += *transform.forward() * (fly.orbit_distance - distance);
    *projection = Projection::Perspective(fly.perspective.clone());
}

/// The height of a new 2D view, in world units.
const FLAT_HEIGHT: f32 = 720.0;

fn flat_view(center: Vec2, height: f32) -> (Transform, Projection) {
    let projection = OrthographicProjection {
        scale: orthographic_height(height),
        scaling_mode: ScalingMode::FixedVertical {
            viewport_height: 1.0,
        },
        ..OrthographicProjection::default_2d()
    };
    (
        Transform::from_translation(center.extend(0.0)),
        Projection::Orthographic(projection),
    )
}

fn start_view(slot: u8) -> (Transform, Projection) {
    let position = START_POSITIONS[slot as usize % START_POSITIONS.len()];
    (
        Transform::from_translation(position).looking_at(LOOK_AT, Vec3::Y),
        Projection::default(),
    )
}

/// Changes a viewport between 3D and 2D. Bevy draws these with different kinds of cameras, so the
/// viewport gets a new one. Returns it.
pub(crate) fn set_flat(world: &mut World, camera: Entity, flat: bool) -> Entity {
    let (Some(&CameraSlot(slot)), Some(target)) = (
        world.get::<CameraSlot>(camera),
        world.get::<RenderTarget>(camera).cloned(),
    ) else {
        return camera;
    };
    let mut entity = world.entity_mut(camera);
    if entity
        .get::<ViewSettings>()
        .is_none_or(|view| view.flat == flat)
    {
        return camera;
    }
    let Some((mut view, fly, transform, projection)) =
        entity.take::<(ViewSettings, FlyCamera, Transform, Projection)>()
    else {
        return camera;
    };
    let current = view.free.take().unwrap_or((transform, projection));
    let next = view.other.replace(current).unwrap_or_else(|| {
        if flat {
            flat_view(Vec2::ZERO, FLAT_HEIGHT)
        } else {
            start_view(slot)
        }
    });
    view.through = None;
    view.flat = flat;
    entity.despawn();
    let camera = spawn_camera(&mut world.commands(), slot, view, fly, next, target);
    world.flush();
    let mut nodes = world.query::<(&ViewportSlot, &mut ViewportNode)>();
    for (node, mut viewport) in nodes.iter_mut(world) {
        if node.0 == slot {
            *viewport = ViewportNode::new(camera);
        }
    }
    camera
}

fn spawn_camera(
    commands: &mut Commands,
    slot: u8,
    view: ViewSettings,
    fly: FlyCamera,
    (transform, projection): (Transform, Projection),
    target: RenderTarget,
) -> Entity {
    let flat = view.flat;
    // This goes first, because a camera of no kind causes a warning.
    let mut camera = if flat {
        commands.spawn(Camera2d)
    } else {
        commands.spawn(Camera3d::default())
    };
    camera.insert((
        Name::new(format!("Editor Camera {}", slot + 1)),
        EditorCamera,
        EditorOnly,
        (CameraSlot(slot), view),
        fly,
        projection,
        Camera {
            // Render before the UI camera that displays the result.
            order: -1 - slot as isize,
            clear_color: ClearColorConfig::Custom(CLEAR_COLOR),
            ..default()
        },
        target,
        RenderLayers::default().with(OUTLINE_LAYER),
        transform,
    ));
    camera.id()
}

/// The camera of the viewport under the cursor, or of the largest one if the cursor is elsewhere.
pub(crate) fn current_camera(world: &mut World) -> Option<Entity> {
    type Viewports<'w, 's> = Query<
        'w,
        's,
        (
            &'static ViewportNode,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
    >;
    let mut state = bevy::ecs::system::SystemState::<(
        Option<Single<&Window, With<PrimaryWindow>>>,
        Viewports,
    )>::new(world);
    let (window, viewports) = state.get(world).ok()?;
    window
        .and_then(|window| camera_under_cursor(&window, &viewports))
        .or_else(|| largest_viewport(&viewports))
}

pub(crate) fn toggle_flat(world: &mut World) {
    if let Some(camera) = current_camera(world)
        && let Some(flat) = world.get::<ViewSettings>(camera).map(|view| view.flat)
    {
        set_flat(world, camera, !flat);
    }
}

#[derive(Clone, Copy, PartialEq)]
enum NavigationMode {
    Fly,
    Pan,
    /// Like `Pan`, but with the right button, in 2D views.
    PanFlat,
    Orbit,
}

impl NavigationMode {
    fn button(self) -> MouseButton {
        match self {
            NavigationMode::Fly | NavigationMode::PanFlat => MouseButton::Right,
            NavigationMode::Pan => MouseButton::Middle,
            NavigationMode::Orbit => MouseButton::Left,
        }
    }
}

/// The camera currently being flown or panned, if any.
#[derive(Resource, Default)]
struct Navigation {
    active: Option<(NavigationMode, Entity)>,
    /// Where the cursor was when navigation started; it is put back there afterwards.
    cursor_start: Option<Vec2>,
    /// How long the button has been held, and how far the mouse moved.
    held: (f32, f32),
    /// Frame the selection in the next update.
    frame: bool,
}

pub(crate) fn request_frame(world: &mut World) {
    world.resource_mut::<Navigation>().frame = true;
}

/// Spawns an editor camera for each new viewport node and connects the two.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SavedCamera {
    position: [f32; 3],
    rotation: [f32; 4],
    yaw: f32,
    pitch: f32,
    speed: f32,
    orbit_distance: f32,
    orthographic_height: Option<f32>,
    #[serde(default)]
    bright: bool,
    #[serde(default)]
    no_grid: bool,
    #[serde(default)]
    no_icons: bool,
    /// The viewport shows the 2D view.
    #[serde(default)]
    flat: bool,
    /// The center and the height of the 2D view.
    #[serde(default)]
    flat_view: Option<([f32; 2], f32)>,
}

#[derive(Component)]
struct CameraSlot(u8);

impl SavedCamera {
    fn restore(&self) -> Option<(Transform, FlyCamera, Projection)> {
        let position = Vec3::from_array(self.position);
        let rotation = Quat::from_array(self.rotation);
        if !position.is_finite()
            || !rotation.is_finite()
            || rotation.length_squared() < 0.01
            || ![self.yaw, self.pitch, self.speed, self.orbit_distance]
                .iter()
                .all(|v| v.is_finite())
            || self.speed <= 0.0
            || self.orbit_distance <= 0.0
            || self
                .orthographic_height
                .is_some_and(|height| !height.is_finite() || height <= 0.0)
        {
            return None;
        }
        let transform = Transform::from_translation(position).with_rotation(rotation.normalize());
        let fly = FlyCamera {
            yaw: self.yaw,
            pitch: self.pitch,
            speed: self.speed,
            orbit_distance: self.orbit_distance,
            ..FlyCamera::from_transform(&transform)
        };
        let projection = self
            .orthographic_height
            .map_or_else(Projection::default, |scale| {
                Projection::Orthographic(OrthographicProjection {
                    scale: orthographic_height(scale),
                    far: fly.perspective.far.max(fly.orbit_distance * 2.0),
                    scaling_mode: ScalingMode::FixedVertical {
                        viewport_height: 1.0,
                    },
                    ..OrthographicProjection::default_3d()
                })
            });
        Some((transform, fly, projection))
    }
}

pub(crate) fn capture_cameras(world: &mut World) -> Vec<(u8, SavedCamera)> {
    world
        .query::<(
            &CameraSlot,
            &Transform,
            &FlyCamera,
            &Projection,
            &ViewSettings,
        )>()
        .iter(world)
        .map(|(slot, transform, fly, projection, view)| {
            // Looking through a scene camera is temporary.
            let shown = view.free.clone();
            let shown = Some(shown.unwrap_or_else(|| (*transform, projection.clone())));
            let (space, flat) = if view.flat {
                (view.other.clone(), shown)
            } else {
                (shown, view.other.clone())
            };
            let (transform, projection) = space.unwrap_or_else(|| start_view(slot.0));
            let height = |projection: &Projection| match projection {
                Projection::Orthographic(projection) => Some(projection.scale),
                _ => None,
            };
            (
                slot.0,
                SavedCamera {
                    position: transform.translation.to_array(),
                    rotation: transform.rotation.to_array(),
                    yaw: fly.yaw,
                    pitch: fly.pitch,
                    speed: fly.speed,
                    orbit_distance: fly.orbit_distance,
                    orthographic_height: height(&projection),
                    bright: view.bright,
                    no_grid: !view.grid,
                    no_icons: !view.icons,
                    flat: view.flat,
                    flat_view: flat.and_then(|(transform, projection)| {
                        let center = transform.translation.truncate().to_array();
                        Some((center, height(&projection)?))
                    }),
                },
            )
        })
        .collect()
}

fn attach_viewport_cameras(
    mut commands: Commands,
    slots: Query<(Entity, &ViewportSlot), Without<ViewportNode>>,
    mut images: ResMut<Assets<Image>>,
    workspace: Res<crate::workspace::Workspace>,
) {
    for (node, slot) in &slots {
        // `ViewportNode` resizes the render target to the node's size.
        let image = Image::new_target_texture(1, 1, TextureFormat::Bgra8UnormSrgb, None);
        let saved = workspace.camera(slot.0);
        let (transform, fly, projection) =
            saved.and_then(SavedCamera::restore).unwrap_or_else(|| {
                let (transform, projection) = start_view(slot.0);
                (transform, FlyCamera::from_transform(&transform), projection)
            });
        let mut view = saved.map_or_else(ViewSettings::default, |saved| ViewSettings {
            bright: saved.bright,
            grid: !saved.no_grid,
            icons: !saved.no_icons,
            flat: saved.flat,
            other: saved
                .flat_view
                .filter(|(center, height)| {
                    center.iter().all(|value| value.is_finite()) && height.is_finite()
                })
                .map(|(center, height)| flat_view(center.into(), height)),
            ..default()
        });
        let mut place = (transform, projection);
        if view.flat {
            let flat = view.other.replace(place);
            place = flat.unwrap_or_else(|| flat_view(Vec2::ZERO, FLAT_HEIGHT));
        }
        let target = RenderTarget::Image(images.add(image).into());
        let camera = spawn_camera(&mut commands, slot.0, view, fly, place, target);
        commands.entity(node).insert(ViewportNode::new(camera));
    }
}

/// Stops rendering viewports that are not on screen (e.g. in a background tab).
fn pause_hidden_cameras(
    viewports: Query<(&ViewportNode, &ComputedNode)>,
    mut cameras: Query<&mut Camera, With<EditorCamera>>,
) {
    for (viewport, node) in &viewports {
        if let Some(camera) = viewport.camera
            && let Ok(mut camera) = cameras.get_mut(camera)
        {
            let visible = node.size.x > 0.0 && node.size.y > 0.0;
            if camera.is_active != visible {
                camera.is_active = visible;
            }
        }
    }
}

/// The normal camera update runs before UI layout and sees image resize events next frame.
fn sync_viewport_camera_targets(
    images: Res<Assets<Image>>,
    mut cameras: Query<(&RenderTarget, &mut Camera, &mut Projection), With<EditorCamera>>,
) {
    for (target, mut camera, mut projection) in &mut cameras {
        let Some(image) = target.as_image().and_then(|handle| images.get(handle)) else {
            continue;
        };
        let size = image.size();
        if camera.physical_target_size() == Some(size) {
            continue;
        }
        camera.computed.target_info = Some(RenderTargetInfo {
            physical_size: size,
            scale_factor: 1.0,
        });
        let Some(logical) = camera.logical_viewport_size() else {
            continue;
        };
        projection.update(logical.x, logical.y);
        camera.computed.clip_from_view = projection.get_clip_from_view();
    }
}

/// Finds the viewport that the pointer is over. A viewport behind a dialog or a menu does not count.
#[derive(SystemParam)]
struct HoveredViewport<'w, 's> {
    hovered: Res<'w, HoverMap>,
    parents: Query<'w, 's, &'static ChildOf>,
    viewports: Query<'w, 's, &'static ViewportNode>,
}

impl HoveredViewport<'_, '_> {
    /// The editor camera of the viewport.
    fn camera(&self) -> Option<Entity> {
        let hovered = self.hovered.get(&PointerId::Mouse)?;
        // Icons and handles are children of the viewport.
        hovered
            .keys()
            .flat_map(|&entity| iter::once(entity).chain(self.parents.iter_ancestors(entity)))
            .find_map(|entity| self.viewports.get(entity).ok())?
            .camera
    }
}

/// The editor camera of the viewport at the cursor, also when a menu covers it. This is the one that
/// commands are for.
fn camera_under_cursor(
    window: &Window,
    viewports: &Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
) -> Option<Entity> {
    let cursor = window.physical_cursor_position()?;
    viewports
        .iter()
        .find(|(_, node, transform)| node.contains_point(**transform, cursor))
        .and_then(|(viewport, _, _)| viewport.camera)
}

/// Where the cursor is from the center of a viewport, as a fraction of its height. Y goes up.
fn cursor_offset(
    window: &Window,
    viewports: &Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    camera: Entity,
) -> Option<Vec2> {
    let cursor = window.physical_cursor_position()?;
    let mut viewports = viewports.iter();
    let (_, node, transform) = viewports.find(|(viewport, ..)| viewport.camera == Some(camera))?;
    let offset = transform.try_inverse()?.transform_point2(cursor) / node.size().y;
    offset.is_finite().then_some(offset * Vec2::new(1.0, -1.0))
}

fn largest_viewport(
    viewports: &Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
) -> Option<Entity> {
    let area = |node: &ComputedNode| node.size.x * node.size.y;
    let largest = viewports
        .iter()
        .max_by(|a, b| area(a.1).total_cmp(&area(b.1)));
    largest?.0.camera
}

/// Maps a window-space pointer into the image target of a viewport camera.
/// Convert a logical editor-window pointer position into a ray through a viewport.
pub fn viewport_ray(
    pointer: Vec2,
    viewport: &ViewportNode,
    node: &ComputedNode,
    transform: &UiGlobalTransform,
    cameras: &Query<(&Camera, &GlobalTransform)>,
) -> Option<Ray3d> {
    let (camera, camera_transform) = cameras.get(viewport.camera?).ok()?;
    let size = node.size();
    if !camera.is_active || size.min_element() <= 0.0 {
        return None;
    }
    let physical = pointer / node.inverse_scale_factor();
    let fraction = transform.try_inverse()?.transform_point2(physical) / size + Vec2::splat(0.5);
    let local = fraction * camera.logical_viewport_size()?;
    camera.viewport_to_world(camera_transform, local).ok()
}

/// Starts flying / panning when a mouse button is pressed over a viewport, and stops when it
/// is released.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn begin_end_navigation(
    (mouse, keys): (Res<ButtonInput<MouseButton>>, Res<ButtonInput<KeyCode>>),
    window: Single<(&mut Window, &mut CursorOptions), With<PrimaryWindow>>,
    hovered: HoveredViewport,
    views: Query<&ViewSettings>,
    (time, motion): (Res<Time<Real>>, Res<AccumulatedMouseMotion>),
    mut navigation: ResMut<Navigation>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    let (mut window, mut cursor) = window.into_inner();
    match navigation.active {
        None => {
            let mode = if mouse.just_pressed(MouseButton::Right) {
                NavigationMode::Fly
            } else if mouse.just_pressed(MouseButton::Middle) {
                NavigationMode::Pan
            } else if mouse.just_pressed(MouseButton::Left)
                && keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
            {
                NavigationMode::Orbit
            } else {
                return;
            };
            let Some(camera) = hovered.camera() else {
                return;
            };
            let mode = match mode {
                NavigationMode::Fly | NavigationMode::Orbit
                    if views.get(camera).is_ok_and(|view| view.flat) =>
                {
                    if mode == NavigationMode::Orbit {
                        return;
                    }
                    NavigationMode::PanFlat
                }
                mode => mode,
            };
            // A view through a scene camera moves with that camera.
            let right = mode.button() == MouseButton::Right;
            if !right && !is_free(&views, camera) {
                return;
            }
            navigation.active = Some((mode, camera));
            navigation.held = (0.0, 0.0);
            navigation.cursor_start = window.cursor_position();
            cursor.grab_mode = CursorGrabMode::Locked;
            cursor.visible = false;
            focus.clear();
        }
        Some((mode, _)) => {
            navigation.held.0 += time.delta_secs();
            navigation.held.1 += motion.delta.length();
            if mouse.pressed(mode.button()) {
                return;
            }
            navigation.active = None;
            cursor.grab_mode = CursorGrabMode::None;
            cursor.visible = true;
            if let Some(position) = navigation.cursor_start.take() {
                window.set_cursor_position(Some(position));
                // A short click without moving is not navigation.
                let (seconds, pixels) = navigation.held;
                let right = mode.button() == MouseButton::Right;
                if right && seconds < 0.3 && pixels < 4.0 {
                    commands.queue(move |world: &mut World| {
                        crate::ui::open_context_menu(world, position);
                    });
                }
            }
        }
    }
}

fn scroll_lines(scroll: &AccumulatedMouseScroll) -> f32 {
    match scroll.unit {
        MouseScrollUnit::Line => scroll.delta.y,
        MouseScrollUnit::Pixel => scroll.delta.y / PIXELS_PER_LINE,
    }
}

fn fly(
    time: Res<Time<Real>>,
    keys: Res<ButtonInput<KeyCode>>,
    motion: Res<AccumulatedMouseMotion>,
    scroll: Res<AccumulatedMouseScroll>,
    navigation: Res<Navigation>,
    views: Query<&ViewSettings>,
    mut cameras: Query<(&mut Transform, &mut FlyCamera, &mut Projection)>,
) {
    let Some((NavigationMode::Fly, camera)) = navigation.active else {
        return;
    };
    if !is_free(&views, camera) {
        return;
    }
    let Ok((mut transform, mut fly, mut projection)) = cameras.get_mut(camera) else {
        return;
    };

    if matches!(&*projection, Projection::Orthographic(_)) {
        resume_perspective(&mut transform, &fly, &mut projection);
    }

    // Look around.
    fly.yaw -= motion.delta.x * LOOK_SENSITIVITY;
    fly.pitch = (fly.pitch - motion.delta.y * LOOK_SENSITIVITY).clamp(-MAX_PITCH, MAX_PITCH);
    transform.rotation = fly.rotation();

    // Scrolling while flying changes speed, exponentially so it feels the same at any speed.
    let lines = scroll_lines(&scroll);
    if lines != 0.0 {
        fly.speed =
            (fly.speed * SPEED_STEP.powf(lines)).clamp(*SPEED_RANGE.start(), *SPEED_RANGE.end());
    }

    // Move: W/S forward/back and A/D sideways relative to the view; Q/E down/up in the world.
    let axis = |positive: KeyCode, negative: KeyCode| {
        keys.pressed(positive) as i32 as f32 - keys.pressed(negative) as i32 as f32
    };
    let forward = axis(KeyCode::KeyW, KeyCode::KeyS);
    let right = axis(KeyCode::KeyD, KeyCode::KeyA);
    let up = axis(KeyCode::KeyE, KeyCode::KeyQ);
    let direction = (transform.forward() * forward + transform.right() * right + Vec3::Y * up)
        .normalize_or_zero();
    let boost = if keys.pressed(KeyCode::ShiftLeft) || keys.pressed(KeyCode::ShiftRight) {
        BOOST
    } else {
        1.0
    };
    transform.translation += direction * fly.speed * boost * time.delta_secs();
}

fn pan(
    motion: Res<AccumulatedMouseMotion>,
    navigation: Res<Navigation>,
    views: Query<&ViewSettings>,
    mut cameras: Query<(&Camera, &Projection, &mut Transform, &FlyCamera)>,
) {
    let Some((NavigationMode::Pan | NavigationMode::PanFlat, camera)) = navigation.active else {
        return;
    };
    if !is_free(&views, camera) {
        return;
    }
    let Ok((camera, projection, mut transform, fly)) = cameras.get_mut(camera) else {
        return;
    };
    // Drag the scene with the mouse: moving the mouse right moves the camera left.
    let step = match (projection, camera.physical_viewport_size()) {
        (Projection::Orthographic(ortho), Some(size)) if size.y > 0 => ortho.scale / size.y as f32,
        _ => fly.speed * PAN_PER_PIXEL,
    };
    let offset = transform.left() * motion.delta.x * step + transform.up() * motion.delta.y * step;
    transform.translation += offset;
}

/// Turns around the selection, or around the point in the middle of the view.
fn orbit(
    motion: Res<AccumulatedMouseMotion>,
    navigation: Res<Navigation>,
    selection: Res<Selection>,
    targets: Query<&GlobalTransform, SceneFilter>,
    mut cameras: Query<(&mut Transform, &mut FlyCamera)>,
) {
    let Some((NavigationMode::Orbit, camera)) = navigation.active else {
        return;
    };
    let Ok((mut transform, mut fly)) = cameras.get_mut(camera) else {
        return;
    };
    if motion.delta == Vec2::ZERO {
        return;
    }
    let mut centers = selection
        .entities()
        .iter()
        .filter_map(|&entity| targets.get(entity).ok())
        .map(GlobalTransform::translation)
        .peekable();
    let pivot = if centers.peek().is_some() {
        let (sum, count) = centers.fold((Vec3::ZERO, 0.0), |(sum, count), center| {
            (sum + center, count + 1.0)
        });
        sum / count
    } else {
        transform.translation + transform.forward() * fly.orbit_distance
    };
    orbit_by(&mut transform, &mut fly, pivot, motion.delta);
}

/// The pivot keeps its place on the screen.
fn orbit_by(transform: &mut Transform, fly: &mut FlyCamera, pivot: Vec3, pixels: Vec2) {
    fly.yaw -= pixels.x * LOOK_SENSITIVITY * 2.0;
    fly.pitch = (fly.pitch - pixels.y * LOOK_SENSITIVITY * 2.0).clamp(-MAX_PITCH, MAX_PITCH);
    let rotation = fly.rotation();
    let offset = transform.rotation.inverse() * (transform.translation - pivot);
    transform.translation = pivot + rotation * offset;
    transform.rotation = rotation;
}

/// Scroll dollies a perspective camera or adjusts the scale of an orthographic view.
fn dolly(
    scroll: Res<AccumulatedMouseScroll>,
    navigation: Res<Navigation>,
    window: Single<&Window, With<PrimaryWindow>>,
    hovered: HoveredViewport,
    viewports: Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    views: Query<&ViewSettings>,
    mut cameras: Query<(&mut Transform, &FlyCamera, &mut Projection)>,
) {
    if navigation.active.is_some() {
        return;
    }
    let lines = scroll_lines(&scroll);
    if lines == 0.0 {
        return;
    }
    let Some(camera) = hovered.camera() else {
        return;
    };
    if is_free(&views, camera)
        && let Ok((mut transform, fly, mut projection)) = cameras.get_mut(camera)
    {
        if let Projection::Orthographic(ortho) = &mut *projection {
            let before = ortho.scale;
            ortho.scale = orthographic_height(ortho.scale / ORTHOGRAPHIC_ZOOM_STEP.powf(lines));
            // The point under the pointer keeps its place on the screen.
            if views.get(camera).is_ok_and(|view| view.flat)
                && let Some(offset) = cursor_offset(&window, &viewports, camera)
            {
                transform.translation += (offset * (before - ortho.scale)).extend(0.0);
            }
        } else {
            let forward = transform.forward();
            transform.translation += forward * lines * fly.speed * DOLLY_PER_LINE;
        }
    }
}

type FrameTargets<'w, 's> = Query<
    'w,
    's,
    (
        &'static GlobalTransform,
        Option<&'static Aabb>,
        Option<&'static Children>,
    ),
    SceneFilter,
>;

fn frame_selection(
    selection: Res<Selection>,
    mut navigation: ResMut<Navigation>,
    window: Single<&Window, With<PrimaryWindow>>,
    viewports: Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    targets: FrameTargets,
    views: Query<&ViewSettings>,
    mut cameras: Query<
        (&Camera, &mut Transform, &mut FlyCamera, &mut Projection),
        With<EditorCamera>,
    >,
) {
    if !std::mem::take(&mut navigation.frame)
        || selection.entities().is_empty()
        || navigation.active.is_some()
    {
        return;
    }
    // From a menu, the cursor is not over a viewport. Use the largest one then.
    let largest = || largest_viewport(&viewports);
    let Some(entity) = camera_under_cursor(&window, &viewports).or_else(largest) else {
        return;
    };
    if !is_free(&views, entity) {
        return;
    }
    let Ok((camera, mut transform, mut fly, mut projection)) = cameras.get_mut(entity) else {
        return;
    };
    let Some(size) = camera
        .logical_viewport_size()
        .filter(|size| size.min_element() > 0.0)
    else {
        return;
    };

    // Measure the selected subtrees in the camera's orientation so wide or deep selections fit.
    let mut stack = selection.entities().to_vec();
    let mut visited = HashSet::new();
    let mut bounds = None;
    let view_rotation = transform.rotation.inverse();
    while let Some(entity) = stack.pop() {
        if !visited.insert(entity) {
            continue;
        }
        let Ok((global, aabb, children)) = targets.get(entity) else {
            continue;
        };
        if let Some(children) = children {
            stack.extend(children.iter());
        }
        let (min, max) = view_bounds(view_rotation, global, aabb);
        if min.is_finite() && max.is_finite() {
            bounds = Some(match bounds {
                Some((old_min, old_max)) => (min.min(old_min), max.max(old_max)),
                None => (min, max),
            });
        }
    }

    if let Some((min, max)) = bounds {
        if views.get(entity).is_ok_and(|view| view.flat) {
            let half = (max - min).truncate() * 0.5;
            // Something without a size, such as an empty object, still needs its surroundings.
            let half = if half.max_element() > 0.0 {
                half
            } else {
                Vec2::splat(FLAT_HEIGHT / 4.0)
            };
            let height = 2.0 * half.y.max(half.x * size.y / size.x) * FRAME_MARGIN;
            let center = (min + max).truncate() * 0.5;
            let (place, lens) = flat_view(center, height);
            *transform = place;
            if let (Projection::Orthographic(view), Projection::Orthographic(lens)) =
                (&mut *projection, lens)
            {
                view.scale = lens.scale;
            }
            return;
        }
        frame_bounds(
            &mut transform,
            &mut fly,
            &mut projection,
            size.x / size.y,
            min,
            max,
        );
    }
}

fn view_bounds(rotation: Quat, global: &GlobalTransform, aabb: Option<&Aabb>) -> (Vec3, Vec3) {
    let Some(aabb) = aabb else {
        let point = rotation * global.translation();
        return (point, point);
    };
    let affine = global.affine();
    let center = rotation * affine.transform_point3(aabb.center.into());
    let half = (rotation * Vec3::from(affine.matrix3.x_axis)).abs() * aabb.half_extents.x
        + (rotation * Vec3::from(affine.matrix3.y_axis)).abs() * aabb.half_extents.y
        + (rotation * Vec3::from(affine.matrix3.z_axis)).abs() * aabb.half_extents.z;
    (center - half, center + half)
}

fn frame_bounds(
    transform: &mut Transform,
    fly: &mut FlyCamera,
    projection: &mut Projection,
    aspect: f32,
    min: Vec3,
    max: Vec3,
) {
    let center = (min + max) * 0.5;
    let half = (max - min) * 0.5;
    let vertical = half.y.max(half.x / aspect).max(0.25) * FRAME_MARGIN;
    let distance = match projection {
        Projection::Perspective(perspective) => {
            let distance =
                half.z + (vertical / (perspective.fov * 0.5).tan()).max(perspective.near * 2.0);
            perspective.far = perspective.far.max(distance + half.z + 1.0);
            distance
        }
        Projection::Orthographic(ortho) => {
            ortho.scale = orthographic_height(vertical * 2.0);
            let distance = fly.orbit_distance.max(half.z + 1.0);
            ortho.far = ortho.far.max(distance + half.z + 1.0);
            distance
        }
        Projection::Custom(_) => return,
    };
    fly.orbit_distance = distance;
    transform.translation = transform.rotation * (center + Vec3::Z * distance);
}

#[cfg(test)]
mod tests {
    use bevy::{
        ecs::system::RunSystemOnce,
        picking::{backend::HitData, pointer::PointerMap},
    };

    use super::*;

    fn camera_at(position: Vec3) -> (Transform, FlyCamera) {
        let transform = Transform::from_translation(position).looking_at(Vec3::ZERO, Vec3::Y);
        let fly = FlyCamera::from_transform(&transform);
        (transform, fly)
    }

    #[test]
    fn what_covers_a_viewport_keeps_the_pointer_away_from_its_camera() {
        let mut world = World::new();
        world.init_resource::<PointerMap>();
        world.init_resource::<HoverMap>();
        let camera = world.spawn_empty().id();
        let viewport = world.spawn(ViewportNode::new(camera)).id();
        let icon = world.spawn(ChildOf(viewport)).id();
        let dialog = world.spawn(Node::default()).id();
        for (hovered, expected) in [
            (None, None),
            (Some(viewport), Some(camera)),
            (Some(icon), Some(camera)),
            (Some(dialog), None),
        ] {
            let hit = HitData::new(camera, 0.0, None, None);
            let hits = hovered.map(|entity| (entity, hit)).into_iter().collect();
            let mut map = world.resource_mut::<HoverMap>();
            map.insert(PointerId::Mouse, hits);
            let found = world.run_system_once(|hovered: HoveredViewport| hovered.camera());
            assert_eq!(found.unwrap(), expected);
        }
    }

    #[test]
    fn viewport_camera_round_trip_keeps_axis_view_and_navigation_state() {
        let mut world = World::new();
        let (mut transform, mut fly) = camera_at(Vec3::new(-5.0, 5.0, 5.0));
        let mut projection = Projection::default();
        look_along(&mut transform, &mut fly, &mut projection, Vec3::NEG_Y);
        fly.speed = 27.0;
        let expected_distance = fly.orbit_distance;
        let Projection::Orthographic(ortho) = &mut projection else {
            panic!("axis view should be orthographic");
        };
        ortho.scale = 7.5;
        world.spawn((
            CameraSlot(2),
            transform,
            fly,
            projection,
            ViewSettings::default(),
        ));

        let cameras = capture_cameras(&mut world);
        let [(2, saved)] = cameras.as_slice() else {
            panic!("camera should be stored under its viewport slot");
        };
        let saved = ron::to_string(saved).unwrap();
        let saved: SavedCamera = ron::from_str(&saved).unwrap();
        let (restored, fly, projection) = saved.restore().unwrap();
        assert_eq!(restored.translation, transform.translation);
        assert!(restored.rotation.dot(transform.rotation).abs() > 0.9999);
        assert_eq!(fly.speed, 27.0);
        assert_eq!(fly.orbit_distance, expected_distance);
        assert!(matches!(projection, Projection::Orthographic(ortho) if ortho.scale == 7.5));
    }

    #[test]
    fn a_viewport_keeps_its_3d_and_2d_views() {
        let mut world = World::new();
        world.init_resource::<bevy::picking::pointer::PointerMap>();
        let (transform, fly) = camera_at(Vec3::new(-5.0, 5.0, 5.0));
        let camera = world
            .spawn((
                CameraSlot(1),
                transform,
                fly,
                Projection::default(),
                ViewSettings::default(),
                RenderTarget::None {
                    size: UVec2::splat(8),
                },
            ))
            .id();
        let node = world
            .spawn((ViewportSlot(1), ViewportNode::new(camera)))
            .id();
        let flat = set_flat(&mut world, camera, true);
        assert_eq!(world.get::<ViewportNode>(node).unwrap().camera, Some(flat));
        assert!(world.get::<Camera2d>(flat).is_some() && world.get_entity(camera).is_err());
        let center = Vec3::new(30.0, 40.0, 0.0);
        world.get_mut::<Transform>(flat).unwrap().translation = center;

        let cameras = capture_cameras(&mut world);
        let saved = &cameras[0].1;
        assert_eq!(saved.position, transform.translation.to_array());
        assert_eq!(saved.flat_view, Some(([30.0, 40.0], FLAT_HEIGHT)));
        let solid = set_flat(&mut world, flat, false);
        assert_eq!(world.get::<Transform>(solid), Some(&transform));
        assert!(world.get::<Camera3d>(solid).is_some());
        let flat = set_flat(&mut world, solid, true);
        assert_eq!(world.get::<Transform>(flat).unwrap().translation, center);
    }

    #[test]
    fn look_along_faces_the_direction_and_keeps_the_ground_pivot_in_view() {
        let (mut transform, mut fly) = camera_at(Vec3::new(-5.0, 5.0, 5.0));
        let mut projection = Projection::default();
        look_along(&mut transform, &mut fly, &mut projection, Vec3::NEG_X);
        assert!(transform.forward().dot(Vec3::NEG_X) > 0.999);
        // The camera was looking at the origin; it still is, from the +X side.
        let pivot_distance = Vec3::new(5.0, 5.0, 5.0).length();
        assert!((transform.translation - Vec3::new(pivot_distance, 0.0, 0.0)).length() < 1e-3);
    }

    #[test]
    fn axis_changes_and_fly_preserve_the_view_center_and_scale() {
        let (mut transform, mut fly) = camera_at(Vec3::new(-5.0, 5.0, 5.0));
        let original = PerspectiveProjection {
            fov: 0.9,
            ..default()
        };
        let mut projection = Projection::Perspective(original.clone());
        look_along(&mut transform, &mut fly, &mut projection, Vec3::NEG_X);
        let Projection::Orthographic(ortho) = &mut projection else {
            panic!("axis view should be orthographic");
        };
        let zoomed = ortho.scale * 0.5;
        ortho.scale = zoomed;
        transform.translation += Vec3::Y * 2.0;
        let center = transform.translation + *transform.forward() * fly.orbit_distance;

        look_along(&mut transform, &mut fly, &mut projection, Vec3::NEG_Y);
        assert!(matches!(&projection, Projection::Orthographic(ortho) if ortho.scale == zoomed));
        assert!(
            (transform.translation + *transform.forward() * fly.orbit_distance - center).length()
                < 1e-4
        );
        resume_perspective(&mut transform, &fly, &mut projection);
        assert!(matches!(&projection, Projection::Perspective(p) if p.fov == original.fov));
        let distance = zoomed / (2.0 * (original.fov * 0.5).tan());
        assert!((transform.translation + *transform.forward() * distance - center).length() < 1e-4);
    }

    #[test]
    fn frame_bounds_fits_the_width_on_a_narrow_viewport() {
        let mut transform = Transform::IDENTITY;
        let mut fly = FlyCamera::from_transform(&transform);
        let mut projection = Projection::Orthographic(OrthographicProjection::default_3d());
        let min = Vec3::new(-3.0, 2.0, -2.0);
        let max = Vec3::new(5.0, 4.0, 8.0);
        frame_bounds(&mut transform, &mut fly, &mut projection, 0.5, min, max);
        let Projection::Orthographic(ortho) = &projection else {
            unreachable!()
        };
        assert!((ortho.scale - 16.0 * FRAME_MARGIN).abs() < 1e-4);
        assert_eq!(transform.translation.truncate(), Vec2::new(1.0, 3.0));
        assert!(transform.translation.z > max.z);

        let perspective = PerspectiveProjection::default();
        let tan = (perspective.fov * 0.5).tan();
        let mut projection = Projection::Perspective(perspective);
        frame_bounds(&mut transform, &mut fly, &mut projection, 0.5, min, max);
        assert!((transform.translation.z - (max.z + 8.0 * FRAME_MARGIN / tan)).abs() < 1e-4);
    }

    #[test]
    fn look_along_straight_down_is_a_top_view_with_x_to_the_right() {
        let (mut transform, mut fly) = camera_at(Vec3::new(0.0, 4.0, 4.0));
        let mut projection = Projection::default();
        look_along(&mut transform, &mut fly, &mut projection, Vec3::NEG_Y);
        assert!(transform.forward().dot(Vec3::NEG_Y) > 0.999);
        assert!(transform.right().dot(Vec3::X) > 0.999);
        assert!(transform.translation.x.abs() < 1e-3 && transform.translation.z.abs() < 1e-2);
        assert!(transform.translation.y > 0.0);
    }

    #[test]
    fn orbiting_keeps_the_pivot_in_place_on_the_screen() {
        let pivot = Vec3::new(1.0, 2.0, 3.0);
        let mut transform = Transform::from_xyz(5.0, 6.0, 9.0).looking_at(Vec3::ZERO, Vec3::Y);
        let mut fly = FlyCamera::from_transform(&transform);
        let seen =
            |transform: &Transform| transform.rotation.inverse() * (pivot - transform.translation);
        let before = seen(&transform);
        orbit_by(&mut transform, &mut fly, pivot, Vec2::new(120.0, -45.0));
        assert!(seen(&transform).abs_diff_eq(before, 1e-4));
        assert!(transform.right().y.abs() < 1e-5, "the horizon stays level");
        orbit_by(&mut transform, &mut fly, pivot, Vec2::new(0.0, 1e6));
        assert!(transform.is_finite());
    }
}
