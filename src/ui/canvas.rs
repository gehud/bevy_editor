//! The UI panel: shows the UI of the scene on a screen of a chosen size, as the game does, and
//! edits it.
//!
//! Scene nodes get their layout for that screen all the time. A camera of the editor draws them into
//! an image while the panel is visible, above what the scene's own camera sees. The pointer never
//! reaches them, because the image is not a window.

mod geometry;

use std::any::TypeId;

use bevy::{
    app::Propagate,
    camera::{RenderTarget, visibility::RenderLayers},
    ecs::system::SystemParam,
    feathers::{
        controls::{FeathersTextInput, FeathersTextInputContainer},
        theme::ThemeBackgroundColor,
        tokens,
    },
    input::{
        keyboard::{Key, KeyboardInput},
        mouse::MouseScrollUnit,
    },
    input_focus::{AutoFocus, FocusLost, FocusedInput},
    picking::events::{
        PointerClick, PointerDrag, PointerDragDrop, PointerDragEnd, PointerMove, PointerOut,
        PointerPress, PointerScroll,
    },
    prelude::*,
    render::render_resource::{Extent3d, TextureFormat},
    text::{EditableText, TextEdit},
    ui::{
        CalculatedClip, ComputedUiRenderTargetInfo, ComputedUiTargetCamera, UiGlobalTransform,
        UiStack, UiSystems, update::propagate_ui_target_cameras,
    },
    ui_widgets::{Activate, Button},
};
use bevy_editor_runtime::{
    StateColors,
    state_colors::{ButtonState, Looks, ReplacedColors},
};

use crate::{
    editing::{EditorOnly, SceneFilter, Selection},
    extensions::{EditorAppExt, edit_scene_field},
    scene_edit::{HierarchyDrop, SceneEdit, SceneField, cancel_previews, is_authored},
    scene_instance::InstanceMember,
    scene_selection::{SAME_PLACE, apply_click, click_target, next_target},
};

use super::{
    asset_browser, inspector, picker,
    style::{HoverBackground, Weight, colors, hex, ink, label, text},
    widgets::{BlocksShortcuts, vertical_divider},
};
use geometry::{Frame, HANDLES};

pub(super) const PANEL: &str = "bevy.ui";
const SCREENS: [(UVec2, &str); 10] = [
    (UVec2::new(1280, 720), "HD"),
    (UVec2::new(1920, 1080), "Full HD"),
    (UVec2::new(2560, 1440), "QHD"),
    (UVec2::new(3840, 2160), "4K"),
    (UVec2::new(1280, 800), "Steam Deck"),
    (UVec2::new(3440, 1440), "Ultrawide"),
    (UVec2::new(1024, 768), "Tablet"),
    (UVec2::new(768, 1024), "Tablet, upright"),
    (UVec2::new(844, 390), "Phone"),
    (UVec2::new(390, 844), "Phone, upright"),
];
const STATES: [(ButtonState, &str); 4] = [
    (ButtonState::Normal, "Normal"),
    (ButtonState::Hovered, "Hovered"),
    (ButtonState::Pressed, "Pressed"),
    (ButtonState::Disabled, "Disabled"),
];
const ZOOM_RANGE: std::ops::RangeInclusive<f32> = 0.05..=16.0;
const ZOOM_STEP: f32 = 1.15;
const HANDLE_SIZE: f32 = 7.0;
/// Distance the pointer has to move before a press becomes a drag.
const DRAG_THRESHOLD: f32 = 4.0;
/// Distance at which edges snap, on the editor's screen.
const SNAP_REACH: f32 = 6.0;

#[derive(Resource)]
pub(super) struct Canvas {
    screen: UVec2,
    /// Pixels of the editor for each pixel of the screen.
    zoom: f32,
    /// The point of the screen at the center of the panel.
    center: Vec2,
    /// Whether the zoom follows the size of the panel.
    fit: bool,
    /// Shows what the scene's camera sees behind the UI.
    behind: bool,
    state: ButtonState,
    camera: Option<Entity>,
    press: Option<Press>,
    hovered: Option<Entity>,
    /// The text that is being typed.
    typing: Option<Entity>,
    last_click: Option<Vec2>,
}

impl Default for Canvas {
    fn default() -> Self {
        Self {
            screen: SCREENS[0].0,
            zoom: 1.0,
            center: SCREENS[0].0.as_vec2() / 2.0,
            fit: true,
            behind: true,
            state: ButtonState::Normal,
            camera: None,
            press: None,
            hovered: None,
            typing: None,
            last_click: None,
        }
    }
}

/// What a press with the primary button may do, or does.
struct Press {
    start: Vec2,
    /// Zero to move.
    handle: IVec2,
    node: Option<Entity>,
    action: Option<Action>,
}

enum Action {
    Place {
        entity: Entity,
        before: Box<Node>,
        frame: Frame,
        /// The rectangles to snap to.
        others: Vec<Rect>,
        lines: Vec<(usize, f32)>,
    },
    Order {
        entity: Entity,
        target: Option<(HierarchyDrop, Rect)>,
    },
    /// The node cannot be moved.
    None,
}

/// Draws the scene's UI.
#[derive(Component)]
pub(super) struct CanvasCamera;

/// The area of the panel around the screen.
#[derive(Component, Clone, Default)]
pub(super) struct CanvasView;

/// Shows the image of the camera.
#[derive(Component, Clone, Default)]
struct CanvasScreen;

/// Holds the frames and handles.
#[derive(Component, Clone, Default)]
struct CanvasMarks;

#[derive(Component, Clone, Default)]
struct LayoutRow;

#[derive(Component, Clone, Copy, Default, PartialEq)]
enum CanvasButton {
    #[default]
    Screen,
    Fit,
    ActualSize,
    Scene,
    State,
    Free,
    Fill,
    Display(Display, FlexDirection),
    Columns(i32),
    Justify(JustifyContent),
    Align(AlignItems),
}

const TOP_BUTTONS: [CanvasButton; 5] = [
    CanvasButton::Screen,
    CanvasButton::Fit,
    CanvasButton::ActualSize,
    CanvasButton::Scene,
    CanvasButton::State,
];
const PLACE_BUTTONS: [CanvasButton; 2] = [CanvasButton::Free, CanvasButton::Fill];
const FLOW_BUTTONS: [CanvasButton; 5] = [
    CanvasButton::Display(Display::Flex, FlexDirection::Row),
    CanvasButton::Display(Display::Flex, FlexDirection::Column),
    CanvasButton::Display(Display::Grid, FlexDirection::Row),
    CanvasButton::Columns(-1),
    CanvasButton::Columns(1),
];
const JUSTIFY_BUTTONS: [CanvasButton; 4] = [
    CanvasButton::Justify(JustifyContent::FlexStart),
    CanvasButton::Justify(JustifyContent::Center),
    CanvasButton::Justify(JustifyContent::FlexEnd),
    CanvasButton::Justify(JustifyContent::SpaceBetween),
];
const ALIGN_BUTTONS: [CanvasButton; 4] = [
    CanvasButton::Align(AlignItems::FlexStart),
    CanvasButton::Align(AlignItems::Center),
    CanvasButton::Align(AlignItems::FlexEnd),
    CanvasButton::Align(AlignItems::Stretch),
];

