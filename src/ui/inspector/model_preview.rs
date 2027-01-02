//! Models, meshes, materials and scenes in the preview pane. They are rendered on a layer of their
//! own, and can be turned.

use std::sync::Arc;

use bevy::{
    asset::{AssetPath, RecursiveDependencyLoadState},
    camera::{
        RenderTarget,
        visibility::{NoFrustumCulling, RenderLayers},
    },
    input::mouse::MouseScrollUnit,
    mesh::{
        VertexAttributeValues,
        morph::{MeshMorphWeights, MorphWeights},
        skinning::{SkinnedMesh, SkinnedMeshInverseBindposes},
    },
    picking::events::{PointerDrag, PointerScroll},
    prelude::*,
    render::render_resource::{Extent3d, TextureFormat},
    ui_widgets::Activate,
};

use super::preview::{InspectorPreview, PreviewTarget, control, refresh_preview};
use crate::{
    editing::EditorOnly,
    extensions::Extensions,
    ui::{
        asset_browser::{Sources, Subject, stage},
        style::{ink, label},
    },
};

const PREVIEW_LAYER: usize = 62;
/// Where pictures are taken from, seen from the model.
const DIRECTION: Vec3 = Vec3::new(-1.0, 0.6, 1.3);

pub(super) fn register(app: &mut App) {
    app.init_resource::<PreviewView>();
    let mut extensions = app.world_mut().resource_mut::<Extensions>();
    extensions.add_built_in_preview::<WorldAsset>(ModelPreview(Subject::Model));
    extensions.add_built_in_preview::<DynamicWorld>(ModelPreview(Subject::Scene));
    extensions.add_built_in_preview::<Mesh>(ModelPreview(Subject::Mesh));
    extensions.add_built_in_preview::<StandardMaterial>(ModelPreview(Subject::Material));
}

struct ModelPreview(Subject);

/// How the user looks at the model. It stays when the file is loaded again.
#[derive(Resource)]
pub(in crate::ui) struct PreviewView {
    path: Option<AssetPath<'static>>,
    yaw: f32,
    pitch: f32,
    /// The distance, compared to the one at the start.
    zoom: f32,
    /// What the shown material is on.
    shape: MaterialShape,
    info: String,
}

impl Default for PreviewView {
    fn default() -> Self {
        Self {
            path: None,
            yaw: DIRECTION.x.atan2(DIRECTION.z),
            pitch: DIRECTION.normalize().y.asin(),
            zoom: 1.0,
            shape: MaterialShape::Sphere,
            info: String::new(),
        }
    }
}

impl PreviewView {
    /// From the model to the camera.
    fn direction(&self) -> Vec3 {
        let level = self.pitch.cos();
        Vec3::new(
            self.yaw.sin() * level,
            self.pitch.sin(),
            self.yaw.cos() * level,
        )
    }

    /// Starts again for another asset.
    fn show(&mut self, path: &AssetPath<'static>) {
        if self.path.as_ref() != Some(path) {
            *self = Self {
                path: Some(path.clone()),
                shape: self.shape,
                ..default()
            };
        }
    }

    fn turn(&mut self, distance: Vec2) {
        const RADIANS_PER_PIXEL: f32 = 0.01;
        self.yaw -= distance.x * RADIANS_PER_PIXEL;
        self.pitch = (self.pitch + distance.y * RADIANS_PER_PIXEL).clamp(-1.5, 1.5);
    }

