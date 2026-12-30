//! What 2D viewports have that 3D ones do not: a pixel grid, frames around cameras and selected
//! objects, picking of sprites, and changing the drawing order.

use bevy::{
    camera::{
        CameraProjection, ScalingMode,
        primitives::Aabb,
        visibility::{NoFrustumCulling, RenderLayers},
    },
    ecs::system::SystemParam,
    mesh::MeshVertexBufferLayoutRef,
    prelude::*,
    render::render_resource::{
        AsBindGroup, RenderPipelineDescriptor, ShaderType, SpecializedMeshPipelineError,
    },
    shader::ShaderRef,
    sprite::Anchor,
    sprite_render::{
        AlphaMode2d, Material2d, Material2dKey, Material2dPipeline, Material2dPlugin, TilemapChunk,
        TilemapChunkTileData,
    },
    transform::TransformSystems,
};

use crate::{
    editing::{EditorOnly, SceneFilter, Selection},
    grid::GRID_LAYER,
    scene_edit::TransformPreview,
    ui::{Tools, editor_colors},
};

const SHADER: &str = "embedded://bevy_editor/shaders/flat_grid.wesl";
/// Only 2D viewports render this layer.
pub(crate) const FLAT_LAYER: usize = 60;
/// The size of the game's window that camera frames are drawn for.
pub(crate) const GAME_VIEW: Vec2 = Vec2::new(1280.0, 720.0);

pub(crate) struct FlatViewPlugin;

impl Plugin for FlatViewPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins(Material2dPlugin::<FlatGridMaterial>::default())
            .insert_gizmo_config(
                FlatGizmos,
                GizmoConfig {
                    render_layers: RenderLayers::layer(FLAT_LAYER),
                    ..default()
                },
            )
            .add_systems(Startup, spawn_grid)
            .add_systems(Update, follow_step)
            .add_systems(PostUpdate, draw_frames.after(TransformSystems::Propagate));
    }
}

#[derive(Default, Reflect, GizmoConfigGroup)]
pub(crate) struct FlatGizmos;

#[derive(Asset, TypePath, AsBindGroup, Clone)]
struct FlatGridMaterial {
    #[uniform(0)]
    settings: FlatGridSettings,
}

#[derive(ShaderType, Clone)]
struct FlatGridSettings {
    color: LinearRgba,
    x_axis_color: LinearRgba,
    y_axis_color: LinearRgba,
    step: f32,
}

impl Material2d for FlatGridMaterial {
    fn vertex_shader() -> ShaderRef {
        SHADER.into()
    }

    fn fragment_shader() -> ShaderRef {
        SHADER.into()
    }

    fn alpha_mode(&self) -> AlphaMode2d {
        AlphaMode2d::Blend
    }

    fn specialize(
        _pipeline: &Material2dPipeline,
        descriptor: &mut RenderPipelineDescriptor,
        _layout: &MeshVertexBufferLayoutRef,
        _key: Material2dKey<Self>,
    ) -> Result<(), SpecializedMeshPipelineError> {
        descriptor.primitive.cull_mode = None;
        Ok(())
    }
}

fn spawn_grid(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut materials: ResMut<Assets<FlatGridMaterial>>,
    tools: Res<Tools>,
) {
    let settings = FlatGridSettings {
        color: Color::srgba(1.0, 1.0, 1.0, 0.08).into(),
        x_axis_color: Color::srgba_u8(0xC0, 0x39, 0x2B, 0xC0).into(),
        y_axis_color: Color::srgba_u8(0x6F, 0xA0, 0x2F, 0xC0).into(),
        step: tools.flat_step(),
    };
    commands.spawn((
        Name::new("Pixel Grid"),
        Mesh2d(meshes.add(Rectangle::from_size(Vec2::ONE))),
        MeshMaterial2d(materials.add(FlatGridMaterial { settings })),
        // In front of the scene, where a background does not hide it.
        Transform::from_xyz(0.0, 0.0, 999.0),
        NoFrustumCulling,
        RenderLayers::layer(GRID_LAYER),
        EditorOnly,
    ));
}

/// The grid shows the step that movement snaps to.
fn follow_step(tools: Res<Tools>, mut materials: ResMut<Assets<FlatGridMaterial>>) {
    if !tools.is_changed() {
        return;
    }
    let step = tools.flat_step();
    let outdated: Vec<_> = materials
        .iter()
        .filter(|(_, material)| material.settings.step != step)
        .map(|(id, _)| id)
        .collect();
    for id in outdated {
        if let Some(mut material) = materials.get_mut(id) {
            material.settings.step = step;
        }
    }
}

/// The area that a 2D camera shows in the game, relative to the camera.
fn camera_area(projection: &OrthographicProjection) -> Rect {
    let mut projection = projection.clone();
    projection.update(GAME_VIEW.x, GAME_VIEW.y);
    projection.area
}

