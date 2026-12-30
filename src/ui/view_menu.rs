//! The view menu of each viewport, and the small preview of a selected camera.

use bevy::{
    camera::{RenderTarget, visibility::RenderLayers},
    ecs::system::SystemState,
    feathers::{controls::FeathersMenuItem, display::caption},
    pbr::wireframe::{NoWireframe, WireframeConfig},
    prelude::*,
    render::render_resource::TextureFormat,
    ui::{UiGlobalTransform, widget::ViewportNode},
    ui_widgets::{Activate, Button},
};

use crate::{
    editing::{EditorOnly, SceneFilter, Selection},
    editor_camera::{EditorCamera, ViewSettings},
    flat_view::fixed_scaling,
};

use super::{
    dock::DockRoot,
    icons,
    style::{HoverBackground, colors, icon_sq, ink, label},
    viewport::ViewportSlot,
    widgets::{PopupMenu, show_popup_menu},
};

const PREVIEW_SIZE: Vec2 = Vec2::new(200.0, 112.0);

#[derive(Component, Clone, Copy, Default)]
pub(super) struct ViewButton(u8);

/// The text of the button: the camera that the viewport looks through.
#[derive(Component, Clone, Copy, Default)]
pub(super) struct ViewLabel(u8);

#[derive(Component, Clone, Copy)]
struct ViewItem {
    camera: Entity,
    action: ViewAction,
}

#[derive(Clone, Copy, PartialEq)]
enum ViewAction {
    Bright,
    Grid,
    Icons,
    Wireframe,
    Flat,
    /// Look through a camera of the scene, or freely.
    Through(Option<Entity>),
}

pub(super) fn button(index: u8) -> impl Scene {
    let (button, title) = (ViewButton(index), ViewLabel(index));
    bsn! {
        Button
        button
        Node {
            height: px(18), flex_shrink: 0.0, padding: UiRect::horizontal(px(6)), column_gap: px(4),
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        on(open_menu)
        Children [
            @label("View", ink::B9B9) title Pickable::IGNORE
            --
            @icon_sq(icons::CHEVRON_DOWN, 10.0, ink::B9B9) Pickable::IGNORE
        ]
    }
}

type MenuState<'w, 's> = SystemState<(
    Single<'w, 's, (Entity, &'static ComputedNode, &'static UiGlobalTransform), With<DockRoot>>,
    Query<'w, 's, Entity, With<PopupMenu>>,
    Commands<'w, 's>,
)>;

fn open_menu(event: On<Activate>, mut commands: Commands) {
    let button = event.entity;
    commands.queue(move |world: &mut World| open(world, button));
}

fn open(world: &mut World, button: Entity) {
    let Some(&ViewButton(index)) = world.get::<ViewButton>(button) else {
        return;
    };
    let Some(camera) = world
        .query::<(&ViewportSlot, &ViewportNode)>()
        .iter(world)
        .find_map(|(slot, node)| (slot.0 == index).then_some(node.camera).flatten())
    else {
        return;
    };
    let Some(settings) = world.get::<ViewSettings>(camera).cloned() else {
        return;
    };
    let wireframe = world.resource::<WireframeConfig>().global;
    let mut entries = vec![
        ("2D".into(), settings.flat, ViewAction::Flat),
        ("Extra Light".into(), settings.bright, ViewAction::Bright),
        ("Grid".into(), settings.grid, ViewAction::Grid),
        ("Icons".into(), settings.icons, ViewAction::Icons),
        (
            "Wireframe (all viewports)".into(),
            wireframe,
            ViewAction::Wireframe,
        ),
        (
            "Free Camera".to_owned(),
            settings.through.is_none(),
            ViewAction::Through(None),
        ),
    ];
    let mut cameras: Vec<_> = world
        .query_filtered::<(Entity, Option<&Name>, Has<Camera2d>), (With<Camera>, SceneFilter)>()
        .iter(world)
        .filter(|(.., flat)| *flat == settings.flat)
        .map(|(entity, name, _)| {
            let name = name.map_or_else(|| format!("Camera {entity}"), ToString::to_string);
            (
                format!("Through {name}"),
                settings.through == Some(entity),
                ViewAction::Through(Some(entity)),
            )
        })
        .collect();
    cameras.sort_by(|a, b| a.0.cmp(&b.0));
    entries.extend(cameras);
    let items = entries
        .into_iter()
        .map(|(title, checked, action)| -> Box<dyn Scene> {
            let title = format!("{} {title}", if checked { "✓ " } else { "    " });
            let item = ViewItem { camera, action };
            Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @caption(title) Pickable::IGNORE } }
                Node { flex_shrink: 0.0 }
                item
                on(apply)
            })
        })
        .collect();
    let (Some(node), Some(transform)) = (
        world.get::<ComputedNode>(button),
        world.get::<UiGlobalTransform>(button),
    ) else {
        return;
    };
    let anchor = Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    );
    let mut state: MenuState = SystemState::new(world);
    if let Ok((root, menus, mut commands)) = state.get_mut(world) {
        show_popup_menu("View Menu", anchor, *root, &menus, items, &mut commands);
    }
    state.apply(world);
}

