//! Viewport picking and depth-tested outlines for the current scene selection.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::RenderAssetUsages,
    camera::{primitives::Aabb, visibility::RenderLayers},
    light::NotShadowCaster,
    mesh::{Indices, MeshVertexAttribute, MeshVertexBufferLayoutRef, skinning::SkinnedMesh},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    picking::{
        events::{PointerClick, PointerDrag, PointerDragEnd, PointerDragStart},
        mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility, RayMeshHit},
    },
    prelude::*,
    render::render_resource::{
        AsBindGroup, PrimitiveTopology, RenderPipelineDescriptor, SpecializedMeshPipelineError,
        VertexFormat,
    },
    shader::ShaderRef,
    transform::TransformSystems,
    ui::{UiGlobalTransform, widget::ViewportNode},
};

use crate::{
    clip_preview::ClipPreview,
    editing::{EditorOnly, SceneFilter, Selection},
    editor_camera::viewport_ray,
    flat_view::FlatPicker,
    scene_instance::InstanceMember,
    ui::{Tools, editor_colors},
};

pub(crate) const OUTLINE_LAYER: usize = 63;
const SHADER: &str = "embedded://bevy_editor/shaders/selection_outline.wesl";
const OTHER_END: MeshVertexAttribute =
    MeshVertexAttribute::new("OutlineOtherEnd", 0xA0B0_C001, VertexFormat::Float32x3);
const FACE_A: MeshVertexAttribute =
    MeshVertexAttribute::new("OutlineFaceA", 0xA0B0_C002, VertexFormat::Float32x3);
const FACE_B: MeshVertexAttribute =
    MeshVertexAttribute::new("OutlineFaceB", 0xA0B0_C003, VertexFormat::Float32x3);
const SIDE: MeshVertexAttribute =
    MeshVertexAttribute::new("OutlineSide", 0xA0B0_C004, VertexFormat::Float32);

pub(crate) struct SceneSelectionPlugin;

impl Plugin for SceneSelectionPlugin {
    fn build(&self, app: &mut App) {
        app.init_resource::<AreaSelection>()
            .add_plugins(MaterialPlugin::<OutlineMaterial>::default())
            .add_systems(Startup, setup_outline_material)
            .add_systems(
                PostUpdate,
                sync_outlines.before(TransformSystems::Propagate),
            );
    }
}

/// Finds the meshes of the scene under a point of a viewport.
#[derive(bevy::ecs::system::SystemParam)]
pub(crate) struct MeshPicker<'w, 's> {
    viewports: Query<
        'w,
        's,
        (
            &'static ViewportNode,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
    >,
    cameras: Query<'w, 's, (&'static Camera, &'static GlobalTransform)>,
    layers: Query<'w, 's, &'static RenderLayers>,
    meshes: Query<'w, 's, (), (SceneFilter, With<Mesh3d>)>,
    ray_cast: MeshRayCast<'w, 's>,
    flat: FlatPicker<'w, 's>,
}

impl MeshPicker<'_, '_> {
    /// From front to back. `None` if this is not a viewport.
    pub(crate) fn hits(&mut self, viewport: Entity, position: Vec2) -> Option<Vec<Entity>> {
        let (camera, ray) = self.ray(viewport, position)?;
        if self.flat.is_flat(camera) {
            let layers = self.layers.get(camera).cloned().unwrap_or_default();
            return Some(self.flat.hits(ray.origin.truncate(), &layers));
        }
        let hits = self.cast(camera, ray);
        Some(hits.iter().map(|&(entity, _)| entity).collect())
    }

    /// Where something dropped at this point goes: on the surface under it, or on the ground.
    /// `None` if this is not a viewport.
    pub(crate) fn place(&mut self, viewport: Entity, position: Vec2) -> Option<Vec3> {
        let (camera, ray) = self.ray(viewport, position)?;
        let flat = self.flat.is_flat(camera);
        if !flat && let Some((_, hit)) = self.cast(camera, ray).first() {
            return Some(hit.point);
        }
        Some(crate::ui::drop_point(ray, flat))
    }

    fn ray(&self, viewport: Entity, position: Vec2) -> Option<(Entity, Ray3d)> {
        let (viewport, node, transform) = self.viewports.get(viewport).ok()?;
        let ray = viewport_ray(position, viewport, node, transform, &self.cameras)?;
        Some((viewport.camera?, ray))
    }