/// Colors that the preview of a state replaces from the layout until the next frame.
#[derive(Resource, Default)]
struct PreviewedColors(Vec<ReplacedColors>);

pub(super) fn register(app: &mut App) {
    app.init_resource::<Canvas>()
        .init_resource::<PreviewedColors>()
        .register_editor_panel(PANEL, "UI", content)
        .add_systems(First, end_state_preview)
        .add_systems(
            Update,
            (
                update_camera,
                (fit_screen, place_screen, update_marks, update_toolbar).chain(),
                init_text_fields,
                cancel_press,
            ),
        )
        .add_systems(
            PostUpdate,
            (
                target_scene_ui
                    .after(propagate_ui_target_cameras)
                    .before(UiSystems::Propagate),
                follow_scene_camera.before(bevy::transform::TransformSystems::Propagate),
                preview_state.before(UiSystems::Content),
            ),
        );
}

fn content() -> impl Scene {
    let buttons = |buttons: &[CanvasButton]| -> Vec<Box<dyn Scene>> {
        buttons
            .iter()
            .map(|&button| -> Box<dyn Scene> { Box::new(canvas_button(button)) })
            .collect()
    };
    let (top, place) = (buttons(&TOP_BUTTONS), buttons(&PLACE_BUTTONS));
    let (flow, justify) = (buttons(&FLOW_BUTTONS), buttons(&JUSTIFY_BUTTONS));
    let align = buttons(&ALIGN_BUTTONS);
    bsn! {
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
        }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node {
                flex_shrink: 0.0, padding: UiRect::all(px(5)), column_gap: px(5), row_gap: px(4),
                flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center,
            }
            BackgroundColor(colors::WINDOW_BG)
            Children [ {top} ]
            --
            Node {
                flex_shrink: 0.0, padding: UiRect { left: px(5), right: px(5), bottom: px(5) },
                column_gap: px(5), row_gap: px(4), flex_wrap: FlexWrap::Wrap,
                align_items: AlignItems::Center,
            }
            BackgroundColor(colors::WINDOW_BG)
            LayoutRow
            Children [
                {place}
                --
                @vertical_divider()
                --
                {flow}
                --
                @label("Along:", ink::B9B9)
                --
                {justify}
                --
                @label("Across:", ink::B9B9)
                --
                {align}
            ]
            --
            Node { flex_grow: 1.0, min_height: px(0), overflow: Overflow::clip() }
            BackgroundColor(hex(0x17171A))
            CanvasView
            on(press)
            on(drag)
            on(end_drag)
            on(click)
            on(hover)
            on(leave)
            on(scroll)
            on(drop_image)
            Children [
                Node { position_type: PositionType::Absolute }
                CanvasScreen
                Pickable::IGNORE
                --
                Node {
                    position_type: PositionType::Absolute, width: percent(100), height: percent(100),
                }
                CanvasMarks
                Pickable::IGNORE
            ]
        ]
    }
}

/// The title of a button; it changes with the state.
#[derive(Component, Clone, Copy, Default)]
struct CanvasLabel(CanvasButton);