fn apply(
    event: On<Activate>,
    items: Query<&ViewItem>,
    mut views: Query<&mut ViewSettings>,
    mut wireframe: ResMut<WireframeConfig>,
    mut commands: Commands,
) {
    let Ok(item) = items.get(event.entity) else {
        return;
    };
    let Ok(mut view) = views.get_mut(item.camera) else {
        return;
    };
    match item.action {
        ViewAction::Bright => view.bright = !view.bright,
        ViewAction::Grid => view.grid = !view.grid,
        ViewAction::Icons => view.icons = !view.icons,
        ViewAction::Wireframe => wireframe.global = !wireframe.global,
        ViewAction::Through(camera) => view.through = camera,
        ViewAction::Flat => {
            let (camera, flat) = (item.camera, !view.flat);
            commands.queue(move |world: &mut World| {
                crate::editor_camera::set_flat(world, camera, flat);
            });
        }
    }
}

pub(crate) fn toggle_wireframe(world: &mut World) {
    let mut config = world.resource_mut::<WireframeConfig>();
    config.global = !config.global;
}

pub(super) fn update_labels(
    views: Query<(&ViewportSlot, &ViewportNode)>,
    settings: Query<&ViewSettings>,
    names: Query<&Name>,
    mut labels: Query<(&ViewLabel, &mut Text)>,
) {
    for (label, mut text) in &mut labels {
        let view = views
            .iter()
            .find(|(slot, _)| slot.0 == label.0)
            .and_then(|(_, node)| settings.get(node.camera?).ok());
        let free = match view {
            Some(view) if view.flat => "2D View",
            _ => "3D View",
        };
        let title = view.and_then(|view| view.through).map_or(free, |camera| {
            names.get(camera).map_or("Camera", |name| name.as_str())
        });
        if text.0 != title {
            title.clone_into(&mut text.0);
        }
    }
}

/// Editor helpers such as the grid have no wireframe of their own.
pub(super) fn exclude_helpers(
    added: Query<Entity, (Added<Mesh3d>, With<EditorOnly>)>,
    mut commands: Commands,
) {
    for entity in &added {
        commands.entity(entity).insert(NoWireframe);
    }
}

#[derive(Component)]
pub(super) struct PreviewCamera;

#[derive(Component, Clone, Default)]
pub(super) struct CameraPreview;

/// The preview in the corner of the first viewport.
pub(super) fn preview() -> Vec<Box<dyn Scene>> {
    vec![Box::new(bsn! {
        CameraPreview
        Node {
            position_type: PositionType::Absolute,
            display: Display::None,
            right: px(10),
            bottom: px(10),
            width: px(PREVIEW_SIZE.x),
            height: px(PREVIEW_SIZE.y),
            border: UiRect::all(px(1)),
        }
        BorderColor::all(colors::ACCENT)
        BackgroundColor(Color::BLACK)
        ZIndex(2)
        Pickable::IGNORE
    })]
}

type SceneCamera = (
    &'static GlobalTransform,
    &'static Projection,
    Option<&'static RenderLayers>,
    &'static Camera,
);

type OtherCamera<T> = (With<Camera>, SceneFilter, Without<T>);

type PreviewView = (
    &'static mut Transform,
    &'static mut Projection,
    &'static mut RenderLayers,
    &'static mut Camera,
    Has<Camera2d>,
);