    fn zoom(&mut self, steps: f32) {
        self.zoom = (self.zoom * 0.9_f32.powf(steps)).clamp(0.1, 5.0);
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum MaterialShape {
    Sphere,
    Cube,
    Plane,
}

impl MaterialShape {
    fn next(self) -> Self {
        match self {
            Self::Sphere => Self::Cube,
            Self::Cube => Self::Plane,
            Self::Plane => Self::Sphere,
        }
    }

    fn mesh(self) -> Mesh {
        match self {
            Self::Sphere => sphere_mesh(),
            Self::Cube => Cuboid::from_length(1.2).into(),
            Self::Plane => Plane3d::default().mesh().size(1.6, 1.6).into(),
        }
    }
}

impl InspectorPreview for ModelPreview {
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        let PreviewTarget::Asset(path) = target else {
            return Box::new(bsn! { Node {} });
        };
        let server = world.resource::<AssetServer>();
        let model = PreviewModel {
            handle: Arc::new(self.0.load(server, path.clone())),
            path: path.clone(),
            subject: self.0,
        };
        Box::new(bsn! {
            model
            Node {
                width: percent(100), height: percent(100),
                align_items: AlignItems::Center, justify_content: JustifyContent::Center,
            }
            on(|mut drag: On<PointerDrag>, mut view: ResMut<PreviewView>| {
                drag.propagate(false);
                view.turn(drag.delta);
            })
            on(|mut scroll: On<PointerScroll>, mut view: ResMut<PreviewView>| {
                scroll.propagate(false);
                let steps = match scroll.unit {
                    MouseScrollUnit::Line => scroll.y,
                    MouseScrollUnit::Pixel => scroll.y / 20.0,
                };
                view.zoom(steps);
            })
        })
    }

    fn controls(&self, world: &World, _: &PreviewTarget) -> Vec<Box<dyn Scene>> {
        if self.0 != Subject::Material {
            return Vec::new();
        }
        let shape = world.resource::<PreviewView>().shape;
        vec![Box::new(bsn! {
            @control(format!("{shape:?}"))
            on(|_: On<Activate>, mut commands: Commands| {
                commands.queue(|world: &mut World| {
                    let mut view = world.resource_mut::<PreviewView>();
                    view.shape = view.shape.next();
                    refresh_preview(world);
                });
            })
        })]
    }

    fn info(&self, world: &World, target: &PreviewTarget) -> String {
        let view = world.resource::<PreviewView>();
        match target {
            PreviewTarget::Asset(path) if view.path.as_ref() == Some(path) => view.info.clone(),
            _ => String::new(),
        }
    }
}

/// The node that the picture of an asset is shown in.
#[derive(Component, Clone)]
pub(in crate::ui) struct PreviewModel {
    handle: Arc<UntypedHandle>,
    path: AssetPath<'static>,
    subject: Subject,
}

/// The rendered meshes of a [`PreviewModel`].
#[derive(Component)]
pub(in crate::ui) struct PreviewStage {
    node: Entity,
    image: Handle<Image>,
    points: Vec<Vec3>,
    placed: Option<(UVec2, Vec3, f32)>,
}

#[derive(Component)]
pub(in crate::ui) struct PreviewBuilt;

pub(in crate::ui) fn render_preview_models(
    nodes: Query<(Entity, &PreviewModel), Without<PreviewBuilt>>,
    models: Query<(), With<PreviewModel>>,
    stages: Query<(Entity, &PreviewStage)>,
    mut view: ResMut<PreviewView>,
    mut sources: Sources,
    mut commands: Commands,
) {
    for (root, stage) in &stages {
        if !models.contains(stage.node) {
            commands.entity(root).despawn();
        }
    }
    for (node, model) in &nodes {
        view.show(&model.path);
        let state = (sources.server).get_recursive_dependency_load_state(&*model.handle);
        let missing = match state {
            Some(RecursiveDependencyLoadState::Loaded) => false,
            Some(RecursiveDependencyLoadState::Failed(_)) => true,
            _ => continue,
        };
        let loaded = sources.server.is_loaded(&*model.handle);
        commands.entity(node).insert(PreviewBuilt);
        // A missing texture still leaves something to show.
        let stage = if missing && !loaded {
            Stage::default()
        } else {
            let mut mesh =
                (model.subject == Subject::Material).then(|| sources.meshes.add(view.shape.mesh()));
            stage(&model.handle, model.subject, &mut mesh, &mut sources)
        };
        if stage.parts.is_empty() {
            commands.entity(node).apply_scene(bsn! {
                Children [ @label("No meshes to show", ink::DIM) Pickable::IGNORE ]
            });
            continue;
        }
        view.info = if model.subject == Subject::Material || stage.vertices == 0 {
            String::new()
        } else {
            format!(
                "{} vertices · {} triangles",
                stage.vertices, stage.triangles
            )
        };
        let points = stage.points.clone();
        let (root, image) = stage.spawn(
            &mut commands,
            &mut sources.images,
            PREVIEW_LAYER,
            UVec2::splat(64),
            Color::NONE,
        );
        commands.entity(node).insert(ImageNode::new(image.clone()));
        commands.entity(root).insert(PreviewStage {
            node,
            image,
            points,
            placed: None,
        });
    }
}

/// Moves the cameras around the models, and gives the pictures the size of their nodes.
pub(in crate::ui) fn turn_preview_models(
    view: Res<PreviewView>,
    nodes: Query<&ComputedNode>,
    mut stages: Query<(&mut PreviewStage, &Children)>,
    mut cameras: Query<(&mut Camera, &mut Projection)>,
    mut places: Query<&mut Transform>,
    lights: Query<(), With<DirectionalLight>>,
    mut images: ResMut<Assets<Image>>,
) {
    for (mut stage, children) in &mut stages {
        // Empty while the pane is closed.
        let size = nodes
            .get(stage.node)
            .map_or(UVec2::ZERO, |node| node.size().as_uvec2());
        let visible = size.min_element() > 0;
        let next = Some((size, view.direction(), view.zoom));
        let moved = visible && stage.placed != next;
        if moved {
            if stage.placed.is_none_or(|(old, ..)| old != size)
                && let Some(mut image) = images.get_mut(&stage.image)
            {
                image.resize(Extent3d {
                    width: size.x,
                    height: size.y,
                    depth_or_array_layers: 1,
                });
            }
            stage.placed = next;
        }
        let framing = moved.then(|| {
            let aspect = size.x as f32 / size.y as f32;
            Framing::new(&stage.points, DIRECTION.normalize(), aspect)
        });
        for child in children {
            if let Ok((mut camera, mut projection)) = cameras.get_mut(*child) {
                if camera.is_active != visible {
                    camera.is_active = visible;
                }
                if let Some(framing) = &framing
                    && let Ok(mut place) = places.get_mut(*child)
                {
                    *place = framing.camera(view.direction(), view.zoom);
                    *projection = framing.projection(view.zoom);
                }
            } else if framing.is_some()
                && lights.contains(*child)
                && let Ok(mut place) = places.get_mut(*child)
            {
                *place = Transform::IDENTITY.looking_to(-view.direction(), Vec3::Y);
            }
        }
    }
}

pub(in crate::ui) fn sphere_mesh() -> Mesh {
    Sphere::new(1.0).mesh().uv(48, 24)
}

pub(in crate::ui) struct Part {
    mesh: Mesh3d,
    material: MeshMaterial3d<StandardMaterial>,
    transform: Transform,
    shape: Shape,
}

/// What deforms a mesh. The GPU rejects a mesh made for a skeleton that is drawn without one.
#[derive(Default)]
pub(in crate::ui) struct Shape {
    skin: Option<Skin>,
    morph_weights: Option<Vec<f32>>,
}

struct Skin {
    bind_poses: Handle<SkinnedMeshInverseBindposes>,
    joints: Vec<GlobalTransform>,
}

impl Shape {
    /// `place` finds where a joint is, and `weights` the weights that another entity has.
    pub fn new<'a>(
        skin: Option<&SkinnedMesh>,
        morph: Option<&'a MeshMorphWeights>,
        place: impl Fn(Entity) -> Option<GlobalTransform>,
        weights: impl Fn(Entity) -> Option<&'a MorphWeights>,
    ) -> Self {
        let skin = skin.and_then(|skin| {
            Some(Skin {
                bind_poses: skin.inverse_bindposes.clone(),
                joints: skin
                    .joints
                    .iter()
                    .map(|joint| place(*joint))
                    .collect::<Option<_>>()?,
            })
        });
        let morph_weights = morph.and_then(|morph| match morph {
            MeshMorphWeights::Value { weights } => Some(weights.clone()),
            MeshMorphWeights::Reference(entity) => Some(weights(*entity)?.weights().to_vec()),
        });
        Self {
            skin,
            morph_weights,
        }
    }
}