fn canvas_button(button: CanvasButton) -> impl Scene {
    let title = CanvasLabel(button);
    bsn! {
        Button
        Node {
            height: px(20), padding: UiRect::horizontal(px(8)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        button
        on(use_button)
        Children [ @text("", 12.0, Weight::Regular, ink::E6) title Pickable::IGNORE ]
    }
}

// --- Drawing ----------------------------------------------------------------------------------

/// An empty node on the canvas. Bevy works out what the nodes of the scene need for it.
#[derive(Component)]
struct CanvasRoot;

type RootTarget = (
    &'static Propagate<ComputedUiTargetCamera>,
    &'static Propagate<ComputedUiRenderTargetInfo>,
);

type SceneRoots<'w, 's> = Query<'w, 's, Entity, (With<Node>, SceneFilter, Without<ChildOf>)>;

/// Lays the scene's UI out for the canvas. Bevy would use the editor's window.
fn target_scene_ui(
    canvas: Res<Canvas>,
    cameras: Query<&Camera, With<CanvasCamera>>,
    canvas_root: Query<RootTarget, With<CanvasRoot>>,
    roots: SceneRoots,
    mut commands: Commands,
) {
    let active = canvas
        .camera
        .is_some_and(|camera| cameras.get(camera).is_ok_and(|camera| camera.is_active));
    let target = canvas_root.single();
    for root in &roots {
        let mut root = commands.entity(root);
        match target {
            Ok((camera, _)) if active => root.try_insert(camera.clone()),
            _ => root.try_insert(Propagate(ComputedUiTargetCamera::default())),
        };
        if let Ok((_, info)) = target {
            root.try_insert(info.clone());
        }
    }
}

type GameCamera = (
    &'static GlobalTransform,
    &'static Projection,
    Option<&'static RenderLayers>,
    &'static Camera,
    Has<Camera3d>,
);

type SceneCameras<'w, 's> =
    Query<'w, 's, (Entity, GameCamera), (SceneFilter, Without<CanvasCamera>)>;

/// The camera of the scene that the game draws the UI on.
fn game_camera(cameras: &SceneCameras) -> Option<Entity> {
    cameras
        .iter()
        .filter(|(_, (_, _, _, camera, _))| camera.is_active)
        .max_by_key(|(_, (_, _, _, camera, _))| camera.order)
        .map(|(entity, _)| entity)
}

/// Keeps a camera of the kind that the scene has, and an image of the chosen size.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn update_camera(
    view: Query<&ComputedNode, With<CanvasView>>,
    scene: SceneCameras,
    screens: Query<(Entity, Option<&ImageNode>), With<CanvasScreen>>,
    mut cameras: Query<(&mut Camera, &RenderTarget, Has<Camera3d>), With<CanvasCamera>>,
    roots: Query<Entity, With<CanvasRoot>>,
    mut canvas: ResMut<Canvas>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    let visible = view.single().is_ok_and(|node| node.size.y > 0.0);
    let deep = canvas.behind
        && game_camera(&scene)
            .and_then(|camera| scene.get(camera).ok())
            .is_some_and(|(_, (.., deep))| deep);
    let current = canvas
        .camera
        .and_then(|entity| cameras.get_mut(entity).ok());
    let Some((mut camera, target, is_deep)) = current else {
        let size = canvas.screen;
        let image = Image::new_target_texture(size.x, size.y, TextureFormat::Bgra8UnormSrgb, None);
        let mut camera = if deep {
            commands.spawn(Camera3d::default())
        } else {
            commands.spawn(Camera2d)
        };
        camera.insert((
            Name::new("UI Canvas Camera"),
            CanvasCamera,
            EditorOnly,
            Camera {
                order: -90,
                is_active: visible,
                ..default()
            },
            RenderTarget::Image(images.add(image).into()),
            RenderLayers::default(),
        ));
        let camera = camera.id();
        canvas.camera = Some(camera);
        let root = (CanvasRoot, EditorOnly, Pickable::IGNORE, Node::default());
        commands.spawn((root, UiTargetCamera(camera)));
        return;
    };
    if is_deep != deep {
        // The next frame adds one of the other kind.
        if let Some(camera) = canvas.camera.take() {
            commands.entity(camera).despawn();
        }
        for root in &roots {
            commands.entity(root).despawn();
        }
        return;
    }
    if camera.is_active != visible {
        camera.is_active = visible;
    }
    let RenderTarget::Image(target) = target else {
        return;
    };
    let size = Extent3d {
        width: canvas.screen.x,
        height: canvas.screen.y,
        depth_or_array_layers: 1,
    };
    if images
        .get(&target.handle)
        .is_some_and(|image| image.texture_descriptor.size != size)
        && let Some(mut image) = images.get_mut(&target.handle)
    {
        image.resize(size);
    }
    for (entity, shown) in &screens {
        if shown.is_none_or(|shown| shown.image != target.handle) {
            commands
                .entity(entity)
                .insert(ImageNode::new(target.handle.clone()));
        }
    }
}

type FollowingCamera = (
    &'static mut Transform,
    &'static mut Projection,
    &'static mut RenderLayers,
    &'static mut Camera,
);

/// No node and no mesh is on this layer. The UI does not need one.
const EMPTY_LAYER: usize = 59;

fn follow_scene_camera(
    canvas: Res<Canvas>,
    scene: SceneCameras,
    mut cameras: Query<FollowingCamera, With<CanvasCamera>>,
) {
    let Some((mut transform, mut projection, mut layers, mut camera)) = canvas
        .camera
        .and_then(|camera| cameras.get_mut(camera).ok())
        .filter(|(.., camera)| camera.is_active)
    else {
        return;
    };
    let source = game_camera(&scene).and_then(|camera| Some(scene.get(camera).ok()?.1));
    let color = source.map(|(_, _, _, camera, _)| camera.clear_color);
    camera.clear_color = color.unwrap_or_default();
    let Some((place, lens, source_layers, ..)) = source.filter(|_| canvas.behind) else {
        layers.set_if_neq(RenderLayers::layer(EMPTY_LAYER));
        return;
    };
    transform.set_if_neq(place.compute_transform());
    super::view_menu::copy_lens(&mut projection, lens, false);
    layers.set_if_neq(source_layers.cloned().unwrap_or_default());
}

/// Shows the chosen state of buttons, but only to the renderer. The rest of the editor sees the
/// colors that the scene file has.
fn preview_state(
    canvas: Res<Canvas>,
    selection: Res<Selection>,
    buttons: Query<(Entity, &StateColors), SceneFilter>,
    mut looks: Looks,
    mut previewed: ResMut<PreviewedColors>,
) {
    if canvas.state == ButtonState::Normal {
        return;
    }
    let any = buttons.iter().any(|(entity, _)| selection.contains(entity));
    for (entity, colors) in &buttons {
        if !any || selection.contains(entity) {
            let look = colors.look(canvas.state);
            previewed.0.push(looks.apply(entity, look));
        }
    }
}

fn end_state_preview(mut previewed: ResMut<PreviewedColors>, mut looks: Looks) {
    if !previewed.0.is_empty() {
        for replaced in std::mem::take(&mut previewed.0) {
            looks.restore(replaced);
        }
    }
}

// --- Places -----------------------------------------------------------------------------------

fn view_size(view: &ComputedNode) -> Vec2 {
    view.size * view.inverse_scale_factor
}

impl Canvas {
    /// A point of the game's screen, from a point of the panel.
    fn to_screen(&self, view: Vec2, point: Vec2) -> Vec2 {
        (point - view / 2.0) / self.zoom + self.center
    }

    fn to_view(&self, view: Vec2, rect: Rect) -> Rect {
        let point = |point: Vec2| (point - self.center) * self.zoom + view / 2.0;
        Rect {
            min: point(rect.min),
            max: point(rect.max),
        }
    }
}

fn fit_screen(view: Query<&ComputedNode, With<CanvasView>>, mut canvas: ResMut<Canvas>) {
    let Ok(view) = view.single() else {
        return;
    };
    let room = view_size(view) - 32.0;
    if !canvas.fit || room.min_element() <= 0.0 {
        return;
    }
    let screen = canvas.screen.as_vec2();
    let zoom = (room / screen).min_element().min(1.0);
    let center = screen / 2.0;
    if canvas.zoom != zoom || canvas.center != center {
        canvas.zoom = zoom;
        canvas.center = center;
    }
}

fn place_screen(
    canvas: Res<Canvas>,
    view: Query<&ComputedNode, With<CanvasView>>,
    mut screens: Query<&mut Node, With<CanvasScreen>>,
) {
    let (Ok(view), Ok(mut node)) = (view.single(), screens.single_mut()) else {
        return;
    };
    let screen = Rect::from_corners(Vec2::ZERO, canvas.screen.as_vec2());
    let rect = canvas.to_view(view_size(view), screen);
    let place = [rect.min.x, rect.min.y, rect.width(), rect.height()].map(px);
    if [node.left, node.top, node.width, node.height] != place {
        [node.left, node.top, node.width, node.height] = place;
    }
}

type NodeData = (
    &'static Node,
    &'static ComputedNode,
    &'static UiGlobalTransform,
    &'static InheritedVisibility,
    Option<&'static CalculatedClip>,
);

/// Nodes that are not meant to have others inside.
type Leaf = Or<(With<Text>, (With<ImageNode>, Without<Children>))>;

/// Finds nodes of the scene on the screen.
#[derive(SystemParam)]
struct SceneNodes<'w, 's> {
    canvas: Res<'w, Canvas>,
    view: Query<'w, 's, (&'static ComputedNode, &'static UiGlobalTransform), With<CanvasView>>,
    stack: Res<'w, UiStack>,
    nodes: Query<'w, 's, NodeData, SceneFilter>,
    leaves: Query<'w, 's, (), Leaf>,
    parents: Query<'w, 's, &'static ChildOf>,
    children: Query<'w, 's, &'static Children>,
    members: Query<'w, 's, &'static InstanceMember>,
}

impl SceneNodes<'_, '_> {
    /// A point of the screen, from the position of a pointer in the window.
    fn point(&self, pointer: Vec2) -> Option<Vec2> {
        let (node, transform) = self.view.single().ok()?;
        let scale = node.inverse_scale_factor;
        let corner = (transform.translation - node.size / 2.0) * scale;
        Some(self.canvas.to_screen(view_size(node), pointer - corner))
    }

    fn rect(&self, entity: Entity) -> Option<Rect> {
        let (_, node, transform, ..) = self.nodes.get(entity).ok()?;
        (!node.is_empty()).then(|| Rect::from_center_size(transform.translation, node.size))
    }

    /// The nodes at a point, from front to back.
    fn hits(&self, point: Vec2) -> Vec<Entity> {
        let at = |entity: &Entity| {
            self.nodes
                .get(*entity)
                .is_ok_and(|(_, node, transform, visible, clip)| {
                    visible.get()
                        && node.contains_point(*transform, point)
                        && clip.is_none_or(|clip| clip.contains_point(point))
                })
        };
        self.stack
            .uinodes
            .iter()
            .rev()
            .copied()
            .filter(at)
            .collect()
    }

    fn frame(&self, entity: Entity) -> Option<Frame> {
        let (_, computed, ..) = self.nodes.get(entity).ok()?;
        let screen = self.canvas.screen.as_vec2();
        let parent = self.parents.get(entity).ok();
        let around = parent.and_then(|parent| {
            let (_, node, ..) = self.nodes.get(parent.parent()).ok()?;
            let rect = self.rect(parent.parent())?;
            Some(Rect {
                min: rect.min + node.border.min_inset,
                max: rect.max - node.border.max_inset,
            })
        });
        Some(Frame {
            rect: self.rect(entity)?,
            parent: around.unwrap_or(Rect::from_corners(Vec2::ZERO, screen)),
            screen,
            em: computed.em_size.0,
            rem: computed.rem_size.0,
        })
    }

    /// The parent, its other children and the screen, to snap to.
    fn neighbors(&self, entity: Entity) -> Vec<Rect> {
        let screen = Rect::from_corners(Vec2::ZERO, self.canvas.screen.as_vec2());
        let mut rects = vec![screen];
        if let Ok(parent) = self.parents.get(entity) {
            rects.extend(self.rect(parent.parent()));
            if let Ok(children) = self.children.get(parent.parent()) {
                let others = children.iter().filter(|child| *child != entity);
                rects.extend(others.filter_map(|child| self.rect(child)));
            }
        }
        rects
    }

    /// The handle of the selected node at a point.
    fn handle(&self, entity: Entity, point: Vec2) -> Option<IVec2> {
        let rect = self.rect(entity)?;
        let reach = (HANDLE_SIZE / 2.0 + 2.0) / self.canvas.zoom;
        HANDLES.into_iter().find(|handle| {
            let place = handle_place(rect, *handle);
            (place - point).abs().max_element() <= reach
        })
    }

    /// Where a node in the flow of its parent goes when it is dropped at a point.
    fn order_target(&self, entity: Entity, point: Vec2) -> Option<(HierarchyDrop, Rect)> {
        let inside = |node: Entity| {
            node == entity || self.parents.iter_ancestors(node).any(|node| node == entity)
        };
        let container = self
            .hits(point)
            .into_iter()
            .find(|&node| {
                !inside(node) && !self.leaves.contains(node) && !self.members.contains(node)
            })
            .or_else(|| {
                let parent = self.parents.get(entity).ok()?.parent();
                self.nodes.contains(parent).then_some(parent)
            })?;
        let (node, ..) = self.nodes.get(container).ok()?;
        let flow: Vec<_> = self
            .children
            .get(container)
            .into_iter()
            .flatten()
            .copied()
            .filter(|&child| {
                child != entity
                    && (self.nodes.get(child))
                        .is_ok_and(|(node, ..)| node.position_type == PositionType::Relative)
            })
            .filter_map(|child| Some((child, self.rect(child)?)))
            .collect();
        let rects: Vec<_> = flow.iter().map(|(_, rect)| *rect).collect();
        let index = geometry::insertion(node, &rects, point);
        let around = self.rect(container)?;
        let target = match flow.get(index) {
            Some((before, _)) => HierarchyDrop::Before(*before),
            None => match flow.last() {
                Some((last, _)) => HierarchyDrop::After(*last),
                None => HierarchyDrop::Into {
                    parent: container,
                    first: false,
                },
            },
        };
        // A line at the side of the neighbor that the node will be next to.
        let row = node.display == Display::Grid
            || (node.display == Display::Flex
                && matches!(
                    node.flex_direction,
                    FlexDirection::Row | FlexDirection::RowReverse
                ));
        let reversed = node.display == Display::Flex
            && matches!(
                node.flex_direction,
                FlexDirection::RowReverse | FlexDirection::ColumnReverse
            );
        let mark = match (rects.get(index), rects.last()) {
            (Some(next), _) => side(*next, row, reversed),
            (None, Some(last)) => side(*last, row, !reversed),
            (None, None) => around,
        };
        Some((target, mark))
    }
}

/// The thin rectangle at the end or the start of `rect`.
fn side(rect: Rect, row: bool, end: bool) -> Rect {
    let axis = usize::from(!row);
    let mut line = rect;
    let place = if end { rect.max[axis] } else { rect.min[axis] };
    (line.min[axis], line.max[axis]) = (place, place);
    line
}

fn handle_place(rect: Rect, handle: IVec2) -> Vec2 {
    rect.center() + rect.half_size() * handle.as_vec2()
}

// --- Frames and handles -----------------------------------------------------------------------

#[derive(Clone, PartialEq)]
struct Mark {
    rect: Rect,
    kind: MarkKind,
}

#[derive(Clone, Copy, PartialEq)]
enum MarkKind {
    Hovered,
    Parent,
    Selected,
    Handle,
    Line,
    Drop,
    /// Holds the field that a text is typed in.
    Typing(Entity),
}

fn update_marks(
    nodes: SceneNodes,
    selection: Res<Selection>,
    layers: Query<Entity, With<CanvasMarks>>,
    texts: Query<&Text>,
    mut shown: Local<Vec<Mark>>,
    mut commands: Commands,
) {
    let (Ok((view, _)), Ok(layer)) = (nodes.view.single(), layers.single()) else {
        return;
    };
    let canvas = &nodes.canvas;
    let view = view_size(view);
    let mut marks = Vec::new();
    let mut add = |rect: Option<Rect>, kind| {
        if let Some(rect) = rect {
            let rect = canvas.to_view(view, rect);
            marks.push(Mark { rect, kind });
        }
    };
    if view.min_element() > 0.0 {
        let primary = selection.primary();
        if let Some(parent) = primary.and_then(|entity| nodes.parents.get(entity).ok()) {
            add(nodes.rect(parent.parent()), MarkKind::Parent);
        }
        let action = canvas
            .press
            .as_ref()
            .and_then(|press| press.action.as_ref());
        if action.is_none()
            && let Some(hovered) = canvas.hovered.filter(|node| !selection.contains(*node))
        {
            add(nodes.rect(hovered), MarkKind::Hovered);
        }
        for &entity in selection.entities() {
            add(nodes.rect(entity), MarkKind::Selected);
        }
        if let Some(typing) = canvas.typing {
            add(nodes.rect(typing), MarkKind::Typing(typing));
        } else if action.is_none()
            && let Some(primary) = primary.filter(|entity| !nodes.members.contains(*entity))
            && let Some(rect) = nodes.rect(primary)
        {
            for handle in HANDLES {
                let place = handle_place(rect, handle);
                add(Some(Rect::from_corners(place, place)), MarkKind::Handle);
            }
        }
        match action {
            Some(Action::Place { lines, .. }) => {
                let visible = Rect {
                    min: canvas.to_screen(view, Vec2::ZERO),
                    max: canvas.to_screen(view, view),
                };
                for &(axis, place) in lines {
                    let mut line = visible;
                    (line.min[axis], line.max[axis]) = (place, place);
                    add(Some(line), MarkKind::Line);
                }
            }
            Some(Action::Order {
                target: Some((_, rect)),
                ..
            }) => add(Some(*rect), MarkKind::Drop),
            _ => {}
        }
    }
    if *shown == marks {
        return;
    }
    // A field must keep its focus while the rest changes.
    if let (Some(MarkKind::Typing(old)), Some(MarkKind::Typing(new))) =
        (typing(&shown), typing(&marks))
        && old == new
    {
        return;
    }
    let scenes: Vec<Box<dyn Scene>> = marks
        .iter()
        .map(|mark| -> Box<dyn Scene> {
            if let MarkKind::Typing(entity) = mark.kind {
                let value = texts.get(entity).map(|text| text.0.clone());
                return Box::new(text_field(entity, value.unwrap_or_default(), mark.rect));
            }
            Box::new(mark_node(mark))
        })
        .collect();
    commands
        .entity(layer)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {scenes} ] });
    *shown = marks;
}

