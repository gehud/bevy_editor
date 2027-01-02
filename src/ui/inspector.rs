//! The Inspector: the sections of the components, or a file, and a preview below.
//!
//! The sections are rebuilt only when the shown entity, its set of components, a section's collapsed
//! state, filter or reflected field layout changes. Each field widget carries a [`FieldBinding`] (component type plus
//! reflection path); every frame [`refresh_inspector_fields`] copies the world's values into the
//! widgets (except the one being typed into), and edits are written back through reflection.
//!
//! - Numbers, `bool`s, `String`s, `Vec2`/`Vec3`/`Vec4` and `Quat`s (as Euler angles in degrees)
//!   are editable. Structs and tuple structs nest, and enum variants can be chosen when their
//!   fields have registered defaults. Supported collections and typed asset handles are editable.
//! - `Name` is edited as text in the header.
//! - Click the header of a section to collapse it (remembered per component type).
//! - What is shown is the [`Target`], which can be locked while the selection changes.

use std::{any::TypeId, sync::Arc};

use bevy::{
    asset::AssetPath,
    ecs::{
        component::{ComponentId, ComponentInfo, Components},
        world::EntityRef,
    },
    feathers::{
        controls::{
            ColorInputValue, FeathersCheckbox, FeathersColorInput, FeathersMenuItem,
            FeathersNumberInput, FeathersTextInput, FeathersTextInputContainer, NumberInputValue,
            text_input_placeholder,
        },
        display::caption as menu_caption,
        palette,
        theme::ThemeToken,
        tokens as feathers_tokens,
    },
    input::keyboard::{Key, KeyboardInput},
    input_focus::{FocusLost, FocusedInput, InputFocus},
    picking::events::{PointerClick, PointerDragDrop},
    platform::collections::HashSet,
    prelude::*,
    reflect::{ReflectRef, TypeRegistry},
    sprite_render::{TilemapChunk, TilemapChunkMaterial, TilemapChunkTileData},
    text::EditableText,
    ui::{Checked, InteractionDisabled, UiGlobalTransform},
    ui_widgets::{Activate, Button, ScrollArea, ValueChange},
    window::WindowFocused,
};

use bevy_editor_runtime::compat::MissingComponents;

use crate::{
    asset_file::OpenAsset,
    editing::{SceneContent, SceneFilter, Selection},
    extensions::{EditorAppExt, Extensions, FieldEditorContext},
    scene_edit::{
        CanceledScrub, ComponentAction, FieldPreview, ListAction, MapKey, SceneEdit, SceneField,
        clone_value, entry_defaults, entry_types, field_value, handle_type, list_item_default,
        replace_component, variant_available,
    },
    scene_instance::{
        InstanceMember, InstanceOverrides, OverrideKind, OverrideProblems, OverrideTarget,
        supports_override,
    },
    ui::icons,
};

use super::{
    accessibility::ControlName,
    asset_browser::{Catalog, Inspections, compatible_assets},
    context_menu::menu_item,
    dock::DockRoot,
    style::{Badge, HoverBackground, Weight, badged_icon, colors, icon, icon_sq, ink, text},
    widgets::{PopupMenu, filter_bar, scroll_to_focused_item, show_popup_menu, wide_button},
};

/// Nesting depth below which structs are no longer expanded.
const MAX_DEPTH: usize = 4;
/// Longest read-only value text, in characters.
const MAX_TEXT: usize = 80;

mod asset_file;
mod audio_preview;
mod image_preview;
mod import;
mod instances;
mod model_preview;
mod preview;
mod target;
mod value_editor;
pub(super) use image_preview::fit_images;
use instances::InstanceView;
pub(super) use model_preview::{
    Shape, Stage, render_preview_models, sphere_mesh, turn_preview_models,
};
pub(crate) use preview::SimplePreview;
pub use preview::{InspectorPreview, PreviewTarget, refresh_preview};
pub(super) use preview::{PreviewState, update as update_preview};
pub(crate) use target::InspectorView;
pub(super) use target::{Target, follow as follow_target};

pub use value_editor::ValueEditorContext;
pub(super) use value_editor::update as update_custom_fields;

pub(crate) use asset_file::new_asset;
pub(super) use asset_file::{
    asset_kinds, create_asset, is_asset_file, new_file, sync_asset_fields,
};
pub(crate) use import::selected_file;
pub(super) use import::{
    AssetSelection, AssetTarget, ImportQueue, asset_roots, create_scene_asset,
    finish_source_import, import_dropped_files, place_for_new_files, refresh_asset_status,
    refresh_settings_buttons, replace_shown_asset, sync_import_settings,
};
pub(crate) use import::{
    import_files, import_folder, read_settings as read_import_settings, show_asset,
};
pub(super) use instances::make_scene;
pub(crate) use instances::{extract_scene, new_variant, open_link, unpack_link};

pub(super) fn register_extensions(app: &mut App) {
    model_preview::register(app);
    let extensions = &mut app.world_mut().resource_mut::<Extensions>();
    extensions.add_built_in_preview::<Image>(image_preview::ImagePreview);
    extensions.add_built_in_preview::<bevy::audio::AudioSource>(audio_preview::AudioPreview);
    app.add_systems(
        PostUpdate,
        audio_preview::cleanup.after(bevy::ui::UiSystems::Layout),
    )
    .register_field_editor::<MissingComponents, _>(|_, missing| {
        let mut rows: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
            @text("Kept in the scene file unchanged", 11.0, Weight::Regular, ink::DIM)
        })];
        for component in &missing.0 {
            rows.push(Box::new(super::dialog_text(format!(
                "{}\n{}",
                component.type_path, component.problem
            ))));
        }
        bsn! {
            Node { flex_direction: FlexDirection::Column, row_gap: px(6) }
            Children [ {rows} ]
        }
    })
    .register_field_editor::<GlobalTransform, _>(|ctx, _| {
        let rows = ["Translation", "Rotation", "Scale"]
            .into_iter()
            .enumerate()
            .map(|(part, caption)| {
                let axes = (0..3)
                    .map(|axis| {
                        let kind = FieldKind::GlobalPart { part, axis };
                        FieldBinding::new(ctx.entity, ctx.component, String::new(), kind)
                    })
                    .collect();
                vector_field(Some(caption.to_owned().into()), axes, false)
            })
            .collect::<Vec<_>>();
        bsn! { Node { flex_direction: FlexDirection::Column, row_gap: px(3) } Children [ {rows} ] }
    });
}

pub(super) fn inspector_content() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            flex_direction: FlexDirection::Column,
        }
        BackgroundColor(colors::PANE_BG)
        Children [
            @entity_content()
            --
            @import::content()
            --
            @preview::pane()
        ]
    }
}

#[derive(Component, Clone, Default)]
pub(super) struct EntityInspector;

/// The header, the sections of the components and "Add Component".
fn entity_content() -> impl Scene {
    bsn! {
        EntityInspector
        Node {
            flex_grow: 1.0,
            flex_basis: px(0),
            min_height: px(0),
            flex_direction: FlexDirection::Column,
        }
        Children [
            FilterRow
            Node { display: Display::None, flex_shrink: 0.0, width: percent(100), padding: UiRect::all(px(6)) }
            Children [
                @filter_bar()
                InspectorFilter
            ]
            --
            Node {
                flex_direction: FlexDirection::Column,
                width: percent(100),
                flex_grow: 1.0,
                flex_basis: px(0),
                min_height: px(0),
                overflow: Overflow::scroll_y(),
            }
            ScrollArea
            InspectorBody
        ]
    }
}

/// The filter field is only there while it is turned on in the options of the panel.
#[derive(Component, Clone, Default)]
pub(super) struct FilterRow;

pub(super) fn show_filter(state: Res<InspectorState>, mut rows: Query<&mut Node, With<FilterRow>>) {
    let display = match state.view.filter {
        true => Display::Flex,
        false => Display::None,
    };
    for mut row in &mut rows {
        if row.display != display {
            row.display = display;
        }
    }
}

pub(super) fn restore_view(
    workspace: Option<Res<crate::workspace::Workspace>>,
    mut state: ResMut<InspectorState>,
) {
    if let Some(workspace) = workspace {
        state.view = workspace.inspector_view();
    }
}

/// The options of the panel, in the menu of its grip.
pub(super) fn options(target: &Target, state: &InspectorState) -> Vec<Box<dyn Scene>> {
    fn change(world: &mut World, change: impl Fn(&mut InspectorView)) {
        change(&mut world.resource_mut::<InspectorState>().view);
    }
    let marked = |mark, title: &str| format!("{}{title}", if mark { "✓  " } else { "    " });
    let view = &state.view;
    vec![
        menu_item(marked(!view.debug, "Normal"), true, |world| {
            change(world, |view| view.debug = false);
        }),
        menu_item(marked(view.debug, "Debug"), true, |world| {
            change(world, |view| view.debug = true);
        }),
        menu_item(marked(target.locked, "Lock"), true, target::toggle_lock),
        menu_item(marked(view.filter, "Filter Components"), true, |world| {
            change(world, |view| view.filter ^= true);
        }),
        menu_item(marked(false, "Collapse All"), true, |world| {
            let mut sections = world.query::<&CardToggle>();
            let sections: Vec<_> = sections.iter(world).map(|section| section.0).collect();
            (world.resource_mut::<InspectorState>().collapsed).extend(sections);
        }),
        menu_item(marked(false, "Expand All"), true, |world| {
            world.resource_mut::<InspectorState>().collapsed.clear();
        }),
    ]
}

/// The container the sections are rebuilt into.
#[derive(Component, Clone, Default)]
pub(super) struct InspectorBody;

/// Marks the Inspector's filter bar (the text input is inside it).
#[derive(Component, Clone, Default)]
pub(super) struct InspectorFilter;

#[derive(Resource, Default)]
pub(crate) struct InspectorState {
    /// Component types whose sections are collapsed.
    collapsed: HashSet<TypeId>,
    /// The filter text, trimmed and lowercased.
    filter: String,
    pub(crate) view: InspectorView,
}

#[cfg(test)]
impl InspectorState {
    pub(crate) fn with_view(view: InspectorView) -> Self {
        Self { view, ..default() }
    }
}

/// What the sections were last built from.
#[derive(PartialEq, Default)]
pub(super) struct Shown {
    entity: Option<Entity>,
    /// The listed components and whether each section is collapsed.
    cards: Vec<(ComponentId, bool)>,
    field_shapes: Vec<FieldShape>,
    instance: InstanceView,
    target: Target,
    has_visibility: bool,
    /// The types of the listed components.
    kinds: Vec<TypeId>,
}

#[derive(PartialEq)]
pub(super) enum FieldShape {
    Variant(usize),
    Collection(usize),
    MapEntry(MapKey),
}

fn collect_field_shapes(
    value: &dyn PartialReflect,
    depth: usize,
    shapes: &mut Vec<FieldShape>,
    registry: &TypeRegistry,
) {
    if depth > MAX_DEPTH
        || read_color(value).is_some()
        || is_entity(value)
        || handle_type(value, registry).is_some()
    {
        return;
    }
    let visit = |child| collect_field_shapes(child, depth + 1, shapes, registry);
    match value.reflect_ref() {
        ReflectRef::Struct(value) => value.iter_fields().map(|(_, child)| child).for_each(visit),
        ReflectRef::TupleStruct(value) => value.iter_fields().for_each(visit),
        ReflectRef::Tuple(value) => value.iter_fields().for_each(visit),
        ReflectRef::Enum(value) => {
            shapes.push(FieldShape::Variant(value.variant_index()));
            for field in value.iter_fields() {
                collect_field_shapes(field.value(), depth + 1, shapes, registry);
            }
        }
        ReflectRef::List(value) => {
            shapes.push(FieldShape::Collection(value.len()));
            for item in value.iter() {
                collect_field_shapes(item, depth + 1, shapes, registry);
            }
        }
        ReflectRef::Map(map) => {
            shapes.push(FieldShape::Collection(map.len()));
            for (key, value) in map.iter() {
                if let Some(key) = editable_map_key(key, "", registry) {
                    shapes.push(FieldShape::MapEntry(key));
                    collect_field_shapes(value, depth + 1, shapes, registry);
                }
            }
        }
        ReflectRef::Array(value) => value.iter().for_each(visit),
        _ => {}
    }
}

/// Copies the Components filter field's text into [`InspectorState::filter`].
pub(super) fn read_inspector_filter(
    inputs: Query<(Entity, &EditableText), Changed<EditableText>>,
    filter_bars: Query<(), With<InspectorFilter>>,
    parents: Query<&ChildOf>,
    mut state: ResMut<InspectorState>,
) {
    for (input, text) in &inputs {
        if parents
            .iter_ancestors(input)
            .any(|ancestor| filter_bars.contains(ancestor))
        {
            let filter = text.value().to_string().trim().to_lowercase();
            if state.filter != filter {
                state.filter = filter;
            }
        }
    }
}

/// The title of a component's section: its short type name.
fn card_title(info: &ComponentInfo, registry: &TypeRegistry) -> String {
    info.type_id()
        .and_then(|type_id| registry.get(type_id))
        .map(|registration| {
            registration
                .type_info()
                .type_path_table()
                .short_path()
                .to_owned()
        })
        .unwrap_or_else(|| info.name().shortname().to_string())
}