/// Shows what the selected camera sees.
pub(super) fn update_preview(
    selection: Res<Selection>,
    scene: Query<(SceneCamera, Has<Camera2d>), OtherCamera<PreviewCamera>>,
    mut nodes: Query<(Entity, &mut Node, Option<&ViewportNode>), With<CameraPreview>>,
    mut cameras: Query<PreviewView, With<PreviewCamera>>,
    mut images: ResMut<Assets<Image>>,
    mut commands: Commands,
) {
    let selected = selection
        .primary()
        .and_then(|entity| scene.get(entity).ok());
    for (entity, mut node, viewport) in &mut nodes {
        let display = if selected.is_some() {
            Display::Flex
        } else {
            Display::None
        };
        if node.display != display {
            node.display = display;
        }
        let Some(camera) = viewport.and_then(|viewport| viewport.camera) else {
            if let Some((_, flat)) = selected {
                let image = Image::new_target_texture(1, 1, TextureFormat::Bgra8UnormSrgb, None);
                let mut camera = if flat {
                    commands.spawn(Camera2d)
                } else {
                    commands.spawn(Camera3d::default())
                };
                camera.insert((
                    Name::new("Camera Preview"),
                    PreviewCamera,
                    EditorOnly,
                    Camera {
                        order: -100,
                        ..default()
                    },
                    RenderTarget::Image(images.add(image).into()),
                    RenderLayers::default(),
                ));
                let camera = camera.id();
                commands.entity(entity).insert(ViewportNode::new(camera));
            }
            continue;
        };
        let Ok((mut transform, mut projection, mut layers, mut view, flat)) =
            cameras.get_mut(camera)
        else {
            continue;
        };
        if selected.is_some_and(|(_, selected_flat)| selected_flat != flat) {
            // The next frame adds one of the other kind.
            commands.entity(camera).despawn();
            commands.entity(entity).remove::<ViewportNode>();
            continue;
        }
        if view.is_active != selected.is_some() {
            view.is_active = selected.is_some();
        }
        if let Some(((source, lens, source_layers, camera), _)) = selected {
            transform.set_if_neq(source.compute_transform());
            copy_lens(&mut projection, lens, true);
            layers.set_if_neq(source_layers.cloned().unwrap_or_default());
            view.clear_color = camera.clear_color;
        }
    }
}

/// Copies everything but the size, which belongs to the target. `fixed` shows a 2D view as large as
/// it would be in a window.
pub(super) fn copy_lens(target: &mut Projection, source: &Projection, fixed: bool) {
    match (target, source) {
        (Projection::Perspective(target), Projection::Perspective(source)) => {
            *target = PerspectiveProjection {
                aspect_ratio: target.aspect_ratio,
                ..source.clone()
            };
        }
        (Projection::Orthographic(target), Projection::Orthographic(source)) => {
            *target = OrthographicProjection {
                area: target.area,
                scaling_mode: if fixed {
                    fixed_scaling(source.scaling_mode)
                } else {
                    source.scaling_mode
                },
                ..source.clone()
            };
        }
        (target, source) => *target = source.clone(),
    }
}

/// Moves viewports that look through a scene camera to that camera.
pub(super) fn follow_scene_cameras(
    scene: Query<SceneCamera, OtherCamera<EditorCamera>>,
    mut views: Query<(&mut ViewSettings, &mut Transform, &mut Projection), With<EditorCamera>>,
) {
    for (mut settings, mut transform, mut projection) in &mut views {
        let Some(camera) = settings.through else {
            if let Some((place, lens)) = settings.free.take() {
                *transform = place;
                *projection = lens;
            }
            continue;
        };
        let Ok((source, lens, ..)) = scene.get(camera) else {
            // It was deleted, or its scene is not open.
            settings.through = None;
            continue;
        };
        if settings.free.is_none() {
            settings.free = Some((*transform, projection.clone()));
        }
        transform.set_if_neq(source.compute_transform());
        copy_lens(&mut projection, lens, true);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    #[test]
    fn looking_through_a_camera_returns_to_the_same_free_view() {
        let mut world = World::new();
        let free = Transform::from_xyz(1.0, 2.0, 3.0);
        let place = Transform::from_xyz(-4.0, 0.5, 9.0);
        let lens = Projection::Perspective(PerspectiveProjection {
            fov: 1.2,
            aspect_ratio: 3.0,
            ..default()
        });
        let camera = world
            .spawn((
                Camera3d::default(),
                place,
                GlobalTransform::from(place),
                lens,
            ))
            .id();
        let view = world
            .spawn((
                EditorCamera,
                EditorOnly,
                ViewSettings::default(),
                Projection::default(),
                free,
            ))
            .id();
        world.get_mut::<ViewSettings>(view).unwrap().through = Some(camera);
        world.run_system_once(follow_scene_cameras).unwrap();
        assert_eq!(world.get::<Transform>(view), Some(&place));
        let Some(Projection::Perspective(shown)) = world.get::<Projection>(view) else {
            panic!("a perspective view")
        };
        assert_eq!((shown.fov, shown.aspect_ratio), (1.2, 1.0));

        // Deleting the camera returns to the free view.
        world.despawn(camera);
        world.run_system_once(follow_scene_cameras).unwrap();
        world.run_system_once(follow_scene_cameras).unwrap();
        assert_eq!(world.get::<Transform>(view), Some(&free));
        assert!(world.get::<ViewSettings>(view).unwrap().through.is_none());
    }
}
