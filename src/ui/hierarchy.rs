//! The Scene Tree panel: the edited scene's entity hierarchy.
//!
//! Each frame the order of all rows ([`TreeItem`]) is computed from the world, but UI nodes exist
//! only for the rows scrolled into view, with empty nodes standing in for the space above and
//! below them. A row's nodes are replaced only when what it displays ([`Row`]) changes. The rows
//! being renamed or dragged keep their nodes until that ends, even when scrolled out of view.
//!
//! - Click a row to select its entity ([`Selection`]); Ctrl+click adds or removes it, Shift+click
//!   selects the range from the last clicked row.
//! - Type in the filter field to show only entities whose name contains the text (ignoring
//!   case), with their ancestors (dimmed) and everything expanded. `has:light` shows the entities
//!   with a component whose name contains "light".
//! - Click the chevron to collapse or expand its children.
//! - Scene instances and their contents are blue, and their roots have a filled icon and an arrow
//!   that opens the scene. A bar at the left edge marks what differs from the file, and a green plus
//!   what was added.
//! - Click the eye to hide or show the entity ([`Visibility`]).
//! - Delete removes the selected entities (with their descendants).
//! - The arrow keys select the rows above and below, and collapse and expand. Shift extends the
//!   selection.
//! - F2 or a double-click renames in place: Enter (or clicking elsewhere) applies the name to
//!   every selected entity, Escape cancels.
//! - Drag rows to reorder or reparent them: the top or bottom quarter of a row drops before or
//!   after it, the middle drops into it as the last child, and the empty space below the rows
//!   moves to the end of the root list. Dragging a selected row moves the whole selection;
//!   reparented entities keep their world transform.

use accesskit::Role;
use bevy::{
    a11y::AccessibilityNode,
    camera::Camera,
    ecs::{archetype::Archetype, component::Components, system::SystemParam},
    feathers::{
        controls::{FeathersTextInput, FeathersTextInputContainer},
        focus::FocusIndicator,
        theme::ThemeBackgroundColor,
        tokens,
    },
    input::{
        ButtonState,
        keyboard::{Key, KeyboardInput},
    },
    input_focus::{
        AutoFocus, FocusCause, FocusLost, FocusedInput, InputFocus, tab_navigation::TabIndex,
    },
    light::{DirectionalLight, PointLight, SpotLight},
    picking::events::{PointerClick, PointerDrag, PointerDragEnd, PointerDragStart},
    platform::collections::{HashMap, HashSet},
    prelude::*,
    text::{EditableText, TextEdit},
    ui::UiGlobalTransform,
    ui_widgets::{Button, ScrollArea},
};

use super::{
    icons,
    style::{Badge, HoverBackground, Weight, badged_icon, colors, icon_sq, ink, text},
    widgets::{filter_bar, wide_button},
};
use crate::{
    editing::{SceneFilter, Selection},
    scene_edit::{HierarchyDrop, RootOrder, SceneEdit},
    scene_instance::{InstanceMember, InstanceOverrides, is_project_link, source_path},
};

/// Indentation per hierarchy level, in pixels.
const INDENT: f32 = 8.0;
/// Vertical gap between rows, in pixels.
const ROW_GAP: f32 = 3.0;
/// Height of a row, in pixels.
const ROW_HEIGHT: f32 = 24.0;
/// Distance between the tops of neighboring rows, in pixels.
const ROW_PITCH: f32 = ROW_HEIGHT + ROW_GAP;
/// Rows kept above and below the visible ones. The window moves in steps of this many rows.
const OVERSCAN: usize = 8;
/// A filter that starts with this searches components instead of names.
const COMPONENT_FILTER: &str = "has:";
/// How far the pointer must move before pressing a row turns into dragging it, in pixels.
const DRAG_THRESHOLD: f32 = 4.0;
/// Longest interval between the two clicks of a double-click, in seconds.
const DOUBLE_CLICK_SECS: f64 = 0.4;

/// Scene Tree panel contents: filter, "Add Entity" and the entity hierarchy.
pub fn scene_tree_content() -> impl Scene {
    let mut tree_node = accesskit::Node::new(Role::Tree);
    tree_node.set_label("Scene");
    tree_node.set_multiselectable();
    let tree_node = AccessibilityNode(tree_node);
    bsn! {
        Node {
            flex_grow: 1.0,
            min_height: px(0),
            flex_direction: FlexDirection::Column,
            row_gap: px(8),
            padding: UiRect::all(px(6)),
        }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node { flex_direction: FlexDirection::Column, row_gap: px(6), width: percent(100) }
            Children [
                @filter_bar()
                SceneTreeFilter
                --
                @wide_button(icons::PACKAGE_PLUS, "Add Entity")
                crate::ui::accessibility::KeyClicks
                on(add_entity)
            ]
            --
            Node {
                flex_direction: FlexDirection::Column,
                row_gap: px(ROW_GAP),
                width: percent(100),
                flex_grow: 1.0,
                min_height: px(0),
                overflow: Overflow::scroll_y(),
            }
            ScrollArea
            SceneTreeRows
            TabIndex(0)
            FocusIndicator
            tree_node
            on(press_tree_key)
            on(super::drop_scene_asset)
            on(super::context_menu::tree_menu)
            Children [
                Node { flex_shrink: 0.0 }
                Spacer::Above
                Pickable::IGNORE
                --
                Node { flex_shrink: 0.0 }
                Spacer::Below
                Pickable::IGNORE
                --
                @text("No matches", 12.0, Weight::Regular, ink::DIM)
                Node { margin: UiRect::axes(px(6), px(4)), display: Display::None }
                Spacer::NoMatches
            ]
        ]
    }
}

/// The container the rows are rebuilt into.
#[derive(Component, Clone, Default)]
pub struct SceneTreeRows;

/// Permanent children of the row container.
#[derive(Component, Clone, Copy, Default, PartialEq)]
pub(super) enum Spacer {
    /// Takes the space of the rows above the visible ones.
    #[default]
    Above,
    /// Takes the space of the rows below the visible ones.
    Below,
    /// The message shown when the filter hides every row.
    NoMatches,
}

/// Marks the Scene Tree's filter bar (the text input is inside it).
#[derive(Component, Clone, Default)]
pub(super) struct SceneTreeFilter;