/// Meshes to take a picture of.
#[derive(Default)]
pub(in crate::ui) struct Stage {
    pub parts: Vec<Part>,
    /// Points that the picture has to contain.
    points: Vec<Vec3>,
    vertices: usize,
    triangles: usize,
}

impl Stage {
    pub fn sphere(mesh: Handle<Mesh>, material: Handle<StandardMaterial>) -> Self {
        // The corners of a box around the sphere are far outside of it.
        let points = [Vec3::X, Vec3::Y, Vec3::Z];
        Self {
            parts: vec![Part {
                mesh: Mesh3d(mesh),
                material: MeshMaterial3d(material),
                transform: Transform::IDENTITY,
                shape: Shape::default(),
            }],
            points: points.into_iter().flat_map(|axis| [axis, -axis]).collect(),
            ..default()
        }
    }

    /// A mesh with a plain material.
    pub fn mesh(
        mesh: Handle<Mesh>,
        meshes: &Assets<Mesh>,
        bind_poses: &Assets<SkinnedMeshInverseBindposes>,
    ) -> Self {
        let mut stage = Self::default();
        stage.add(
            &Mesh3d(mesh),
            &MeshMaterial3d(bevy_editor_runtime::primitives::MATERIAL),
            GlobalTransform::IDENTITY,
            Shape::default(),
            meshes,
            bind_poses,
        );
        stage
    }