/// The scaling of a camera that depends on the window, for views with another size.
pub(crate) fn fixed_scaling(mode: ScalingMode) -> ScalingMode {
    match mode {
        ScalingMode::WindowSize => ScalingMode::AutoMin {
            min_width: GAME_VIEW.x,
            min_height: GAME_VIEW.y,
        },
        mode => mode,
    }
}

type Drawn2d = (SceneFilter, Or<(With<Sprite>, With<Text2d>, With<Mesh2d>)>);

fn draw_frames(
    selection: Res<Selection>,
    objects: Query<(&GlobalTransform, &Aabb), Drawn2d>,
    children: Query<&Children>,
    cameras: Query<(Entity, &GlobalTransform, &Projection), (With<Camera2d>, SceneFilter)>,
    mut gizmos: Gizmos<FlatGizmos>,
) {
    let mut frame = |transform: &GlobalTransform, area: Rect, color: Color| {
        let corner = |x, y| transform.transform_point(Vec3::new(x, y, 0.0)).truncate();
        let corners = [
            corner(area.min.x, area.min.y),
            corner(area.max.x, area.min.y),
            corner(area.max.x, area.max.y),
            corner(area.min.x, area.max.y),
        ];
        gizmos.linestrip_2d(corners.into_iter().chain([corners[0]]), color);
    };
    for (entity, transform, projection) in &cameras {
        if let Projection::Orthographic(projection) = projection {
            let color = if selection.contains(entity) {
                editor_colors::ACCENT
            } else {
                Color::srgba(0.6, 0.8, 1.0, 0.45)
            };
            frame(transform, camera_area(projection), color);
        }
    }
    for &selected in selection.entities() {
        for entity in std::iter::once(selected).chain(children.iter_descendants(selected)) {
            if let Ok((transform, bounds)) = objects.get(entity) {
                let area =
                    Rect::from_center_half_size(bounds.center.xy(), bounds.half_extents.xy());
                frame(transform, area, editor_colors::ACCENT);
            }
        }
    }
}

type Placed = (
    &'static GlobalTransform,
    &'static InheritedVisibility,
    Option<&'static RenderLayers>,
);

type Tiles = (&'static TilemapChunk, &'static TilemapChunkTileData);

type NotSprite = (
    SceneFilter,
    Without<Sprite>,
    Or<(With<Text2d>, With<Mesh2d>)>,
);

/// Finds sprites, texts, 2D meshes and tiles under a point.
#[derive(SystemParam)]
pub(crate) struct FlatPicker<'w, 's> {
    cameras: Query<'w, 's, (), With<Camera2d>>,
    sprites: Query<'w, 's, (Entity, &'static Sprite, &'static Anchor, Placed), SceneFilter>,
    others: Query<'w, 's, (Entity, &'static Aabb, Option<Tiles>, Placed), NotSprite>,
    images: Res<'w, Assets<Image>>,
    layouts: Res<'w, Assets<TextureAtlasLayout>>,
}

impl FlatPicker<'_, '_> {
    pub(crate) fn is_flat(&self, camera: Entity) -> bool {
        self.cameras.contains(camera)
    }

    /// From front to back.
    pub(crate) fn hits(&self, point: Vec2, layers: &RenderLayers) -> Vec<Entity> {
        let local = |(transform, visible, own): (
            &GlobalTransform,
            &InheritedVisibility,
            Option<&RenderLayers>,
        )| {
            let shown = visible.get() && layers.intersects(own.unwrap_or(&default()));
            let depth = transform.translation().z;
            let point = transform
                .affine()
                .inverse()
                .transform_point3(point.extend(depth));
            (shown && point.is_finite()).then_some((depth, point.truncate()))
        };
        let sprites = self
            .sprites
            .iter()
            .filter_map(|(entity, sprite, anchor, placed)| {
                let (depth, point) = local(placed)?;
                self.is_visible_at(sprite, *anchor, point)
                    .then_some((depth, entity))
            });
        let others = self
            .others
            .iter()
            .filter_map(|(entity, bounds, tiles, placed)| {
                let (depth, point) = local(placed)?;
                let offset = (point - bounds.center.xy()).abs();
                let mut hit = offset.cmple(bounds.half_extents.xy()).all();
                if let Some((chunk, data)) = tiles {
                    hit &= tile_at(chunk, point).is_some_and(|tile| {
                        data.tile_data_from_tile_pos(chunk.chunk_size, tile)
                            .is_some()
                    });
                }
                hit.then_some((depth, entity))
            });
        let mut hits: Vec<_> = sprites.chain(others).collect();
        hits.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        hits.into_iter().map(|(_, entity)| entity).collect()
    }