/// The components that Normal mode leaves out, because the engine keeps them up to date.
fn computed_components() -> HashSet<TypeId> {
    use bevy::{
        camera::{primitives::*, visibility::*},
        light::*,
    };
    crate::scene_file::derived_components()
        .chain([
            // The Scene Tree shows these.
            TypeId::of::<ChildOf>(),
            TypeId::of::<Children>(),
            TypeId::of::<Cascades>(),
            TypeId::of::<CascadesFrusta>(),
            TypeId::of::<CubemapFrusta>(),
            TypeId::of::<CascadesVisibleEntities>(),
            TypeId::of::<CubemapVisibleEntities>(),
            TypeId::of::<VisibleMeshEntities>(),
            TypeId::of::<bevy::render::sync_world::SyncToRenderWorld>(),
        ])
        .collect()
}

/// Rebuilds the sections when the shown entity or its components change.
#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(super) fn sync_inspector(
    mut commands: Commands,
    body: Single<Entity, With<InspectorBody>>,
    target: Res<Target>,
    entities: Query<EntityRef, crate::editing::SceneFilter>,
    components: &Components,
    registry: Res<AppTypeRegistry>,
    state: Res<InspectorState>,
    extensions: Res<Extensions>,
    (mut last, mut computed): (Local<Option<Shown>>, Local<Option<HashSet<TypeId>>>),
) {
    let registry = registry.read();
    let computed = computed.get_or_insert_with(computed_components);
    let view = &state.view;
    let filter = if view.filter { &*state.filter } else { "" };
    let entity = target.primary().and_then(|e| entities.get(e).ok());

    let mut cards: Vec<(ComponentId, &ComponentInfo, String)> = Vec::new();
    if let Some(entity) = entity {
        for &id in entity.archetype().components() {
            if target.entities.iter().any(|&entity| {
                !entities
                    .get(entity)
                    .is_ok_and(|entity| entity.contains_id(id))
            }) {
                continue;
            }
            let Some(info) = components.get_info(id) else {
                continue;
            };
            if info.type_id().is_some_and(|id| {
                [
                    TypeId::of::<bevy::gltf::GltfSceneEntityKey>(),
                    TypeId::of::<bevy::transform::components::TransformTreeChanged>(),
                    TypeId::of::<SceneContent>(),
                    TypeId::of::<InstanceMember>(),
                    TypeId::of::<InstanceOverrides>(),
                    TypeId::of::<OverrideProblems>(),
                    // The header shows it.
                    TypeId::of::<Name>(),
                ]
                .contains(&id)
                    || !view.debug && computed.contains(&id)
            }) {
                continue;
            }
            let from_tilemap = [
                TypeId::of::<TilemapChunk>(),
                TypeId::of::<TilemapChunkTileData>(),
                TypeId::of::<Mesh2d>(),
                TypeId::of::<MeshMaterial2d<TilemapChunkMaterial>>(),
            ];
            if entity.contains::<bevy_editor_runtime::Tilemap>()
                && info.type_id().is_some_and(|id| from_tilemap.contains(&id))
            {
                continue;
            }
            // Internal components of the engine that cannot be shown either.
            let reflected = info
                .type_id()
                .is_some_and(|id| registry.get_type_data::<ReflectComponent>(id).is_some());
            if !reflected && info.name().to_string().starts_with("bevy_") {
                continue;
            }
            let title = card_title(info, &registry);
            if title.to_lowercase().contains(filter) {
                cards.push((id, info, title));
            }
        }
        // `Transform` comes first, as in other editors; the rest keep their order.
        cards.sort_by_key(|(_, info, _)| info.type_id() != Some(TypeId::of::<Transform>()));
    }
    let is_collapsed =
        |info: &ComponentInfo| info.type_id().is_some_and(|t| state.collapsed.contains(&t));
    let mut field_shapes = Vec::new();
    if let Some(entity) = entity {
        for (_, info, _) in &cards {
            if !is_collapsed(info)
                && let Some(type_id) = info.type_id()
                && let Some(component) = registry.get_type_data::<ReflectComponent>(type_id)
                && let Some(value) = component.reflect(entity)
            {
                collect_field_shapes(value.as_partial_reflect(), 0, &mut field_shapes, &registry);
            }
        }
    }
    let instance = entity
        .map(|entity| InstanceView::read(entity, &entities))
        .unwrap_or_default();
    let shown = Shown {
        instance,
        field_shapes,
        target: target.clone(),
        kinds: cards
            .iter()
            .filter_map(|(_, info, _)| info.type_id())
            .collect(),
        has_visibility: entity.is_some_and(|entity| entity.contains::<Visibility>()),
        entity: entity.map(|e| e.id()),
        cards: cards
            .iter()
            .map(|(id, info, _)| (*id, is_collapsed(info)))
            .collect(),
    };
    if last.as_ref() == Some(&shown) {
        return;
    }

    let mut scenes: Vec<Box<dyn Scene>> = Vec::new();
    match entity {
        None => scenes.push(Box::new(note("Nothing selected"))),
        Some(entity) => {
            scenes.push(header(entity, &shown));
            if cards.is_empty() && !filter.is_empty() {
                scenes.push(Box::new(note("No matching components")));
            }
            scenes.extend(cards.into_iter().map(|(_, info, title)| {
                card(
                    entity,
                    info,
                    title,
                    is_collapsed(info),
                    &registry,
                    (&target.entities, &shown.instance.own),
                    &extensions,
                )
            }));
            let member = entity.get::<InstanceMember>();
            if member.is_none_or(|member| member.owner.is_some()) {
                scenes.push(Box::new(bsn! {
                    Node { width: percent(100), padding: UiRect::axes(px(8), px(12)), justify_content: JustifyContent::Center, flex_shrink: 0.0 }
                    Children [
                        @wide_button(icons::PACKAGE_PLUS, "Add Component")
                        Node { max_width: px(230) }
                        on(open_add_component)
                    ]
                }));
            }
        }
    }
    commands
        .entity(*body)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {scenes} ] });
    *last = Some(shown);
}

/// The name of the object, whether it is shown, and the file that it is linked to.
fn header(entity: EntityRef, shown: &Shown) -> Box<dyn Scene> {
    let instance = &shown.instance;
    let member = entity.get::<InstanceMember>();
    let editable = member.is_none_or(|member| member.owner.is_some());
    let bind = |component, kind| {
        let mut binding = FieldBinding::new(entity.id(), component, String::new(), kind);
        let peers = shown.target.entities.iter().copied();
        binding
            .peers
            .extend(peers.filter(|&other| other != entity.id()));
        binding
    };
    let (icon, color) = instance.icon().unwrap_or_else(|| {
        let mut kinds = shown
            .kinds
            .iter()
            .filter_map(|id| component_icon(Some(*id)));
        (kinds.next().unwrap_or(icons::BOX), ink::C4C4)
    });
    let visible = shown.has_visibility.then(|| {
        let binding = bind(TypeId::of::<Visibility>(), FieldKind::Shown);
        let checkbox = bsn! {
            @FeathersCheckbox
            binding
            ControlName("Visible")
            on(bool_changed)
        };
        disabled_unless(editable, checkbox)
    });
    let name = text_field(None, bind(TypeId::of::<Name>(), FieldKind::Name), editable);
    let renamed = (instance.own.iter())
        .any(|target| target.component == Name::type_path())
        .then(|| mark(0.0));
    let linked = instance.controls();
    Box::new(bsn! {
        Node {
            width: percent(100), flex_shrink: 0.0, flex_direction: FlexDirection::Column,
            row_gap: px(7), padding: UiRect { left: px(10), right: px(6), top: px(8), bottom: px(9) },
        }
        Children [
            Node { column_gap: px(7), align_items: AlignItems::Center }
            Children [
                @icon_sq(icon, 18.0, color) Pickable::IGNORE
                --
                @{visible}
                --
                Node { flex_grow: 1.0, flex_basis: px(0), min_width: px(0) }
                Children [ @{name} ]
                --
                @target::lock_button(shown.target.locked)
            ]
            --
            {linked}
            --
            @{renamed}
        ]
    })
}

/// Marks what the instance overrides, at the left edge.
fn mark(left: f32) -> impl Scene {
    bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(left), top: px(0), bottom: px(0), width: px(2),
        }
        BackgroundColor(colors::INSTANCE)
        Pickable::IGNORE
    }
}

/// The icon of an object or a section. Most components have none of their own.
fn component_icon(component: Option<TypeId>) -> Option<&'static str> {
    let is = |types: &[TypeId]| component.is_some_and(|id| types.contains(&id));
    if is(&[TypeId::of::<Camera>()]) {
        Some(icons::VIDEO)
    } else if is(&[
        TypeId::of::<PointLight>(),
        TypeId::of::<SpotLight>(),
        TypeId::of::<DirectionalLight>(),
    ]) {
        Some(icons::LIGHTBULB)
    } else if is(&[TypeId::of::<Sprite>(), TypeId::of::<ImageNode>()]) {
        Some(icons::FILE_IMAGE)
    } else if is(&[TypeId::of::<Mesh3d>(), TypeId::of::<Mesh2d>()]) {
        Some(icons::SHAPES)
    } else {
        None
    }
}

/// A dim one-line message in place of the sections.
fn note(message: &'static str) -> impl Scene {
    bsn! {
        @text(message, 12.0, Weight::Regular, ink::DIM)
        Node { margin: UiRect::axes(px(10), px(8)), flex_shrink: 0.0 }
    }
}

#[derive(Component, Clone)]
struct ComponentMenuItem {
    entities: Arc<[Entity]>,
    type_id: TypeId,
    action: MenuAction,
}

#[derive(Clone, Copy)]
enum MenuAction {
    Change(ComponentAction),
    CopyValues,
    PasteValues,
}

/// A component copied from the Inspector.
#[derive(Resource)]
pub(super) struct CopiedComponent {
    type_id: TypeId,
    value: Box<dyn Reflect>,
}

#[derive(Component, Clone, Copy)]
struct CardActions {
    entity: Entity,
    type_id: TypeId,
}

fn component_menu_item(action: ComponentMenuItem, title: String) -> Box<dyn Scene> {
    Box::new(bsn! {
        @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
        Node { flex_shrink: 0.0 }
        action
        on(apply_component_action)
        on(scroll_to_focused_item)
    })
}

fn apply_component_action(
    event: On<Activate>,
    menu: Query<&ComponentMenuItem>,
    mut commands: Commands,
) {
    if let Ok(item) = menu.get(event.entity).cloned() {
        commands.queue(move |world: &mut World| match item.action {
            MenuAction::Change(action) => {
                action.commit(world, &item.entities, item.type_id);
            }
            MenuAction::CopyValues => {
                let field = SceneField {
                    entity: item.entities[0],
                    component: item.type_id,
                    path: String::new(),
                    map_keys: Vec::new(),
                };
                if let Some(value) = field.read_unchecked(world) {
                    let type_id = item.type_id;
                    world.insert_resource(CopiedComponent { type_id, value });
                }
            }
            MenuAction::PasteValues => {
                if let Some(copied) = world.remove_resource::<CopiedComponent>() {
                    replace_component(world, &item.entities, copied.type_id, &*copied.value);
                    world.insert_resource(copied);
                }
            }
        });
    }
}

type PopupRoot<'w, 's> =
    Single<'w, 's, (Entity, &'static ComputedNode, &'static UiGlobalTransform), With<DockRoot>>;

fn open_add_component(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let entities = world.resource::<Target>().entities.clone();
        add_component_to(world, &entities);
    });
}

/// Lets the user choose a component to add to every selected entity that lacks it.
pub(crate) fn pick_component(world: &mut World) {
    let entities = world.resource::<Selection>().entities().to_vec();
    add_component_to(world, &entities);
}

fn add_component_to(world: &mut World, entities: &[Entity]) {
    let targets: Vec<_> = entities
        .iter()
        .copied()
        .filter(|&entity| {
            let member = world.get::<InstanceMember>(entity);
            member.is_none_or(|member| member.owner.is_some())
        })
        .collect();
    if targets.is_empty() {
        return crate::dialog::message(world, "Add Component", "Select an entity first.");
    }
    let mut choices: Vec<_> = {
        let registry = world.resource::<AppTypeRegistry>().read();
        registry
            .iter()
            .filter(|registration| {
                registration.data::<ReflectResource>().is_none()
                    && !["bevy_editor::ui::", "bevy_feathers::", "bevy_ui_svg::"]
                        .iter()
                        .any(|prefix| registration.type_info().type_path().starts_with(prefix))
                    && registration.type_id() != TypeId::of::<InstanceOverrides>()
                    && targets.iter().any(|&entity| {
                        world.get_entity(entity).is_ok_and(|entity| {
                            ComponentAction::Add.available(entity, world.components(), registration)
                        })
                    })
            })
            .map(|registration| {
                let path = registration.type_info().type_path_table();
                let module = path.module_path().unwrap_or_default();
                // The project's own components are the most likely choice.
                let engine = module.starts_with("bevy_");
                (engine, path.short_path(), module, registration.type_id())
            })
            .collect()
    };
    choices.sort_unstable();
    let items = choices
        .iter()
        .map(|&(_, name, module, _)| super::picker::Item::new(name, module))
        .collect();
    super::picker::open(world, "Add a component", items, move |world, index| {
        ComponentAction::Add.commit(world, &targets, choices[index].3);
    });
}

