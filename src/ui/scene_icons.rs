//! Icons in the viewports for entities without a mesh, so that they can be seen and clicked, and
//! outlines that show the reach of the selected lights and cameras.

use std::collections::HashMap;

use bevy::{
    camera::primitives::Aabb,
    color::palettes::css,
    picking::events::PointerClick,
    prelude::*,
    transform::TransformSystems,
    ui::{UiSystems, widget::ViewportNode},
};

use crate::{
    editing::{SceneFilter, Selection},
    editor_camera::ViewSettings,
    scene_instance::InstanceMember,
};

use super::{
    icons,
    style::{HoverBackground, colors, hexa, icon_sq, ink},
};

const SIZE: f32 = 22.0;
/// Icons shown in one viewport, nearest first. More would only cover the scene.
const LIMIT: usize = 150;

#[derive(Component, Clone, Default)]
pub(super) struct IconLayer;

#[derive(Component, Clone, Copy)]
pub(super) struct SceneIcon {
    entity: Entity,
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Light,
    Camera,
    Other,
}

pub(super) fn install(app: &mut App) {
    app.add_systems(
        PostUpdate,
        place_icons
            .after(TransformSystems::Propagate)
            .before(UiSystems::Layout),
    )
    .add_systems(Update, draw_reach);
}

pub(super) fn layer() -> Vec<Box<dyn Scene>> {
    vec![Box::new(bsn! {
        IconLayer
        Node {
            position_type: PositionType::Absolute,
            left: px(0),
            top: px(0),
            width: percent(100),
            height: percent(100),
        }
        Pickable::IGNORE
    })]
}

type Iconic = (
    SceneFilter,
    Without<Mesh3d>,
    Without<Node>,
    Without<InstanceMember>,
    Without<DynamicWorldRoot>,
    Without<WorldAssetRoot>,
);

type IconData = (
    Entity,
    &'static GlobalTransform,
    Option<&'static InheritedVisibility>,
    Has<Camera>,
    (Has<DirectionalLight>, Has<PointLight>, Has<SpotLight>),
    Has<Children>,
    (Has<Aabb>, Has<Camera3d>),
);

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn place_icons(
    layers: Query<(Entity, &ChildOf, Option<&Children>), With<IconLayer>>,
    viewports: Query<(&ViewportNode, &ComputedNode)>,
    views: Query<&ViewSettings>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    entities: Query<IconData, Iconic>,
    mut shown: Query<(
        &SceneIcon,
        &mut Node,
        &mut HoverBackground,
        &mut BackgroundColor,
    )>,
    selection: Res<Selection>,
    mut commands: Commands,
) {
    for (layer, parent, icons) in &layers {
        let Some((camera, view, size, flat)) =
            viewports
                .get(parent.parent())
                .ok()
                .and_then(|(viewport, node)| {
                    let (camera, view) = cameras.get(viewport.camera?).ok()?;
                    let size = node.size() * node.inverse_scale_factor();
                    let shown = views
                        .get(viewport.camera?)
                        .is_ok_and(|view| view.icons && view.through.is_none());
                    // Without icons, a size of zero removes all of them.
                    let size = if shown { size } else { Vec2::ZERO };
                    let flat = views.get(viewport.camera?).is_ok_and(|view| view.flat);
                    camera.is_active.then_some((camera, view, size, flat))
                })
        else {
            continue;
        };
        let Some(target) = camera.logical_viewport_size() else {
            continue;
        };
        let mut found: Vec<_> = entities
            .iter()
            .filter_map(
                |(entity, transform, visible, is_camera, lights, has_children, (drawn, solid))| {
                    // 2D views draw sprites and texts, and do not show anything of 3D scenes.
                    let light = lights.0 || lights.1 || lights.2;
                    if flat && (drawn || light || solid) {
                        return None;
                    }
                    let kind = if is_camera {
                        Kind::Camera
                    } else if light {
                        Kind::Light
                    } else if has_children {
                        // A group is reached through its children.
                        return None;
                    } else {
                        Kind::Other
                    };
                    if visible.is_some_and(|visible| !visible.get()) {
                        return None;
                    }
                    let position = transform.translation();
                    let point = camera.world_to_viewport(view, position).ok()? * size / target;
                    let inside = point.cmpge(Vec2::ZERO).all() && point.cmple(size).all();
                    let distance = view.translation().distance_squared(position);
                    inside.then_some((distance, entity, kind, point))
                },
            )
            .collect();
        if found.len() > LIMIT {
            found.sort_by(|a, b| a.0.total_cmp(&b.0));
            found.truncate(LIMIT);
        }
        let mut wanted: HashMap<_, _> = found
            .into_iter()
            .map(|(_, entity, kind, point)| (entity, (kind, point)))
            .collect();
        for &child in icons.into_iter().flatten() {
            let Ok((icon, mut node, mut hover, mut background)) = shown.get_mut(child) else {
                continue;
            };
            match wanted.remove(&icon.entity) {
                Some((kind, point)) if kind == icon.kind => {
                    node.set_if_neq(Node {
                        left: px(point.x - SIZE / 2.0),
                        top: px(point.y - SIZE / 2.0),
                        ..node.clone()
                    });
                    let normal = background_of(selection.contains(icon.entity));
                    if hover.normal != normal {
                        hover.normal = normal;
                        background.0 = normal;
                    }
                }
                _ => {
                    // It left the view, or changed its kind and comes back in the next frame.
                    commands.entity(child).despawn();
                }
            }
        }
        for (entity, (kind, point)) in wanted {
            let scene = icon_scene(entity, kind, point, selection.contains(entity));
            commands.spawn(ChildOf(layer)).apply_scene(scene);
        }
    }
}

