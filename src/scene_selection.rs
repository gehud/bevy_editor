//! Viewport picking and depth-tested outlines for the current scene selection.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::RenderAssetUsages,
    camera::visibility::RenderLayers,
    light::NotShadowCaster,
    mesh::{Indices, MeshVertexAttribute, MeshVertexBufferLayoutRef},
    pbr::{MaterialPipeline, MaterialPipelineKey},
    picking::{
        events::PointerClick,
        mesh_picking::ray_cast::{MeshRayCast, MeshRayCastSettings, RayCastVisibility},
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
    editing::{EditorOnly, SceneFilter, Selection},
    editor_camera::viewport_ray,
    scene_instance::InstanceMember,
    ui::editor_colors,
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
        app.add_plugins(MaterialPlugin::<OutlineMaterial>::default())
            .add_systems(Startup, setup_outline_material)
            .add_systems(
                PostUpdate,
                sync_outlines.before(TransformSystems::Propagate),
            );
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
pub(crate) fn pick_scene(
    click: On<PointerClick>,
    viewports: Query<(&ViewportNode, &ComputedNode, &UiGlobalTransform)>,
    cameras: Query<(&Camera, &GlobalTransform)>,
    layers: Query<&RenderLayers>,
    scene_meshes: Query<(), (SceneFilter, With<Mesh3d>)>,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    members: Query<&InstanceMember>,
    mut ray_cast: MeshRayCast,
    mut selection: ResMut<Selection>,
) {
    if click.button != PointerButton::Primary
        || click.original_event_target() != click.entity
        || mouse.any_pressed([MouseButton::Right, MouseButton::Middle])
    {
        return;
    }
    let Ok((viewport, node, transform)) = viewports.get(click.entity) else {
        return;
    };
    let Some(ray) = viewport_ray(click.pointer.position, viewport, node, transform, &cameras)
    else {
        return;
    };
    let default_layers = RenderLayers::default();
    let camera_layers = viewport
        .camera
        .and_then(|camera| layers.get(camera).ok())
        .unwrap_or(&default_layers);
    let filter = |entity| {
        scene_meshes.contains(entity)
            && camera_layers.intersects(layers.get(entity).unwrap_or(&default_layers))
    };
    let hits = ray_cast.cast_ray(
        ray,
        &MeshRayCastSettings::default()
            .with_visibility(RayCastVisibility::Visible)
            .with_filter(&filter),
    );
    let toggle = keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ]);
    let add = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let hit = hits.first().map(|&(entity, _)| {
        click_target(entity, &selection, |entity| {
            members.get(entity).ok().map(|member| member.root)
        })
    });
    match hit {
        Some(entity) if toggle => selection.toggle(entity),
        Some(entity) if add => selection.add(entity),
        Some(entity) => selection.select(entity),
        None if !toggle && !add => selection.clear(),
        None => {}
    }
}

/// Picks the whole linked scene first. Another click inside a selected one picks the part.
fn click_target(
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