fn open_card_actions(
    event: On<Activate>,
    buttons: Query<(&CardActions, &ComputedNode, &UiGlobalTransform)>,
    menu: CardMenu,
) {
    if let Ok((actions, node, transform)) = buttons.get(event.entity) {
        menu.open(*actions, anchor(node, transform));
    }
}

/// A right click on the header of a section opens its menu too.
fn open_card_menu(mut click: On<PointerClick>, headers: Query<&CardActions>, menu: CardMenu) {
    if click.button == PointerButton::Secondary
        && let Ok(actions) = headers.get(click.entity)
    {
        click.propagate(false);
        let cursor = click.pointer.position;
        menu.open(*actions, Rect::from_corners(cursor, cursor));
    }
}

#[derive(bevy::ecs::system::SystemParam)]
struct CardMenu<'w, 's> {
    root: PopupRoot<'w, 's>,
    menus: Query<'w, 's, Entity, With<PopupMenu>>,
    target: Res<'w, Target>,
    copied: Option<Res<'w, CopiedComponent>>,
    entities: Query<'w, 's, EntityRef<'static>, SceneFilter>,
    components: &'w Components,
    registry: Res<'w, AppTypeRegistry>,
    commands: Commands<'w, 's>,
}

impl CardMenu<'_, '_> {
    fn open(self, CardActions { entity, type_id }: CardActions, anchor: Rect) {
        let Self {
            root,
            menus,
            target,
            copied,
            entities,
            components,
            registry,
            mut commands,
        } = self;
        let registry = registry.read();
        let mut items = Vec::new();
        let targets: Arc<[Entity]> = if target.entities.contains(&entity) {
            target.entities.as_slice().into()
        } else {
            [entity].into()
        };
        let mut add = |entities: &Arc<[Entity]>, action, title: String| {
            items.push(component_menu_item(
                ComponentMenuItem {
                    entities: entities.clone(),
                    type_id,
                    action,
                },
                title,
            ));
        };
        add(
            &[entity].into(),
            MenuAction::CopyValues,
            "Copy Values".into(),
        );
        if copied.is_some_and(|copied| copied.type_id == type_id) {
            add(&targets, MenuAction::PasteValues, "Paste Values".into());
        }
        if let Some(registration) = registry.get(type_id) {
            for (action, title) in [
                (ComponentAction::Reset, "Reset"),
                (ComponentAction::Remove, "Remove"),
            ] {
                if targets.iter().any(|&target| {
                    entities
                        .get(target)
                        .is_ok_and(|target| action.available(target, components, registration))
                }) {
                    add(&targets, MenuAction::Change(action), title.to_owned());
                }
            }
        }
        if targets.len() == 1
            && let Ok(target) = entities.get(entity)
            && let Some(registration) = registry.get(type_id)
        {
            let name = registration.type_info().type_path();
            let mut own = InstanceView::read(target, &entities).own;
            own.retain(|target| target.component == name);
            if let Some(owner) = target
                .get::<InstanceMember>()
                .and_then(|member| member.owner)
                && !own.is_empty()
            {
                items.extend(InstanceView::menu_items(owner, own));
            }
        }
        show_component_menu(
            anchor,
            *root,
            &menus,
            items,
            "No component actions available",
            &mut commands,
        );
    }
}

/// The place of a button, for a menu below it.
fn anchor(node: &ComputedNode, transform: &UiGlobalTransform) -> Rect {
    Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    )
}

fn show_component_menu(
    anchor: Rect,
    root: (Entity, &ComputedNode, &UiGlobalTransform),
    menus: &Query<Entity, With<PopupMenu>>,
    mut items: Vec<Box<dyn Scene>>,
    empty: &'static str,
    commands: &mut Commands,
) {
    if items.is_empty() {
        items.push(Box::new(bsn! {
            @FeathersMenuItem { @caption: bsn! { @menu_caption(empty) Pickable::IGNORE } }
            InteractionDisabled
        }));
    }
    show_popup_menu("Component Menu", anchor, root, menus, items, commands);
}

// --- Sections ------------------------------------------------------------------------------------

/// Identifies the component type that the header of a section collapses.
#[derive(Component, Clone, Copy)]
struct CardToggle(TypeId);

impl Default for CardToggle {
    fn default() -> Self {
        Self(TypeId::of::<()>())
    }
}

/// One component's section: a header (click to collapse) and its fields.
fn card(
    entity: EntityRef,
    info: &ComponentInfo,
    title: String,
    collapsed: bool,
    registry: &TypeRegistry,
    (selection, overrides): (&[Entity], &[OverrideTarget]),
    extensions: &Extensions,
) -> Box<dyn Scene> {
    let type_id = info.type_id();
    let type_path = type_id
        .and_then(|type_id| registry.get(type_id))
        .map_or("", |registration| registration.type_info().type_path());
    let own = || {
        overrides
            .iter()
            .filter(|target| target.component == type_path)
    };
    let added = own().any(|target| target.kind == OverrideKind::AddedComponent);
    let changed: Vec<_> = own()
        .filter(|target| target.kind == OverrideKind::Value)
        .map(|target| target.field.clone())
        .collect();
    let reflected = type_id.and_then(|t| {
        let reflect = registry.get_type_data::<ReflectComponent>(t)?;
        Some((t, reflect.reflect(entity)?))
    });

    let member = entity.get::<InstanceMember>();
    let allow_overrides =
        selection.len() == 1 && member.is_some_and(|member| member.owner.is_some());
    let editable = member.is_none() || allow_overrides;

    let mut fields: Vec<Box<dyn Scene>> = match reflected {
        None => vec![Box::new(bsn! {
            @text("Not reflected", 11.0, Weight::Regular, ink::DIM)
        })],
        Some((t, value))
            if (selection.len() == 1 || t == TypeId::of::<GlobalTransform>())
                && extensions.field(t).is_some() =>
        {
            let context = FieldEditorContext {
                entity: entity.id(),
                component: t,
                editable: info.mutable()
                    && member.is_none()
                    && t != TypeId::of::<GlobalTransform>(),
            };
            vec![extensions.field(t).unwrap()(
                context,
                value.as_partial_reflect(),
            )]
        }
        Some((t, value)) => {
            let cx = FieldCx {
                entity: entity.id(),
                component: t,
                editable: info.mutable() && editable,
                override_only: allow_overrides,
                overrides: changed.clone(),
                registry,
                extensions,
                selection,
                map_keys: Vec::new(),
                indent: 0,
            };
            struct_fields(value.as_partial_reflect(), "", &cx, 0)
        }
    };

    let read_only_reason = match type_id {
        Some(t) if t == TypeId::of::<GlobalTransform>() => Some("Computed from the hierarchy"),
        _ if reflected.is_some() && !info.mutable() => Some("Immutable component"),
        _ => None,
    };
    if let Some(reason) = read_only_reason {
        fields.insert(
            0,
            Box::new(bsn! {
                @text(reason, 11.0, Weight::Regular, ink::DIM)
            }),
        );
    }

    let is_transform = type_id
        .is_some_and(|t| t == TypeId::of::<Transform>() || t == TypeId::of::<GlobalTransform>());
    let kind_icon = if is_transform {
        icons::MOVE_3D_SMALL
    } else {
        component_icon(type_id).unwrap_or(icons::BOX)
    };
    let chevron = if collapsed {
        icons::CHEVRON_RIGHT
    } else {
        icons::CHEVRON_DOWN
    };
    let toggle = CardToggle(type_id.unwrap_or(TypeId::of::<()>()));
    let target = type_id
        .filter(|_| editable || member.is_none())
        .map(|type_id| CardActions {
            entity: entity.id(),
            type_id,
        });
    let menu = target.map(|target| bsn! { target on(open_card_menu) });
    let actions = target.map(|target| {
        bsn! {
            Button
            Node {
                width: px(20), height: px(20), align_items: AlignItems::Center, flex_shrink: 0.0,
                justify_content: JustifyContent::Center, border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
            target
            on(open_card_actions)
            Children [ @icon_sq(icons::ELLIPSIS, 15.0, ink::C4C4) Pickable::IGNORE ]
        }
    });

    let badge = added.then_some(Badge::Added);
    let mut children: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
        Button
        Node {
            height: px(26),
            width: percent(100),
            padding: UiRect { left: px(8), right: px(6) },
            column_gap: px(6),
            align_items: AlignItems::Center,
        }
        BackgroundColor(colors::ITEM_BG)
        toggle
        @{menu}
        crate::ui::accessibility::KeyClicks
        on(toggle_card)
        Children [
            @icon_sq(chevron, 13.0, ink::C4C4)
            Pickable::IGNORE
            --
            @badged_icon(kind_icon, 14.0, ink::C4C4, badge)
            --
            Node { flex_grow: 1.0, flex_basis: px(0), min_width: px(0), overflow: Overflow::clip() }
            Pickable::IGNORE
            Children [
                @text(title, 12.0, Weight::SemiBold, ink::E6)
                Pickable::IGNORE
            ]
            --
            @{actions}
        ]
    })];
    if !collapsed {
        children.push(Box::new(bsn! {
            Node {
                width: percent(100),
                flex_direction: FlexDirection::Column,
                row_gap: px(3),
                padding: UiRect { left: px(PADDING), right: px(8), top: px(6), bottom: px(8) },
            }
            Children [ {fields} ]
        }));
    }
    if added || !changed.is_empty() {
        // An added component is marked as a whole, others at the title and at each changed field.
        let height = if added { percent(100) } else { px(26) };
        children.push(Box::new(bsn! {
            Node { position_type: PositionType::Absolute, left: px(0), top: px(0), width: px(2), height: height }
            BackgroundColor(colors::INSTANCE)
            Pickable::IGNORE
        }));
    }

    Box::new(bsn! {
        Node {
            width: percent(100),
            flex_shrink: 0.0,
            flex_direction: FlexDirection::Column,
            border: UiRect::top(px(1)),
        }
        BorderColor::all(colors::WINDOW_BG)
        Children [ {children} ]
    })
}

/// The space at the left of the fields of a section.
const PADDING: f32 = 14.0;

fn toggle_card(
    mut click: On<PointerClick>,
    toggles: Query<&CardToggle>,
    mut state: ResMut<InspectorState>,
) {
    let Ok(CardToggle(type_id)) = toggles.get(click.entity) else {
        return;
    };
    if click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    if !state.collapsed.remove(type_id) {
        state.collapsed.insert(*type_id);
    }
}

// --- Fields -----------------------------------------------------------------------------------

/// What fields are built for.
#[derive(Clone)]
struct FieldCx<'a> {
    entity: Entity,
    component: TypeId,
    editable: bool,
    override_only: bool,
    /// The paths of the fields that the instance overrides.
    overrides: Vec<String>,
    registry: &'a TypeRegistry,
    extensions: &'a Extensions,
    selection: &'a [Entity],
    map_keys: Vec<MapKey>,
    /// How many groups the fields are in.
    indent: u8,
}

impl FieldCx<'_> {
    /// For the members of a group. Without a caption of its own, they are not moved to the right.
    fn inside(&self, caption: Option<&Caption>) -> Self {
        let indent = self.indent + u8::from(caption.is_some());
        Self {
            indent,
            ..self.clone()
        }
    }
}

/// The entities whose fields the Inspector can show: those of the scene and the open asset file.
type FieldFilter = Or<(SceneFilter, With<OpenAsset>)>;

/// Ties a field widget to a value in the world: `path` inside the `component` of `entity`.
#[derive(Component, Clone)]
pub(super) struct FieldBinding {
    entity: Entity,
    peers: Vec<Entity>,
    component: TypeId,
    /// A reflection path such as `.translation.x`; empty for the component itself.
    path: String,
    map_keys: Vec<MapKey>,
    kind: FieldKind,
}

impl Default for FieldBinding {
    fn default() -> Self {
        Self::new(
            Entity::PLACEHOLDER,
            TypeId::of::<()>(),
            String::new(),
            FieldKind::ReadOnly,
        )
    }
}

impl FieldBinding {
    fn new(entity: Entity, component: TypeId, path: String, kind: FieldKind) -> Self {
        Self {
            entity,
            peers: Vec::new(),
            component,
            path,
            map_keys: Vec::new(),
            kind,
        }
    }
}

/// How a field shows and edits its value.
#[derive(Clone, Copy, PartialEq, Debug)]
enum FieldKind {
    Number(NumberKind),
    /// One Euler angle (XYZ order, in degrees) of a `Quat`.
    EulerAxis(usize),
    Bool,
    Text,
    /// The `Name` component.
    Name,
    /// Whether a `Visibility` is not `Hidden`.
    Shown,
    /// One axis of the translation (`part` 0), Euler rotation in degrees (1) or scale (2) of a
    /// `GlobalTransform`.
    GlobalPart {
        part: usize,
        axis: usize,
    },
    Enum,
    Asset,
    Color,
    /// An `Entity` or an `Option<Entity>`.
    Entity,
    CollectionKey,
    /// Shown by an extension, see [`value_editor`].
    Custom,
    ReadOnly,
}

/// The Rust number type behind a number field.
#[derive(Clone, Copy, PartialEq, Debug)]
enum NumberKind {
    F32,
    F64,
    I8,
    I16,
    I32,
    I64,
    Isize,
    U8,
    U16,
    U32,
    U64,
    Usize,
}