/// Scene Tree state that is not part of the scene.
#[derive(Resource, Default)]
pub struct SceneTreeState {
    /// Entities whose children are hidden (everything else is expanded).
    collapsed: HashSet<Entity>,
    /// The entity whose name is being edited.
    renaming: Option<Entity>,
    /// The row of the last plain or Ctrl click: where a Shift+click range starts.
    anchor: Option<Entity>,
    /// The last plain click and when it happened (in real seconds), to detect double-clicks.
    /// (Rows are rebuilt on selection changes, so picking's own click count doesn't work here.)
    last_click: Option<(Entity, f64)>,
    /// The row being dragged, if any.
    drag: Option<RowDrag>,
    /// The filter text, trimmed and lowercased; empty shows the whole tree.
    filter: String,
    /// All rows, top to bottom, whether or not they are in view.
    items: Vec<TreeItem>,
    /// The UI nodes of the rows in view.
    nodes: HashMap<Entity, RowNode>,
    /// Row nodes in the order they were last placed.
    placed: Vec<Entity>,
    /// Scroll to this entity's row.
    reveal: Option<Entity>,
}

struct RowNode {
    node: Entity,
    row: Row,
    /// Kept alive for a drag or rename, but not in view.
    hidden: bool,
}

impl SceneTreeState {
    /// Scrolls to the entity's row.
    pub(super) fn reveal(&mut self, entity: Entity) {
        self.reveal = Some(entity);
    }

    pub(super) fn expand(&mut self, entity: Entity) {
        self.collapsed.remove(&entity);
    }
}

/// A row drag in progress.
struct RowDrag {
    /// The row node the drag started on.
    row: Entity,
    /// The entity of that row.
    grabbed: Entity,
    /// The entities the drop moves, in tree order; empty until the pointer passes
    /// [`DRAG_THRESHOLD`].
    entities: Vec<Entity>,
    /// Where they would land.
    target: Option<HierarchyDrop>,
}

/// What a row reads from its entity.
type RowData = (
    Entity,
    Option<&'static Name>,
    Option<&'static Visibility>,
    Option<&'static InheritedVisibility>,
    (Has<WorldAssetRoot>, Option<&'static DynamicWorldRoot>),
    (Option<&'static InstanceMember>, Option<&'static ChildOf>),
    Has<Camera>,
    Has<DirectionalLight>,
    Has<PointLight>,
    Has<SpotLight>,
    Has<Mesh3d>,
);

/// What kind of icon a row shows.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RowKind {
    SceneInstance,
    ModelInstance,
    Camera,
    Light,
    Mesh,
    Empty,
}

/// A row's place in the tree.
#[derive(Clone, Copy, PartialEq, Debug)]
struct TreeItem {
    entity: Entity,
    depth: usize,
    has_children: bool,
    expanded: bool,
    /// Shown only as an ancestor of filter matches.
    unmatched: bool,
}

/// Everything a row displays; its nodes are replaced when any of it changes.
#[derive(Clone, PartialEq, Debug)]
struct Row {
    entity: Entity,
    depth: usize,
    name: String,
    kind: RowKind,
    /// Comes from a scene or model file, or is a link to one.
    instance: bool,
    /// A linked scene that can be opened.
    opens: bool,
    /// Differs from the file it comes from.
    modified: bool,
    /// Was put into an instance, whose file does not have it.
    added: bool,
    has_children: bool,
    expanded: bool,
    /// The entity's own visibility setting is not `Hidden`.
    visible: bool,
    /// Hidden itself or by an ancestor: the row is drawn faded.
    faded: bool,
    selected: bool,
    /// The entity is the primary (most recently selected) one.
    active: bool,
    /// The row shows a text field to rename its entity.
    renaming: bool,
    /// Shown only as an ancestor of filter matches: the name is drawn dimmed.
    unmatched: bool,
}

/// The name a row shows for an entity.
fn display_name(entity: Entity, name: Option<&Name>) -> String {
    name.map_or_else(|| format!("Entity {entity}"), |n| n.as_str().to_owned())
}

/// Copies the Scene Tree filter field's text into [`SceneTreeState::filter`].
pub(super) fn read_scene_tree_filter(
    inputs: Query<(Entity, &EditableText), Changed<EditableText>>,
    filter_bars: Query<(), With<SceneTreeFilter>>,
    parents: Query<&ChildOf>,
    mut state: ResMut<SceneTreeState>,
) {
    for (input, text) in &inputs {
        if !parents
            .iter_ancestors(input)
            .any(|ancestor| filter_bars.contains(ancestor))
        {
            continue;
        }
        let filter = text.value().to_string().trim().to_lowercase();
        if state.filter != filter {
            state.filter = filter;
        }
    }
}

/// The parts of the world the tree shows.
#[derive(SystemParam)]
pub(super) struct SceneTree<'w, 's> {
    root_order: Res<'w, RootOrder>,
    scene: Query<'w, 's, RowData, SceneFilter>,
    branches: Query<'w, 's, Option<&'static Children>, SceneFilter>,
    parents: Query<'w, 's, &'static ChildOf>,
    selection: Res<'w, Selection>,
    archetypes: Query<'w, 's, &'static Archetype, SceneFilter>,
    components: &'w Components,
    members: Query<'w, 's, &'static InstanceMember>,
    overrides: Query<'w, 's, &'static InstanceOverrides>,
    links: Query<'w, 's, (), IsLink>,
}

type IsLink = Or<(With<DynamicWorldRoot>, With<WorldAssetRoot>)>;

impl SceneTree<'_, '_> {
    /// All rows that are not inside a collapsed parent or filtered out, top to bottom.
    fn items(&self, state: &SceneTreeState) -> Vec<TreeItem> {
        // With a filter, only matches and their ancestors are shown, all expanded.
        let filtering = !state.filter.is_empty();
        let mut matched = HashSet::new();
        let mut shown = HashSet::new();
        if filtering {
            for (entity, name, ..) in &self.scene {
                let matches = match state.filter.strip_prefix(COMPONENT_FILTER) {
                    Some(component) => self.has_component(entity, component.trim()),
                    None => display_name(entity, name)
                        .to_lowercase()
                        .contains(&state.filter),
                };
                if matches {
                    matched.insert(entity);
                    shown.insert(entity);
                    shown.extend(self.parents.iter_ancestors(entity));
                }
            }
        }
        let is_shown = |entity: &Entity| !filtering || shown.contains(entity);

        let mut items = Vec::with_capacity(state.items.len());
        let mut stack: Vec<(Entity, usize)> = (self.root_order.entities.iter().rev())
            .filter(|e| is_shown(e))
            .map(|e| (*e, 0))
            .collect();
        while let Some((entity, depth)) = stack.pop() {
            let Ok(children) = self.branches.get(entity) else {
                continue;
            };
            let first = stack.len();
            for &child in children.into_iter().flatten() {
                if self.branches.contains(child) && is_shown(&child) {
                    stack.push((child, depth + 1));
                }
            }
            let has_children = stack.len() > first;
            let expanded = filtering || !state.collapsed.contains(&entity);
            if expanded {
                stack[first..].reverse();
            } else {
                stack.truncate(first);
            }
            items.push(TreeItem {
                entity,
                depth,
                has_children,
                expanded,
                unmatched: filtering && !matched.contains(&entity),
            });
        }
        items
    }