fn typing(marks: &[Mark]) -> Option<MarkKind> {
    marks
        .iter()
        .map(|mark| mark.kind)
        .find(|kind| matches!(kind, MarkKind::Typing(_)))
}

fn mark_node(mark: &Mark) -> impl Scene + use<> {
    let (grow, border, color, fill) = match mark.kind {
        MarkKind::Hovered => (0.0, 1.0, colors::ACCENT.with_alpha(0.6), Color::NONE),
        MarkKind::Parent => (0.0, 1.0, Color::WHITE.with_alpha(0.25), Color::NONE),
        MarkKind::Handle => (HANDLE_SIZE / 2.0, 1.0, colors::ACCENT, Color::WHITE),
        MarkKind::Line => (0.5, 0.0, Color::NONE, hex(0xE0468C)),
        MarkKind::Drop => (1.5, 1.5, colors::ACCENT, colors::ACCENT.with_alpha(0.25)),
        MarkKind::Selected | MarkKind::Typing(_) => (0.0, 2.0, colors::ACCENT, Color::NONE),
    };
    let rect = mark.rect.inflate(grow);
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(rect.min.x), top: px(rect.min.y),
            width: px(rect.width()), height: px(rect.height()),
            border: UiRect::all(px(border)),
        }
        BorderColor::all(color)
        BackgroundColor(fill)
        Pickable::IGNORE
    }
}