/// Runs `$body` with `$t` bound to the integer type of each integer [`NumberKind`].
macro_rules! for_int_kind {
    ($kind:expr, $t:ident => $body:expr, $other:expr) => {
        match $kind {
            NumberKind::I8 => {
                type $t = i8;
                $body
            }
            NumberKind::I16 => {
                type $t = i16;
                $body
            }
            NumberKind::I32 => {
                type $t = i32;
                $body
            }
            NumberKind::I64 => {
                type $t = i64;
                $body
            }
            NumberKind::Isize => {
                type $t = isize;
                $body
            }
            NumberKind::U8 => {
                type $t = u8;
                $body
            }
            NumberKind::U16 => {
                type $t = u16;
                $body
            }
            NumberKind::U32 => {
                type $t = u32;
                $body
            }
            NumberKind::U64 => {
                type $t = u64;
                $body
            }
            NumberKind::Usize => {
                type $t = usize;
                $body
            }
            NumberKind::F32 | NumberKind::F64 => $other,
        }
    };
}

impl NumberKind {
    const ALL: [NumberKind; 12] = [
        NumberKind::F32,
        NumberKind::F64,
        NumberKind::I8,
        NumberKind::I16,
        NumberKind::I32,
        NumberKind::I64,
        NumberKind::Isize,
        NumberKind::U8,
        NumberKind::U16,
        NumberKind::U32,
        NumberKind::U64,
        NumberKind::Usize,
    ];

    /// The kind of number `value` is, if it is one.
    fn of(value: &dyn PartialReflect) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|kind| kind.read(value).is_some())
    }

    /// The value as a number input value: `f32`/`f64` stay as they are, integers become `i64`.
    #[allow(
        clippy::unnecessary_fallible_conversions,
        clippy::useless_conversion,
        reason = "one macro body covers every integer type; only u64/usize can overflow i64"
    )]
    fn read(self, value: &dyn PartialReflect) -> Option<NumberInputValue> {
        match self {
            NumberKind::F32 => value
                .try_downcast_ref::<f32>()
                .map(|v| NumberInputValue::F32(*v)),
            NumberKind::F64 => value
                .try_downcast_ref::<f64>()
                .map(|v| NumberInputValue::F64(*v)),
            kind => for_int_kind!(kind, T => value
                .try_downcast_ref::<T>()
                .map(|v| NumberInputValue::I64(i64::try_from(*v).unwrap_or(i64::MAX))), None),
        }
    }

    /// Stores `input` into `target`, clamping integers into the target type's range.
    fn write(self, target: &mut dyn PartialReflect, input: NumberInputValue) {
        let number = match input {
            NumberInputValue::F32(v) => f64::from(v),
            NumberInputValue::F64(v) => v,
            NumberInputValue::I32(v) => f64::from(v),
            NumberInputValue::I64(v) => v as f64,
        };
        match self {
            NumberKind::F32 => {
                if let Some(v) = target.try_downcast_mut::<f32>() {
                    *v = number as f32;
                }
            }
            NumberKind::F64 => {
                if let Some(v) = target.try_downcast_mut::<f64>() {
                    *v = number;
                }
            }
            kind => for_int_kind!(kind, T => {
                if let Some(v) = target.try_downcast_mut::<T>() {
                    // `as` from a float saturates at the type's bounds.
                    *v = number.round() as T;
                }
            }, ()),
        }
    }
}