    /// Adds a mesh, unless it is not loaded or misses the skeleton it is made for.
    pub fn add(
        &mut self,
        mesh: &Mesh3d,
        material: &MeshMaterial3d<StandardMaterial>,
        transform: GlobalTransform,
        mut shape: Shape,
        meshes: &Assets<Mesh>,
        bind_poses: &Assets<SkinnedMeshInverseBindposes>,
    ) {
        let Some(data) = meshes.get(mesh.id()) else {
            return;
        };
        let has_joints = data
            .try_contains_attribute(Mesh::ATTRIBUTE_JOINT_INDEX)
            .unwrap_or(shape.skin.is_some());
        let points = if has_joints {
            let Some(skin) = &shape.skin else {
                return;
            };
            let Some(bind_poses) = bind_poses.get(&skin.bind_poses) else {
                return;
            };
            let joints = skin.joints.iter().zip(bind_poses.iter());
            let joints: Vec<_> = joints
                .map(|(joint, bind_pose)| joint.to_matrix() * *bind_pose)
                .collect();
            skinned_points(data, &joints)
        } else {
            shape.skin = None;
            None
        };
        let points = points.unwrap_or_else(|| {
            let points = outline_points(data).into_iter();
            points
                .map(|point| transform.transform_point(point))
                .collect()
        });
        let vertices = data.try_attribute(Mesh::ATTRIBUTE_POSITION);
        let vertices = vertices.map_or(0, VertexAttributeValues::len);
        let indices = data.try_indices().map_or(vertices, |indices| indices.len());
        self.vertices += vertices;
        self.triangles += indices / 3;
        self.points
            .extend(points.into_iter().filter(|point| point.is_finite()));
        self.parts.push(Part {
            mesh: mesh.clone(),
            material: material.clone(),
            transform: transform.compute_transform(),
            shape,
        });
    }

    /// Adds the meshes of a glTF scene.
    pub fn add_world(
        &mut self,
        scene: &WorldAsset,
        root: GlobalTransform,
        meshes: &Assets<Mesh>,
        bind_poses: &Assets<SkinnedMeshInverseBindposes>,
    ) {
        let world = &scene.world;
        for entity in world.iter_entities() {
            let (Some(mesh), Some(material), Some(transform)) = (
                entity.get::<Mesh3d>(),
                entity.get::<MeshMaterial3d<StandardMaterial>>(),
                place(world, entity.id()),
            ) else {
                continue;
            };
            let shape = Shape::new(
                entity.get(),
                entity.get(),
                |joint| Some(root * place(world, joint)?),
                |entity| world.get(entity),
            );
            self.add(mesh, material, root * transform, shape, meshes, bind_poses);
        }
    }