    fn cast(&mut self, camera: Entity, ray: Ray3d) -> &[(Entity, RayMeshHit)] {
        let default_layers = RenderLayers::default();
        let camera_layers = self.layers.get(camera).unwrap_or(&default_layers);
        let filter = |entity| {
            self.meshes.contains(entity)
                && camera_layers.intersects(self.layers.get(entity).unwrap_or(&default_layers))
        };
        self.ray_cast.cast_ray(
            ray,
            &MeshRayCastSettings::default()
                .with_visibility(RayCastVisibility::Visible)
                .never_early_exit()
                .with_filter(&filter),
        )
    }

    /// The objects that a drag from this point can move. In 3D views, only handles move objects.
    pub(crate) fn grab(&mut self, viewport: Entity, position: Vec2) -> Vec<Entity> {
        let camera = self.viewports.get(viewport).ok().and_then(|v| v.0.camera);
        if camera.is_some_and(|camera| self.flat.is_flat(camera)) {
            self.hits(viewport, position).unwrap_or_default()
        } else {
            Vec::new()
        }
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
pub(crate) fn pick_scene(
    click: On<PointerClick>,
    mut picker: MeshPicker,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    members: Query<&InstanceMember>,
    area: Res<AreaSelection>,
    tools: Res<Tools>,
    mut last: Local<Option<Vec2>>,
    mut selection: ResMut<Selection>,
) {
    if area.active()
        || tools.is_pointer_used()
        || keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
        || click.button != PointerButton::Primary
        || click.original_event_target() != click.entity
        || mouse.any_pressed([MouseButton::Right, MouseButton::Middle])
    {
        return;
    }
    let Some(hits) = picker.hits(click.entity, click.pointer.position) else {
        return;
    };
    let instance_root = |entity| members.get(entity).ok().map(|member| member.root);
    let position = click.pointer.position;
    let same_place = last
        .replace(position)
        .is_some_and(|last| last.distance(position) < SAME_PLACE);
    // Clicking the same place again goes on to what is behind.
    let hit = if same_place {
        next_target(&hits, &selection, instance_root)
    } else {
        hits.first()
            .map(|&entity| click_target(entity, &selection, instance_root))
    };
    apply_click(&mut selection, hit, &keys);
}

/// Changes the selection as a click on `hit` does, with Ctrl to toggle and Shift to add.
pub(crate) fn apply_click(
    selection: &mut Selection,
    hit: Option<Entity>,
    keys: &ButtonInput<KeyCode>,
) {
    let toggle = keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ]);
    let add = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    match hit {
        Some(entity) if toggle => selection.toggle(entity),
        Some(entity) if add => selection.add(entity),
        Some(entity) => selection.select(entity),
        None if !toggle && !add => selection.clear(),
        None => {}
    }
}

/// How far the pointer may move between clicks that cycle through overlapping objects.
pub(crate) const SAME_PLACE: f32 = 4.0;

/// The object after the selected one, from front to back. A linked scene comes before its part.
pub(crate) fn next_target(
    hits: &[Entity],
    selection: &Selection,
    instance_root: impl Fn(Entity) -> Option<Entity>,
) -> Option<Entity> {
    let mut targets = Vec::new();
    for &hit in hits {
        let mut root = hit;
        while let Some(parent) = instance_root(root) {
            root = parent;
        }
        for target in [root, hit] {
            if !targets.contains(&target) {
                targets.push(target);
            }
        }
    }
    let next = selection
        .primary()
        .and_then(|primary| targets.iter().position(|&target| target == primary))
        .map_or(0, |index| (index + 1) % targets.len());
    targets.get(next).copied()
}

/// A rectangle dragged in a viewport to select what is inside.
#[derive(Resource, Default)]
pub(crate) struct AreaSelection(Option<Area>);

struct Area {
    viewport: Entity,
    start: Vec2,
    /// The node that shows the rectangle.
    node: Option<Entity>,
}

impl AreaSelection {
    fn active(&self) -> bool {
        self.0.as_ref().is_some_and(|area| area.node.is_some())
    }
}

/// Distance the pointer has to move before a press becomes an area.
const AREA_THRESHOLD: f32 = 5.0;

pub(crate) fn start_area(
    drag: On<PointerDragStart>,
    keys: Res<ButtonInput<KeyCode>>,
    tools: Res<Tools>,
    mut picker: MeshPicker,
    mut area: ResMut<AreaSelection>,
) {
    let on_viewport = drag.original_event_target() == drag.entity;
    if on_viewport
        && drag.button == PointerButton::Primary
        && !keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
        && !tools.is_pointer_used()
        && !(tools.drags_objects(&keys)
            && !picker.grab(drag.entity, drag.pointer.position).is_empty())
    {
        area.0 = Some(Area {
            viewport: drag.entity,
            start: drag.pointer.position,
            node: None,
        });
    }
}

pub(crate) fn drag_area(
    drag: On<PointerDrag>,
    mut area: ResMut<AreaSelection>,
    mut nodes: Query<&mut Node>,
    mut commands: Commands,
) {
    let Some(area) = area
        .0
        .as_mut()
        .filter(|area| area.viewport == drag.entity && drag.button == PointerButton::Primary)
    else {
        return;
    };
    let end = drag.pointer.position;
    if area.node.is_none() && end.distance(area.start) < AREA_THRESHOLD {
        return;
    }
    let rect = Rect::from_corners(area.start, end);
    if let Some(mut node) = area.node.and_then(|node| nodes.get_mut(node).ok()) {
        node.left = px(rect.min.x);
        node.top = px(rect.min.y);
        node.width = px(rect.width());
        node.height = px(rect.height());
        return;
    }
    let node = commands.spawn((
        Name::new("Area Selection"),
        Node {
            position_type: PositionType::Absolute,
            left: px(rect.min.x),
            top: px(rect.min.y),
            width: px(rect.width()),
            height: px(rect.height()),
            border: UiRect::all(px(1)),
            ..default()
        },
        BackgroundColor(editor_colors::ACCENT.with_alpha(0.15)),
        BorderColor::all(editor_colors::ACCENT),
        GlobalZIndex(90),
        Pickable::IGNORE,
    ));
    area.node = Some(node.id());
}

type AreaTargets<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static GlobalTransform,
        Option<&'static Aabb>,
        Option<&'static InheritedVisibility>,
        Has<Children>,
        Has<Mesh3d>,
    ),
    (SceneFilter, Without<Node>),