/// Converts `snake_case` field names to "Title Case" captions.
fn caption(name: &str) -> String {
    name.split('_')
        .filter(|word| !word.is_empty())
        .map(|word| {
            let mut chars = word.chars();
            chars.next().map_or_else(String::new, |first| {
                first.to_uppercase().chain(chars).collect()
            })
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Fields for the members of a struct, tuple struct or tuple; one read-only field otherwise.
fn struct_fields(
    value: &dyn PartialReflect,
    path: &str,
    cx: &FieldCx<'_>,
    depth: usize,
) -> Vec<Box<dyn Scene>> {
    let members: Vec<(String, &dyn PartialReflect)> = match value.reflect_ref() {
        ReflectRef::Struct(s) => (0..s.field_len())
            .filter_map(|i| Some((s.name_at(i)?.to_owned(), s.field_at(i)?)))
            .collect(),
        ReflectRef::TupleStruct(s) => (0..s.field_len())
            .filter_map(|i| Some((i.to_string(), s.field(i)?)))
            .collect(),
        ReflectRef::Tuple(t) => (0..t.field_len())
            .filter_map(|i| Some((i.to_string(), t.field(i)?)))
            .collect(),
        _ => return vec![field(None, value, path.to_owned(), cx, depth)],
    };
    if members.is_empty() {
        return vec![Box::new(bsn! {
            @text("No fields", 11.0, Weight::Regular, ink::DIM)
        })];
    }
    // A lone tuple field ("0") needs no caption.
    let lone_index = members.len() == 1 && members[0].0 == "0";
    members
        .into_iter()
        .map(|(name, member)| {
            field(
                (!lone_index).then(|| caption(&name)),
                member,
                format!("{path}.{name}"),
                cx,
                depth,
            )
        })
        .collect()
}

fn read_color(value: &dyn PartialReflect) -> Option<Color> {
    if let Some(color) = value.try_downcast_ref::<Color>() {
        return Some(*color);
    }
    if let Some(color) = value.try_downcast_ref::<LinearRgba>() {
        return Some((*color).into());
    }
    value
        .try_downcast_ref::<Srgba>()
        .map(|color| (*color).into())
}

/// Keeps the color space of the old value.
fn write_color(target: &mut dyn PartialReflect, new: Color) {
    if let Some(color) = target.try_downcast_mut::<Color>() {
        *color = match color {
            Color::Srgba(_) => Color::Srgba(new.into()),
            Color::LinearRgba(_) => Color::LinearRgba(new.into()),
            Color::Hsla(_) => Color::Hsla(new.into()),
            Color::Hsva(_) => Color::Hsva(new.into()),
            Color::Hwba(_) => Color::Hwba(new.into()),
            Color::Laba(_) => Color::Laba(new.into()),
            Color::Lcha(_) => Color::Lcha(new.into()),
            Color::Oklaba(_) => Color::Oklaba(new.into()),
            Color::Oklcha(_) => Color::Oklcha(new.into()),
            Color::Xyza(_) => Color::Xyza(new.into()),
            Color::Okhsla(_) => Color::Okhsla(new.into()),
            Color::Okhsva(_) => Color::Okhsva(new.into()),
            Color::Okhwba(_) => Color::Okhwba(new.into()),
        };
    } else if let Some(color) = target.try_downcast_mut::<LinearRgba>() {
        *color = new.into();
    } else if let Some(color) = target.try_downcast_mut::<Srgba>() {
        *color = new.into();
    }
}

fn color_field(
    caption: Option<Caption>,
    binding: FieldBinding,
    color: Color,
    editable: bool,
) -> Box<dyn Scene> {
    let mixed = vec![binding.clone()];
    let input = bsn! {
        @FeathersColorInput
        ColorInputValue(color)
        binding
        on(color_changed)
    };
    captioned(
        caption,
        with_mixed_values(disabled_unless(editable, input), mixed),
    )
}

fn color_changed(
    change: On<ValueChange<Color>>,
    fields: Query<&FieldBinding>,
    mut commands: Commands,
) {
    let Ok(binding) = fields.get(change.source) else {
        return;
    };
    let color = change.value;
    write_field(
        &mut commands,
        binding,
        change.source,
        change.is_final,
        move |target| write_color(target, color),
    );
    commands
        .entity(change.source)
        .insert(ColorInputValue(color));
}

fn is_entity(value: &dyn PartialReflect) -> bool {
    value.try_downcast_ref::<Entity>().is_some()
        || value.try_downcast_ref::<Option<Entity>>().is_some()
}

/// The entity a field refers to.
fn read_entity(value: &dyn PartialReflect) -> Option<Entity> {
    match value.try_downcast_ref::<Option<Entity>>() {
        Some(entity) => *entity,
        None => value.try_downcast_ref::<Entity>().copied(),
    }
}

fn write_entity(target: &mut dyn PartialReflect, entity: Option<Entity>) {
    if let Some(target) = target.try_downcast_mut::<Option<Entity>>() {
        *target = entity;
    } else if let (Some(target), Some(entity)) = (target.try_downcast_mut::<Entity>(), entity) {
        *target = entity;
    }
}

fn open_entity_choices(event: On<Activate>, fields: Query<&FieldBinding>, mut commands: Commands) {
    if let Ok(binding) = fields.get(event.entity).cloned()
        && binding.kind == FieldKind::Entity
    {
        commands.queue(move |world: &mut World| pick_entity(world, binding));
    }
}

/// Lets the user choose the entity a field refers to.
fn pick_entity(world: &mut World, binding: FieldBinding) {
    let optional = SceneField {
        entity: binding.entity,
        component: binding.component,
        path: binding.path.clone(),
        map_keys: binding.map_keys.clone(),
    }
    .read_unchecked(world)
    .is_some_and(|value| value.is::<Option<Entity>>());
    let mut choices: Vec<_> = world
        .query_filtered::<(Entity, Option<&Name>, Option<&ChildOf>), SceneFilter>()
        .iter(world)
        .map(|(entity, name, parent)| {
            let title = name.map_or_else(|| format!("Entity {entity}"), ToString::to_string);
            let parent = parent
                .and_then(|parent| world.get::<Name>(parent.parent()))
                .map_or_else(String::new, |name| format!("in {name}"));
            (title, parent, Some(entity))
        })
        .collect();
    choices.sort();
    if optional {
        choices.insert(0, ("None".into(), String::new(), None));
    }
    let items = choices
        .iter()
        .map(|(title, parent, _)| super::picker::Item::new(title, parent))
        .collect();
    super::picker::open(world, "Choose an entity", items, move |world, index| {
        let chosen = choices[index].2;
        let mut commands = world.commands();
        write_field(
            &mut commands,
            &binding,
            Entity::PLACEHOLDER,
            true,
            move |target| {
                write_entity(target, chosen);
            },
        );
        world.flush();
    });
}

/// The widget for one value, marked if the instance overrides it.
fn field(
    caption: Option<String>,
    value: &dyn PartialReflect,
    path: String,
    cx: &FieldCx<'_>,
    depth: usize,
) -> Box<dyn Scene> {
    let overridden = cx.map_keys.is_empty() && cx.overrides.iter().any(|field| meets(field, &path));
    let caption = caption.map(|text| Caption {
        text,
        overridden,
        indent: cx.indent,
    });
    let content = field_widget(caption, value, path, cx, depth);
    if !overridden {
        return content;
    }
    Box::new(bsn! {
        Node { flex_direction: FlexDirection::Column, width: percent(100), flex_shrink: 0.0 }
        Children [
            @{content}
            --
            @mark(-PADDING)
        ]
    })
}

/// Whether one of the two paths is the other one or a part of it.
fn meets(a: &str, b: &str) -> bool {
    let inside = |part: &str, whole: &str| {
        part.strip_prefix(whole)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    };
    inside(a, b) || inside(b, a)
}

/// The caption of a field.
struct Caption {
    text: String,
    /// The instance has another value than the file.
    overridden: bool,
    indent: u8,
}

impl From<String> for Caption {
    fn from(text: String) -> Self {
        Self {
            text,
            overridden: false,
            indent: 0,
        }
    }
}

fn field_widget(
    caption: Option<Caption>,
    value: &dyn PartialReflect,
    path: String,
    cx: &FieldCx<'_>,
    depth: usize,
) -> Box<dyn Scene> {
    let bind = |path: String, kind| {
        let mut binding = FieldBinding::new(cx.entity, cx.component, path, kind);
        binding.map_keys.clone_from(&cx.map_keys);
        if matches!(
            kind,
            FieldKind::Text
                | FieldKind::Bool
                | FieldKind::Number(_)
                | FieldKind::EulerAxis(_)
                | FieldKind::Asset
                | FieldKind::Color
                | FieldKind::Entity
                | FieldKind::Enum
                | FieldKind::Custom
        ) {
            binding.peers.extend(
                cx.selection
                    .iter()
                    .copied()
                    .filter(|&entity| entity != cx.entity),
            );
        }
        binding
    };

    let editable = cx.editable && (!cx.override_only || supports_override(value, cx.registry));
    if let Some(id) = value.try_as_reflect().map(|value| value.as_any().type_id())
        && cx.extensions.value(id).is_some()
    {
        return value_editor::field(caption, id, bind(path, FieldKind::Custom), editable);
    }
    if editable && let Some(asset) = AssetField::read(value, cx.registry) {
        return choice_field(
            caption,
            bind(path, FieldKind::Asset),
            short_asset(&asset.label()).to_owned(),
        );
    }

    if let Some(color) = read_color(value) {
        return color_field(caption, bind(path, FieldKind::Color), color, editable);
    }
    if is_entity(value) {
        let binding = bind(path, FieldKind::Entity);
        return if editable {
            choice_field(caption, binding, String::new())
        } else {
            read_only_field(caption, binding)
        };
    }

    let vector_axes = if value.try_downcast_ref::<Vec2>().is_some() {
        2
    } else if value.try_downcast_ref::<Vec3>().is_some()
        || value.try_downcast_ref::<Vec3A>().is_some()
    {
        3
    } else if value.try_downcast_ref::<Vec4>().is_some() {
        4
    } else {
        0
    };
    if vector_axes > 0 {
        let axes = ["x", "y", "z", "w"][..vector_axes]
            .iter()
            .map(|axis| bind(format!("{path}.{axis}"), FieldKind::Number(NumberKind::F32)))
            .collect();
        return vector_field(caption, axes, editable);
    }
    if value.try_downcast_ref::<Quat>().is_some() {
        let axes = (0..3)
            .map(|axis| bind(path.clone(), FieldKind::EulerAxis(axis)))
            .collect();
        return vector_field(caption, axes, editable);
    }
    if let Some(kind) = NumberKind::of(value) {
        return number_field(caption, bind(path, FieldKind::Number(kind)), editable);
    }
    if value.try_downcast_ref::<bool>().is_some() {
        return bool_field(caption, bind(path, FieldKind::Bool), editable);
    }
    if value.try_downcast_ref::<String>().is_some() {
        return text_field(caption, bind(path, FieldKind::Text), editable);
    }

    let inner = cx.inside(caption.as_ref());
    match value.reflect_ref() {
        ReflectRef::Enum(variant) => {
            let picker = if editable {
                choice_field(
                    None,
                    bind(path.clone(), FieldKind::Enum),
                    variant.variant_name().to_owned(),
                )
            } else {
                read_only_field(None, bind(path.clone(), FieldKind::ReadOnly))
            };
            let mut fields = Vec::new();
            if depth < MAX_DEPTH {
                fields.extend(variant.iter_fields().enumerate().map(|(index, member)| {
                    let name = member
                        .name()
                        .map_or_else(|| index.to_string(), str::to_owned);
                    field(
                        Some(self::caption(&name)),
                        member.value(),
                        format!("{path}.{name}"),
                        &inner,
                        depth + 1,
                    )
                }));
            }
            return field_group(caption, Some(picker), fields);
        }
        ReflectRef::List(list) if depth < MAX_DEPTH => {
            let binding = bind(path.clone(), FieldKind::ReadOnly);
            let can_edit = editable
                && cx.selection.len() == 1
                && value.reflect_partial_eq(value) == Some(true);
            let mut head = read_only_field(None, binding.clone());
            let mut fields: Vec<Box<dyn Scene>> = Vec::new();
            if can_edit {
                let control = list_control(&binding, ListAction::Append, list.len());
                let has_default = list_item_default(list, cx.registry).is_some();
                let add = bsn! { @small_button(icons::PLUS, "Add item") control on(edit_list) };
                head = with_buttons(head, vec![disabled_unless(has_default, add)]);
                if !has_default {
                    fields.push(Box::new(hint("No default for item type")));
                }
            }
            for (index, item) in list.iter().enumerate() {
                let mut item = collection_item(index, item, &path, &inner, depth);
                if can_edit {
                    let control = list_control(&binding, ListAction::Remove(index), list.len());
                    let remove = bsn! {
                        @small_button(icons::MINUS, "Remove item")
                        control
                        on(edit_list)
                    };
                    item = with_buttons(item, vec![Box::new(remove)]);
                }
                fields.push(item);
            }
            return field_group(caption, Some(head), fields);
        }
        ReflectRef::Map(_) | ReflectRef::Set(_) if editable && cx.selection.len() == 1 => {
            let binding = bind(path.clone(), FieldKind::ReadOnly);
            let mut fields: Vec<Box<dyn Scene>> = Vec::new();
            if let Some((key, member)) = entry_types(value)
                && cx.registry.get(key).is_some()
                && member.is_none_or(|ty| {
                    cx.registry
                        .get_type_data::<bevy::reflect::std_traits::ReflectDefault>(ty)
                        .is_some()
                })
            {
                let title = match (member.is_some(), key == TypeId::of::<String>()) {
                    (true, true) => "Type key and press Enter",
                    (true, false) => "Type key as RON and press Enter",
                    (false, true) => "Type member and press Enter",
                    (false, false) => "Type member as RON and press Enter",
                };
                let key = bind(path.clone(), FieldKind::CollectionKey);
                let input = bsn! {
                    @FeathersTextInputContainer
                    Node { height: px(22), width: percent(100), flex_grow: 0.0 }
                    Children [
                        @FeathersTextInput
                        @text_input_placeholder(title)
                        key
                        on(text_keys)
                    ]
                };
                let caption = Caption {
                    text: "New".into(),
                    overridden: false,
                    indent: inner.indent,
                };
                fields.push(captioned(Some(caption), Box::new(input)));
            }
            let picker = EntryPicker(binding.clone());
            let add_picker = picker.clone();
            let has_defaults = entry_defaults(value, cx.registry).is_some();
            let remove = bsn! {
                @small_button(icons::MINUS, "Remove entry")
                picker
                on(open_entry_choices)
            };
            let add = bsn! {
                @small_button(icons::PLUS, "Add default entry")
                add_picker
                on(insert_default_entry)
            };
            let buttons = vec![Box::new(remove) as _, disabled_unless(has_defaults, add)];
            let head = with_buttons(read_only_field(None, binding), buttons);
            if !has_defaults {
                fields.push(Box::new(hint("Entry type lacks a default")));
            }
            if depth < MAX_DEPTH
                && let ReflectRef::Map(map) = value.reflect_ref()
            {
                let mut entries = Vec::new();
                for (key, value) in map.iter() {
                    let title = format!("{key:?}");
                    if let Some(key) = editable_map_key(key, &path, cx.registry) {
                        let mut entry = FieldCx {
                            overrides: Vec::new(),
                            ..inner.clone()
                        };
                        entry.map_keys.push(key);
                        entries.push((
                            title.clone(),
                            field(Some(title), value, String::new(), &entry, depth + 1),
                        ));
                    }
                }
                entries.sort_by(|a, b| a.0.cmp(&b.0));
                fields.extend(entries.into_iter().map(|(_, scene)| scene));
            }
            return field_group(caption, Some(head), fields);
        }

        ReflectRef::Array(array) if depth < MAX_DEPTH => {
            let head = read_only_field(None, bind(path.clone(), FieldKind::ReadOnly));
            let items = array.iter().enumerate();
            let items = items.map(|(i, item)| collection_item(i, item, &path, &inner, depth));
            return field_group(caption, Some(head), items.collect());
        }
        _ => {}
    }

    let nested = matches!(
        value.reflect_ref(),
        ReflectRef::Struct(_) | ReflectRef::TupleStruct(_) | ReflectRef::Tuple(_)
    );
    if nested && depth < MAX_DEPTH {
        // A newtype shows its single field in place.
        if let ReflectRef::TupleStruct(s) = value.reflect_ref()
            && s.field_len() == 1
            && let Some(inner) = s.field(0)
        {
            return field_widget(caption, inner, format!("{path}.0"), cx, depth + 1);
        }
        let members = struct_fields(value, &path, &inner, depth + 1);
        return field_group(caption, None, members);
    }
    let reason = match value.reflect_ref() {
        ReflectRef::Map(_) | ReflectRef::Set(_) => "Collection editing unavailable",
        _ if nested
            || matches!(
                value.reflect_ref(),
                ReflectRef::List(_) | ReflectRef::Array(_)
            ) =>
        {
            "Inspector nesting limit reached"
        }
        _ => "No editor for this type",
    };
    captioned(
        caption,
        Box::new(bsn! {
            Node { flex_direction: FlexDirection::Column, row_gap: px(2) }
            Children [
                @{read_only_field(None, bind(path, FieldKind::ReadOnly))}
                --
                @text(reason, 11.0, Weight::Regular, ink::DIM)
            ]
        }),
    )
}

fn editable_map_key(
    key: &dyn PartialReflect,
    path: &str,
    registry: &TypeRegistry,
) -> Option<MapKey> {
    let key = clone_value(key, registry)?;
    (key.reflect_partial_eq(key.as_ref().as_partial_reflect()) == Some(true)).then(|| MapKey {
        path: path.to_owned(),
        key: key.into(),
    })
}

#[derive(Component, Clone)]
struct ListControl {
    binding: FieldBinding,
    action: ListAction,
    expected_len: usize,
}

fn list_control(binding: &FieldBinding, action: ListAction, expected_len: usize) -> ListControl {
    ListControl {
        binding: binding.clone(),
        action,
        expected_len,
    }
}

fn edit_list(event: On<Activate>, controls: Query<&ListControl>, mut commands: Commands) {
    let Ok(control) = controls.get(event.entity) else {
        return;
    };
    let field = SceneField {
        entity: control.binding.entity,
        component: control.binding.component,
        path: control.binding.path.clone(),
        map_keys: control.binding.map_keys.clone(),
    };
    let source = event.entity;
    let (action, expected_len) = (control.action, control.expected_len);
    commands.queue(move |world: &mut World| action.apply(field, world, source, expected_len));
}

fn collection_item(
    index: usize,
    item: &dyn PartialReflect,
    path: &str,
    cx: &FieldCx<'_>,
    depth: usize,
) -> Box<dyn Scene> {
    field(
        Some(format!("[{index}]")),
        item,
        format!("{path}[{index}]"),
        cx,
        depth + 1,
    )
}

/// Members below their caption. `head` is at the right of the caption.
fn field_group(
    caption: Option<Caption>,
    head: Option<Box<dyn Scene>>,
    mut members: Vec<Box<dyn Scene>>,
) -> Box<dyn Scene> {
    if caption.is_some() || head.is_some() {
        let head = head.unwrap_or_else(|| Box::new(bsn! { Node {} }));
        members.insert(0, captioned(caption, head));
    }
    Box::new(bsn! {
        Node { flex_direction: FlexDirection::Column, row_gap: px(3), width: percent(100), flex_shrink: 0.0 }
        Children [ {members} ]
    })
}

/// A dim remark between the fields.
fn hint(message: &'static str) -> impl Scene {
    bsn! {
        @text(message, 11.0, Weight::Regular, ink::DIM)
        TextLayout { linebreak: LineBreak::WordBoundary }
    }
}

/// A button of the size of an icon, at the right of a field. Screen readers read its name.
fn small_button(path: &'static str, name: &'static str) -> impl Scene {
    // The file with the minus has the height of the line only.
    let size = match path {
        icons::MINUS => Vec2::new(9.0, 1.0),
        _ => Vec2::splat(18.0),
    };
    bsn! {
        Button
        ControlName(name)
        Node {
            width: px(20), height: px(22), flex_shrink: 0.0, align_items: AlignItems::Center,
            justify_content: JustifyContent::Center, border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor(Color::NONE)
        HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
        Children [ @icon(path, size.x, size.y, ink::C4C4) Pickable::IGNORE ]
    }
}

fn with_buttons(content: Box<dyn Scene>, buttons: Vec<Box<dyn Scene>>) -> Box<dyn Scene> {
    Box::new(bsn! {
        Node { width: percent(100), column_gap: px(2), flex_shrink: 0.0 }
        Children [
            Node { flex_grow: 1.0, flex_basis: px(0), min_width: px(0), flex_direction: FlexDirection::Column }
            Children [ @{content} ]
            --
            {buttons}
        ]
    })
}

/// The part of the width that captions take.
const CAPTION_WIDTH: f32 = 34.0;

/// `content` at the right of an optional caption.
fn captioned(caption: Option<Caption>, content: Box<dyn Scene>) -> Box<dyn Scene> {
    let Some(caption) = caption else {
        return content;
    };
    let (weight, color) = if caption.overridden {
        (Weight::Bold, ink::F2F2)
    } else {
        (Weight::Regular, ink::C8C8)
    };
    let indent = f32::from(caption.indent) * 12.0;
    Box::new(bsn! {
        Node { width: percent(100), column_gap: px(6), flex_shrink: 0.0 }
        Children [
            Node {
                width: percent(CAPTION_WIDTH), min_height: px(22), flex_shrink: 0.0,
                padding: UiRect::left(px(indent)), align_items: AlignItems::Center,
            }
            Children [
                @text(caption.text, 11.0, weight, color)
                TextLayout { linebreak: LineBreak::WordOrCharacter }
            ]
            --
            Node {
                flex_grow: 1.0, flex_basis: px(0), min_width: px(0), min_height: px(22),
                flex_direction: FlexDirection::Column, justify_content: JustifyContent::Center,
            }
            Children [ @{content} ]
        ]
    })
}

/// Adds [`InteractionDisabled`] to `scene` unless `editable`.
fn disabled_unless(editable: bool, scene: impl Scene) -> Box<dyn Scene> {
    if editable {
        Box::new(scene)
    } else {
        Box::new(bsn! { @{scene} InteractionDisabled })
    }
}

#[derive(Component, Clone)]
pub(super) struct MixedValues(Vec<FieldBinding>);

fn with_mixed_values(content: Box<dyn Scene>, fields: Vec<FieldBinding>) -> Box<dyn Scene> {
    if fields.iter().all(|field| field.peers.is_empty()) {
        return content;
    }
    let mixed = MixedValues(fields);
    Box::new(bsn! {
        Node { flex_direction: FlexDirection::Column, width: percent(100) }
        Children [
            @{content}
            --
            @text("Mixed values", 10.0, Weight::Regular, ink::DIM)
            Node { display: Display::None }
            mixed
        ]
    })
}

#[expect(
    clippy::type_complexity,
    reason = "disjoint inspector and scene access"
)]
pub(super) fn refresh_mixed_values(
    indicators: Query<(Entity, &MixedValues)>,
    mut widgets: ParamSet<(Query<EntityRef, FieldFilter>, Query<(&mut Node, &mut Text)>)>,
    registry: Res<AppTypeRegistry>,
) {
    let registry = registry.read();
    for (indicator, bindings) in &indicators {
        let scene = widgets.p0();
        let mut mixed = false;
        let mut unavailable = false;
        for binding in &bindings.0 {
            let primary = read_value(&scene, &registry, binding);
            let mut peer = binding.clone();
            for &entity in &binding.peers {
                peer.entity = entity;
                let value = read_value(&scene, &registry, &peer);
                unavailable |= value.is_none();
                mixed |= value != primary;
            }
        }
        let display = if mixed || unavailable {
            Display::Flex
        } else {
            Display::None
        };
        let mut indicators = widgets.p1();
        let Ok((mut node, mut label)) = indicators.get_mut(indicator) else {
            continue;
        };
        if node.display != display {
            node.display = display;
        }
        let status = if unavailable {
            "Field unavailable on part of selection"
        } else {
            "Mixed values"
        };
        if label.0 != status {
            status.clone_into(&mut label.0);
        }
    }
}

fn number_field(caption: Option<Caption>, binding: FieldBinding, editable: bool) -> Box<dyn Scene> {
    let mixed = vec![binding.clone()];
    let input = bsn! {
        @FeathersNumberInput
        Node { width: percent(100), height: px(22) }
        binding
        on(number_changed_f32)
        on(number_changed_f64)
        on(number_changed_i64)
    };
    captioned(
        caption,
        with_mixed_values(disabled_unless(editable, input), mixed),
    )
}

/// A row of number inputs with colored X/Y/Z/W sigils.
fn vector_field(
    caption: Option<Caption>,
    axes: Vec<FieldBinding>,
    editable: bool,
) -> Box<dyn Scene> {
    let sigils: [(&'static str, ThemeToken, Color); 4] = [
        ("X", feathers_tokens::TEXT_INPUT_X_AXIS, palette::X_AXIS),
        ("Y", feathers_tokens::TEXT_INPUT_Y_AXIS, palette::Y_AXIS),
        ("Z", feathers_tokens::TEXT_INPUT_Z_AXIS, palette::Z_AXIS),
        ("W", feathers_tokens::TEXT_INPUT_LABEL_BG, ink::DIM),
    ];
    let mixed = axes.clone();
    let inputs: Vec<Box<dyn Scene>> = axes
        .into_iter()
        .zip(sigils)
        .map(|(binding, (label, sigil, color))| {
            let input = bsn! {
                @FeathersNumberInput {
                    @sigil_color: sigil,
                    @label_text: label,
                }
                Node {
                    flex_grow: 1.0,
                    flex_basis: px(0),
                    min_width: px(0),
                    height: px(22),
                    border: UiRect::left(px(2)),
                }
                BorderColor::all(color)
                binding
                on(number_changed_f32)
                on(number_changed_f64)
                on(number_changed_i64)
            };
            disabled_unless(editable, input)
        })
        .collect();
    captioned(
        caption,
        with_mixed_values(
            Box::new(bsn! {
                Node { width: percent(100), column_gap: px(4) }
                Children [ {inputs} ]
            }),
            mixed,
        ),
    )
}

fn bool_field(caption: Option<Caption>, binding: FieldBinding, editable: bool) -> Box<dyn Scene> {
    let mixed = vec![binding.clone()];
    let checkbox = disabled_unless(
        editable,
        bsn! {
            @FeathersCheckbox
            binding
            on(bool_changed)
        },
    );
    captioned(caption, with_mixed_values(checkbox, mixed))
}

fn text_field(caption: Option<Caption>, binding: FieldBinding, editable: bool) -> Box<dyn Scene> {
    let mixed = vec![binding.clone()];
    let name = (binding.kind == FieldKind::Name).then_some(bsn! { ControlName("Name") });
    let input = disabled_unless(
        editable,
        bsn! {
            @FeathersTextInput
            @{name}
            binding
            on(text_keys)
            on(text_focus_lost)
        },
    );
    captioned(
        caption,
        with_mixed_values(
            Box::new(bsn! {
                @FeathersTextInputContainer
                Node {
                    height: px(22),
                    width: percent(100),
                    flex_grow: 0.0,
                    padding: UiRect::horizontal(px(6)),
                }
                Children [ @{input} ]
            }),
            mixed,
        ),
    )
}

#[derive(Component, Clone)]
struct EnumChoice {
    binding: FieldBinding,
    index: usize,
}

fn choice_field(
    caption: Option<Caption>,
    binding: FieldBinding,
    current: String,
) -> Box<dyn Scene> {
    let mixed = vec![binding.clone()];
    captioned(
        caption,
        with_mixed_values(
            Box::new(bsn! {
                Button
                Node {
                    width: percent(100),
                    height: px(22),
                    padding: UiRect::horizontal(px(5)),
                    align_items: AlignItems::Center,
                    justify_content: JustifyContent::SpaceBetween,
                    border_radius: BorderRadius::all(px(3)),
                    overflow: Overflow::clip(),
                }
                BackgroundColor(colors::ITEM_BG)
                binding
                on(open_enum_choices)
                on(open_asset_choices)
                on(open_entity_choices)
                on(drop_on_field)
                Children [
                    @text(current, 11.0, Weight::Regular, ink::DCDC)
                    Node { min_width: px(0) }
                    Pickable::IGNORE
                    --
                    // Covers the end of a long text.
                    Node {
                        position_type: PositionType::Absolute, right: px(0), top: px(0), bottom: px(0),
                        width: px(18), align_items: AlignItems::Center,
                    }
                    BackgroundColor(colors::ITEM_BG)
                    Pickable::IGNORE
                    Children [ @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::C4C4) Pickable::IGNORE ]
                ]
            }),
            mixed,
        ),
    )
}

fn open_enum_choices(
    event: On<Activate>,
    buttons: Query<(&FieldBinding, &ComputedNode, &UiGlobalTransform)>,
    root: PopupRoot,
    menus: Query<Entity, With<PopupMenu>>,
    entities: Query<EntityRef, FieldFilter>,
    registry: Res<AppTypeRegistry>,
    mut commands: Commands,
) {
    let Ok((binding, node, transform)) = buttons.get(event.entity) else {
        return;
    };
    if binding.kind != FieldKind::Enum {
        return;
    }
    let registry = registry.read();
    let Some(value) = entities
        .get(binding.entity)
        .ok()
        .and_then(|entity| {
            registry
                .get_type_data::<ReflectComponent>(binding.component)?
                .reflect(entity)
        })
        .and_then(|root| field_value(root.as_partial_reflect(), &binding.map_keys, &binding.path))
    else {
        return;
    };
    let Some(info) = value
        .get_represented_type_info()
        .and_then(|info| info.as_enum().ok())
    else {
        return;
    };
    let items = info
        .iter()
        .enumerate()
        .map(|(index, variant)| {
            let choice = EnumChoice {
                binding: binding.clone(),
                index,
            };
            let available = variant_available(variant, &registry);
            let title = if available {
                variant.name().to_owned()
            } else {
                format!("{} (no defaults)", variant.name())
            };
            let disabled = (!available).then_some(bsn! { InteractionDisabled });
            Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                Node { flex_shrink: 0.0 }
                choice
                @{disabled}
                on(select_enum_choice)
                on(scroll_to_focused_item)
            }) as Box<dyn Scene>
        })
        .collect();
    show_component_menu(
        anchor(node, transform),
        *root,
        &menus,
        items,
        "No variants available",
        &mut commands,
    );
}

