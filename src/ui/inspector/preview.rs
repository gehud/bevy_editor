//! The pane at the bottom of the Inspector that shows what the selected asset or object looks like.
//!
//! What it shows comes from [`InspectorPreview`]s, which are registered for types of assets and
//! components. The ones of the editor use the same API as those of extensions.

use std::{
    any::TypeId,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::Arc,
};

use bevy::{
    asset::{AssetPath, LoadState},
    ecs::system::SystemState,
    input_focus::tab_navigation::TabIndex,
    picking::{
        cursor::EntityCursor,
        events::{PointerClick, PointerDrag, PointerDragEnd, PointerDragStart},
    },
    prelude::*,
    ui::UiGlobalTransform,
    ui_widgets::{Activate, Button},
    window::SystemCursorIcon,
};

use super::{InspectorState, import::PreviewRequest, target::Target};
use crate::{
    extensions::{Extensions, guard},
    ui::{
        asset_browser::AssetDetails,
        context_menu::menu_item,
        dock::DockRoot,
        icons,
        style::{Weight, colors, hex, icon_sq, ink, text},
        widgets::{PopupMenu, show_popup_menu},
    },
};

/// What a preview is for.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum PreviewTarget {
    /// An asset with its label, such as `project://fox.glb#Scene0`.
    Asset(AssetPath<'static>),
    /// The selected object, which has the component that the preview is registered for.
    Entity(Entity),
}

/// Draws the preview at the bottom of the Inspector. Register it with
/// [`register_preview`](crate::extensions::EditorAppExt::register_preview).
///
/// [`content`](Self::content) and [`controls`](Self::controls) are made when the preview appears, and
/// again after the asset was imported again or [`refresh_preview`] was called. Between that, they stay
/// and can be changed with ordinary systems and observers. The other methods are called every frame,
/// so they have to be quick.
pub trait InspectorPreview: Send + Sync + 'static {
    /// The preview itself. It is centered in the pane, and may fill it.
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene>;

    /// Buttons and other controls at the right of the pane's title bar.
    fn controls(&self, _world: &World, _target: &PreviewTarget) -> Vec<Box<dyn Scene>> {
        Vec::new()
    }

    /// The text in the title bar. By default, this is the name of the asset or the object.
    fn title(&self, world: &World, target: &PreviewTarget) -> String {
        target_name(world, target)
    }

    /// A line of text over the bottom of the preview, such as the size of an image.
    fn info(&self, _world: &World, _target: &PreviewTarget) -> String {
        String::new()
    }

    /// Whether there is something to show now. The pane is hidden if no preview is available.
    fn is_available(&self, _world: &World, _target: &PreviewTarget) -> bool {
        true
    }
}

fn target_name(world: &World, target: &PreviewTarget) -> String {
    match target {
        PreviewTarget::Asset(path) => asset_name(path),
        PreviewTarget::Entity(entity) => world
            .get::<Name>(*entity)
            .map_or_else(|| "Preview".into(), ToString::to_string),
    }
}

/// The label or the file name.
pub(super) fn asset_name(path: &AssetPath) -> String {
    let file = || path.path().file_name()?.to_str();
    path.label().or_else(file).unwrap_or("Asset").to_owned()
}

/// Makes the shown preview again, for example after data changed that it was made from.
pub fn refresh_preview(world: &mut World) {
    if let Some(mut state) = world.get_resource_mut::<PreviewState>() {
        state.refresh = true;
    }
}

/// A preview that is only a function.
pub(crate) struct SimplePreview<F>(pub F);

impl<F> InspectorPreview for SimplePreview<F>
where
    F: Fn(&AssetServer, AssetPath<'static>) -> Box<dyn Scene> + Send + Sync + 'static,
{
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        match target {
            PreviewTarget::Asset(path) => (self.0)(world.resource::<AssetServer>(), path.clone()),
            PreviewTarget::Entity(_) => Box::new(bsn! { Node {} }),
        }
    }
}

/// A preview among those of a type.
type PreviewKey = (TypeId, usize);

#[derive(Resource, Default)]
pub(in crate::ui) struct PreviewState {
    pub(super) refresh: bool,
    /// The one that the user chose, if a target has several.
    chosen: Option<PreviewKey>,
    /// Those that stopped with an error.
    broken: Vec<PreviewKey>,
    /// Whether the title bar was dragged since it was pressed, and the height at the start.
    dragged: bool,
    start_height: f32,
}