// --- Pointer ----------------------------------------------------------------------------------

fn no_modifiers(keys: &ButtonInput<KeyCode>) -> bool {
    !keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ])
}

fn press(
    event: On<PointerPress>,
    nodes: SceneNodes,
    selection: Res<Selection>,
    keys: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
) {
    if event.button != PointerButton::Primary
        || event.original_event_target() != event.entity
        || !no_modifiers(&keys)
    {
        return;
    }
    let Some(start) = nodes.point(event.pointer.position) else {
        return;
    };
    let selected = selection.primary();
    let handle = selected.and_then(|entity| nodes.handle(entity, start));
    let hits = nodes.hits(start);
    let root = |entity| nodes.members.get(entity).ok().map(|member| member.root);
    // What is selected moves, even when something else is in front of it.
    let node = match (handle, selected) {
        (Some(_), selected) => selected,
        (None, Some(selected)) if hits.contains(&selected) => Some(selected),
        _ => hits.first().map(|&hit| click_target(hit, &selection, root)),
    };
    let press = Press {
        start,
        handle: handle.unwrap_or_default(),
        node,
        action: None,
    };
    commands.queue(move |world: &mut World| world.resource_mut::<Canvas>().press = Some(press));
}

/// Decides what a drag does, once the pointer has moved far enough.
fn start_action(nodes: &SceneNodes, press: &Press) -> Action {
    let Some((entity, (node, ..))) = press
        .node
        .and_then(|entity| Some((entity, nodes.nodes.get(entity).ok()?)))
    else {
        return Action::None;
    };
    if nodes.members.contains(entity) {
        return Action::None;
    }
    if press.handle == IVec2::ZERO && node.position_type == PositionType::Relative {
        let target = None;
        return Action::Order { entity, target };
    }
    let Some(frame) = nodes.frame(entity) else {
        return Action::None;
    };
    Action::Place {
        entity,
        before: Box::new(node.clone()),
        frame,
        others: nodes.neighbors(entity),
        lines: Vec::new(),
    }
}

fn drag(
    event: On<PointerDrag>,
    nodes: SceneNodes,
    keys: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
) {
    if event.original_event_target() != event.entity {
        return;
    }
    if event.button != PointerButton::Primary {
        let delta = event.delta;
        commands.queue(move |world: &mut World| {
            let mut canvas = world.resource_mut::<Canvas>();
            let zoom = canvas.zoom;
            canvas.center -= delta / zoom;
            canvas.fit = false;
        });
        return;
    }
    let (Some(press), Some(point)) = (&nodes.canvas.press, nodes.point(event.pointer.position))
    else {
        return;
    };
    let new = match &press.action {
        Some(_) => None,
        None if event.distance.length() < DRAG_THRESHOLD => return,
        None => Some(start_action(&nodes, press)),
    };
    let first = new.is_some();
    let (handle, by) = (press.handle, point - press.start);
    let Some(action) = new.as_ref().or(press.action.as_ref()) else {
        return;
    };
    let mut placed = None;
    let mut target = None;
    let mut lines = Vec::new();
    match action {
        Action::Place {
            entity,
            before,
            frame,
            others,
            ..
        } => {
            let mut rect = geometry::drag(frame.rect, handle, by);
            // Ctrl turns snapping off.
            if no_modifiers(&keys) {
                let reach = SNAP_REACH / nodes.canvas.zoom;
                let (snapped, found) = geometry::snap(rect, handle, others, reach);
                rect = geometry::drag(rect, handle, snapped);
                lines = found;
            }
            placed = Some((*entity, geometry::place(before, frame, rect)));
        }
        Action::Order { entity, .. } => target = nodes.order_target(*entity, point),
        Action::None => {}
    }
    commands.queue(move |world: &mut World| {
        if first {
            cancel_previews(world);
        }
        world.resource_scope(|world, mut canvas: Mut<Canvas>| {
            let Some(press) = &mut canvas.press else {
                return;
            };
            if let Some(new) = new {
                press.action = Some(new);
            }
            match &mut press.action {
                Some(Action::Place { lines: old, .. }) => *old = lines,
                Some(Action::Order { target: old, .. }) => *old = target,
                _ => {}
            }
            // A drag selects what it moves.
            if first && let Some(node) = press.node {
                world.resource_mut::<Selection>().select(node);
            }
            if let Some((entity, node)) = placed
                && let Some(mut current) = world.get_mut::<Node>(entity)
            {
                current.set_if_neq(node);
            }
        });
    });
}