/// The asset in a `Handle<T>` or `Option<Handle<T>>` field.
struct AssetField {
    asset_type: TypeId,
    optional: bool,
    handle: Option<bevy::asset::UntypedHandle>,
}

impl AssetField {
    fn read(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<Self> {
        let (ty, optional) = handle_type(value, registry)?;
        let handle = if optional {
            value.reflect_ref().as_enum().ok()?.field_at(0)
        } else {
            Some(value)
        };
        Some(Self {
            asset_type: ty.asset_type_id(),
            optional,
            handle: handle
                .and_then(|handle| ty.downcast_handle_untyped(handle.try_as_reflect()?.as_any())),
        })
    }

    fn label(&self) -> String {
        match &self.handle {
            Some(handle) => handle
                .path()
                .map_or_else(|| "Choose asset…".to_owned(), ToString::to_string),
            None => "None".into(),
        }
    }
}

/// The file name and the label of an asset.
fn short_asset(path: &str) -> &str {
    let file = path.split('#').next().unwrap_or(path);
    path.get(file.rfind('/').map_or(0, |slash| slash + 1)..)
        .unwrap_or(path)
}

#[derive(Component, Clone)]
struct AssetChoice {
    binding: FieldBinding,
    path: Option<AssetPath<'static>>,
}

#[derive(Component)]
pub(super) struct LoadingAssetChoices {
    button: Entity,
    asset_type: TypeId,
    optional: bool,
}

#[derive(bevy::ecs::system::SystemParam)]
pub(super) struct AssetPicker<'w, 's> {
    catalog: Res<'w, Catalog>,
    inspections: Inspections<'w, 's>,
    menus: Query<'w, 's, Entity, With<PopupMenu>>,
    root: PopupRoot<'w, 's>,
    buttons: Query<
        'w,
        's,
        (
            &'static FieldBinding,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
    >,
}

impl AssetPicker<'_, '_> {
    fn show(
        &mut self,
        button: Entity,
        (asset_type, optional): (TypeId, bool),
        wait: bool,
        commands: &mut Commands,
    ) {
        let Ok((binding, node, transform)) = self.buttons.get(button) else {
            return;
        };
        let (paths, pending) = compatible_assets(&self.catalog, &mut self.inspections, asset_type);
        if wait && pending {
            return;
        }
        let mut items = Vec::new();
        // Rebuild once when all inspections settle, so a loading result cannot steal an active choice.
        if pending || paths.is_empty() {
            let title = if pending {
                "Finding compatible assets…"
            } else {
                "No compatible assets"
            };
            items.push(Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                InteractionDisabled
            }) as Box<dyn Scene>);
        }
        if !pending {
            let paths = paths.into_iter().map(Some);
            for path in optional.then_some(None).into_iter().chain(paths) {
                let title = path
                    .as_ref()
                    .map_or_else(|| "None".to_owned(), ToString::to_string);
                let choice = AssetChoice {
                    binding: binding.clone(),
                    path,
                };
                items.push(Box::new(bsn! {
                    @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                    Node { flex_shrink: 0.0 }
                    choice
                    on(select_asset_choice)
                    on(scroll_to_focused_item)
                }));
            }
        }
        let anchor = Rect::from_center_size(
            transform.translation * node.inverse_scale_factor,
            node.size() * node.inverse_scale_factor,
        );
        let menu = show_popup_menu(
            "Asset Picker",
            anchor,
            *self.root,
            &self.menus,
            items,
            commands,
        );
        if pending {
            commands.entity(menu).insert(LoadingAssetChoices {
                button,
                asset_type,
                optional,
            });
        }
    }
}

fn open_asset_choices(
    event: On<Activate>,
    mut picker: AssetPicker,
    scene: Query<EntityRef, FieldFilter>,
    registry: Res<AppTypeRegistry>,
    mut commands: Commands,
) {
    let Ok((binding, _, _)) = picker.buttons.get(event.entity) else {
        return;
    };
    if binding.kind != FieldKind::Asset {
        return;
    }
    let registry = registry.read();
    let asset = scene.get(binding.entity).ok().and_then(|entity| {
        let root = registry
            .get_type_data::<ReflectComponent>(binding.component)?
            .reflect(entity)?;
        let value = field_value(root.as_partial_reflect(), &binding.map_keys, &binding.path)?;
        AssetField::read(value, &registry)
    });
    if let Some(asset) = asset {
        let kind = (asset.asset_type, asset.optional);
        picker.show(event.entity, kind, false, &mut commands);
    }
}

/// Assigns an asset dragged from the Assets panel, or an entity dragged from the Scene Tree.
#[expect(clippy::too_many_arguments, reason = "a Bevy observer")]
fn drop_on_field(
    mut drop: On<PointerDragDrop>,
    fields: Query<&FieldBinding>,
    assets: Query<&AssetTarget>,
    rows: Query<&super::hierarchy::RowEntity>,
    catalog: Res<Catalog>,
    mut inspections: Inspections,
    scene: Query<EntityRef, FieldFilter>,
    registry: Res<AppTypeRegistry>,
    mut commands: Commands,
) {
    let Ok(binding) = fields.get(drop.entity) else {
        return;
    };
    if drop.button != PointerButton::Primary {
        return;
    }
    let source = drop.entity;
    if binding.kind == FieldKind::Entity
        && let Ok(row) = rows.get(drop.dropped)
    {
        drop.propagate(false);
        let entity = row.0;
        write_field(&mut commands, binding, source, true, move |target| {
            write_entity(target, Some(entity));
        });
        return;
    }
    let Ok(AssetTarget(dropped)) = assets.get(drop.dropped) else {
        return;
    };
    if binding.kind != FieldKind::Asset {
        return;
    }
    drop.propagate(false);
    let asset_type = scene.get(binding.entity).ok().and_then(|entity| {
        let registry = registry.read();
        let root = registry
            .get_type_data::<ReflectComponent>(binding.component)?
            .reflect(entity)?;
        let value = field_value(root.as_partial_reflect(), &binding.map_keys, &binding.path)?;
        Some(AssetField::read(value, &registry)?.asset_type)
    });
    let Some(asset_type) = asset_type else {
        return;
    };
    let (compatible, _) = compatible_assets(&catalog, &mut inspections, asset_type);
    // A model file stands for the first part of it that fits, such as its first mesh.
    let path = compatible.iter().find(|path| *path == dropped).or_else(|| {
        compatible
            .iter()
            .find(|path| dropped.label().is_none() && path.without_label() == *dropped)
    });
    let Some(path) = path.cloned() else {
        let text = format!("{dropped} does not fit this field.");
        commands.queue(move |world: &mut World| {
            crate::dialog::message(world, "Assign Asset", text);
        });
        return;
    };
    let field = SceneField {
        entity: binding.entity,
        component: binding.component,
        path: binding.path.clone(),
        map_keys: binding.map_keys.clone(),
    };
    let peers = binding.peers.clone();
    commands.queue(move |world: &mut World| field.assign_asset(world, source, &peers, Some(path)));
}