/// The heights that the user can drag to.
const SMALLEST: f32 = 80.0;
/// What stays for the rest of the Inspector.
const REST: f32 = 120.0;

#[derive(Component, Clone, Default)]
pub(in crate::ui) struct Pane;
#[derive(Component, Clone, Default)]
struct TitleBar;
#[derive(Component, Clone, Default)]
struct Title;
#[derive(Component, Clone, Default)]
struct Body;
#[derive(Component, Clone, Default)]
struct Content;
#[derive(Component, Clone, Default)]
struct Info;

pub(super) fn pane() -> impl Scene {
    bsn! {
        Pane
        Node {
            display: Display::None,
            width: percent(100),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            border: UiRect::top(px(1)),
        }
        BorderColor::all(colors::WINDOW_BG)
        Children [
            TitleBar
            Node {
                height: px(24), width: percent(100), flex_shrink: 0.0,
                padding: UiRect::horizontal(px(8)), column_gap: px(6), align_items: AlignItems::Center,
                overflow: Overflow::clip(),
            }
            BackgroundColor(colors::ITEM_BG)
            EntityCursor::System(SystemCursorIcon::RowResize)
            on(start_drag)
            on(drag_bar)
            on(end_drag)
            on(toggle)
            --
            Body
            Node { width: percent(100), flex_shrink: 0.0, overflow: Overflow::clip() }
            BackgroundColor(hex(0x1B1B1F))
            Children [
                Content
                Node {
                    width: percent(100), height: percent(100),
                    align_items: AlignItems::Center, justify_content: JustifyContent::Center,
                }
                --
                Node {
                    position_type: PositionType::Absolute, left: px(0), right: px(0), bottom: px(5),
                    justify_content: JustifyContent::Center,
                }
                Pickable::IGNORE
                Children [
                    Info
                    @text("", 11.0, Weight::Medium, ink::E6)
                    TextShadow { offset: Vec2::new(0.0, 1.0), color: Color::BLACK }
                    Pickable::IGNORE
                ]
            ]
        ]
    }
}

/// Controls in the title bar have their own use for the pointer.
macro_rules! on_bar {
    ($event:ident) => {
        $event.button == PointerButton::Primary && $event.original_event_target() == $event.entity
    };
}

fn start_drag(
    drag: On<PointerDragStart>,
    bodies: Query<&ComputedNode, With<Body>>,
    mut state: ResMut<PreviewState>,
) {
    if on_bar!(drag)
        && let Ok(body) = bodies.single()
    {
        state.start_height = body.size().y * body.inverse_scale_factor;
    }
}

fn drag_bar(
    drag: On<PointerDrag>,
    panes: Query<&ChildOf, With<Pane>>,
    areas: Query<&ComputedNode>,
    mut state: ResMut<PreviewState>,
    mut inspector: ResMut<InspectorState>,
) {
    // A click may move a little.
    if !on_bar!(drag) || !state.dragged && drag.distance.length() < 4.0 {
        return;
    }
    state.dragged = true;
    let Some(area) = panes
        .single()
        .ok()
        .and_then(|pane| areas.get(pane.parent()).ok())
    else {
        return;
    };
    let most = (area.size().y * area.inverse_scale_factor - REST).max(SMALLEST);
    let height = state.start_height - drag.distance.y;
    let view = &mut inspector.view;
    view.preview_closed = height < SMALLEST * 0.5;
    if !view.preview_closed {
        view.preview_height = height.clamp(SMALLEST, most);
    }
}

fn end_drag(_: On<PointerDragEnd>, mut state: ResMut<PreviewState>) {
    state.dragged = false;
}

fn toggle(
    click: On<PointerClick>,
    state: Res<PreviewState>,
    mut inspector: ResMut<InspectorState>,
) {
    if on_bar!(click) && !state.dragged {
        inspector.view.preview_closed ^= true;
    }
}

/// What the pane was last built for.
#[derive(PartialEq)]
pub(in crate::ui) struct Shown {
    pane: Entity,
    target: PreviewTarget,
    keys: Vec<PreviewKey>,
    chosen: PreviewKey,
}

enum Found {
    /// The type of the asset is not known yet.
    Loading,
    Nothing,
    Target(PreviewTarget, Vec<TypeId>),
}