/// Records what the drag has changed as one step of undo.
fn finish_action(world: &mut World, action: Action, keep: bool) {
    match action {
        Action::Place { entity, before, .. } => {
            let Some(mut node) = world.get_mut::<Node>(entity) else {
                return;
            };
            let after = std::mem::replace(&mut *node, *before);
            if keep {
                edit_nodes(world, &[entity], |_, node| *node = after.clone());
            }
        }
        Action::Order {
            entity,
            target: Some((target, _)),
        } if keep => {
            SceneEdit::MoveHierarchy(vec![entity], target).commit(world);
        }
        _ => {}
    }
}

fn end_drag(event: On<PointerDragEnd>, mut commands: Commands) {
    if event.button == PointerButton::Primary {
        commands.queue(|world: &mut World| end_press(world, true));
    }
}

fn end_press(world: &mut World, keep: bool) {
    let press = world.resource_mut::<Canvas>().press.take();
    if let Some(action) = press.and_then(|press| press.action) {
        finish_action(world, action, keep);
    }
}

/// Escape cancels a drag, and so does losing it.
fn cancel_press(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    canvas: Res<Canvas>,
    mut commands: Commands,
) {
    if canvas.press.is_some()
        && (keys.just_pressed(KeyCode::Escape)
            || !(mouse.pressed(MouseButton::Left) || mouse.just_released(MouseButton::Left)))
    {
        commands.queue(|world: &mut World| end_press(world, false));
    }
}

fn click(
    event: On<PointerClick>,
    nodes: SceneNodes,
    texts: Query<(), With<Text>>,
    keys: Res<ButtonInput<KeyCode>>,
    selection: Res<Selection>,
    mut commands: Commands,
) {
    let dragged = (nodes.canvas.press.as_ref()).is_some_and(|press| press.action.is_some());
    if event.button != PointerButton::Primary
        || event.original_event_target() != event.entity
        || dragged
    {
        return;
    }
    let Some(point) = nodes.point(event.pointer.position) else {
        return;
    };
    let hits = nodes.hits(point);
    let root = |entity| nodes.members.get(entity).ok().map(|member| member.root);
    let place = event.pointer.position;
    if event.count > 1 && no_modifiers(&keys) {
        // The text can be behind what the first click has selected.
        if let Some(&text) =
            (hits.iter()).find(|node| texts.contains(**node) && !nodes.members.contains(**node))
        {
            commands.queue(move |world: &mut World| {
                world.resource_mut::<Selection>().select(text);
                world.resource_mut::<Canvas>().typing = Some(text);
            });
        }
        return;
    }
    let same_place =
        (nodes.canvas.last_click).is_some_and(|last| last.distance(place) < SAME_PLACE);
    let on_handle = selection
        .primary()
        .is_some_and(|entity| nodes.handle(entity, point).is_some());
    if on_handle && !same_place {
        return;
    }
    let hit = if same_place && !hits.is_empty() {
        next_target(&hits, &selection, root)
    } else {
        hits.first().map(|&hit| click_target(hit, &selection, root))
    };
    let keys = keys.clone();
    commands.queue(move |world: &mut World| {
        world.resource_mut::<Canvas>().last_click = Some(place);
        apply_click(&mut world.resource_mut::<Selection>(), hit, &keys);
    });
}

fn hover(event: On<PointerMove>, nodes: SceneNodes, mut commands: Commands) {
    let hovered = nodes
        .point(event.pointer.position)
        .and_then(|point| nodes.hits(point).first().copied());
    if hovered != nodes.canvas.hovered {
        commands.queue(move |world: &mut World| world.resource_mut::<Canvas>().hovered = hovered);
    }
}

fn leave(_: On<PointerOut>, mut canvas: ResMut<Canvas>) {
    canvas.hovered = None;
}

fn scroll(mut event: On<PointerScroll>, nodes: SceneNodes, mut commands: Commands) {
    event.propagate(false);
    let lines = match event.unit {
        MouseScrollUnit::Line => event.y,
        MouseScrollUnit::Pixel => event.y / 20.0,
    };
    let Some(at) = nodes.point(event.pointer.position).filter(|_| lines != 0.0) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let mut canvas = world.resource_mut::<Canvas>();
        let zoom =
            (canvas.zoom * ZOOM_STEP.powf(lines)).clamp(*ZOOM_RANGE.start(), *ZOOM_RANGE.end());
        // The point under the pointer keeps its place.
        canvas.center = at + (canvas.center - at) * (canvas.zoom / zoom);
        canvas.zoom = zoom;
        canvas.fit = false;
    });
}

/// Adds an image that is dropped from the Assets panel to the container under the pointer.
fn drop_image(
    event: On<PointerDragDrop>,
    assets: Query<&inspector::AssetTarget>,
    nodes: SceneNodes,
    server: Res<AssetServer>,
    mut commands: Commands,
) {
    let (Ok(asset), Some(point)) = (
        assets.get(event.dropped),
        nodes.point(event.pointer.position),
    ) else {
        return;
    };
    if event.button != PointerButton::Primary || !asset_browser::is_image(&asset.0) {
        return;
    }
    let parent = nodes
        .hits(point)
        .into_iter()
        .find(|&node| !nodes.leaves.contains(node) && !nodes.members.contains(node));
    let name = asset.0.path().file_stem().unwrap_or_default();
    let bundle = (
        Name::new(name.to_string_lossy().into_owned()),
        ImageNode::new(server.load(asset.0.clone())),
    );
    commands.queue(move |world: &mut World| {
        if let Err(error) = SceneEdit::spawn(world, parent, bundle) {
            crate::dialog::message(world, "Cannot add the image", error);
        }
    });
}

// --- Typing in place --------------------------------------------------------------------------

#[derive(Component, Clone)]
struct TextField {
    target: Entity,
    initial: String,
}