    /// Whether the name of one of the entity's components contains this lowercase text.
    fn has_component(&self, entity: Entity, text: &str) -> bool {
        self.archetypes.get(entity).is_ok_and(|archetype| {
            archetype.components().iter().any(|&id| {
                self.components.get_info(id).is_some_and(|info| {
                    let name = info.name().shortname().to_string();
                    name.to_lowercase().contains(text)
                })
            })
        })
    }

    /// Whether the instance changes this entity. For a link, that includes everything in it.
    fn modified(&self, entity: Entity, member: Option<&InstanceMember>) -> bool {
        let Some(member) = member else {
            let added = |child| self.scene.contains(child) && !self.members.contains(child);
            return self.links.contains(entity)
                && (self
                    .overrides
                    .get(entity)
                    .is_ok_and(|data| !data.0.is_empty())
                    || (self.branches.get(entity).ok().flatten())
                        .is_some_and(|children| children.iter().any(added)));
        };
        let Some(data) = member
            .owner
            .and_then(|owner| self.overrides.get(owner).ok())
        else {
            return false;
        };
        !data.0.is_empty()
            && source_path(|entity| self.members.get(entity).ok().copied(), entity)
                .is_some_and(|path| data.0.iter().any(|entry| entry.target.path() == path))
    }

    fn row(&self, item: &TreeItem, state: &SceneTreeState) -> Option<Row> {
        let (
            entity,
            name,
            visibility,
            inherited,
            (model, scene),
            (member, parent),
            camera,
            dir_light,
            point,
            spot,
            mesh,
        ) = self.scene.get(item.entity).ok()?;
        let visible = visibility != Some(&Visibility::Hidden);
        Some(Row {
            entity,
            depth: item.depth,
            name: display_name(entity, name),
            kind: if scene.is_some() {
                RowKind::SceneInstance
            } else if model {
                RowKind::ModelInstance
            } else if camera {
                RowKind::Camera
            } else if dir_light || point || spot {
                RowKind::Light
            } else if mesh {
                RowKind::Mesh
            } else {
                RowKind::Empty
            },
            instance: member.is_some() || model || scene.is_some(),
            opens: scene.is_some_and(is_project_link),
            modified: self.modified(entity, member),
            added: member.is_none()
                && parent.is_some_and(|parent| {
                    self.links.contains(parent.parent()) || self.members.contains(parent.parent())
                }),
            has_children: item.has_children,
            expanded: item.expanded,
            visible,
            faded: !visible || inherited.is_some_and(|v| !v.get()),
            selected: self.selection.contains(entity),
            active: self.selection.primary() == Some(entity),
            renaming: state.renaming == Some(entity),
            unmatched: item.unmatched,
        })
    }
}

/// The rows to create for a scroll position, both in pixels, with some extra on each side.
fn window(scroll: f32, height: f32, count: usize) -> std::ops::Range<usize> {
    let first = (scroll.max(0.0) / ROW_PITCH) as usize / OVERSCAN * OVERSCAN;
    let shown = (height.max(0.0) / ROW_PITCH).ceil() as usize + OVERSCAN;
    let end = (first + shown).div_ceil(OVERSCAN) * OVERSCAN + OVERSCAN;
    first.saturating_sub(OVERSCAN).min(count)..end.min(count)
}

/// The height of a spacer that stands in for `rows` rows. The container adds one more gap.
fn spacer_height(rows: usize) -> f32 {
    (rows as f32 * ROW_PITCH - ROW_GAP).max(0.0)
}

pub(super) fn sync_scene_tree(
    mut commands: Commands,
    container: Single<(Entity, &ComputedNode, &mut ScrollPosition), With<SceneTreeRows>>,
    tree: SceneTree,
    mut spacers: Query<(Entity, &Spacer, &mut Node), Without<TreeRow>>,
    mut row_nodes: Query<&mut Node, With<TreeRow>>,
    mut state: ResMut<SceneTreeState>,
) {
    let state = &mut *state;
    let (container, area, mut scroll) = container.into_inner();
    let items = tree.items(state);
    if items != state.items {
        state.items = items;
    }

    // A drag or rename whose row is gone (despawned, or inside a collapsed parent) is dropped.
    let exists = |entity| state.items.iter().any(|item| item.entity == entity);
    if state.renaming.is_some_and(|entity| !exists(entity)) {
        state.renaming = None;
    }
    if state.drag.as_ref().is_some_and(|drag| {
        !exists(drag.grabbed)
            || state.nodes.get(&drag.grabbed).map(|row| row.node) != Some(drag.row)
    }) {
        state.drag = None;
    }

    let height = area.size().y * area.inverse_scale_factor;
    if let Some(entity) = state.reveal.take()
        && let Some(index) = state.items.iter().position(|item| item.entity == entity)
    {
        let top = index as f32 * ROW_PITCH;
        let lowest = (top + ROW_HEIGHT - height).clamp(0.0, top);
        let revealed = scroll.y.clamp(lowest, top);
        if scroll.y != revealed {
            scroll.y = revealed;
        }
    }
    // After rows disappeared, the scroll position can be beyond the end until the next layout.
    let end = (state.items.len() as f32 * ROW_PITCH - height).max(0.0);
    let range = window(scroll.y.min(end), height, state.items.len());

    let dragged = state.drag.as_ref().map(|drag| drag.grabbed);
    let mut previous = std::mem::take(&mut state.nodes);
    let mut placed = Vec::with_capacity(range.len());
    for item in &state.items[range.clone()] {
        let Some(row) = tree.row(item, state) else {
            continue;
        };
        let kept = previous.remove(&item.entity);
        let keep_as_is = dragged == Some(item.entity)
            || kept
                .as_ref()
                .is_some_and(|kept| kept.row == row || (row.renaming && kept.row.renaming));
        let entry = match kept {
            Some(mut kept) if keep_as_is => {
                if std::mem::take(&mut kept.hidden)
                    && let Ok(mut node) = row_nodes.get_mut(kept.node)
                {
                    node.display = Display::Flex;
                }
                kept
            }
            kept => {
                if let Some(kept) = kept {
                    commands.entity(kept.node).despawn();
                }
                let node = commands.spawn_empty().apply_scene(row_scene(&row)).id();
                RowNode {
                    node,
                    row,
                    hidden: false,
                }
            }
        };
        placed.push(entry.node);
        state.nodes.insert(item.entity, entry);
    }
    for (entity, mut kept) in previous {
        if dragged != Some(entity) && !(state.renaming == Some(entity) && kept.row.renaming) {
            commands.entity(kept.node).despawn();
            continue;
        }
        if !std::mem::replace(&mut kept.hidden, true)
            && let Ok(mut node) = row_nodes.get_mut(kept.node)
        {
            node.display = Display::None;
        }
        placed.push(kept.node);
        state.nodes.insert(entity, kept);
    }

    let no_matches = !state.filter.is_empty() && state.items.is_empty();
    let (mut before, mut after) = (Vec::new(), Vec::new());
    for (entity, spacer, mut node) in &mut spacers {
        let rows = match spacer {
            Spacer::Above => range.start,
            Spacer::Below => state.items.len() - range.end,
            Spacer::NoMatches => usize::from(no_matches),
        };
        let display = if rows == 0 {
            Display::None
        } else {
            Display::Flex
        };
        if node.display != display {
            node.display = display;
        }
        if *spacer != Spacer::NoMatches {
            let height = px(spacer_height(rows));
            if node.height != height {
                node.height = height;
            }
        }
        match spacer {
            Spacer::Above => before.push(entity),
            _ => after.push(entity),
        }
    }
    if placed != state.placed {
        let children: Vec<_> = before
            .into_iter()
            .chain(placed.iter().copied())
            .chain(after)
            .collect();
        commands.entity(container).replace_children(&children);
        state.placed = placed;
    }
}