fn find(world: &mut World) -> Found {
    let target = world.resource::<Target>();
    if let Some(path) = target.asset.clone() {
        let Some(details) = world
            .query::<&PreviewRequest>()
            .iter(world)
            .find(|request| request.path == path)
            .map(|request| request.details.clone())
        else {
            return Found::Nothing;
        };
        let loaded = world
            .get_resource::<Assets<AssetDetails>>()
            .and_then(|assets| assets.get(&details));
        return match loaded.map(|details| &details.0) {
            Some(Ok(labels)) => match labels.subject(&path) {
                Some((kind, path)) => Found::Target(PreviewTarget::Asset(path), vec![kind]),
                None => Found::Nothing,
            },
            Some(Err(_)) => Found::Nothing,
            None => match world.resource::<AssetServer>().get_load_state(&details) {
                Some(LoadState::Failed(_)) => Found::Nothing,
                _ => Found::Loading,
            },
        };
    }
    let &[entity] = target.entities.as_slice() else {
        return Found::Nothing;
    };
    let Ok(entity) = world.get_entity(entity) else {
        return Found::Nothing;
    };
    let components = entity.archetype().components().iter();
    let kinds = components
        .filter_map(|&id| world.components().get_info(id)?.type_id())
        .collect();
    Found::Target(PreviewTarget::Entity(entity.id()), kinds)
}

/// Runs code of a preview. After a panic, the preview is not used again.
fn attempt<T>(key: PreviewKey, broken: &mut Vec<PreviewKey>, run: impl FnOnce() -> T) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(run)) {
        Ok(result) => Some(result),
        Err(panic) => {
            let reason = guard::message(&*panic);
            error!("A preview in the Inspector stopped with an error: {reason}");
            broken.push(key);
            None
        }
    }
}

type ByKey = (PreviewKey, Arc<dyn InspectorPreview>);

/// Shows the preview of what the Inspector shows, and keeps its texts up to date.
pub(in crate::ui) fn update(world: &mut World, mut shown: Local<Option<Shown>>) {
    let mut panes = world.query_filtered::<Entity, With<Pane>>();
    let Ok(pane) = panes.single(world) else {
        *shown = None;
        return;
    };
    let (target, kinds) = match find(world) {
        // The pane keeps its place, so that the Inspector does not jump.
        Found::Loading => return,
        Found::Nothing => (None, Vec::new()),
        Found::Target(target, kinds) => (Some(target), kinds),
    };
    let mut state = world.remove_resource::<PreviewState>().unwrap_or_default();
    let mut available: Vec<ByKey> = Vec::new();
    if let Some(target) = &target {
        let extensions = world.resource::<Extensions>();
        for kind in kinds {
            for (index, preview) in extensions.previews(kind).into_iter().enumerate() {
                let key = (kind, index);
                if !state.broken.contains(&key)
                    && attempt(key, &mut state.broken, || {
                        preview.is_available(world, target)
                    }) == Some(true)
                {
                    available.push((key, preview));
                }
            }
        }
    }
    let chosen = available
        .iter()
        .find(|(key, _)| Some(*key) == state.chosen)
        .or(available.first())
        .cloned();
    let view = world.resource::<InspectorState>().view.clone();
    let display = |shown| if shown { Display::Flex } else { Display::None };
    set_node(world, pane, |node| {
        node.display = display(chosen.is_some());
    });
    if let Ok(body) = world.query_filtered::<Entity, With<Body>>().single(world) {
        set_node(world, body, |node| {
            node.display = display(!view.preview_closed);
            node.height = px(view.preview_height);
        });
    }

    if let Some((target, (key, preview))) = target.zip(chosen) {
        let next = Shown {
            pane,
            target: target.clone(),
            keys: available.iter().map(|(key, _)| *key).collect(),
            chosen: key,
        };
        if std::mem::take(&mut state.refresh) || shown.as_ref() != Some(&next) {
            build(
                world,
                &target,
                key,
                &*preview,
                &available,
                &mut state.broken,
            );
            *shown = Some(next);
        }
        let texts = attempt(key, &mut state.broken, || {
            (preview.title(world, &target), preview.info(world, &target))
        });
        if let Some((title, info)) = texts {
            set_text::<Title>(world, title);
            set_text::<Info>(world, info);
        }
    } else if shown.take().is_some() {
        // Models are rendered as long as their nodes exist.
        clear::<Content>(world);
    }
    world.insert_resource(state);
}