impl Default for TextField {
    fn default() -> Self {
        Self {
            target: Entity::PLACEHOLDER,
            initial: String::new(),
        }
    }
}

fn text_field(target: Entity, initial: String, rect: Rect) -> impl Scene {
    let field = TextField { target, initial };
    let size = rect.size().max(vec2(120.0, 22.0));
    bsn! {
        @FeathersTextInputContainer
        Node {
            position_type: PositionType::Absolute, left: px(rect.min.x), top: px(rect.min.y),
            min_width: px(size.x), height: px(size.y), padding: UiRect::horizontal(px(4)),
        }
        ThemeBackgroundColor(tokens::WINDOW_BG)
        BlocksShortcuts
        Children [
            @FeathersTextInput
            field
            AutoFocus
            on(text_keys)
            on(text_focus_lost)
        ]
    }
}

fn init_text_fields(mut fields: Query<(&TextField, &mut EditableText), Added<TextField>>) {
    for (field, mut text) in &mut fields {
        text.allow_newlines = true;
        text.editor_mut().set_text(&field.initial);
        text.queue_edit(TextEdit::SelectAll);
    }
}

/// Enter applies the text, Shift+Enter starts a new line, and Escape cancels.
fn text_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    keys: Res<ButtonInput<KeyCode>>,
    fields: Query<(&TextField, &EditableText)>,
    mut commands: Commands,
) {
    if !key.input.state.is_pressed() {
        return;
    }
    let apply = match key.input.logical_key {
        Key::Enter if keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]) => return,
        Key::Enter => true,
        Key::Escape => false,
        _ => return,
    };
    key.propagate(false);
    end_typing(key.focused_entity, apply, &fields, &mut commands);
}

/// Clicking elsewhere applies the text.
fn text_focus_lost(
    lost: On<FocusLost>,
    fields: Query<(&TextField, &EditableText)>,
    mut commands: Commands,
) {
    end_typing(lost.entity, true, &fields, &mut commands);
}

fn end_typing(
    field: Entity,
    apply: bool,
    fields: &Query<(&TextField, &EditableText)>,
    commands: &mut Commands,
) {
    let Ok((field, text)) = fields.get(field) else {
        return;
    };
    let target = field.target;
    let typed = text.value().to_string();
    let changed = apply && typed != field.initial;
    commands.queue(move |world: &mut World| {
        // Enter and the focus loss it causes both end up here; only the first one counts.
        let mut canvas = world.resource_mut::<Canvas>();
        if canvas.typing != Some(target) {
            return;
        }
        canvas.typing = None;
        if changed {
            edit_scene_field::<Text>(world, target, ".0", typed);
        }
    });
}

// --- Buttons ----------------------------------------------------------------------------------

/// Changes the [`Node`] of several entities as one step of undo.
fn edit_nodes(world: &mut World, entities: &[Entity], mut change: impl FnMut(Entity, &mut Node)) {
    let fields: Vec<_> = entities
        .iter()
        .filter(|&&entity| world.get::<Node>(entity).is_some() && is_authored(world, entity))
        .map(|&entity| SceneField {
            entity,
            component: TypeId::of::<Node>(),
            path: String::new(),
            map_keys: Vec::new(),
        })
        .collect();
    let mut entities = (fields.iter().map(|field| field.entity))
        .collect::<Vec<_>>()
        .into_iter();
    SceneField::edit_batch(fields, world, |value| {
        if let (Some(entity), Some(node)) = (entities.next(), value.try_downcast_mut::<Node>()) {
            change(entity, node);
        }
    });
}

fn use_button(
    event: On<Activate>,
    buttons: Query<&CanvasButton>,
    nodes: SceneNodes,
    selection: Res<Selection>,
    mut commands: Commands,
) {
    let Ok(&button) = buttons.get(event.entity) else {
        return;
    };
    let frames: Vec<_> = selection
        .entities()
        .iter()
        .filter_map(|&entity| Some((entity, nodes.frame(entity)?)))
        .collect();
    let primary = selection.primary();
    let node = primary.and_then(|entity| nodes.nodes.get(entity).ok());
    let free = node.is_some_and(|(node, ..)| node.position_type == PositionType::Relative);
    commands.queue(move |world: &mut World| {
        let selected = world.resource::<Selection>().entities().to_vec();
        let mut edit = |change: &mut dyn FnMut(Entity, &mut Node)| {
            edit_nodes(world, &selected, |entity, node| change(entity, node));
        };
        match button {
            CanvasButton::Screen => pick_screen(world),
            CanvasButton::State => pick_state(world),
            CanvasButton::Fit => world.resource_mut::<Canvas>().fit = true,
            CanvasButton::ActualSize => {
                let mut canvas = world.resource_mut::<Canvas>();
                (canvas.fit, canvas.zoom) = (false, 1.0);
            }
            CanvasButton::Scene => {
                let mut canvas = world.resource_mut::<Canvas>();
                canvas.behind = !canvas.behind;
            }
            CanvasButton::Free => edit(&mut |entity, node| {
                if let Some((_, frame)) = frames.iter().find(|(other, _)| *other == entity) {
                    geometry::set_free(node, frame, free);
                }
            }),
            CanvasButton::Fill => edit(&mut |_, node| {
                (node.width, node.height) = (percent(100), percent(100));
                if node.position_type == PositionType::Absolute {
                    (node.left, node.top) = (px(0), px(0));
                    (node.right, node.bottom) = (Val::Auto, Val::Auto);
                }
            }),
            CanvasButton::Display(display, direction) => edit(&mut |_, node| {
                node.display = display;
                if display == Display::Flex {
                    node.flex_direction = direction;
                } else if node.grid_template_columns.is_empty() {
                    node.grid_template_columns = RepeatedGridTrack::flex(2, 1.0);
                }
            }),
            CanvasButton::Columns(by) => edit(&mut |_, node| {
                let columns = (columns(node) as i32 + by).clamp(1, 24) as u16;
                node.display = Display::Grid;
                node.grid_template_columns = RepeatedGridTrack::flex(columns, 1.0);
            }),
            CanvasButton::Justify(justify) => edit(&mut |_, node| {
                node.justify_content = justify;
            }),
            CanvasButton::Align(align) => edit(&mut |_, node| node.align_items = align),
        }
    });
}

/// How many columns of equal width a grid has, or 0.
fn columns(node: &Node) -> u16 {
    match &node.grid_template_columns[..] {
        [track] => (1..=24)
            .find(|&count| {
                RepeatedGridTrack::flex::<Vec<RepeatedGridTrack>>(count, 1.0)[0] == *track
            })
            .unwrap_or(0),
        tracks => tracks.len().min(24) as u16,
    }
}