    /// Transparent pixels do not count.
    fn is_visible_at(&self, sprite: &Sprite, anchor: Anchor, point: Vec2) -> bool {
        let Ok(pixel) =
            sprite.compute_pixel_space_point(point, anchor, &self.images, &self.layouts)
        else {
            return false;
        };
        if !matches!(sprite.image_mode, SpriteImageMode::Auto) {
            return true;
        }
        self.images
            .get(&sprite.image)
            .and_then(|image| image.get_color_at(pixel.x as u32, pixel.y as u32).ok())
            .is_none_or(|color| color.alpha() > 0.05)
    }
}

/// The tile of a chunk at a point relative to it.
pub(crate) fn tile_at(chunk: &TilemapChunk, point: Vec2) -> Option<UVec2> {
    let size = chunk.tile_display_size.as_vec2();
    let tile = (point / size + chunk.chunk_size.as_vec2() / 2.0).floor();
    let inside = tile.is_finite()
        && tile.cmpge(Vec2::ZERO).all()
        && tile.cmplt(chunk.chunk_size.as_vec2()).all();
    inside.then(|| tile.as_uvec2())
}

/// The depth that puts something just in front of the next object, or just behind the previous
/// one. `None` if nothing is there.
fn next_depth(own: f32, others: impl Iterator<Item = f32>, forward: bool) -> Option<f32> {
    let sign = if forward { 1.0 } else { -1.0 };
    // Seen in the direction of the move, all of them are ahead.
    let mut ahead: Vec<_> = others
        .map(|depth| (depth - own) * sign)
        .filter(|&distance| distance >= 0.0)
        .collect();
    ahead.sort_by(f32::total_cmp);
    ahead.dedup();
    let next = *ahead.first()?;
    let target = match ahead.get(1) {
        Some(after) => (next + after) / 2.0,
        None => next + 1.0,
    };
    Some(own + target * sign)
}

/// Changes the order in which the selected 2D objects are drawn.
pub(crate) fn change_order(world: &mut World, forward: bool) {
    let selection = world.resource::<Selection>().clone();
    let mut changes = Vec::new();
    {
        let mut objects = world.query_filtered::<(Entity, &GlobalTransform), Drawn2d>();
        let others: Vec<_> = objects
            .iter(world)
            .filter(|(entity, _)| !selection.contains(*entity))
            .map(|(_, transform)| transform.translation().z)
            .collect();
        for &entity in selection.entities() {
            if !crate::scene_edit::is_authored(world, entity) {
                continue;
            }
            let (Some(&transform), Some(global)) = (
                world.get::<Transform>(entity),
                world.get::<GlobalTransform>(entity),
            ) else {
                continue;
            };
            let own = global.translation().z;
            let Some(depth) = next_depth(own, others.iter().copied(), forward) else {
                continue;
            };
            let parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
            let scale = parent
                .and_then(|parent| world.get::<GlobalTransform>(parent))
                .map_or(1.0, |parent| parent.scale().z);
            let mut next = transform;
            next.translation.z += (depth - own) / scale;
            if next.is_finite() {
                changes.push((entity, transform, parent, next));
            }
        }
    }
    let before = changes.iter().map(|c| (c.0, c.1, c.2)).collect();
    let after = changes.iter().map(|c| (c.0, c.3)).collect();
    TransformPreview::begin_group(world, before);
    TransformPreview::update_group(world, after);
    TransformPreview::finish(world, true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_order_changes_by_one_object_at_a_time() {
        let others = [0.0, 1.0, 5.0];
        let next = |own, forward| next_depth(own, others.into_iter(), forward);
        assert_eq!(
            next(0.0, true),
            Some(0.5),
            "in front of one at the same depth"
        );
        assert_eq!(next(0.5, true), Some(3.0));
        assert_eq!(next(3.0, true), Some(6.0));
        assert_eq!(next(6.0, true), None);
        assert_eq!(next(6.0, false), Some(3.0));
        assert_eq!(next(-1.0, false), None);
    }

    #[test]
    fn tiles_are_found_from_the_bottom_left_corner() {
        let chunk = TilemapChunk {
            chunk_size: UVec2::new(4, 2),
            tile_display_size: UVec2::splat(16),
            ..default()
        };
        assert_eq!(tile_at(&chunk, Vec2::new(-31.0, -15.0)), Some(UVec2::ZERO));
        assert_eq!(
            tile_at(&chunk, Vec2::new(31.0, 15.0)),
            Some(UVec2::new(3, 1))
        );
        assert_eq!(tile_at(&chunk, Vec2::new(33.0, 0.0)), None);
        let place = chunk.calculate_tile_transform(UVec2::new(2, 1)).translation;
        assert_eq!(tile_at(&chunk, place.truncate()), Some(UVec2::new(2, 1)));
    }
}