pub(super) fn refresh_asset_picker(
    pending: Query<(Entity, &LoadingAssetChoices)>,
    mut picker: AssetPicker,
    mut commands: Commands,
) {
    for (menu, pending) in &pending {
        if !picker.buttons.contains(pending.button) {
            commands.entity(menu).try_despawn();
        } else {
            let kind = (pending.asset_type, pending.optional);
            picker.show(pending.button, kind, true, &mut commands);
        }
    }
}

fn select_asset_choice(event: On<Activate>, choices: Query<&AssetChoice>, mut commands: Commands) {
    let Ok(choice) = choices.get(event.entity) else {
        return;
    };
    let field = SceneField {
        entity: choice.binding.entity,
        component: choice.binding.component,
        path: choice.binding.path.clone(),
        map_keys: choice.binding.map_keys.clone(),
    };
    let source = event.entity;
    let path = choice.path.clone();
    let peers = choice.binding.peers.clone();
    commands.queue(move |world: &mut World| field.assign_asset(world, source, &peers, path));
}

#[derive(Component, Clone, Default)]
struct EntryPicker(FieldBinding);

#[derive(Component, Clone)]
struct EntryChoice {
    binding: FieldBinding,
    key: std::sync::Arc<dyn Reflect>,
}

fn insert_default_entry(event: On<Activate>, pickers: Query<&EntryPicker>, mut commands: Commands) {
    let Ok(EntryPicker(binding)) = pickers.get(event.entity) else {
        return;
    };
    let field = SceneField {
        entity: binding.entity,
        component: binding.component,
        path: binding.path.clone(),
        map_keys: binding.map_keys.clone(),
    };
    let source = event.entity;
    commands.queue(move |world: &mut World| field.insert_default_entry(world, source));
}

fn open_entry_choices(
    event: On<Activate>,
    buttons: Query<(&EntryPicker, &ComputedNode, &UiGlobalTransform)>,
    root: PopupRoot,
    menus: Query<Entity, With<PopupMenu>>,
    entities: Query<EntityRef, FieldFilter>,
    registry: Res<AppTypeRegistry>,
    mut commands: Commands,
) {
    let Ok((EntryPicker(binding), node, transform)) = buttons.get(event.entity) else {
        return;
    };
    let registry = registry.read();
    let Some(value) = entities.get(binding.entity).ok().and_then(|entity| {
        let component = registry.get_type_data::<ReflectComponent>(binding.component)?;
        field_value(
            component.reflect(entity)?.as_partial_reflect(),
            &binding.map_keys,
            &binding.path,
        )
    }) else {
        return;
    };
    let mut choices: Vec<_> = if value.reflect_partial_eq(value) != Some(true) {
        Vec::new()
    } else {
        let keys: Box<dyn Iterator<Item = &dyn PartialReflect>> = match value.reflect_ref() {
            ReflectRef::Map(map) => Box::new(map.iter().map(|(key, _)| key)),
            ReflectRef::Set(set) => set.iter(),
            _ => return,
        };
        keys.filter_map(|key| Some((format!("{key:?}"), clone_value(key, &registry)?)))
            .collect()
    };
    choices.sort_by(|a, b| a.0.cmp(&b.0));
    let items = choices
        .into_iter()
        .map(|(title, key)| {
            let choice = EntryChoice {
                binding: binding.clone(),
                key: key.into(),
            };
            Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                Node { flex_shrink: 0.0 }
                choice
                on(remove_entry_choice)
                on(scroll_to_focused_item)
            }) as Box<dyn Scene>
        })
        .collect();
    show_component_menu(
        anchor(node, transform),
        *root,
        &menus,
        items,
        "No removable entries",
        &mut commands,
    );
}

fn remove_entry_choice(event: On<Activate>, choices: Query<&EntryChoice>, mut commands: Commands) {
    let Ok(choice) = choices.get(event.entity) else {
        return;
    };
    let field = SceneField {
        entity: choice.binding.entity,
        component: choice.binding.component,
        path: choice.binding.path.clone(),
        map_keys: choice.binding.map_keys.clone(),
    };
    let source = event.entity;
    let key = choice.key.clone();
    commands.queue(move |world: &mut World| {
        field.remove_entry(world, source, key.as_ref().as_partial_reflect())
    });
}

fn select_enum_choice(event: On<Activate>, choices: Query<&EnumChoice>, mut commands: Commands) {
    let Ok(choice) = choices.get(event.entity) else {
        return;
    };
    let field = SceneField {
        entity: choice.binding.entity,
        component: choice.binding.component,
        path: choice.binding.path.clone(),
        map_keys: choice.binding.map_keys.clone(),
    };
    let index = choice.index;
    let source = event.entity;
    let peers = choice.binding.peers.clone();
    commands.queue(move |world: &mut World| field.select_variant(world, source, &peers, index));
}

fn read_only_field(caption: Option<Caption>, binding: FieldBinding) -> Box<dyn Scene> {
    captioned(
        caption,
        Box::new(bsn! {
            Node {
                width: percent(100), min_height: px(22), align_items: AlignItems::Center,
                overflow: Overflow::clip(),
            }
            Children [
                @text("", 11.0, Weight::Regular, ink::C2C2)
                Node { padding: UiRect::left(px(2)) }
                binding
            ]
        }),
    )
}

// --- Reading and writing values ---------------------------------------------------------------

/// A field's current value in the world.
#[derive(PartialEq, Debug)]
enum FieldValue {
    Number(NumberInputValue),
    Bool(bool),
    Text(String),
    Color(Color),
}

fn counted(count: usize, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

/// Short text for a value that can't be edited.
fn describe(value: &dyn PartialReflect) -> String {
    let mut text = match value.reflect_ref() {
        ReflectRef::Enum(e) if e.field_len() == 0 => e.variant_name().to_owned(),
        ReflectRef::List(list) => counted(list.len(), "item", "items"),
        ReflectRef::Array(array) => counted(array.len(), "item", "items"),
        ReflectRef::Map(map) => counted(map.len(), "entry", "entries"),
        ReflectRef::Set(set) => counted(set.len(), "item", "items"),
        _ => format!("{value:?}"),
    };
    if text.chars().count() > MAX_TEXT {
        text = text.chars().take(MAX_TEXT - 1).collect::<String>() + "…";
    }
    text
}

/// Rounds degrees so that converting through a `Quat` doesn't show float noise.
fn round_degrees(radians: f32) -> f32 {
    (radians.to_degrees() * 1000.0).round() / 1000.0
}

fn read_value(
    scene: &Query<EntityRef, FieldFilter>,
    registry: &TypeRegistry,
    binding: &FieldBinding,
) -> Option<FieldValue> {
    let entity = scene.get(binding.entity).ok()?;
    match binding.kind {
        FieldKind::Name => {
            return Some(FieldValue::Text(entity.get::<Name>()?.as_str().to_owned()));
        }
        FieldKind::Shown => {
            let shown = *entity.get::<Visibility>()? != Visibility::Hidden;
            return Some(FieldValue::Bool(shown));
        }
        FieldKind::GlobalPart { part, axis } => {
            let transform = entity.get::<GlobalTransform>()?.compute_transform();
            let value = match part {
                0 => transform.translation[axis],
                1 => {
                    let (x, y, z) = transform.rotation.to_euler(EulerRot::XYZ);
                    round_degrees([x, y, z][axis])
                }
                _ => transform.scale[axis],
            };
            return Some(FieldValue::Number(NumberInputValue::F32(value)));
        }
        _ => {}
    }
    let component = registry
        .get_type_data::<ReflectComponent>(binding.component)?
        .reflect(entity)?;
    let value = field_value(
        component.as_partial_reflect(),
        &binding.map_keys,
        &binding.path,
    )?;
    Some(match binding.kind {
        FieldKind::Number(kind) => FieldValue::Number(kind.read(value)?),
        FieldKind::EulerAxis(axis) => {
            let (x, y, z) = value.try_downcast_ref::<Quat>()?.to_euler(EulerRot::XYZ);
            FieldValue::Number(NumberInputValue::F32(round_degrees([x, y, z][axis])))
        }
        FieldKind::Bool => FieldValue::Bool(*value.try_downcast_ref::<bool>()?),
        FieldKind::Text => FieldValue::Text(value.try_downcast_ref::<String>()?.clone()),
        FieldKind::Enum => FieldValue::Text(
            value
                .reflect_ref()
                .as_enum()
                .ok()?
                .variant_name()
                .to_owned(),
        ),
        FieldKind::CollectionKey | FieldKind::Custom => return None,
        FieldKind::Color => FieldValue::Color(read_color(value)?),
        FieldKind::Entity => FieldValue::Text(match read_entity(value) {
            None => "None".into(),
            Some(target) => match scene.get(target) {
                Ok(entity) => entity
                    .get::<Name>()
                    .map_or_else(|| format!("Entity {target}"), ToString::to_string),
                Err(_) => "Missing entity".into(),
            },
        }),
        FieldKind::Asset => FieldValue::Text(AssetField::read(value, registry)?.label()),
        FieldKind::ReadOnly => FieldValue::Text(describe(value)),
        FieldKind::Name | FieldKind::Shown | FieldKind::GlobalPart { .. } => unreachable!(),
    })
}

type FieldWidgets<'w, 's> = Query<
    'w,
    's,
    (
        Entity,
        &'static FieldBinding,
        Option<&'static NumberInputValue>,
        Has<Checked>,
        Option<&'static Children>,
    ),
>;

/// Copies the world's values into the field widgets, except the one being edited.
#[expect(
    clippy::type_complexity,
    reason = "disjoint inspector and scene access"
)]
pub(super) fn refresh_inspector_fields(
    mut commands: Commands,
    fields: FieldWidgets,
    colors: Query<&ColorInputValue>,
    mut widgets: ParamSet<(
        Query<EntityRef, FieldFilter>,
        Query<&mut EditableText, With<Node>>,
        Query<&mut Text, With<Node>>,
    )>,
    parents: Query<&ChildOf>,
    registry: Res<AppTypeRegistry>,
    focus: Res<InputFocus>,
) {
    let registry = registry.read();
    let editing = |field: Entity| {
        focus
            .get()
            .is_some_and(|f| f == field || parents.iter_ancestors(f).any(|a| a == field))
    };
    for (field, binding, number, checked, children) in &fields {
        if !matches!(
            binding.kind,
            FieldKind::Enum | FieldKind::Asset | FieldKind::Entity
        ) && editing(field)
        {
            continue;
        }
        let Some(value) = read_value(&widgets.p0(), &registry, binding) else {
            continue;
        };
        match value {
            FieldValue::Number(value) => {
                if number != Some(&value) {
                    commands.entity(field).insert(value);
                }
            }
            FieldValue::Bool(value) => {
                if value != checked {
                    if value {
                        commands.entity(field).insert(Checked);
                    } else {
                        commands.entity(field).remove::<Checked>();
                    }
                }
            }
            FieldValue::Color(value) => {
                if colors.get(field).is_ok_and(|shown| shown.0 != value) {
                    commands.entity(field).insert(ColorInputValue(value));
                }
            }
            FieldValue::Text(mut value) => {
                if binding.kind == FieldKind::Asset {
                    value = short_asset(&value).to_owned();
                }
                if let Ok(mut input) = widgets.p1().get_mut(field) {
                    if input.value() != value.as_str() {
                        input.editor_mut().set_text(&value);
                    }
                } else {
                    let label = if matches!(
                        binding.kind,
                        FieldKind::Enum | FieldKind::Asset | FieldKind::Entity
                    ) {
                        children
                            .and_then(|children| children.iter().next())
                            .unwrap_or(field)
                    } else {
                        field
                    };
                    if let Ok(mut label) = widgets.p2().get_mut(label)
                        && label.0 != value
                    {
                        label.0 = value;
                    }
                }
            }
        }
    }
}