fn set_node(world: &mut World, entity: Entity, change: impl FnOnce(&mut Node)) {
    if let Some(mut node) = world.get_mut::<Node>(entity) {
        let mut next = node.clone();
        change(&mut next);
        node.set_if_neq(next);
    }
}

fn set_text<M: Component>(world: &mut World, value: String) {
    let mut texts = world.query_filtered::<&mut Text, With<M>>();
    for mut text in texts.iter_mut(world) {
        if text.0 != value {
            text.0.clone_from(&value);
        }
    }
}

fn clear<M: Component>(world: &mut World) -> Option<Entity> {
    let entity = world
        .query_filtered::<Entity, With<M>>()
        .single(world)
        .ok()?;
    world.entity_mut(entity).despawn_related::<Children>();
    Some(entity)
}

fn build(
    world: &mut World,
    target: &PreviewTarget,
    key: PreviewKey,
    preview: &dyn InspectorPreview,
    available: &[ByKey],
    broken: &mut Vec<PreviewKey>,
) {
    let scenes = attempt(key, broken, || {
        (
            preview.content(world, target),
            preview.controls(world, target),
        )
    });
    let Some((content, controls)) = scenes else {
        return;
    };
    let several = (available.len() > 1).then(|| {
        let titles = available
            .iter()
            .map(|(key, preview)| (*key, preview.title(world, target)))
            .collect();
        let choices = Choices(titles);
        bsn! {
            Button
            TabIndex(0)
            choices
            EntityCursor::System(SystemCursorIcon::Pointer)
            on(open_choices)
        }
    });
    let (pickable, arrow) = match several {
        Some(_) => (
            Pickable::default(),
            Some(bsn! { @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::C4C4) Pickable::IGNORE }),
        ),
        None => (Pickable::IGNORE, None),
    };
    if let Some(bar) = clear::<TitleBar>(world) {
        world.commands().entity(bar).apply_scene(bsn! {
            Children [
                @{several}
                Node { column_gap: px(4), align_items: AlignItems::Center, min_width: px(0) }
                pickable
                Children [
                    Title
                    @text("", 12.0, Weight::Medium, ink::E6)
                    Pickable::IGNORE
                    --
                    @{arrow}
                ]
                --
                Node { flex_grow: 1.0 }
                Pickable::IGNORE
                --
                {controls}
            ]
        });
    }
    if let Some(place) = clear::<Content>(world) {
        world
            .commands()
            .entity(place)
            .apply_scene(bsn! { Children [ @{content} ] });
    }
    world.flush();
}

/// The previews to choose from, with their titles.
#[derive(Component, Clone)]
struct Choices(Vec<(PreviewKey, String)>);