fn pick_screen(world: &mut World) {
    let mut items: Vec<_> = SCREENS
        .iter()
        .map(|(size, name)| picker::Item::new(format!("{} × {}", size.x, size.y), *name))
        .collect();
    items.push(picker::Item::new("Other…", ""));
    picker::open(world, "Size of the game's screen", items, |world, index| {
        if let Some((size, _)) = SCREENS.get(index) {
            return set_screen(world, *size);
        }
        let current = world.resource::<Canvas>().screen;
        let current = format!("{} x {}", current.x, current.y);
        crate::dialog::prompt(
            world,
            "Screen size",
            current,
            "Use",
            |world, size| match parse_size(&size) {
                Some(size) => set_screen(world, size),
                None => crate::dialog::message(
                    world,
                    "Screen size",
                    "Enter a width and a height up to 8192, such as 800 x 600.",
                ),
            },
        );
    });
}

fn parse_size(text: &str) -> Option<UVec2> {
    let (width, height) = text.split_once(['x', '×', '*', ','])?;
    let size = UVec2::new(width.trim().parse().ok()?, height.trim().parse().ok()?);
    (size.min_element() >= 16 && size.max_element() <= 8192).then_some(size)
}

fn set_screen(world: &mut World, size: UVec2) {
    let mut canvas = world.resource_mut::<Canvas>();
    canvas.screen = size;
    canvas.fit = true;
}

fn pick_state(world: &mut World) {
    let items = STATES
        .iter()
        .map(|(_, name)| picker::Item::new(*name, ""))
        .collect();
    let title = "Show buttons with StateColors as";
    picker::open(world, title, items, |world, index| {
        world.resource_mut::<Canvas>().state = STATES[index].0;
    });
}

fn update_toolbar(
    canvas: Res<Canvas>,
    selection: Res<Selection>,
    nodes: Query<&Node, (SceneFilter, Without<LayoutRow>)>,
    leaves: Query<(), Leaf>,
    mut rows: Query<&mut Node, With<LayoutRow>>,
    mut labels: Query<(&CanvasLabel, &mut Text)>,
    mut buttons: Query<(&CanvasButton, &mut HoverBackground, &mut BackgroundColor)>,
) {
    let primary = selection.primary();
    let node = primary.and_then(|entity| nodes.get(entity).ok());
    let container = node.filter(|_| primary.is_some_and(|entity| !leaves.contains(entity)));
    for mut row in &mut rows {
        let display = if node.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if row.display != display {
            row.display = display;
        }
    }
    for (CanvasLabel(button), mut text) in &mut labels {
        let state = STATES.iter().find(|(state, _)| *state == canvas.state);
        let title = match button {
            CanvasButton::Screen => format!("{} × {}", canvas.screen.x, canvas.screen.y),
            CanvasButton::Fit => "Fit".into(),
            CanvasButton::ActualSize => format!("{:.0}%", canvas.zoom * 100.0),
            CanvasButton::Scene => "Scene Behind".into(),
            CanvasButton::State => format!("Buttons: {}", state.map_or("", |state| state.1)),
            CanvasButton::Free => "Free Position".into(),
            CanvasButton::Fill => "Fill Parent".into(),
            CanvasButton::Display(Display::Grid, _) => match container.map_or(0, columns) {
                0 => "Grid".into(),
                count => format!("Grid of {count}"),
            },
            CanvasButton::Display(_, FlexDirection::Column) => "Column".into(),
            CanvasButton::Display(..) => "Row".into(),
            CanvasButton::Columns(-1) => "-".into(),
            CanvasButton::Columns(_) => "+".into(),
            CanvasButton::Justify(JustifyContent::Center)
            | CanvasButton::Align(AlignItems::Center) => "Center".into(),
            CanvasButton::Justify(JustifyContent::FlexEnd)
            | CanvasButton::Align(AlignItems::FlexEnd) => "End".into(),
            CanvasButton::Justify(JustifyContent::SpaceBetween) => "Between".into(),
            CanvasButton::Align(AlignItems::Stretch) => "Stretch".into(),
            CanvasButton::Justify(_) | CanvasButton::Align(_) => "Start".to_owned(),
        };
        if text.0 != title {
            text.0 = title;
        }
    }
    for (button, mut hover, mut background) in &mut buttons {
        let active = match *button {
            CanvasButton::Fit => canvas.fit,
            CanvasButton::Scene => canvas.behind,
            CanvasButton::State => canvas.state != ButtonState::Normal,
            CanvasButton::Free => {
                node.is_some_and(|node| node.position_type == PositionType::Absolute)
            }
            CanvasButton::Display(display, direction) => container.is_some_and(|node| {
                node.display == display
                    && (display == Display::Grid || node.flex_direction == direction)
            }),
            CanvasButton::Justify(justify) => {
                container.is_some_and(|node| node.justify_content == justify)
            }
            CanvasButton::Align(align) => container.is_some_and(|node| node.align_items == align),
            _ => false,
        };
        let color = if active {
            colors::TOGGLE_ACTIVE_BG
        } else {
            colors::ITEM_BG
        };
        if hover.normal != color {
            hover.normal = color;
            background.0 = color;
        }
    }
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::Look;

    use super::*;

    #[test]
    fn previewed_states_do_not_reach_the_scene() {
        let mut app = App::new();
        app.init_resource::<Selection>()
            .init_resource::<PreviewedColors>()
            .insert_resource(Canvas {
                state: ButtonState::Hovered,
                ..default()
            })
            .add_systems(First, end_state_preview)
            .add_systems(PostUpdate, preview_state);
        let colors = StateColors {
            hovered: Look {
                background: Some(Color::BLACK),
                ..default()
            },
            ..default()
        };
        let white = BackgroundColor(Color::WHITE);
        let button = (crate::editing::SceneContent, Node::default(), white, colors);
        let button = app.world_mut().spawn(button).id();
        app.update();
        let color = |app: &App| app.world().get::<BackgroundColor>(button).unwrap().0;
        assert_eq!(color(&app), Color::BLACK);
        app.add_systems(Update, move |colors: Query<&BackgroundColor>| {
            assert_eq!(colors.get(button).unwrap().0, Color::WHITE);
        });
        app.update();
        app.world_mut().resource_mut::<Canvas>().state = ButtonState::Normal;
        app.update();
        assert_eq!(color(&app), Color::WHITE);
    }

    #[test]
    fn screen_sizes_are_read_from_text() {
        assert_eq!(parse_size("800 x 600"), Some(UVec2::new(800, 600)));
        assert_eq!(parse_size("390×844"), Some(UVec2::new(390, 844)));
        assert_eq!(parse_size("800"), None);
        assert_eq!(parse_size("99999x1"), None);
    }

    #[test]
    fn grids_know_their_columns() {
        let mut node = Node::default();
        assert_eq!(columns(&node), 0);
        node.grid_template_columns = RepeatedGridTrack::flex(3, 1.0);
        assert_eq!(columns(&node), 3);
    }
}