/// Changes the value a binding points at, through reflection.
fn write_field(
    commands: &mut Commands,
    binding: &FieldBinding,
    source: Entity,
    final_value: bool,
    write: impl FnMut(&mut dyn PartialReflect) + Send + 'static,
) {
    let field = SceneField {
        entity: binding.entity,
        component: binding.component,
        path: binding.path.clone(),
        map_keys: binding.map_keys.clone(),
    };
    if binding.peers.is_empty() {
        commands.queue(move |world: &mut World| field.edit(world, source, final_value, write));
    } else if final_value {
        let fields = std::iter::once(binding.entity)
            .chain(binding.peers.iter().copied())
            .map(|entity| SceneField {
                entity,
                component: field.component,
                path: field.path.clone(),
                map_keys: field.map_keys.clone(),
            })
            .collect();
        commands.queue(move |world: &mut World| SceneField::edit_batch(fields, world, write));
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(super) fn cancel_lost_field_preview(
    keys: Res<ButtonInput<KeyCode>>,
    mouse: Res<ButtonInput<MouseButton>>,
    mut window_focus: MessageReader<WindowFocused>,
    preview: Option<Res<FieldPreview>>,
    canceled: Option<Res<CanceledScrub>>,
    fields: Query<&FieldBinding>,
    target: Res<Target>,
    open_assets: Query<(), With<OpenAsset>>,
    mut commands: Commands,
) {
    let lost_focus = window_focus.read().any(|event| !event.focused);
    let released = !mouse.pressed(MouseButton::Left);
    let cancel = preview.is_some_and(|preview| {
        released
            || lost_focus
            || keys.just_pressed(KeyCode::Escape)
            || !fields.get(preview.source).is_ok_and(|field| {
                Some(field.entity) == target.primary() || open_assets.contains(field.entity)
            })
    });
    if cancel {
        commands.queue(FieldPreview::cancel);
    }
    if released && (cancel || canceled.is_some()) {
        commands.queue(FieldPreview::clear_canceled);
    }
}

fn apply_number(
    source: Entity,
    value: NumberInputValue,
    final_value: bool,
    fields: &Query<&FieldBinding>,
    commands: &mut Commands,
) {
    let Ok(binding) = fields.get(source) else {
        return;
    };
    match binding.kind {
        FieldKind::Number(kind) => write_field(commands, binding, source, final_value, move |t| {
            kind.write(t, value)
        }),
        FieldKind::EulerAxis(axis) => {
            let NumberInputValue::F32(degrees) = value else {
                return;
            };
            write_field(commands, binding, source, final_value, move |target| {
                if let Some(rotation) = target.try_downcast_mut::<Quat>() {
                    let (x, y, z) = rotation.to_euler(EulerRot::XYZ);
                    let mut angles = [x, y, z];
                    angles[axis] = degrees.to_radians();
                    *rotation = Quat::from_euler(EulerRot::XYZ, angles[0], angles[1], angles[2]);
                }
            });
        }
        _ => return,
    }
    // Show the new value right away (it also arrives while dragging, before the world changes).
    commands.entity(source).insert(value);
}

fn number_changed_f32(
    change: On<ValueChange<f32>>,
    fields: Query<&FieldBinding>,
    mut commands: Commands,
) {
    apply_number(
        change.source,
        NumberInputValue::F32(change.value),
        change.is_final,
        &fields,
        &mut commands,
    );
}

fn number_changed_f64(
    change: On<ValueChange<f64>>,
    fields: Query<&FieldBinding>,
    mut commands: Commands,
) {
    apply_number(
        change.source,
        NumberInputValue::F64(change.value),
        change.is_final,
        &fields,
        &mut commands,
    );
}

fn number_changed_i64(
    change: On<ValueChange<i64>>,
    fields: Query<&FieldBinding>,
    mut commands: Commands,
) {
    apply_number(
        change.source,
        NumberInputValue::I64(change.value),
        change.is_final,
        &fields,
        &mut commands,
    );
}

fn bool_changed(
    change: On<ValueChange<bool>>,
    fields: Query<&FieldBinding>,
    mut commands: Commands,
) {
    let Ok(binding) = fields.get(change.source) else {
        return;
    };
    let value = change.value;
    write_field(&mut commands, binding, change.source, true, move |target| {
        if let Some(v) = target.try_downcast_mut::<bool>() {
            *v = value;
        } else if let Some(visibility) = target.try_downcast_mut::<Visibility>()
            && value == (*visibility == Visibility::Hidden)
        {
            *visibility = match value {
                true => Visibility::Inherited,
                false => Visibility::Hidden,
            };
        }
    });
    if value {
        commands.entity(change.source).insert(Checked);
    } else {
        commands.entity(change.source).remove::<Checked>();
    }
}

/// Applies a text field's contents.
fn commit_text(
    field: Entity,
    fields: &Query<(&FieldBinding, &EditableText)>,
    commands: &mut Commands,
) {
    let Ok((binding, input)) = fields.get(field) else {
        return;
    };
    let text = input.value().to_string();
    match binding.kind {
        FieldKind::Name => {
            let targets = std::iter::once(binding.entity)
                .chain(binding.peers.iter().copied())
                .collect();
            let entity = binding.entity;
            commands.queue(move |world: &mut World| {
                let targets: Vec<Entity> = targets;
                // Leaving the field without typing anything must not name objects without a name.
                let same = |&entity: &Entity| match world.get::<Name>(entity) {
                    Some(name) => name.as_str() == text,
                    None => text.is_empty(),
                };
                if targets.iter().all(same) {
                    return;
                }
                if world.get::<InstanceMember>(entity).is_some() {
                    SceneField {
                        entity,
                        component: TypeId::of::<Name>(),
                        path: String::new(),
                        map_keys: Vec::new(),
                    }
                    .edit(world, field, true, |target| {
                        if let Some(name) = target.try_downcast_mut::<Name>() {
                            *name = Name::new(text);
                        }
                    });
                } else {
                    SceneEdit::Rename(targets, text).commit(world);
                }
            });
        }
        FieldKind::CollectionKey => {
            let target = SceneField {
                entity: binding.entity,
                component: binding.component,
                path: binding.path.clone(),
                map_keys: binding.map_keys.clone(),
            };
            commands.queue(move |world: &mut World| target.insert_entry(world, field, Some(&text)));
        }
        FieldKind::Text => write_field(commands, binding, field, true, move |target| {
            if let Some(v) = target.try_downcast_mut::<String>() {
                v.clone_from(&text);
            }
        }),
        _ => {}
    }
}

/// Enter applies the text.
fn text_keys(
    mut key: On<FocusedInput<KeyboardInput>>,
    fields: Query<(&FieldBinding, &EditableText)>,
    mut focus: ResMut<InputFocus>,
    mut commands: Commands,
) {
    if key.input.state.is_pressed() && key.input.logical_key == Key::Enter {
        key.propagate(false);
        commit_text(key.focused_entity, &fields, &mut commands);
        // Leaving the field lets the refresh show the value as stored.
        focus.clear();
    }
}

/// Clicking elsewhere applies the text.
fn text_focus_lost(
    lost: On<FocusLost>,
    fields: Query<(&FieldBinding, &EditableText)>,
    mut commands: Commands,
) {
    commit_text(lost.entity, &fields, &mut commands);
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;
    use crate::{scene_edit::step_history, scene_file::SceneDocuments};

    #[derive(Component, Reflect, Default)]
    #[reflect(Component, Default)]
    struct Stats {
        speed: f32,
        active: bool,
    }

    fn app() -> App {
        let mut app = App::new();
        app.register_type::<Stats>()
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>();
        app
    }

    #[test]
    fn asset_fields_show_the_file_name_and_the_label() {
        assert_eq!(
            short_asset("project://a/fox.glb#Mesh0/Primitive0"),
            "fox.glb#Mesh0/Primitive0"
        );
        assert_eq!(short_asset("None"), "None");
    }

    #[test]
    fn the_checkbox_of_the_header_hides_the_selection_with_undo() {
        let mut app = app();
        app.register_type::<Visibility>();
        let world = app.world_mut();
        let values = [Visibility::Visible, Visibility::Inherited];
        let objects = values.map(|value| world.spawn((Transform::IDENTITY, value)).id());
        let mut binding = FieldBinding::new(
            objects[0],
            TypeId::of::<Visibility>(),
            String::new(),
            FieldKind::Shown,
        );
        binding.peers.push(objects[1]);
        assert!(read(world, &binding) == Some(FieldValue::Bool(true)));
        let checkbox = world.spawn(binding.clone()).observe(bool_changed).id();
        world.trigger(ValueChange {
            source: checkbox,
            value: false,
            is_final: true,
        });
        world.flush();
        let shown = |world: &World| objects.map(|e| *world.get::<Visibility>(e).unwrap());
        assert_eq!(shown(world), [Visibility::Hidden; 2]);
        assert!(read(world, &binding) == Some(FieldValue::Bool(false)));
        step_history(world, false);
        assert_eq!(shown(world), values);
    }

    fn read(world: &mut World, binding: &FieldBinding) -> Option<FieldValue> {
        let binding = binding.clone();
        world
            .run_system_once(
                move |scene: Query<EntityRef, FieldFilter>, registry: Res<AppTypeRegistry>| {
                    read_value(&scene, &registry.read(), &binding)
                },
            )
            .unwrap()
    }

    #[test]
    fn a_number_field_edits_every_selected_entity_in_one_undo_step() {
        let mut app = app();
        let world = app.world_mut();
        let spawn = |world: &mut World, speed| {
            let stats = Stats {
                speed,
                active: true,
            };
            world.spawn((Transform::IDENTITY, stats)).id()
        };
        let first = spawn(world, 1.0);
        let second = spawn(world, 2.0);
        let mut binding = FieldBinding::new(
            first,
            TypeId::of::<Stats>(),
            ".speed".into(),
            FieldKind::Number(NumberKind::F32),
        );
        binding.peers.push(second);
        assert!(read(world, &binding) == Some(FieldValue::Number(NumberInputValue::F32(1.0))));
        let widget = world.spawn(binding).observe(number_changed_f32).id();
        world.trigger(ValueChange {
            source: widget,
            value: 7.5f32,
            is_final: true,
        });
        world.flush();
        let speeds =
            |world: &World| [first, second].map(|entity| world.get::<Stats>(entity).unwrap().speed);
        assert_eq!(speeds(world), [7.5, 7.5]);
        assert!(world.get::<Stats>(second).unwrap().active);
        step_history(world, false);
        assert_eq!(speeds(world), [1.0, 2.0]);
    }

    #[test]
    fn component_menu_acts_on_the_entities_it_was_opened_for() {
        let mut app = app();
        let world = app.world_mut();
        let targets = [0; 2].map(|_| world.spawn(Transform::IDENTITY).id());
        let other = world.spawn(Transform::IDENTITY).id();
        world.resource_mut::<Selection>().select(other);
        let item = world
            .spawn(ComponentMenuItem {
                entities: targets.into(),
                type_id: TypeId::of::<Stats>(),
                action: MenuAction::Change(ComponentAction::Add),
            })
            .observe(apply_component_action)
            .id();
        world.trigger(Activate { entity: item });
        world.flush();
        assert!(targets.iter().all(|&e| world.get::<Stats>(e).is_some()));
        assert!(world.get::<Stats>(other).is_none());
        step_history(world, false);
        assert!(targets.iter().all(|&e| world.get::<Stats>(e).is_none()));
    }

    #[test]
    fn colors_and_entity_references_are_edited_on_the_whole_selection() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Lamp {
            tint: Color,
            target: Option<Entity>,
            mode: Visibility,
        }
        let mut app = app();
        app.register_type::<Lamp>();
        let world = app.world_mut();
        let target = world.spawn((Name::new("Goal"), Transform::IDENTITY)).id();
        let lamps = [Color::srgb(1.0, 0.0, 0.0), Color::hsl(0.0, 1.0, 0.5)].map(|tint| {
            let lamp = Lamp {
                tint,
                target: Some(target),
                mode: Visibility::Inherited,
            };
            world.spawn((Transform::IDENTITY, lamp)).id()
        });
        let bind = |path: &str, kind| {
            let mut binding = FieldBinding::new(lamps[0], TypeId::of::<Lamp>(), path.into(), kind);
            binding.peers.push(lamps[1]);
            binding
        };
        assert!(
            read(world, &bind(".target", FieldKind::Entity))
                == Some(FieldValue::Text("Goal".into()))
        );

        let widget = world
            .spawn(bind(".tint", FieldKind::Color))
            .observe(color_changed)
            .id();
        world.trigger(ValueChange {
            source: widget,
            value: Color::srgb(0.0, 0.0, 1.0),
            is_final: true,
        });
        world.flush();
        let tints = lamps.map(|lamp| world.get::<Lamp>(lamp).unwrap().tint);
        assert!(matches!(tints, [Color::Srgba(_), Color::Hsla(_)]));
        assert!(tints.iter().all(|tint| tint.to_srgba().blue > 0.99));

        SceneField {
            entity: lamps[0],
            component: TypeId::of::<Lamp>(),
            path: ".mode".into(),
            map_keys: Vec::new(),
        }
        .select_variant(world, Entity::PLACEHOLDER, &lamps[1..], 1);
        let modes = lamps.map(|lamp| world.get::<Lamp>(lamp).unwrap().mode);
        assert_eq!(modes, [Visibility::Hidden; 2]);
        step_history(world, false);
        step_history(world, false);
        assert_eq!(
            world.get::<Lamp>(lamps[0]).unwrap().tint,
            Color::srgb(1.0, 0.0, 0.0)
        );
    }
}