type MenuState<'w, 's> = SystemState<(
    Single<'w, 's, (Entity, &'static ComputedNode, &'static UiGlobalTransform), With<DockRoot>>,
    Query<'w, 's, Entity, With<PopupMenu>>,
    Query<
        'w,
        's,
        (
            &'static Choices,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
    >,
    Commands<'w, 's>,
)>;

fn open_choices(event: On<Activate>, mut commands: Commands) {
    let button = event.entity;
    commands.queue(move |world: &mut World| {
        let mut state = MenuState::new(world);
        let Ok((root, menus, buttons, mut commands)) = state.get_mut(world) else {
            return;
        };
        let Ok((Choices(choices), node, transform)) = buttons.get(button) else {
            return;
        };
        let items = choices
            .iter()
            .map(|(key, title)| {
                let key = *key;
                menu_item(title.clone(), true, move |world| {
                    world.resource_mut::<PreviewState>().chosen = Some(key);
                })
            })
            .collect();
        let anchor = Rect::from_center_size(
            transform.translation * node.inverse_scale_factor,
            node.size() * node.inverse_scale_factor,
        );
        show_popup_menu("Previews", anchor, *root, &menus, items, &mut commands);
        state.apply(world);
    });
}

/// A small button for the title bar.
pub(super) fn control(title: impl Into<String>) -> impl Scene {
    bsn! {
        Button
        TabIndex(0)
        Node {
            height: px(18), padding: UiRect::horizontal(px(7)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(3)),
        }
        EntityCursor::System(SystemCursorIcon::Pointer)
        BackgroundColor(Color::NONE)
        crate::ui::style::HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
        Children [ @text(title, 11.0, Weight::Regular, ink::DCDC) Pickable::IGNORE ]
    }
}

#[cfg(test)]
mod tests {
    use bevy::asset::AssetPlugin;

    use super::*;
    use crate::extensions::EditorAppExt;

    #[derive(Component)]
    struct Shape;

    struct Test {
        title: &'static str,
        available: bool,
        broken: bool,
    }

    impl InspectorPreview for Test {
        fn content(&self, _: &World, _: &PreviewTarget) -> Box<dyn Scene> {
            assert!(!self.broken, "broken on purpose");
            let title = format!("content of {}", self.title);
            Box::new(bsn! { Node {} Text::new(title) })
        }

        fn controls(&self, _: &World, _: &PreviewTarget) -> Vec<Box<dyn Scene>> {
            vec![Box::new(bsn! { Node {} Text::new("control") })]
        }

        fn title(&self, _: &World, _: &PreviewTarget) -> String {
            self.title.into()
        }

        fn info(&self, _: &World, _: &PreviewTarget) -> String {
            "info".into()
        }

        fn is_available(&self, _: &World, _: &PreviewTarget) -> bool {
            self.available
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_asset::<Font>()
        .init_asset::<bevy_ui_svg::Svg>()
        .init_resource::<Extensions>()
        .init_resource::<InspectorState>()
        .init_resource::<PreviewState>()
        .init_resource::<Target>()
        .add_systems(Update, update);
        app.world_mut().spawn_scene(pane()).unwrap();
        app
    }

    fn texts(app: &mut App) -> Vec<String> {
        app.update();
        let mut texts = app.world_mut().query::<&Text>();
        let texts = texts.iter(app.world()).map(|text| text.0.clone());
        let mut texts: Vec<_> = texts.filter(|text| !text.is_empty()).collect();
        texts.sort();
        texts
    }

    fn is_shown(app: &mut App) -> bool {
        let mut panes = app.world_mut().query_filtered::<&Node, With<Pane>>();
        panes.single(app.world()).unwrap().display != Display::None
    }

    #[test]
    fn the_pane_shows_the_first_available_preview_that_works() {
        let mut app = app();
        let preview = |title, available, broken| Test {
            title,
            available,
            broken,
        };
        app.register_preview::<Shape>(preview("unavailable", false, false))
            .register_preview::<Shape>(preview("broken", true, true))
            .register_preview::<Shape>(preview("first", true, false))
            .register_preview::<Shape>(preview("second", true, false));
        let shape = app.world_mut().spawn(Shape).id();
        let other = app.world_mut().spawn_empty().id();
        let show = |app: &mut App, entities: &[Entity]| {
            app.world_mut().resource_mut::<Target>().entities = entities.to_vec();
            app.update();
        };
        show(&mut app, &[shape]);
        assert_eq!(
            texts(&mut app),
            ["content of first", "control", "first", "info"]
        );
        assert!(is_shown(&mut app));

        app.world_mut().resource_mut::<PreviewState>().chosen = Some((TypeId::of::<Shape>(), 3));
        assert_eq!(
            texts(&mut app),
            ["content of second", "control", "info", "second"]
        );
        // There is none for objects without the component, and for several objects.
        show(&mut app, &[other]);
        assert!(!is_shown(&mut app));
        assert!(!texts(&mut app).contains(&"content of second".to_owned()));
        show(&mut app, &[shape, other]);
        assert!(!is_shown(&mut app));
    }

    #[test]
    fn refreshing_makes_the_content_again() {
        let mut app = app();
        app.register_preview::<Shape>(Test {
            title: "shape",
            available: true,
            broken: false,
        });
        let shape = app.world_mut().spawn(Shape).id();
        app.world_mut().resource_mut::<Target>().entities = vec![shape];
        app.update();
        let content = |app: &mut App| {
            let mut content = app.world_mut().query_filtered::<&Children, With<Content>>();
            content.single(app.world()).unwrap()[0]
        };
        let old = content(&mut app);
        app.update();
        assert_eq!(content(&mut app), old);
        refresh_preview(app.world_mut());
        app.update();
        assert_ne!(content(&mut app), old);
    }
}
