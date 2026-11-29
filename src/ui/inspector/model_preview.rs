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
        let (center, radius, parts) = match model.0.as_ref() {
            PreviewAsset::Material(handle) => {
                if !matches!(
                    server.get_recursive_dependency_load_state(handle.id()),
                    Some(RecursiveDependencyLoadState::Loaded)
                ) {
                    continue;
                }
                let mesh =
                    sphere.get_or_insert_with(|| meshes.add(Sphere::new(1.0).mesh().uv(48, 24)));
                (
                    Vec3::ZERO,
                    1.0,
                    vec![(
                        Mesh3d(mesh.clone()),
                        MeshMaterial3d(handle.clone()),
                        Transform::IDENTITY,
                    )],
                )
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
                let mut lower = Vec3::splat(f32::INFINITY);
                let mut upper = Vec3::splat(f32::NEG_INFINITY);
                let mut parts = Vec::new();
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
                    let Some(mesh_data) = meshes.get(mesh.id()) else {
                        continue;
                    };
                    let bounds = mesh_data
                        .final_aabb
                        .map(|bounds| (Vec3::from(bounds.min), Vec3::from(bounds.max)))
                        .or_else(|| {
                            let VertexAttributeValues::Float32x3(positions) =
                                mesh_data.try_attribute(Mesh::ATTRIBUTE_POSITION).ok()?
                            else {
                                return None;
                            };
                            let mut points = positions.iter().copied().map(Vec3::from_array);
                            let first = points.next()?;
                            Some(points.fold((first, first), |(low, high), point| {
                                (low.min(point), high.max(point))
                            }))
                        });
                    if let Some((min, max)) = bounds {
                        for x in [min.x, max.x] {
                            for y in [min.y, max.y] {
                                for z in [min.z, max.z] {
                                    let point = global.transform_point(Vec3::new(x, y, z));
                                    lower = lower.min(point);
                                    upper = upper.max(point);
                                }
                            }
                        }
                    }
                    parts.push((mesh.clone(), material.clone(), global.compute_transform()));
                }
                if !lower.is_finite() || !upper.is_finite() {
                    continue;
                }
                let center = (lower + upper) * 0.5;
                let radius = ((upper - lower).length() * 0.5).max(0.001);
                (center, radius, parts)
            }
        };
        commands.entity(node).insert(PreviewBuilt);
        let layers = RenderLayers::layer(PREVIEW_LAYER);
        let texture = images.add(Image::new_target_texture(
            PREVIEW_SIZE,
            PREVIEW_SIZE,
            TextureFormat::Bgra8UnormSrgb,
            None,
        ));
        commands
            .entity(node)
            .insert(ImageNode::new(texture.clone()));
        let root = commands
            .spawn((
                EditorOnly,
                PreviewOwner(node),
                Transform::default(),
                Visibility::Inherited,
            ))
            .id();
        let direction = Vec3::new(-1.0, 0.6, 1.3).normalize();
        commands.spawn((
            EditorOnly,
            ChildOf(root),
            Camera3d::default(),
            Camera {
                order: -10,
                clear_color: ClearColorConfig::Custom(colors::WINDOW_BG),
                ..default()
            },
            RenderTarget::Image(texture.into()),
            layers.clone(),
            Projection::Perspective(PerspectiveProjection {
                near: radius * 0.01,
                far: radius * 20.0,
                ..default()
            }),
            Transform::from_translation(center + direction * (radius * 3.0))
                .looking_at(center, Vec3::Y),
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
        for (mesh, material, transform) in parts {
            commands.spawn((
                EditorOnly,
                ChildOf(root),
                layers.clone(),
                mesh,
                material,
                transform,
            ));
        }
    }
}