>;

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
pub(crate) fn finish_area(
    drag: On<PointerDragEnd>,
    viewports: Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    flat: Query<(), With<Camera2d>>,
    targets: AreaTargets,
    members: Query<&InstanceMember>,
    keys: Res<ButtonInput<KeyCode>>,
    mut area: ResMut<AreaSelection>,
    mut selection: ResMut<Selection>,
    mut commands: Commands,
) {
    if drag.button != PointerButton::Primary {
        return;
    }
    let Some(area) = area.0.take_if(|area| area.viewport == drag.entity) else {
        return;
    };
    let Some(node) = area.node else {
        return;
    };
    commands.entity(node).despawn();
    let Some((camera, view, origin, ratio, flat)) =
        viewports
            .get(drag.entity)
            .ok()
            .and_then(|(viewport, node, transform)| {
                let (camera, view) = cameras.get(viewport.camera?).ok()?;
                let size = node.size() * node.inverse_scale_factor();
                let origin = transform.translation * node.inverse_scale_factor() - size / 2.0;
                let ratio = size / camera.logical_viewport_size()?;
                Some((camera, view, origin, ratio, flat.contains(viewport.camera?)))
            })
    else {
        return;
    };
    let rect = Rect::from_corners(area.start - origin, drag.pointer.position - origin);
    let mut found = Vec::new();
    for (entity, transform, bounds, visible, has_children, solid) in &targets {
        if flat && solid {
            continue;
        }
        // Groups are not visible themselves.
        if visible.is_some_and(|visible| !visible.get()) || (bounds.is_none() && has_children) {
            continue;
        }
        let center = bounds.map_or(Vec3::ZERO, |bounds| bounds.center.into());
        let inside = camera
            .world_to_viewport(view, transform.transform_point(center))
            .is_ok_and(|point| rect.contains(point * ratio));
        if inside {
            let mut target = entity;
            while let Ok(member) = members.get(target) {
                target = member.root;
            }
            if !found.contains(&target) {
                found.push(target);
            }
        }
    }
    let keep = keys.any_pressed([
        KeyCode::ShiftLeft,
        KeyCode::ShiftRight,
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ]);
    if !keep {
        selection.clear();
    }
    for entity in found {
        selection.add(entity);
    }
}

