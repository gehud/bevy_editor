//! Render model and material previews on a layer isolated from the authored scene.

use bevy::{
    asset::RecursiveDependencyLoadState,
    camera::{RenderTarget, visibility::RenderLayers},
    mesh::VertexAttributeValues,
    prelude::*,
    render::render_resource::TextureFormat,
};

use crate::{editing::EditorOnly, ui::style::colors};

const PREVIEW_LAYER: usize = 62;
const PREVIEW_SIZE: u32 = 192;

#[derive(Component, Clone)]
pub(super) enum PreviewAsset {
    Scene(Handle<WorldAsset>),
    Material(Handle<StandardMaterial>),
}

#[derive(Component, Clone)]
pub(in crate::ui) struct PreviewModel(std::sync::Arc<PreviewAsset>);

pub(super) fn model_node(asset: PreviewAsset) -> impl Scene {
    let model = PreviewModel(std::sync::Arc::new(asset));
    bsn! {
        model
        Node { width: px(192), max_width: percent(100), aspect_ratio: {Some(1.0)}, flex_shrink: 0.0 }
    }
}

#[derive(Component)]
pub(in crate::ui) struct PreviewOwner(Entity);

#[derive(Component)]
pub(in crate::ui) struct PreviewBuilt;

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(in crate::ui) fn render_preview_models(
    nodes: Query<(Entity, &PreviewModel), Without<PreviewBuilt>>,
    regions: Query<&ComputedNode, With<PreviewModel>>,
    roots: Query<(Entity, &PreviewOwner, &Children)>,
    worlds: Res<Assets<WorldAsset>>,
    mut meshes: ResMut<Assets<Mesh>>,
    mut sphere: Local<Option<Handle<Mesh>>>,
    mut images: ResMut<Assets<Image>>,
    mut cameras: Query<&mut Camera>,
    server: Res<AssetServer>,
    mut commands: Commands,
) {
    for (root, owner, children) in &roots {
        match regions.get(owner.0) {
            Ok(region) => {
                for child in children.iter() {
                    if let Ok(mut camera) = cameras.get_mut(child) {
                        camera.is_active = region.size.x > 0.0 && region.size.y > 0.0;
                    }
                }
            }
            Err(_) => {
                commands.entity(root).despawn();
            }
        }
    }

    for (node, model) in &nodes {
        let stage = match model.0.as_ref() {
            PreviewAsset::Material(handle) => {
                if !matches!(
                    server.get_recursive_dependency_load_state(handle.id()),
                    Some(RecursiveDependencyLoadState::Loaded)
                ) {
                    continue;
                }
                let mesh = sphere.get_or_insert_with(|| meshes.add(sphere_mesh()));
                Stage::sphere(mesh.clone(), handle.clone())
            }
            PreviewAsset::Scene(handle) => {
                if !matches!(
                    server.get_recursive_dependency_load_state(handle.id()),
                    Some(RecursiveDependencyLoadState::Loaded)
                ) {
                    continue;
                }
                let Some(scene) = worlds.get(handle) else {
                    continue;
                };
                let mut stage = Stage::default();
                stage.add_world(scene, GlobalTransform::IDENTITY, &meshes);
                if stage.parts.is_empty() {
                    continue;
                }
                stage
            }
        };
        commands.entity(node).insert(PreviewBuilt);
        let background = colors::WINDOW_BG;
        let (root, texture) = stage.spawn(
            &mut commands,
            &mut images,
            PREVIEW_LAYER,
            PREVIEW_SIZE,
            background,
        );
        commands.entity(node).insert(ImageNode::new(texture));
        commands.entity(root).insert(PreviewOwner(node));
    }
}

pub(in crate::ui) fn sphere_mesh() -> Mesh {
    Sphere::new(1.0).mesh().uv(48, 24)
}

type Part = (Mesh3d, MeshMaterial3d<StandardMaterial>, Transform);

/// Meshes to take a picture of.
#[derive(Default)]
pub(in crate::ui) struct Stage {
    pub parts: Vec<Part>,
    /// Points that the picture has to contain.
    points: Vec<Vec3>,
}

impl Stage {
    pub fn sphere(mesh: Handle<Mesh>, material: Handle<StandardMaterial>) -> Self {
        // The corners of a box around the sphere are far outside of it.
        let points = [Vec3::X, Vec3::Y, Vec3::Z];
        Self {
            parts: vec![(Mesh3d(mesh), MeshMaterial3d(material), Transform::IDENTITY)],
            points: points.into_iter().flat_map(|axis| [axis, -axis]).collect(),
        }
    }

    /// Adds a mesh, unless it is not loaded.
    pub fn add(
        &mut self,
        mesh: &Mesh3d,
        material: &MeshMaterial3d<StandardMaterial>,
        transform: GlobalTransform,
        meshes: &Assets<Mesh>,
    ) {
        let Some(points) = meshes.get(mesh.id()).map(outline_points) else {
            return;
        };
        let points = points
            .into_iter()
            .map(|point| transform.transform_point(point));
        self.points.extend(points.filter(|point| point.is_finite()));
        let transform = transform.compute_transform();
        self.parts.push((mesh.clone(), material.clone(), transform));
    }