fn background_of(selected: bool) -> Color {
    if selected {
        colors::ACCENT
    } else {
        hexa(0x1F1F24, 170)
    }
}

fn icon_scene(entity: Entity, kind: Kind, point: Vec2, selected: bool) -> impl Scene {
    let icon = SceneIcon { entity, kind };
    let image = match kind {
        Kind::Light => icons::LIGHTBULB,
        Kind::Camera => icons::VIDEO,
        Kind::Other => icons::BOX,
    };
    let background = background_of(selected);
    bsn! {
        icon
        Node {
            position_type: PositionType::Absolute,
            left: px(point.x - SIZE / 2.0),
            top: px(point.y - SIZE / 2.0),
            width: px(SIZE),
            height: px(SIZE),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(SIZE / 2.0)),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG_ACTIVE }
        on(select_icon)
        Children [ @icon_sq(image, 13.0, ink::E6) Pickable::IGNORE ]
    }
}

fn select_icon(
    mut click: On<PointerClick>,
    icons: Query<&SceneIcon>,
    keys: Res<ButtonInput<KeyCode>>,
    mut selection: ResMut<Selection>,
) {
    let Ok(icon) = icons.get(click.entity) else {
        return;
    };
    if click.button == PointerButton::Primary {
        click.propagate(false);
        crate::scene_selection::apply_click(&mut selection, Some(icon.entity), &keys);
    }
}

/// Draws how far the selected lights and cameras reach.
fn draw_reach(
    selection: Res<Selection>,
    points: Query<(&GlobalTransform, &PointLight), SceneFilter>,
    spots: Query<(&GlobalTransform, &SpotLight), SceneFilter>,
    suns: Query<&GlobalTransform, (With<DirectionalLight>, SceneFilter)>,
    cameras: Query<(&GlobalTransform, &Projection), (With<Camera3d>, SceneFilter)>,
    mut gizmos: Gizmos,
) {
    let color = css::KHAKI.with_alpha(0.7);
    for &entity in selection.entities() {
        if let Ok((transform, light)) = points.get(entity) {
            gizmos.sphere(transform.translation(), light.range, color);
        }
        if let Ok((transform, light)) = spots.get(entity) {
            let (_, rotation, origin) = transform.to_scale_rotation_translation();
            let forward = rotation * Vec3::NEG_Z;
            // Long ranges would make the cone hard to see.
            let length = light.range.min(20.0);
            let radius = length * light.outer_angle.tan();
            let center = origin + forward * length;
            let facing = rotation * Quat::IDENTITY;
            gizmos.circle(Isometry3d::new(center, facing), radius, color);
            for side in [Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y] {
                gizmos.line(origin, center + rotation * side * radius, color);
            }
        }
        if let Ok(transform) = suns.get(entity) {
            let (_, rotation, origin) = transform.to_scale_rotation_translation();
            for offset in [Vec3::ZERO, Vec3::X, Vec3::NEG_X, Vec3::Y, Vec3::NEG_Y] {
                let start = origin + rotation * offset * 0.4;
                gizmos.arrow(start, start + rotation * Vec3::NEG_Z * 2.0, color);
            }
        }
        if let Ok((transform, projection)) = cameras.get(entity) {
            draw_frustum(&mut gizmos, transform, projection);
        }
    }
}

fn draw_frustum(gizmos: &mut Gizmos, transform: &GlobalTransform, projection: &Projection) {
    // The far plane is usually too far away to be useful.
    const DEPTH: f32 = 4.0;
    let (near, far) = match projection {
        Projection::Perspective(view) => {
            let half = |depth: f32| {
                let y = depth * (view.fov / 2.0).tan();
                Vec2::new(y * view.aspect_ratio, y)
            };
            let far = view.far.min(DEPTH);
            ((view.near, half(view.near)), (far, half(far)))
        }
        Projection::Orthographic(view) => {
            let half = view.area.half_size();
            ((0.0, half), (view.far.min(DEPTH), half))
        }
        Projection::Custom(_) => return,
    };
    let corners = |(depth, half): (f32, Vec2)| {
        [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0)]
            .map(|(x, y)| transform.transform_point(Vec3::new(half.x * x, half.y * y, -depth)))
    };
    let (near, far) = (corners(near), corners(far));
    for index in 0..4 {
        let next = (index + 1) % 4;
        gizmos.line(near[index], near[next], css::LIGHT_SKY_BLUE);
        gizmos.line(far[index], far[next], css::LIGHT_SKY_BLUE);
        gizmos.line(near[index], far[index], css::LIGHT_SKY_BLUE);
    }
}