/// Picks the whole linked scene first. Another click inside a selected one picks the part.
pub(crate) fn click_target(
    hit: Entity,
    selection: &Selection,
    instance_root: impl Fn(Entity) -> Option<Entity>,
) -> Entity {
    let outermost = |mut entity| {
        while let Some(root) = instance_root(entity) {
            entity = root;
        }
        entity
    };
    let root = outermost(hit);
    if selection
        .primary()
        .is_some_and(|primary| outermost(primary) == root)
    {
        hit
    } else {
        root
    }
}

#[derive(Asset, TypePath, AsBindGroup, Clone)]
struct OutlineMaterial {
    #[uniform(0)]
    color: LinearRgba,
}

impl Material for OutlineMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }
    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }
    fn alpha_mode(&self) -> AlphaMode {
        AlphaMode::Blend
    }
    fn enable_prepass() -> bool {
        false
    }
    fn enable_shadows() -> bool {
        false
    }

    fn specialize(
        _pipeline: &MaterialPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        layout: &MeshVertexBufferLayoutRef,
        _key: MaterialPipelineKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.vertex.buffers = vec![layout.0.get_layout(&[
            Mesh::ATTRIBUTE_POSITION.at_shader_location(0),
            OTHER_END.at_shader_location(1),
            FACE_A.at_shader_location(2),
            FACE_B.at_shader_location(3),
            SIDE.at_shader_location(4),
        ])?];
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

#[derive(Resource)]
struct SelectionMaterial(Handle<OutlineMaterial>);

fn setup_outline_material(mut commands: Commands, mut materials: ResMut<Assets<OutlineMaterial>>) {
    commands.insert_resource(SelectionMaterial(materials.add(OutlineMaterial {
        color: editor_colors::ACCENT.to_linear(),
    })));
}

#[derive(Component)]
struct OutlineFor(AssetId<Mesh>);

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn sync_outlines(
    mut commands: Commands,
    selection: Res<Selection>,
    material: Res<SelectionMaterial>,
    branches: Query<Option<&Children>, SceneFilter>,
    sources: Query<(&Mesh3d, Option<&RenderLayers>), SceneFilter>,
    skins: Query<(), With<SkinnedMesh>>,
    preview: Res<ClipPreview>,
    modified: Query<(), AssetChanged<Mesh3d>>,
    outlines: Query<(Entity, &ChildOf, &OutlineFor, &Mesh3d)>,
    mut meshes: ResMut<Assets<Mesh>>,
) {
    let mut pending = selection.entities().to_vec();
    let mut selected = HashSet::new();
    while let Some(entity) = pending.pop() {
        if let Ok(children) = branches.get(entity)
            && selected.insert(entity)
            && let Some(children) = children
        {
            pending.extend(children.iter());
        }
    }

    let scene_layers = RenderLayers::default();
    let visible_source = |entity| {
        let (mesh, layers) = sources.get(entity).ok()?;
        // Outlines do not bend with a skin that is animated.
        if skins.contains(entity) && preview.player().is_some() {
            return None;
        }
        scene_layers
            .intersects(layers.unwrap_or(&scene_layers))
            .then_some(mesh)
    };
    let mut geometry = HashMap::new();
    for (outline, parent, source, mesh) in &outlines {
        let entity = parent.parent();
        if selected.contains(&entity)
            && !modified.contains(entity)
            && visible_source(entity).is_some_and(|current| current.id() == source.0)
        {
            selected.remove(&entity);
            geometry.insert(source.0, Some(mesh.0.clone()));
        } else {
            commands.entity(outline).despawn();
        }
    }
    for entity in selected {
        let Some(source) = visible_source(entity) else {
            continue;
        };
        let geometry = geometry.entry(source.id()).or_insert_with(|| {
            meshes
                .get(source.id())
                .and_then(outline_mesh)
                .map(|mesh| meshes.add(mesh))
        });
        let Some(geometry) = geometry else {
            continue;
        };
        commands.spawn((
            EditorOnly,
            OutlineFor(source.id()),
            ChildOf(entity),
            Mesh3d(geometry.clone()),
            MeshMaterial3d(material.0.clone()),
            RenderLayers::layer(OUTLINE_LAYER),
            NotShadowCaster,
        ));
    }
}

fn position_key(position: Vec3) -> [u32; 3] {
    position.to_array().map(|coordinate| {
        if coordinate == 0.0 {
            0
        } else {
            coordinate.to_bits()
        }
    })
}

/// Weld edges by position so duplicated vertices at UV seams and sharp normals
/// share the same two adjacent faces.
fn outline_mesh(source: &Mesh) -> Option<Mesh> {
    let mut edges = HashMap::new();
    let mut add_triangle = |[a, b, c]: [Vec3; 3]| {
        let Some(normal) = (b - a).cross(c - a).try_normalize() else {
            return;
        };
        for (start, end) in [(a, b), (b, c), (c, a)] {
            let mut key = [position_key(start), position_key(end)];
            key.sort_unstable();
            let edge = edges.entry(key).or_insert(([start, end], [Vec3::ZERO; 2]));
            if edge.1[0] == Vec3::ZERO {
                edge.1[0] = normal;
            } else {
                edge.1[1] = normal;
            }
        }
    };
    if let Ok(triangles) = source.triangles() {
        for triangle in triangles {
            add_triangle(triangle.vertices);
        }
    } else if source.primitive_topology() == PrimitiveTopology::TriangleList
        && source
            .try_indices_option()
            .is_ok_and(|indices| indices.is_none())
    {
        // Mesh::triangles only accepts indexed meshes.
        let positions = source
            .try_attribute(Mesh::ATTRIBUTE_POSITION)
            .ok()?
            .as_float3()?;
        for triangle in positions.as_chunks::<3>().0 {
            add_triangle(triangle.map(Vec3::from));
        }
    }
    if edges.is_empty() {
        return None;
    }

    let mut positions = Vec::with_capacity(edges.len() * 4);
    let mut ends = Vec::with_capacity(positions.capacity());
    let mut face_a = Vec::with_capacity(positions.capacity());
    let mut face_b = Vec::with_capacity(positions.capacity());
    let mut sides = Vec::with_capacity(positions.capacity());
    let mut indices = Vec::with_capacity(edges.len() * 6);
    for ([a, b], [normal_a, normal_b]) in edges.into_values() {
        let base = positions.len() as u32;
        for (start, end, side) in [(a, b, -1.0), (a, b, 1.0), (b, a, -1.0), (b, a, 1.0)] {
            positions.push(start.to_array());
            ends.push(end.to_array());
            face_a.push(normal_a.to_array());
            face_b.push(normal_b.to_array());
            sides.push(side);
        }
        indices.extend([base, base + 1, base + 2, base, base + 2, base + 3]);
    }
    Some(
        Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, positions)
        .with_inserted_attribute(OTHER_END, ends)
        .with_inserted_attribute(FACE_A, face_a)
        .with_inserted_attribute(FACE_B, face_b)
        .with_inserted_attribute(SIDE, sides)
        .with_inserted_indices(Indices::U32(indices)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clicking_a_linked_scene_selects_the_instance_before_its_parts() {
        let [root, nested, part, other] = [1, 2, 3, 4].map(Entity::from_bits);
        let instance_root = |entity| match entity {
            e if e == part => Some(nested),
            e if e == nested => Some(root),
            _ => None,
        };
        let mut selection = Selection::default();
        assert_eq!(click_target(part, &selection, instance_root), root);
        selection.select(root);
        assert_eq!(click_target(part, &selection, instance_root), part);
        selection.select(other);
        assert_eq!(click_target(part, &selection, instance_root), root);
        assert_eq!(click_target(other, &selection, instance_root), other);

        // Repeated clicks at one place: instance, part, what is behind, and around again.
        let hits = [part, other];
        let mut order = Vec::new();
        for _ in 0..4 {
            let next = next_target(&hits, &selection, instance_root).unwrap();
            selection.select(next);
            order.push(next);
        }
        assert_eq!(order, [root, part, other, root]);
        assert_eq!(next_target(&[], &selection, instance_root), None);
    }

    #[test]
    fn unwelded_quad_has_four_boundary_edges_and_one_shared_edge() {
        let a = [0.0, 0.0, 0.0];
        let b = [1.0, 0.0, 0.0];
        let c = [1.0, 1.0, 0.0];
        let d = [0.0, 1.0, 0.0];
        let source = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        )
        .with_inserted_attribute(Mesh::ATTRIBUTE_POSITION, vec![a, b, c, a, c, d]);

        let outline = outline_mesh(&source).unwrap();
        let adjacent_normals = outline.try_attribute(FACE_B).unwrap().as_float3().unwrap();
        assert_eq!(adjacent_normals.len(), 20);
        assert_eq!(
            adjacent_normals
                .iter()
                .filter(|&&normal| normal != [0.0; 3])
                .count(),
            4
        );
    }
}