/// Identifies the entity a row (or a button in it) acts on.
#[derive(Component, Clone, Copy)]
pub(super) struct RowEntity(pub(super) Entity);

impl Default for RowEntity {
    fn default() -> Self {
        Self(Entity::PLACEHOLDER)
    }
}

/// Marks a row node (as opposed to the buttons inside it).
#[derive(Component, Clone, Copy, Default)]
pub(super) struct TreeRow;

/// Marks a row's expand/collapse chevron.
#[derive(Component, Clone, Copy, Default)]
struct ExpandToggle;

/// Marks a row's visibility (eye) button.
#[derive(Component, Clone, Copy, Default)]
struct VisibilityToggle;

fn row_scene(row: &Row) -> impl Scene + use<> {
    let target = RowEntity(row.entity);
    let alpha = if row.faded { 0.6 } else { 1.0 };
    let (expander_icon, expander_color) = match (row.has_children, row.expanded) {
        (false, _) => (icons::DOT, ink::DDD),
        (true, false) => (icons::CHEVRON_RIGHT, ink::E6),
        (true, true) => (icons::CHEVRON_DOWN, ink::E6),
    };
    let (kind_icon, kind_color) = match row.kind {
        RowKind::SceneInstance => (icons::BOX_FILLED, colors::INSTANCE),
        RowKind::ModelInstance => (icons::BOX_MODEL, colors::INSTANCE),
        RowKind::Camera => (icons::VIDEO, ink::DDD),
        RowKind::Light => (icons::LIGHTBULB, ink::E6),
        RowKind::Mesh | RowKind::Empty => (icons::BOX, ink::E6),
    };
    let (visibility_icon, visibility_color) = if row.visible {
        (icons::EYE, ink::E6)
    } else {
        (icons::EYE_OFF, ink::DDD)
    };
    // Selected rows get a background; only the active (primary) one is outlined.
    let background = if row.selected {
        colors::ITEM_BG
    } else {
        Color::NONE
    };
    let (border, border_width) = if row.active {
        (colors::ACCENT, 2.0)
    } else {
        (Color::NONE, 0.0)
    };
    let weight = if row.selected {
        Weight::Medium
    } else {
        Weight::Regular
    };
    let name_color = match (row.unmatched, row.instance) {
        (true, _) => ink::DIM,
        (false, true) => colors::INSTANCE,
        (false, false) => ink::DDD,
    };
    let indent = row.depth as f32 * INDENT;
    let name = row.name.clone();
    let label: Box<dyn Scene> = if row.renaming {
        Box::new(rename_field(row.entity, name))
    } else {
        Box::new(bsn! {
            @text(name, 12.0, weight, name_color.with_alpha(alpha))
            Pickable::IGNORE
        })
    };
    let badge = row.added.then_some(Badge::Added);
    let mut row_node = accesskit::Node::new(Role::TreeItem);
    row_node.set_label(row.name.clone());
    row_node.set_level(row.depth + 1);
    row_node.set_selected(row.selected);
    if row.has_children {
        row_node.set_expanded(row.expanded);
    }
    if !row.visible {
        row_node.set_description("Hidden");
    }
    let row_node = AccessibilityNode(row_node);
    let open_button = row.opens.then(|| {
        bsn! {
            Button
            Node { flex_shrink: 0.0 }
            target
            on(open_scene)
            Children [ @icon_sq(icons::CHEVRON_RIGHT, 15.0, ink::B9B9.with_alpha(alpha)) Pickable::IGNORE ]
        }
    });
    let modified_bar = row.modified.then(|| {
        bsn! {
            Node {
                position_type: PositionType::Absolute,
                left: px(-indent - border_width),
                top: px(-border_width),
                width: px(2),
                height: px(ROW_HEIGHT),
            }
            BackgroundColor(colors::INSTANCE)
            Pickable::IGNORE
        }
    });

    bsn! {
        Button
        Node {
            height: px(ROW_HEIGHT),
            flex_shrink: 0.0,
            margin: UiRect::left(px(indent)),
            padding: UiRect { left: px(6), right: px(8), top: px(4), bottom: px(4) },
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
            column_gap: px(4),
            border: UiRect::all(px(border_width)),
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(background)
        HoverBackground { normal: background, hover: colors::ITEM_BG }
        BorderColor { top: border, bottom: border, left: border, right: border }
        target
        TreeRow
        row_node
        on(super::drop_scene_asset)
        on(super::drop_material)
        on(super::context_menu::tree_menu)
        on(select_row)
        on(start_row_drag)
        on(drag_row)
        on(end_row_drag)
        Children [
            Node {
                column_gap: px(4),
                align_items: AlignItems::Center,
                flex_grow: 1.0,
                min_width: px(0),
                overflow: Overflow::clip(),
            }
            Pickable::IGNORE
            Children [
                Button
                Node { flex_shrink: 0.0 }
                target
                ExpandToggle
                on(toggle_expanded)
                Children [ @icon_sq(expander_icon, 15.0, expander_color.with_alpha(alpha)) Pickable::IGNORE ]
                --
                @badged_icon(kind_icon, 15.0, kind_color.with_alpha(alpha), badge)
                --
                @{label}
            ]
            --
            @{open_button}
            --
            Button
            Node { flex_shrink: 0.0 }
            target
            VisibilityToggle
            on(toggle_visibility)
            Children [ @icon_sq(visibility_icon, 15.0, visibility_color.with_alpha(alpha)) Pickable::IGNORE ]
            --
            @{modified_bar}
        ]
    }
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn select_row(
    mut click: On<PointerClick>,
    rows: Query<&RowEntity, With<TreeRow>>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut state: ResMut<SceneTreeState>,
    mut selection: ResMut<Selection>,
    tree: Single<Entity, With<SceneTreeRows>>,
    mut focus: ResMut<InputFocus>,
) {
    let Ok(RowEntity(entity)) = rows.get(click.entity) else {
        return;
    };
    click.propagate(false);
    // The arrow keys go on from here.
    focus.set(*tree, FocusCause::Pressed);
    // The release that ends a drag is not a click.
    let dragging = state.drag.as_ref().is_some_and(|d| !d.entities.is_empty());
    if click.button != PointerButton::Primary || dragging {
        return;
    }
    let entity = *entity;
    let ctrl = keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let state = &mut *state;

    if shift
        && let Some(range) = state
            .anchor
            .and_then(|a| row_range(&state.items, a, entity))
    {
        if !ctrl {
            selection.clear();
        }
        for e in range {
            selection.add(e);
        }
        // The clicked row becomes the primary selection.
        selection.add(entity);
    } else if ctrl {
        selection.toggle(entity);
        state.anchor = Some(entity);
    } else {
        selection.select(entity);
        state.anchor = Some(entity);
        let now = time.elapsed_secs_f64();
        let double = state
            .last_click
            .is_some_and(|(last, at)| last == entity && now - at < DOUBLE_CLICK_SECS);
        if double {
            state.renaming = Some(entity);
            state.last_click = None;
        } else {
            state.last_click = Some((entity, now));
        }
    }
}

/// The entities of the rows from `a` to `b` (inclusive, in either order).
fn row_range(rows: &[TreeItem], a: Entity, b: Entity) -> Option<Vec<Entity>> {
    let a = rows.iter().position(|row| row.entity == a)?;
    let b = rows.iter().position(|row| row.entity == b)?;
    Some(
        rows[a.min(b)..=a.max(b)]
            .iter()
            .map(|row| row.entity)
            .collect(),
    )
}

fn toggle_expanded(
    mut click: On<PointerClick>,
    toggles: Query<&RowEntity, With<ExpandToggle>>,
    mut state: ResMut<SceneTreeState>,
) {
    let Ok(RowEntity(entity)) = toggles.get(click.entity) else {
        return;
    };
    click.propagate(false);
    if click.button == PointerButton::Primary && !state.collapsed.remove(entity) {
        state.collapsed.insert(*entity);
    }
}

/// Opens the scene that a link shows.
fn open_scene(mut click: On<PointerClick>, rows: Query<&RowEntity>, mut commands: Commands) {
    click.propagate(false);
    if click.button == PointerButton::Primary
        && let Ok(&RowEntity(entity)) = rows.get(click.entity)
    {
        commands.queue(move |world: &mut World| super::inspector::open_link(world, entity));
    }
}

fn toggle_visibility(
    mut click: On<PointerClick>,
    toggles: Query<&RowEntity, With<VisibilityToggle>>,
    mut commands: Commands,
) {
    let Ok(RowEntity(entity)) = toggles.get(click.entity) else {
        return;
    };
    click.propagate(false);
    if click.button == PointerButton::Primary {
        let edit = SceneEdit::ToggleVisibility(vec![*entity]);
        commands.queue(move |world: &mut World| {
            edit.commit(world);
        });
    }
}

fn add_entity(click: On<PointerClick>, mut commands: Commands) {
    if click.button == PointerButton::Primary {
        commands.queue(super::new_entity::pick_new_entity);
    }
}

/// Moves the selection with the arrow keys, and opens and closes rows, as in other trees.
fn press_tree_key(
    mut event: On<FocusedInput<KeyboardInput>>,
    tree: Single<Entity, With<SceneTreeRows>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut state: ResMut<SceneTreeState>,
    mut selection: ResMut<Selection>,
) {
    // Not while a name is typed in a row.
    if event.focused_entity != *tree
        || event.input.state != ButtonState::Pressed
        || keys.any_pressed([
            KeyCode::ControlLeft,
            KeyCode::ControlRight,
            KeyCode::AltLeft,
            KeyCode::AltRight,
            KeyCode::SuperLeft,
            KeyCode::SuperRight,
        ])
    {
        return;
    }
    let extend = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    if state.press(event.input.key_code, extend, &mut selection) {
        event.propagate(false);
    }
}

impl SceneTreeState {
    /// Returns whether the key means something here.
    fn press(&mut self, key: KeyCode, extend: bool, selection: &mut Selection) -> bool {
        let current = selection
            .primary()
            .and_then(|entity| self.items.iter().position(|item| item.entity == entity));
        let last = self.items.len().checked_sub(1);
        let item = current.map(|index| self.items[index]);
        let target = match key {
            KeyCode::ArrowDown => current.map_or(Some(0), |index| Some(index + 1)),
            KeyCode::ArrowUp => current.map_or(last, |index| index.checked_sub(1)),
            KeyCode::Home => Some(0),
            KeyCode::End => last,
            KeyCode::ArrowRight => match item {
                Some(item) if item.has_children && !item.expanded => {
                    self.collapsed.remove(&item.entity);
                    None
                }
                Some(item) if item.has_children => current.map(|index| index + 1),
                _ => None,
            },
            KeyCode::ArrowLeft => match (item, current) {
                (Some(item), _) if item.has_children && item.expanded => {
                    self.collapsed.insert(item.entity);
                    None
                }
                (Some(item), Some(index)) => self.items[..index]
                    .iter()
                    .rposition(|other| other.depth < item.depth),
                _ => None,
            },
            _ => return false,
        };
        if let Some(target) = target.and_then(|index| self.items.get(index)) {
            let target = target.entity;
            if extend {
                let anchor = *self
                    .anchor
                    .get_or_insert(selection.primary().unwrap_or(target));
                if let Some(range) = row_range(&self.items, anchor, target) {
                    selection.clear();
                    for entity in range.into_iter().filter(|entity| *entity != target) {
                        selection.add(entity);
                    }
                }
                selection.add(target);
            } else {
                selection.select(target);
                self.anchor = Some(target);
            }
            self.reveal = Some(target);
        }
        true
    }
}

/// The entities of `entities` that have no ancestor in `entities`.
fn topmost(entities: &[Entity], parents: &Query<&ChildOf>) -> Vec<Entity> {
    entities
        .iter()
        .copied()
        .filter(|entity| {
            !parents
                .iter_ancestors(*entity)
                .any(|ancestor| entities.contains(&ancestor))
        })
        .collect()
}

pub(crate) fn delete_selection(world: &mut World) {
    let selected = world.resource::<Selection>().entities().to_vec();
    SceneEdit::Delete(selected).commit(world);
}

/// Selects all top-level entities of the scene.
pub(crate) fn select_all(world: &mut World) {
    RootOrder::refresh(world);
    let roots = world.resource::<RootOrder>().entities.clone();
    let mut selection = world.resource_mut::<Selection>();
    selection.clear();
    for entity in roots {
        selection.add(entity);
    }
}

pub(crate) fn toggle_selected_visibility(world: &mut World) {
    let selected = world.resource::<Selection>().entities().to_vec();
    SceneEdit::ToggleVisibility(selected).commit(world);
}

/// Starts renaming the primary selection in its tree row.
pub(crate) fn rename_selection(world: &mut World) {
    if let Some(primary) = world.resource::<Selection>().primary()
        && world
            .get_entity(primary)
            .is_ok_and(crate::editing::belongs_to_scene)
    {
        let mut state = world.resource_mut::<SceneTreeState>();
        state.renaming = Some(primary);
        state.reveal = Some(primary);
    }
}

// --- Renaming ---------------------------------------------------------------------------------

/// The text field that renames `target`; it starts out holding `initial`.
#[derive(Component, Clone)]
pub(super) struct RenameField {
    target: Entity,
    initial: String,
}

impl Default for RenameField {
    fn default() -> Self {
        Self {
            target: Entity::PLACEHOLDER,
            initial: String::new(),
        }
    }
}

fn rename_field(target: Entity, initial: String) -> impl Scene {
    let field = RenameField { target, initial };
    bsn! {
        @FeathersTextInputContainer
        Node {
            height: px(18),
            flex_grow: 1.0,
            min_width: px(0),
            padding: UiRect::horizontal(px(4)),
            border_radius: BorderRadius::all(px(3)),
        }
        // The theme owns the container's background, so the darker color is set as a token.
        ThemeBackgroundColor(tokens::WINDOW_BG)
        Children [
            @FeathersTextInput
            field
            AutoFocus
            on(rename_keys)
            on(rename_focus_lost)
            on(keep_click)
            on(keep_drag_start)
        ]
    }
}

/// Fills newly spawned rename fields with the current name, all selected.
pub(super) fn init_rename_fields(
    mut fields: Query<(&RenameField, &mut EditableText), Added<RenameField>>,
) {
    for (field, mut text) in &mut fields {
        text.editor_mut().set_text(&field.initial);
        text.queue_edit(TextEdit::SelectAll);
    }
}

/// Ends a rename, applying the typed name or not.
#[derive(SystemParam)]
struct Rename<'w, 's> {
    commands: Commands<'w, 's>,
    fields: Query<'w, 's, (&'static RenameField, &'static EditableText)>,
    state: ResMut<'w, SceneTreeState>,
    selection: Res<'w, Selection>,
    focus: ResMut<'w, InputFocus>,
}

impl Rename<'_, '_> {
    fn finish(&mut self, field: Entity, apply: bool) {
        let Ok((RenameField { target, initial }, text)) = self.fields.get(field) else {
            return;
        };
        // Enter and the focus loss it causes both end up here; only the first one counts.
        if self.state.renaming != Some(*target) {
            return;
        }
        self.state.renaming = None;
        if self.focus.get() == Some(field) {
            self.focus.clear();
        }
        let typed = text.value().to_string();
        let name = typed.trim();
        if !apply || name.is_empty() || name == initial {
            return;
        }
        // Renaming one of the selected entities renames all of them.
        let targets = if self.selection.contains(*target) {
            self.selection.entities().to_vec()
        } else {
            vec![*target]
        };
        let edit = SceneEdit::Rename(targets, name.to_owned());
        self.commands.queue(move |world: &mut World| {
            edit.commit(world);
        });
    }
}

/// Enter applies the new name, Escape cancels.
fn rename_keys(mut key: On<FocusedInput<KeyboardInput>>, mut rename: Rename) {
    if !key.input.state.is_pressed() {
        return;
    }
    let apply = match key.input.logical_key {
        Key::Enter => true,
        Key::Escape => false,
        _ => return,
    };
    key.propagate(false);
    rename.finish(key.focused_entity, apply);
}

/// Clicking elsewhere applies the new name.
fn rename_focus_lost(lost: On<FocusLost>, mut rename: Rename) {
    rename.finish(lost.entity, true);
}

/// Clicks in the rename field must not reach the row (which would change the selection).
fn keep_click(mut click: On<PointerClick>) {
    click.propagate(false);
}

/// Selecting text in the rename field must not drag the row.
fn keep_drag_start(mut drag: On<PointerDragStart>) {
    drag.propagate(false);
}

// --- Drag and drop ----------------------------------------------------------------------------

/// Line (or outline) showing where dragged rows will land.
#[derive(Component, Clone, Default)]
pub(super) struct DropIndicator;

pub(super) fn setup_drop_indicator(mut commands: Commands) {
    commands.spawn((
        Name::new("Scene Tree Drop Indicator"),
        DropIndicator,
        Node {
            position_type: PositionType::Absolute,
            display: Display::None,
            border_radius: BorderRadius::all(px(4)),
            ..default()
        },
        BackgroundColor(colors::ACCENT),
        BorderColor::all(colors::ACCENT),
        GlobalZIndex(i32::MAX - 1),
        Pickable::IGNORE,
    ));
}

/// Drops a row drag whose `PointerDragEnd` never arrived (the button is already up), so the
/// tree, which doesn't rebuild during a drag, can't stay frozen.
pub(super) fn cancel_lost_drag(
    mouse: Res<ButtonInput<MouseButton>>,
    mut state: ResMut<SceneTreeState>,
    mut indicator: Single<&mut Node, With<DropIndicator>>,
) {
    if state.drag.is_some() && !mouse.pressed(MouseButton::Left) {
        state.drag = None;
        indicator.display = Display::None;
    }
}

fn start_row_drag(
    mut drag: On<PointerDragStart>,
    rows: Query<&RowEntity, With<TreeRow>>,
    mut state: ResMut<SceneTreeState>,
) {
    let Ok(RowEntity(entity)) = rows.get(drag.entity) else {
        return;
    };
    drag.propagate(false);
    // Only drags that start on the row itself move it. The chevron and eye are `Button`s, which
    // stop `PointerDragEnd` from bubbling, so a drag started on them would never end here.
    let on_row = drag.original_event_target() == drag.entity;
    if on_row && drag.button == PointerButton::Primary && state.renaming.is_none() {
        state.drag = Some(RowDrag {
            row: drag.entity,
            grabbed: *entity,
            entities: Vec::new(),
            target: None,
        });
    }
}

/// A node's rectangle in logical pixels.
fn logical_rect(node: &ComputedNode, transform: &UiGlobalTransform) -> Rect {
    let scale = node.inverse_scale_factor;
    Rect::from_center_size(transform.translation * scale, node.size * scale)
}

fn drag_row(
    mut drag: On<PointerDrag>,
    row_nodes: Query<(&RowEntity, &ComputedNode, &UiGlobalTransform), With<TreeRow>>,
    container: Single<(&ComputedNode, &UiGlobalTransform), With<SceneTreeRows>>,
    mut state: ResMut<SceneTreeState>,
    selection: Res<Selection>,
    parents: Query<&ChildOf>,
    mut indicator: Single<(&mut Node, &mut BackgroundColor), With<DropIndicator>>,
) {
    if !row_nodes.contains(drag.entity) {
        return;
    }
    drag.propagate(false);
    let state = &mut *state;
    let Some(row_drag) = state.drag.as_mut().filter(|d| d.row == drag.entity) else {
        return;
    };
    if row_drag.entities.is_empty() {
        if drag.distance.length() < DRAG_THRESHOLD {
            return;
        }
        // A selected row drags the whole selection; an unselected one drags just itself.
        let mut entities = if selection.contains(row_drag.grabbed) {
            topmost(selection.entities(), &parents)
        } else {
            vec![row_drag.grabbed]
        };
        let order: HashMap<_, _> = (state.items.iter().enumerate())
            .map(|(index, item)| (item.entity, index))
            .collect();
        entities.sort_by_key(|entity| order.get(entity).copied());
        row_drag.entities = entities;
    }

    let pointer = drag.pointer.position;
    let area = logical_rect(container.0, container.1);
    let mut rows: Vec<(Entity, Rect)> = row_nodes
        .iter()
        // Rows kept only for the drag have no size.
        .filter(|(_, node, _)| node.size.y > 0.0)
        .map(|(RowEntity(entity), node, transform)| (*entity, logical_rect(node, transform)))
        .collect();
    rows.sort_by(|a, b| a.1.min.y.total_cmp(&b.1.min.y));

    // The target, and the indicator: a line at `y` from `x` to the right edge, or an outline.
    let hit = if !area.contains(pointer) {
        None
    } else if let Some(&(entity, rect)) = rows
        .iter()
        .find(|(_, rect)| pointer.y < rect.max.y + ROW_GAP / 2.0)
    {
        let row = state.items.iter().find(|row| row.entity == entity);
        let local = (pointer.y - rect.min.y) / rect.height();
        if local < 0.25 {
            Some((
                HierarchyDrop::Before(entity),
                Indicator::Line(rect.min.x, rect.min.y - ROW_GAP / 2.0),
            ))
        } else if local > 0.75 {
            // Below an expanded parent is where its first child goes.
            if row.is_some_and(|row| row.has_children && row.expanded) {
                let target = HierarchyDrop::Into {
                    parent: entity,
                    first: true,
                };
                Some((
                    target,
                    Indicator::Line(rect.min.x + INDENT, rect.max.y + ROW_GAP / 2.0),
                ))
            } else {
                Some((
                    HierarchyDrop::After(entity),
                    Indicator::Line(rect.min.x, rect.max.y + ROW_GAP / 2.0),
                ))
            }
        } else {
            let target = HierarchyDrop::Into {
                parent: entity,
                first: false,
            };
            Some((target, Indicator::Outline(rect)))
        }
    } else {
        // Empty space below the rows.
        let y = rows
            .last()
            .map_or(area.min.y, |(_, rect)| rect.max.y + ROW_GAP / 2.0);
        Some((HierarchyDrop::RootEnd, Indicator::Line(area.min.x, y)))
    };
    let hit = hit.filter(|(target, _)| drop_allowed(*target, &row_drag.entities, &parents));

    row_drag.target = hit.map(|(target, _)| target);
    let (node, background) = &mut *indicator;
    match hit.map(|(_, indicator)| indicator) {
        None => node.display = Display::None,
        Some(Indicator::Line(x, y)) => {
            node.display = Display::Flex;
            node.left = px(x);
            node.top = px(y - 1.0);
            node.width = px((area.max.x - x).max(0.0));
            node.height = px(2);
            node.border = UiRect::ZERO;
            background.0 = colors::ACCENT;
        }
        Some(Indicator::Outline(rect)) => {
            node.display = Display::Flex;
            node.left = px(rect.min.x);
            node.top = px(rect.min.y);
            node.width = px(rect.width());
            node.height = px(rect.height());
            node.border = UiRect::all(px(2));
            background.0 = colors::ACCENT.with_alpha(0.2);
        }
    }
}

/// How the drop indicator looks.
#[derive(Clone, Copy)]
enum Indicator {
    /// A horizontal line starting at `(x, y)`.
    Line(f32, f32),
    /// An outline around a row.
    Outline(Rect),
}

/// Entities can't be dropped next to or into themselves or their descendants.
fn drop_allowed(target: HierarchyDrop, dragged: &[Entity], parents: &Query<&ChildOf>) -> bool {
    let inside_dragged = |entity: Entity| {
        dragged.contains(&entity)
            || parents
                .iter_ancestors(entity)
                .any(|ancestor| dragged.contains(&ancestor))
    };
    match target {
        HierarchyDrop::Before(entity) | HierarchyDrop::After(entity) => !inside_dragged(entity),
        HierarchyDrop::Into { parent, .. } => !inside_dragged(parent),
        HierarchyDrop::RootEnd => true,
    }
}

fn end_row_drag(
    mut drag: On<PointerDragEnd>,
    mut commands: Commands,
    mut state: ResMut<SceneTreeState>,
    mut indicator: Single<&mut Node, With<DropIndicator>>,
) {
    if state.drag.as_ref().is_none_or(|d| d.row != drag.entity) {
        return;
    }
    drag.propagate(false);
    indicator.display = Display::None;
    if let Some(RowDrag {
        entities,
        target: Some(target),
        ..
    }) = state.drag.take()
        && !entities.is_empty()
    {
        commands.queue(move |world: &mut World| {
            let parent = target.parent(world);
            if SceneEdit::MoveHierarchy(entities, target).commit(world)
                && let Some(parent) = parent
            {
                world.resource_mut::<SceneTreeState>().expand(parent);
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    /// Row names, indented by depth, with `*` for a selected and `~` for an unmatched row.
    fn rows(world: &mut World) -> Vec<String> {
        world
            .run_system_once(|tree: SceneTree, state: Res<SceneTreeState>| {
                tree.items(&state)
                    .iter()
                    .filter_map(|item| tree.row(item, &state))
                    .map(|row| {
                        let mark = |on, mark| if on { mark } else { "" };
                        format!(
                            "{}{}{}{}",
                            "-".repeat(row.depth),
                            mark(row.selected, "*"),
                            mark(row.unmatched, "~"),
                            row.name
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .unwrap()
    }

    #[test]
    fn arrow_keys_select_and_open_rows() {
        let mut world = World::new();
        let [a, b, c, d] = std::array::from_fn(|_| world.spawn_empty().id());
        let item = |entity, depth, has_children| TreeItem {
            entity,
            depth,
            has_children,
            expanded: true,
            unmatched: false,
        };
        // b and c are in a.
        let items = vec![
            item(a, 0, true),
            item(b, 1, false),
            item(c, 1, false),
            item(d, 0, false),
        ];
        let mut state = SceneTreeState { items, ..default() };
        let mut selection = Selection::default();
        for (key, extend, selected) in [
            (KeyCode::ArrowDown, false, vec![a]),
            (KeyCode::ArrowUp, false, vec![a]),
            (KeyCode::ArrowRight, false, vec![b]),
            (KeyCode::ArrowDown, true, vec![b, c]),
            (KeyCode::ArrowDown, true, vec![b, c, d]),
            (KeyCode::ArrowUp, true, vec![b, c]),
            (KeyCode::ArrowLeft, false, vec![a]),
            (KeyCode::End, false, vec![d]),
            (KeyCode::ArrowDown, false, vec![d]),
            (KeyCode::Home, false, vec![a]),
        ] {
            assert!(state.press(key, extend, &mut selection));
            assert_eq!(selection.entities(), selected, "{key:?}");
        }
        assert!(state.press(KeyCode::ArrowLeft, false, &mut selection));
        assert!(state.collapsed.contains(&a));
        state.items[0].expanded = false;
        assert!(state.press(KeyCode::ArrowRight, false, &mut selection));
        assert!(state.collapsed.is_empty());
        assert!(!state.press(KeyCode::KeyA, false, &mut selection));
    }

    #[test]
    fn rows_follow_order_collapse_filter_and_selection() {
        let mut world = World::new();
        world.init_resource::<SceneTreeState>();
        world.init_resource::<Selection>();
        let spawn = |world: &mut World, name: &str| {
            world
                .spawn((Name::new(name.to_owned()), Transform::IDENTITY))
                .id()
        };
        let tank = spawn(&mut world, "Tank");
        let turret = spawn(&mut world, "Turret");
        let barrel = spawn(&mut world, "Barrel");
        let light = spawn(&mut world, "Light");
        world.entity_mut(tank).add_child(turret);
        world.entity_mut(turret).add_child(barrel);
        world.spawn((
            Transform::IDENTITY,
            crate::editing::EditorOnly,
            ChildOf(tank),
        ));
        world.init_resource::<RootOrder>();
        world.resource_mut::<RootOrder>().entities = vec![light, tank];
        world.resource_mut::<Selection>().select(turret);
        assert_eq!(rows(&mut world), ["Light", "Tank", "-*Turret", "--Barrel"]);

        let mut state = world.resource_mut::<SceneTreeState>();
        state.collapsed.insert(tank);
        assert_eq!(rows(&mut world), ["Light", "Tank"]);

        // A filter also searches collapsed parents.
        world.resource_mut::<SceneTreeState>().filter = "barr".into();
        assert_eq!(rows(&mut world), ["~Tank", "-*~Turret", "--Barrel"]);
        world.entity_mut(turret).insert(PointLight::default());
        world.resource_mut::<SceneTreeState>().filter = "has:pointl".into();
        assert_eq!(rows(&mut world), ["~Tank", "-*Turret"]);
        world.resource_mut::<SceneTreeState>().filter = "nothing".into();
        assert!(rows(&mut world).is_empty());
    }

    #[test]
    fn rows_show_instances_and_what_they_change() {
        use crate::scene_instance::InstanceMember;
        use bevy_editor_runtime::instance::SourceEntity;

        let mut world = World::new();
        world.init_resource::<SceneTreeState>();
        world.init_resource::<Selection>();
        let link = world
            .spawn((Name::new("Link"), DynamicWorldRoot::default()))
            .id();
        let part = |world: &mut World, name: &str, id, parent| {
            let member = InstanceMember {
                root: link,
                source: Some(SourceEntity::File(id)),
                owner: Some(link),
            };
            let name = Name::new(name.to_owned());
            world.spawn((name, member, ChildOf(parent))).id()
        };
        let body = part(&mut world, "Body", 4, link);
        part(&mut world, "Hat", 5, body);
        world.init_resource::<RootOrder>();
        world.resource_mut::<RootOrder>().entities = vec![link];
        let marks = |world: &mut World| {
            world
                .run_system_once(|tree: SceneTree, state: Res<SceneTreeState>| {
                    (tree.items(&state).iter())
                        .filter_map(|item| tree.row(item, &state))
                        .map(|row| (row.name, row.instance, row.modified, row.added))
                        .collect::<Vec<_>>()
                })
                .unwrap()
        };
        let row =
            |name: &str, instance, modified, added| (name.to_owned(), instance, modified, added);
        assert_eq!(
            marks(&mut world),
            [
                row("Link", true, false, false),
                row("Body", true, false, false),
                row("Hat", true, false, false),
            ]
        );

        let data: InstanceOverrides = ron::from_str(
            r#"([(target: (source: 5, component: "A", field: ".x", value_type: "f32"), value: "1.0")])"#,
        )
        .unwrap();
        world.entity_mut(link).insert(data);
        world.spawn((Name::new("Extra"), Transform::IDENTITY, ChildOf(link)));
        assert_eq!(
            marks(&mut world),
            [
                row("Link", true, true, false),
                row("Body", true, false, false),
                row("Hat", true, true, false),
                row("Extra", false, false, true),
            ]
        );
        // An added object is enough to mark the link.
        world.entity_mut(link).remove::<InstanceOverrides>();
        assert!(marks(&mut world)[0].2);
    }

    #[test]
    fn window_covers_the_visible_rows_and_moves_in_steps() {
        for count in [0, 1, 7, 100, 10_000] {
            for scroll in [0.0, 13.0, 500.0, 2000.0, 1e6] {
                let end = (count as f32 * ROW_PITCH - 600.0).max(0.0);
                let scroll = f32::min(scroll, end);
                let range = window(scroll, 600.0, count);
                assert!(range.start <= range.end && range.end <= count);
                assert!(range.start as f32 * ROW_PITCH <= scroll);
                assert!(range.end == count || range.end as f32 * ROW_PITCH >= scroll + 600.0);
                assert!(range.len() <= 600 / 27 + 5 * OVERSCAN);
            }
        }
        assert_eq!(window(300.0, 600.0, 1000), window(400.0, 600.0, 1000));
        // Rows and spacers together are as tall as all rows would be.
        let range = window(5000.0, 600.0, 1000);
        let built = range.len() as f32 * ROW_PITCH;
        let total = spacer_height(range.start) + built + spacer_height(1000 - range.end) + ROW_GAP;
        assert_eq!(total, 1000.0 * ROW_PITCH - ROW_GAP);
    }
}