    /// Adds the meshes of a glTF scene.
    pub fn add_world(&mut self, scene: &WorldAsset, root: GlobalTransform, meshes: &Assets<Mesh>) {
        for entity in scene.world.iter_entities() {
            let (Some(mesh), Some(material), Some(transform)) = (
                entity.get::<Mesh3d>(),
                entity.get::<MeshMaterial3d<StandardMaterial>>(),
                entity.get::<Transform>(),
            ) else {
                continue;
            };
            let mut global = GlobalTransform::from(*transform);
            let mut parent = entity.get::<ChildOf>();
            while let Some(relation) = parent {
                let ancestor = scene.world.entity(relation.parent());
                if let Some(transform) = ancestor.get::<Transform>() {
                    global = GlobalTransform::from(*transform) * global;
                }
                parent = ancestor.get::<ChildOf>();
            }
            self.add(mesh, material, root * global, meshes);
        }
    }

    /// Spawns the meshes with a light and a camera. Returns their root and the picture.
    pub fn spawn(
        self,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        layer: usize,
        size: u32,
        background: Color,
    ) -> (Entity, Handle<Image>) {
        let direction = Vec3::new(-1.0, 0.6, 1.3).normalize();
        let (camera, reach) = fit(&self.points, direction);
        let layers = RenderLayers::layer(layer);
        let texture = images.add(Image::new_target_texture(
            size,
            size,
            TextureFormat::Bgra8UnormSrgb,
            None,
        ));
        let root = commands
            .spawn((EditorOnly, Transform::default(), Visibility::Inherited))
            .id();
        commands.spawn((
            EditorOnly,
            ChildOf(root),
            Camera3d::default(),
            Camera {
                order: -10,
                clear_color: ClearColorConfig::Custom(background),
                ..default()
            },
            RenderTarget::Image(texture.clone().into()),
            layers.clone(),
            Projection::Perspective(PerspectiveProjection {
                near: reach * 0.001,
                far: reach,
                ..default()
            }),
            camera,
        ));
        commands.spawn((
            EditorOnly,
            ChildOf(root),
            layers.clone(),
            DirectionalLight {
                illuminance: 12000.0,
                shadow_maps_enabled: false,
                ..default()
            },
            Transform::IDENTITY.looking_to(-direction, Vec3::Y),
        ));
        for (mesh, material, transform) in self.parts {
            commands.spawn((
                EditorOnly,
                ChildOf(root),
                layers.clone(),
                mesh,
                material,
                transform,
            ));
        }
        (root, texture)
    }
}

/// Points taken from each mesh.
const SAMPLES: usize = 1_000;

/// Some of the vertices, or the corners of the mesh's box if it has no vertices in memory.
fn outline_points(mesh: &Mesh) -> Vec<Vec3> {
    if let Ok(VertexAttributeValues::Float32x3(positions)) =
        mesh.try_attribute(Mesh::ATTRIBUTE_POSITION)
    {
        let step = positions.len() / SAMPLES + 1;
        let points = positions.iter().step_by(step);
        return points.copied().map(Vec3::from_array).collect();
    }
    let Some(bounds) = mesh.final_aabb else {
        return Vec::new();
    };
    let (min, max) = (Vec3::from(bounds.min), Vec3::from(bounds.max));
    (0..8)
        .map(|corner| {
            let side = BVec3::new(corner & 1 != 0, corner & 2 != 0, corner & 4 != 0);
            Vec3::select(side, max, min)
        })
        .collect()
}

/// A camera that looks against `direction` and sees all points, with some space around them. Also
/// returns how far it has to see.
fn fit(points: &[Vec3], direction: Vec3) -> (Transform, f32) {
    let slope = (PerspectiveProjection::default().fov * 0.5).tan() * 0.92;
    let view = Transform::IDENTITY.looking_to(-direction, Vec3::Y);
    let to_view = view.rotation.inverse();
    let (mut low, mut high) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    for point in points {
        let point = to_view * *point;
        low = low.min(point);
        high = high.max(point);
    }
    if !low.is_finite() || !high.is_finite() {
        (low, high) = (Vec3::NEG_ONE, Vec3::ONE);
    }
    let center = (low + high) * 0.5;
    let size = (high - low).length().max(0.001);
    let distance = points.iter().fold(size * 0.01, |distance: f32, point| {
        let point = to_view * *point - center;
        distance.max(point.x.abs().max(point.y.abs()) / slope + point.z)
    });
    let position = view.rotation * (center + Vec3::Z * distance);
    let camera = view.with_translation(position);
    (camera, (distance + size) * 2.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use bevy::camera::CameraProjection;

    #[test]
    fn camera_sees_all_points_and_little_else() {
        let direction = Vec3::new(-1.0, 0.6, 1.3).normalize();
        let shapes: [&[Vec3]; 3] = [
            &[Vec3::ONE, Vec3::NEG_ONE, Vec3::new(1.0, -1.0, 1.0)],
            &[Vec3::splat(100.0), Vec3::new(140.0, 100.0, 100.0)],
            &[Vec3::ZERO, Vec3::Y * 0.01],
        ];
        for points in shapes {
            let (camera, reach) = fit(points, direction);
            let projection = PerspectiveProjection {
                near: reach * 0.001,
                far: reach,
                ..default()
            };
            let clip = projection.get_clip_from_view() * camera.to_matrix().inverse();
            let mut used = 0.0_f32;
            for point in points {
                let seen = clip.project_point3(*point);
                assert!((0.0..=1.0).contains(&seen.z), "{seen}");
                used = used.max(seen.x.abs()).max(seen.y.abs());
            }
            assert!((0.8..=1.0).contains(&used), "{used}");
        }
    }
}