    /// Spawns the meshes with a light and a camera. Returns their root and the picture.
    pub fn spawn(
        self,
        commands: &mut Commands,
        images: &mut Assets<Image>,
        layer: usize,
        size: UVec2,
        background: Color,
    ) -> (Entity, Handle<Image>) {
        let direction = DIRECTION.normalize();
        let framing = Framing::new(&self.points, direction, size.x as f32 / size.y as f32);
        let layers = RenderLayers::layer(layer);
        let texture = images.add(Image::new_target_texture(
            size.x,
            size.y,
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
            framing.projection(1.0),
            framing.camera(direction, 1.0),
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
        for part in self.parts {
            let mut mesh = commands.spawn((
                EditorOnly,
                ChildOf(root),
                layers.clone(),
                part.mesh,
                part.material,
                part.transform,
            ));
            if let Some(weights) = part.shape.morph_weights {
                mesh.insert(MeshMorphWeights::Value { weights });
            }
            let mesh = mesh.id();
            if let Some(skin) = part.shape.skin {
                let joints = skin.joints.iter().map(|joint| {
                    let joint = (EditorOnly, ChildOf(root), joint.compute_transform());
                    commands.spawn(joint).id()
                });
                let joints = joints.collect();
                // The joints decide where the mesh is, which its bounds do not know.
                commands.entity(mesh).insert((
                    SkinnedMesh {
                        inverse_bindposes: skin.bind_poses,
                        joints,
                    },
                    NoFrustumCulling,
                ));
            }
        }
        (root, texture)
    }
}

/// Where an entity of a glTF scene is.
fn place(world: &World, entity: Entity) -> Option<GlobalTransform> {
    let mut global = GlobalTransform::from(*world.get::<Transform>(entity)?);
    let mut parent = world.get::<ChildOf>(entity);
    while let Some(relation) = parent {
        let ancestor = relation.parent();
        if let Some(transform) = world.get::<Transform>(ancestor) {
            global = GlobalTransform::from(*transform) * global;
        }
        parent = world.get::<ChildOf>(ancestor);
    }
    Some(global)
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

/// Some of the vertices where the joints move them, if the mesh has them in memory.
fn skinned_points(mesh: &Mesh, joints: &[Mat4]) -> Option<Vec<Vec3>> {
    let (
        Ok(VertexAttributeValues::Float32x3(positions)),
        Ok(VertexAttributeValues::Uint16x4(indices)),
        Ok(VertexAttributeValues::Float32x4(weights)),
    ) = (
        mesh.try_attribute(Mesh::ATTRIBUTE_POSITION),
        mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_INDEX),
        mesh.try_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT),
    )
    else {
        return None;
    };
    let step = positions.len() / SAMPLES + 1;
    let vertices = positions.iter().zip(indices).zip(weights).step_by(step);
    let points = vertices.map(|((position, indices), weights)| {
        let influences = indices.iter().zip(weights);
        influences
            .filter_map(|(index, weight)| Some((joints.get(usize::from(*index))?, *weight)))
            .map(|(joint, weight)| joint.transform_point3(Vec3::from_array(*position)) * weight)
            .sum()
    });
    Some(points.collect())
}

/// Where a camera has to be to see some points, with little space around them.
struct Framing {
    center: Vec3,
    distance: f32,
    size: f32,
}

impl Framing {
    /// For a camera that looks against `direction`. `aspect` is the width by the height.
    fn new(points: &[Vec3], direction: Vec3, aspect: f32) -> Self {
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
            distance.max((point.x.abs() / aspect).max(point.y.abs()) / slope + point.z)
        });
        Self {
            center: view.rotation * center,
            distance,
            size,
        }
    }

    /// `zoom` is a factor for the distance.
    fn camera(&self, direction: Vec3, zoom: f32) -> Transform {
        Transform::from_translation(self.center + direction * self.distance * zoom)
            .looking_to(-direction, Vec3::Y)
    }

    fn projection(&self, zoom: f32) -> Projection {
        let reach = (self.distance * zoom + self.size) * 2.0;
        Projection::Perspective(PerspectiveProjection {
            near: reach * 0.001,
            far: reach,
            ..default()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A triangle that follows the first joint of a skeleton.
    fn skinned_triangle() -> Mesh {
        Mesh::from(Triangle3d::default())
            .with_inserted_attribute(
                Mesh::ATTRIBUTE_JOINT_INDEX,
                VertexAttributeValues::Uint16x4(vec![[0; 4]; 3]),
            )
            .with_inserted_attribute(Mesh::ATTRIBUTE_JOINT_WEIGHT, vec![[1.0, 0.0, 0.0, 0.0]; 3])
    }

    #[test]
    fn skinned_meshes_keep_their_skeleton() {
        let mut meshes = Assets::<Mesh>::default();
        let mut bind_poses = Assets::<SkinnedMeshInverseBindposes>::default();
        let mesh = Mesh3d(meshes.add(skinned_triangle()));
        let material = MeshMaterial3d::<StandardMaterial>::default();

        let mut model = World::new();
        let parent = model.spawn(Transform::from_xyz(10.0, 0.0, 0.0)).id();
        let joint = Transform::from_xyz(0.0, 5.0, 0.0);
        let joint = model.spawn((joint, ChildOf(parent))).id();
        let skin = SkinnedMesh {
            inverse_bindposes: bind_poses.add(vec![Mat4::IDENTITY]),
            joints: vec![joint],
        };
        model.spawn((mesh.clone(), material.clone(), Transform::IDENTITY, skin));
        // The GPU would reject this one.
        model.spawn((mesh, material, Transform::IDENTITY));

        let mut stage = Stage::default();
        let root = GlobalTransform::from_xyz(0.0, 0.0, 1.0);
        stage.add_world(&WorldAsset::new(model), root, &meshes, &bind_poses);
        assert_eq!(stage.parts.len(), 1);
        assert_eq!(stage.points.len(), 3);
        for point in &stage.points {
            assert!(point.distance(Vec3::new(10.0, 5.0, 1.0)) < 2.0, "{point}");
        }

        let mut world = World::new();
        let mut images = Assets::<Image>::default();
        stage.spawn(
            &mut world.commands(),
            &mut images,
            1,
            UVec2::splat(8),
            Color::NONE,
        );
        world.flush();
        let skin = world.query::<&SkinnedMesh>().single(&world).unwrap();
        let joint = world.get::<Transform>(skin.joints[0]).unwrap();
        assert_eq!(joint.translation, Vec3::new(10.0, 5.0, 1.0));
    }

    #[test]
    fn camera_sees_all_points_and_little_else() {
        let direction = DIRECTION.normalize();
        let shapes: [&[Vec3]; 3] = [
            &[Vec3::ONE, Vec3::NEG_ONE, Vec3::new(1.0, -1.0, 1.0)],
            &[Vec3::splat(100.0), Vec3::new(140.0, 100.0, 100.0)],
            &[Vec3::ZERO, Vec3::Y * 0.01],
        ];
        for (points, size) in shapes.into_iter().flat_map(|points| {
            let sizes = [(1.0, 1.0), (3.0, 1.0), (1.0, 2.0)];
            sizes.map(|size| (points, size))
        }) {
            let framing = Framing::new(points, direction, size.0 / size.1);
            let mut projection = framing.projection(1.0);
            projection.update(size.0, size.1);
            let camera = framing.camera(direction, 1.0);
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

    #[test]
    fn a_turned_view_starts_again_for_another_asset() {
        let mut view = PreviewView::default();
        assert!(view.direction().distance(DIRECTION.normalize()) < 1e-5);
        view.show(&"a.glb".into());
        view.turn(Vec2::new(100.0, 5000.0));
        view.zoom(3.0);
        assert!(view.direction().y < 1.0 && view.zoom < 1.0);
        let turned = view.direction();
        view.show(&"a.glb".into());
        assert_eq!(view.direction(), turned);
        view.show(&"b.glb".into());
        assert!(view.direction().distance(DIRECTION.normalize()) < 1e-5);
        assert_eq!(view.zoom, 1.0);
    }
}
