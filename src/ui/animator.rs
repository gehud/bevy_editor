//! The Animator panel: the states of an animator as a graph, with its layers and parameters.
//!
//! The panel draws the animator as it is in memory. A drag changes a draft, and the end of the drag
//! saves it as one step of undo. While the animator plays, the panel shows what is active, and the
//! values of the parameters belong to the player and not to the file.

mod edits;

use bevy::{
    gltf::Gltf,
    picking::events::{PointerDrag, PointerPress, PointerScroll},
    prelude::*,
    ui::UiGlobalTransform,
    ui_widgets::{Activate, Button},
    window::PrimaryWindow,
};
use bevy_editor_runtime::{
    Animator, AnimatorCondition, AnimatorLayer, AnimatorParameter, AnimatorPlayback,
    AnimatorPlayer, AnimatorState, AnimatorTransition, BlendClip, ClipSource, Motion,
    ParameterTest, ParameterValue,
};

use crate::{
    clip_preview::{self, ClipPreview, change_file},
    editing::Selection,
    extensions::{EditorAppExt, edit_scene_field},
    scene_edit::set_component,
};

use super::{
    asset_files::project_files,
    icons,
    inspector::new_file,
    picker,
    style::{HoverBackground, Weight, colors, hex, icon_sq, ink, text},
    timeline::{clip_choices, model_of, name_of, new_player, source_name, wheel},
    widgets::{block, caption},
};
use edits::{NODE, arrow, distance_to, node_rect};

const PANEL: &str = "bevy.animator";
const ROW: f32 = 22.0;
/// How close the pointer has to be to a line.
const REACH: f32 = 6.0;
/// The size of the circle that transitions are drawn from.
const PORT: f32 = 10.0;
const GRID: f32 = 10.0;
/// The space between the states and the edge of the graph.
const MARGIN: f32 = 24.0;

#[derive(Resource, Default)]
struct AnimatorPanel {
    player: Option<Entity>,
    /// The model of the player, for the names of its animations.
    model: Option<Handle<Gltf>>,
    layer: usize,
    chosen: Option<Chosen>,
    /// The place of the graph at the corner of the panel. `None` shows the states from the first.
    offset: Option<Vec2>,
    press: Option<Press>,
    /// What a drag shows before it is saved.
    draft: Option<Animator>,
    /// Whether Delete is about the graph.
    focused: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Chosen {
    State(usize),
    Transition(usize),
}

#[derive(Clone, Copy, PartialEq)]
enum Press {
    Pan,
    Move {
        state: usize,
        /// The pointer inside the state.
        grab: Vec2,
    },
    /// A new transition from a state, or from "Any State", to the pointer.
    Connect(Option<usize>, Vec2),
    /// The value of a row, when the drag began.
    Slide(Act, f32),
}

/// What a row or a button of the panel does.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
enum Act {
    #[default]
    Choose,
    Play,
    AddState,
    AddLayer,
    Layer(usize),
    LayerName,
    LayerWeight,
    AddPart,
    RemovePart(usize),
    RemoveLayer,
    AddParameter,
    RenameParameter(usize),
    Parameter(usize),
    RemoveParameter(usize),
    StateName,
    StateMotion,
    BlendParameter,
    BlendClip(usize),
    BlendAt(usize),
    AddBlend,
    RemoveBlend(usize),
    Speed,
    Repeat,
    StartHere,
    AddTransition,
    Transition(usize),
    Seconds,
    AtEnd,
    AddCondition,
    ConditionParameter(usize),
    ConditionTest(usize),
    RemoveCondition(usize),
    Delete,
}

/// A line of the lists beside the graph.
#[derive(Clone, PartialEq)]
struct Row {
    title: String,
    heading: bool,
    chosen: bool,
    act: Option<Act>,
    /// Shows a value, which can be clicked too.
    value: Option<Act>,
    /// A small icon at the right.
    icon: Option<(&'static str, f32, Act)>,
}

impl Row {
    fn new(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            heading: false,
            chosen: false,
            act: None,
            value: None,
            icon: None,
        }
    }

    fn heading(title: impl Into<String>) -> Self {
        Self {
            heading: true,
            ..Self::new(title)
        }
    }

    fn act(mut self, act: Act) -> Self {
        self.act = Some(act);
        self
    }

    fn value(mut self, act: Act) -> Self {
        self.value = Some(act);
        self
    }

    fn add(mut self, act: Act) -> Self {
        self.icon = Some((icons::PLUS, 12.0, act));
        self
    }

    fn remove(mut self, act: Act) -> Self {
        self.icon = Some((icons::X_SMALL, 8.0, act));
        self
    }
}

#[derive(Component, Clone, Default)]
struct Panel;

#[derive(Component, Clone, Copy, Default, PartialEq)]
enum Side {
    #[default]
    Left,
    Right,
}

#[derive(Component, Clone, Default)]
struct Graph;

#[derive(Component, Clone, Default)]
struct GraphMarks;

/// Shows the value of a row, or the title of a button.
#[derive(Component, Clone, Copy, Default)]
struct ValueLabel(Act);

/// Shows how much of a state is visible.
#[derive(Component, Clone, Copy, Default)]
struct WeightBar(usize);

pub(super) fn register(app: &mut App) {
    app.init_resource::<AnimatorPanel>()
        .register_editor_panel(PANEL, "Animator", content)
        .add_systems(
            Update,
            (follow_focus, finish_press, update)
                .chain()
                .run_if(any_with_component::<Panel>),
        );
}

fn content() -> impl Scene {
    let side = |side: Side, width: f32| {
        bsn! {
            side
            Node {
                width: px(width), flex_shrink: 0.0, flex_direction: FlexDirection::Column,
                overflow: Overflow::scroll_y(), padding: UiRect::bottom(px(8)),
            }
            BackgroundColor(colors::PANE_BG)
            on(scroll_side)
        }
    };
    bsn! {
        Panel
        Node { flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node {
                flex_shrink: 0.0, padding: UiRect::all(px(5)), column_gap: px(5),
                align_items: AlignItems::Center,
            }
            BackgroundColor(colors::WINDOW_BG)
            Children [
                @button(Act::Choose) -- @button(Act::Play) -- @button(Act::AddState)
            ]
            --
            Node { flex_grow: 1.0, min_height: px(0), overflow: Overflow::clip() }
            Children [
                @side(Side::Left, 200.0)
                --
                Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
                BackgroundColor(hex(0x1B1B1F))
                Graph
                on(press)
                on(drag)
                on(scroll)
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        width: percent(100), height: percent(100),
                    }
                    GraphMarks
                    Pickable::IGNORE
                ]
                --
                @side(Side::Right, 260.0)
            ]
        ]
    }
}

/// A button that shows the value of an action.
fn button(act: Act) -> impl Scene {
    let title = ValueLabel(act);
    bsn! {
        Button
        Node {
            height: px(20), min_width: px(24), padding: UiRect::horizontal(px(8)),
            flex_shrink: 0.0, align_items: AlignItems::Center,
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        act
        on(use_button)
        on(slide)
        Children [ @text("", 12.0, Weight::Regular, ink::E6) title Pickable::IGNORE ]
    }
}

fn row(row: &Row) -> Box<dyn Scene> {
    let (weight, color) = match (row.heading, row.act.is_some()) {
        (true, _) => (Weight::SemiBold, ink::E6),
        (_, true) => (Weight::Regular, ink::E6),
        _ => (Weight::Regular, ink::A8A8),
    };
    let normal = match (row.chosen, row.heading) {
        (true, _) => colors::ITEM_BG_ACTIVE,
        (_, true) => colors::WINDOW_BG,
        _ => Color::NONE,
    };
    let hover = if row.act.is_some() {
        colors::ITEM_BG
    } else {
        normal
    };
    let title = row.title.clone();
    let mut parts: Vec<Box<dyn Scene>> = vec![Box::new(bsn! {
        Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
        Pickable::IGNORE
        Children [ @text(title, 12.0, weight, color) Pickable::IGNORE ]
    })];
    if let Some(value) = row.value {
        parts.push(Box::new(button(value)));
    }
    if let Some((path, size, act)) = row.icon {
        parts.push(Box::new(bsn! {
            Button
            Node {
                width: px(18), height: px(18), flex_shrink: 0.0,
                align_items: AlignItems::Center, justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
            act
            on(use_button)
            Children [ @icon_sq(path, size, ink::B9B9) Pickable::IGNORE ]
        }));
    }
    match row.act {
        Some(act) => Box::new(bsn! {
            Button
            Node {
                height: px(ROW + 2.0), flex_shrink: 0.0, column_gap: px(6),
                padding: UiRect { left: px(8), right: px(6) }, align_items: AlignItems::Center,
            }
            BackgroundColor(normal)
            HoverBackground { normal: normal, hover: hover }
            act
            on(use_button)
            Children [ {parts} ]
        }),
        None => Box::new(bsn! {
            Node {
                height: px(ROW + 2.0), flex_shrink: 0.0, column_gap: px(6),
                padding: UiRect { left: px(8), right: px(6) }, align_items: AlignItems::Center,
            }
            BackgroundColor(normal)
            Children [ {parts} ]
        }),
    }
}

// --- What the panel is about ------------------------------------------------------------------

/// The nearest object with an animator, from the selected one upwards.
fn selected_player(world: &World) -> Option<Entity> {
    let mut next = world.resource::<Selection>().primary();
    while let Some(entity) = next {
        if world.get::<AnimatorPlayer>(entity).is_some() {
            return Some(entity);
        }
        next = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    None
}

fn handle(world: &World) -> Option<Handle<Animator>> {
    let player = world.resource::<AnimatorPanel>().player?;
    Some(world.get::<AnimatorPlayer>(player)?.animator.clone())
}

/// The animator as the panel shows it.
fn shown_animator(world: &World) -> Option<&Animator> {
    if let Some(draft) = &world.resource::<AnimatorPanel>().draft {
        return Some(draft);
    }
    let handle = handle(world)?;
    world.resource::<Assets<Animator>>().get(&handle)
}

fn shown_layer(world: &World) -> Option<&AnimatorLayer> {
    let layer = world.resource::<AnimatorPanel>().layer;
    shown_animator(world)?.layers.get(layer)
}

/// The editor's player, while the animator plays.
fn playing(world: &World) -> Option<Entity> {
    let preview = world.resource::<ClipPreview>();
    let player = world.resource::<AnimatorPanel>().player;
    (preview.animator()).filter(|_| preview.player().is_some() && preview.player() == player)
}

/// The value of a parameter: the one of the player while it plays, or the one in the file.
fn parameter(world: &World, animator: &Animator, index: usize) -> Option<ParameterValue> {
    let parameter = animator.parameters.get(index)?;
    let live = playing(world).and_then(|proxy| {
        let player = world.get::<AnimatorPlayer>(proxy)?;
        let mut values = player.parameters.iter();
        let found = values.find(|other| other.name == parameter.name)?;
        Some(found.value)
    });
    Some(live.unwrap_or(parameter.value))
}

/// The part of the animator that the lists and rows are about.
#[derive(Clone, Copy)]
struct Place {
    layer: usize,
    chosen: Option<Chosen>,
}

impl Place {
    fn layer(self, animator: &mut Animator) -> Option<&mut AnimatorLayer> {
        animator.layers.get_mut(self.layer)
    }

    fn state(self, animator: &mut Animator) -> Option<&mut AnimatorState> {
        match self.chosen {
            Some(Chosen::State(index)) => self.layer(animator)?.states.get_mut(index),
            _ => None,
        }
    }

    fn transition(self, animator: &mut Animator) -> Option<&mut AnimatorTransition> {
        match self.chosen {
            Some(Chosen::Transition(index)) => self.layer(animator)?.transitions.get_mut(index),
            _ => None,
        }
    }

    /// The clips of the chosen state.
    fn blend(self, animator: &mut Animator) -> Option<&mut Vec<BlendClip>> {
        match &mut self.state(animator)?.motion {
            Motion::Blend { clips, .. } => Some(clips),
            _ => None,
        }
    }

    /// A number that can be dragged.
    fn number(self, animator: &mut Animator, act: Act) -> Option<&mut f32> {
        match act {
            Act::LayerWeight => Some(&mut self.layer(animator)?.weight),
            Act::Speed => Some(&mut self.state(animator)?.speed),
            Act::Seconds => Some(&mut self.transition(animator)?.seconds),
            Act::BlendAt(index) => Some(&mut self.blend(animator)?.get_mut(index)?.at),
            Act::Parameter(index) => match &mut animator.parameters.get_mut(index)?.value {
                ParameterValue::Number(number) => Some(number),
                _ => None,
            },
            Act::ConditionTest(index) => {
                let transition = self.transition(animator)?;
                match &mut transition.conditions.get_mut(index)?.test {
                    ParameterTest::Above(limit) | ParameterTest::Below(limit) => Some(limit),
                    _ => None,
                }
            }
            _ => None,
        }
    }
}

fn place(world: &World) -> Place {
    let panel = world.resource::<AnimatorPanel>();
    Place {
        layer: panel.layer,
        chosen: panel.chosen,
    }
}

/// The smallest and largest value that a number can have.
fn limits(act: Act) -> (f32, f32) {
    match act {
        Act::LayerWeight => (0.0, 1.0),
        Act::Seconds => (0.0, f32::MAX),
        _ => (f32::MIN, f32::MAX),
    }
}

fn left_rows(animator: &Animator, panel: &AnimatorPanel) -> Vec<Row> {
    let mut rows = vec![Row::heading("Layers").add(Act::AddLayer)];
    for (index, layer) in animator.layers.iter().enumerate() {
        let mut row = Row::new(&layer.name).act(Act::Layer(index));
        row.chosen = index == panel.layer;
        rows.push(row);
    }
    rows.push(Row::heading("Parameters").add(Act::AddParameter));
    for (index, parameter) in animator.parameters.iter().enumerate() {
        rows.push(
            Row::new(&parameter.name)
                .act(Act::RenameParameter(index))
                .value(Act::Parameter(index))
                .remove(Act::RemoveParameter(index)),
        );
    }
    rows
}

fn transition_title(transition: &AnimatorTransition) -> String {
    let from = match transition.from.as_str() {
        "" => "Any State",
        name => name,
    };
    format!("{from} to {}", transition.to)
}

fn right_rows(
    animator: &Animator,
    panel: &AnimatorPanel,
    clip_name: impl Fn(&ClipSource) -> String,
) -> Vec<Row> {
    let Some(layer) = animator.layers.get(panel.layer) else {
        return Vec::new();
    };
    let state = match panel.chosen {
        Some(Chosen::State(index)) => layer.states.get(index).map(|state| (index, state)),
        _ => None,
    };
    let transition = match panel.chosen {
        Some(Chosen::Transition(index)) => layer.transitions.get(index),
        _ => None,
    };
    if let Some((index, state)) = state {
        let mut rows = vec![
            Row::heading("State"),
            Row::new("Name").value(Act::StateName),
            Row::new("Motion").value(Act::StateMotion),
        ];
        if let Motion::Blend { clips, .. } = &state.motion {
            rows.push(Row::new("Blend by").value(Act::BlendParameter));
            for (index, clip) in clips.iter().enumerate() {
                rows.push(
                    Row::new(format!("{} at", clip_name(&clip.clip)))
                        .act(Act::BlendClip(index))
                        .value(Act::BlendAt(index))
                        .remove(Act::RemoveBlend(index)),
                );
            }
            rows.push(Row::new("Add Clip…").act(Act::AddBlend));
        }
        rows.push(Row::new("Speed").value(Act::Speed));
        rows.push(Row::new("Repeat").value(Act::Repeat));
        if index > 0 {
            rows.push(Row::new("Start with This State").act(Act::StartHere));
        }
        rows.push(Row::new("Delete State").act(Act::Delete));
        rows.push(Row::heading("Transitions").add(Act::AddTransition));
        for (index, transition) in layer.transitions.iter().enumerate() {
            if transition.from == state.name || transition.to == state.name {
                rows.push(Row::new(transition_title(transition)).act(Act::Transition(index)));
            }
        }
        return rows;
    }
    if let Some(transition) = transition {
        let mut rows = vec![
            Row::heading(transition_title(transition)),
            Row::new("Blend for").value(Act::Seconds),
            Row::new("Wait for the end").value(Act::AtEnd),
            Row::heading("Conditions").add(Act::AddCondition),
        ];
        for (index, condition) in transition.conditions.iter().enumerate() {
            rows.push(
                Row::new(&condition.parameter)
                    .act(Act::ConditionParameter(index))
                    .value(Act::ConditionTest(index))
                    .remove(Act::RemoveCondition(index)),
            );
        }
        if transition.conditions.is_empty() && !transition.at_end {
            rows.push(Row::new("None, so it happens at once."));
        }
        rows.push(Row::new("Delete Transition").act(Act::Delete));
        return rows;
    }
    let mut rows = vec![
        Row::heading("Layer"),
        Row::new("Name").value(Act::LayerName),
    ];
    if panel.layer > 0 {
        rows.push(Row::new("Weight").value(Act::LayerWeight));
    }
    rows.push(Row::heading("Animated Parts").add(Act::AddPart));
    for (index, part) in layer.parts.iter().enumerate() {
        rows.push(Row::new(part).remove(Act::RemovePart(index)));
    }
    if layer.parts.is_empty() {
        rows.push(Row::new("Everything"));
    }
    if animator.layers.len() > 1 {
        rows.push(Row::new("Delete Layer").act(Act::RemoveLayer));
    }
    rows
}

/// What a button shows, or `None` if it is hidden.
fn value_text(world: &World, act: Act) -> Option<String> {
    let panel = world.resource::<AnimatorPanel>();
    let model = panel.model.as_ref();
    if act == Act::Choose {
        let Some(handle) = handle(world) else {
            return new_player(world).map(|_| "Choose Animator…".into());
        };
        let path = world.resource::<AssetServer>().get_path(&handle);
        let name = path.and_then(|path| {
            let name = path.path().file_name()?.to_string_lossy();
            Some(name.trim_end_matches(".animator.ron").to_owned())
        });
        return Some(name.unwrap_or_else(|| "None".into()));
    }
    let animator = shown_animator(world)?;
    let layer = animator.layers.get(panel.layer);
    let state = || match panel.chosen? {
        Chosen::State(index) => layer?.states.get(index),
        Chosen::Transition(_) => None,
    };
    let transition = || match panel.chosen? {
        Chosen::Transition(index) => layer?.transitions.get(index),
        Chosen::State(_) => None,
    };
    let yes = |on: bool| if on { "Yes" } else { "No" }.to_owned();
    let number = |number: f32| format!("{}", (number * 1000.0).round() / 1000.0);
    Some(match act {
        Act::Play if playing(world).is_some() => "Stop".into(),
        Act::Play => "Play".into(),
        Act::AddState => layer.map(|_| "Add State".into())?,
        Act::LayerName => layer?.name.clone(),
        Act::LayerWeight => number(layer?.weight),
        Act::Parameter(index) => match parameter(world, animator, index)? {
            ParameterValue::Number(value) => number(value),
            ParameterValue::Flag(on) => if on { "On" } else { "Off" }.into(),
            ParameterValue::Trigger if playing(world).is_some() => "Trigger Now".into(),
            ParameterValue::Trigger => "Trigger".into(),
        },
        Act::StateName => state()?.name.clone(),
        Act::StateMotion => match &state()?.motion {
            Motion::None => "None".into(),
            Motion::Clip(clip) => source_name(world, model, clip),
            Motion::Blend { .. } => "Blend".into(),
        },
        Act::BlendParameter => match &state()?.motion {
            Motion::Blend { parameter, .. } if !parameter.is_empty() => parameter.clone(),
            _ => "Choose…".into(),
        },
        Act::BlendAt(index) => match &state()?.motion {
            Motion::Blend { clips, .. } => number(clips.get(index)?.at),
            _ => return None,
        },
        Act::Speed => number(state()?.speed),
        Act::Repeat => yes(state()?.repeat),
        Act::Seconds => format!("{} s", number(transition()?.seconds)),
        Act::AtEnd => yes(transition()?.at_end),
        Act::ConditionTest(index) => {
            edits::test_text(match transition()?.conditions.get(index)?.test {
                ParameterTest::Above(limit) => {
                    ParameterTest::Above((limit * 1000.0).round() / 1000.0)
                }
                ParameterTest::Below(limit) => {
                    ParameterTest::Below((limit * 1000.0).round() / 1000.0)
                }
                test => test,
            })
        }
        _ => return None,
    })
}

// --- Drawing ----------------------------------------------------------------------------------

/// Everything that the graph depends on.
#[derive(PartialEq, Default)]
struct ShownGraph {
    marks: Option<Entity>,
    layer: Option<AnimatorLayer>,
    motions: Vec<String>,
    chosen: Option<Chosen>,
    offset: Vec2,
    size: Vec2,
    line: Option<(Option<usize>, Vec2)>,
    help: String,
}

type GraphNode = (&'static ComputedNode, &'static UiGlobalTransform);

fn update(
    world: &mut World,
    graphs: &mut QueryState<GraphNode, With<Graph>>,
    marks: &mut QueryState<Entity, With<GraphMarks>>,
    sides: &mut QueryState<(Entity, &Side)>,
    mut shown: Local<ShownGraph>,
    mut shown_rows: Local<[(Option<Entity>, Vec<Row>); 2]>,
) {
    let size = match graphs.single(world) {
        Ok((node, _)) => node.size * node.inverse_scale_factor,
        Err(_) => return,
    };
    let Ok(marks) = marks.single(world) else {
        return;
    };
    if size.min_element() <= 0.0 {
        return;
    }
    let player = selected_player(world);
    if player != world.resource::<AnimatorPanel>().player {
        if playing(world).is_some() {
            clip_preview::stop(world);
        }
        let model = (player.or_else(|| new_player(world))).and_then(|p| model_of(world, p));
        *world.resource_mut::<AnimatorPanel>() = AnimatorPanel {
            player,
            model,
            ..default()
        };
    }
    forget_missing(world);

    let panel = world.resource::<AnimatorPanel>();
    let animator = shown_animator(world);
    let name = |clip: &ClipSource| source_name(world, panel.model.as_ref(), clip);
    let rows = match animator {
        Some(animator) => [
            left_rows(animator, panel),
            right_rows(animator, panel, name),
        ],
        None => default(),
    };
    let layer = shown_layer(world);
    let motion = |state: &AnimatorState| match &state.motion {
        Motion::None => "Nothing".into(),
        Motion::Clip(clip) => name(clip),
        Motion::Blend { parameter, .. } => format!("Blend by {parameter}"),
    };
    let next = ShownGraph {
        marks: Some(marks),
        layer: layer.cloned(),
        motions: (layer.into_iter())
            .flat_map(|layer| layer.states.iter().map(motion))
            .collect(),
        chosen: panel.chosen,
        offset: offset(panel, layer),
        size,
        line: match panel.press {
            Some(Press::Connect(from, to)) => Some((from, to)),
            _ => None,
        },
        help: help(world),
    };
    if *shown != next {
        *shown = next;
        draw_graph(world, &shown);
    }
    let places: Vec<_> = sides
        .iter(world)
        .map(|(entity, side)| (entity, *side))
        .collect();
    for (entity, side) in places {
        let index = usize::from(side == Side::Right);
        // The row with the value that is dragged has to stay.
        if shown_rows[index].0 == Some(entity) && shown_rows[index].1 == rows[index] {
            continue;
        }
        let scenes: Vec<_> = rows[index].iter().map(row).collect();
        (world.commands().entity(entity))
            .despawn_related::<Children>()
            .apply_scene(bsn! { Children [ {scenes} ] });
        shown_rows[index] = (Some(entity), rows[index].clone());
    }
    world.flush();
    update_labels(world);
}

/// Undo and other panels can remove what is chosen.
fn forget_missing(world: &mut World) {
    let place = place(world);
    let mut wanted = place;
    if let Some(animator) = shown_animator(world) {
        wanted.layer = place.layer.min(animator.layers.len().saturating_sub(1));
        let layer = animator.layers.get(wanted.layer);
        let exists = layer.is_some_and(|layer| match place.chosen {
            Some(Chosen::State(index)) => index < layer.states.len(),
            Some(Chosen::Transition(index)) => index < layer.transitions.len(),
            None => true,
        });
        if !exists || wanted.layer != place.layer {
            wanted.chosen = None;
        }
    }
    if (wanted.layer, wanted.chosen) != (place.layer, place.chosen) {
        let mut panel = world.resource_mut::<AnimatorPanel>();
        (panel.layer, panel.chosen) = (wanted.layer, wanted.chosen);
    }
}

fn offset(panel: &AnimatorPanel, layer: Option<&AnimatorLayer>) -> Vec2 {
    let first = || {
        let corner = layer.and_then(|layer| node_rect(layer, None));
        corner.map_or(Vec2::ZERO, |rect| rect.min - MARGIN)
    };
    panel.offset.unwrap_or_else(first)
}

fn help(world: &World) -> String {
    let panel = world.resource::<AnimatorPanel>();
    let Some(player) = panel.player else {
        return match new_player(world) {
            None => "Select an object to animate.".into(),
            Some(entity) => format!(
                "{} has no animator. Choose one, or make a new one.",
                name_of(world, entity)
            ),
        };
    };
    match shown_layer(world) {
        None if shown_animator(world).is_none() => {
            format!("Choose an animator for {}.", name_of(world, player))
        }
        None => "Add a layer.".into(),
        Some(layer) if layer.states.is_empty() => {
            "Add a state for each thing that the character does.".into()
        }
        _ => String::new(),
    }
}

/// A line between two places.
fn line((a, b): (Vec2, Vec2), width: f32, color: Color) -> Box<dyn Scene> {
    let length = a.distance(b);
    let corner = a.midpoint(b) - Vec2::new(length, width) / 2.0;
    let rotation = Rot2::radians((b - a).to_angle());
    Box::new(bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(corner.x), top: px(corner.y), width: px(length), height: px(width),
        }
        UiTransform { rotation: rotation }
        BackgroundColor(color)
        Pickable::IGNORE
    })
}

/// A line with the head of an arrow in its middle.
fn draw_arrow(drawn: &mut Vec<Box<dyn Scene>>, (a, b): (Vec2, Vec2), color: Color, width: f32) {
    drawn.push(line((a, b), width, color));
    let along = (b - a).normalize_or(Vec2::X);
    let aside = Vec2::new(-along.y, along.x);
    let tip = a.midpoint(b) + along * 5.0;
    for side in [1.0, -1.0] {
        let end = tip - along * 8.0 + aside * side * 5.0;
        // Longer, so that the corner is closed.
        drawn.push(line((end, tip + along * 0.7), width + 0.5, color));
    }
}

fn draw_graph(world: &mut World, shown: &ShownGraph) {
    let Some(marks) = shown.marks else {
        return;
    };
    let mut drawn: Vec<Box<dyn Scene>> = Vec::new();
    let at = |place: Vec2| place - shown.offset;
    if let Some(layer) = &shown.layer
        && !layer.states.is_empty()
    {
        for index in 0..layer.transitions.len() {
            let Some((a, b)) = arrow(layer, index) else {
                continue;
            };
            let (color, width) = if shown.chosen == Some(Chosen::Transition(index)) {
                (hex(0x4A9BFF), 2.5)
            } else {
                (hex(0x8A8A90), 1.5)
            };
            draw_arrow(&mut drawn, (at(a), at(b)), color, width);
        }
        if let Some((from, to)) = shown.line
            && let Some(rect) = node_rect(layer, from)
        {
            let start = Vec2::new(rect.max.x, rect.center().y);
            draw_arrow(&mut drawn, (at(start), at(to)), hex(0x4A9BFF), 2.0);
        }
        for state in std::iter::once(None).chain((0..layer.states.len()).map(Some)) {
            draw_node(&mut drawn, layer, state, shown);
        }
    }
    if !shown.help.is_empty() {
        drawn.push(caption(Vec2::splat(16.0), shown.help.clone(), ink::B9B9));
    }
    (world.commands().entity(marks))
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {drawn} ] });
}

fn draw_node(
    drawn: &mut Vec<Box<dyn Scene>>,
    layer: &AnimatorLayer,
    state: Option<usize>,
    shown: &ShownGraph,
) {
    let Some(rect) = node_rect(layer, state) else {
        return;
    };
    let corner = rect.min - shown.offset;
    let (title, detail) = match state {
        Some(state) => (
            layer.states[state].name.clone(),
            shown.motions.get(state).cloned().unwrap_or_default(),
        ),
        None => ("Any State".into(), "From whatever is active".into()),
    };
    let border = match state {
        Some(state) if shown.chosen == Some(Chosen::State(state)) => hex(0x4A9BFF),
        Some(0) => hex(0x6E9E4F),
        _ => colors::ITEM_BORDER,
    };
    let background = match state {
        Some(_) => colors::ITEM_BG,
        None => colors::WINDOW_BG,
    };
    let bar = state.map(|state| -> Box<dyn Scene> {
        let bar = WeightBar(state);
        Box::new(bsn! {
            Node {
                position_type: PositionType::Absolute,
                left: px(0), bottom: px(0), height: px(3), width: percent(0),
            }
            BackgroundColor(hex(0x8CC265))
            bar
            Pickable::IGNORE
        })
    });
    let bar: Vec<_> = bar.into_iter().collect();
    drawn.push(Box::new(bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(corner.x), top: px(corner.y), width: px(NODE.x), height: px(NODE.y),
            flex_direction: FlexDirection::Column, justify_content: JustifyContent::Center,
            padding: UiRect::horizontal(px(10)), border: UiRect::all(px(1.5)),
            border_radius: BorderRadius::all(px(6)), overflow: Overflow::clip(),
        }
        BackgroundColor(background)
        BorderColor::all(border)
        Pickable::IGNORE
        Children [
            @text(title, 12.0, Weight::Medium, ink::E6) Pickable::IGNORE
            --
            @text(detail, 10.0, Weight::Regular, ink::A8A8) Pickable::IGNORE
            --
            {bar}
        ]
    }));
    let port = Vec2::new(rect.max.x, rect.center().y) - shown.offset;
    drawn.push(block(
        Rect::from_center_size(port, Vec2::splat(PORT)),
        hex(0x8A8A90),
        PORT / 2.0,
    ));
}

fn update_labels(world: &mut World) {
    let labels: Vec<_> = (world.query::<(Entity, &ValueLabel)>().iter(world))
        .map(|(entity, label)| (entity, label.0))
        .collect();
    for (entity, act) in labels {
        let value = value_text(world, act);
        let parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
        if let Some(mut text) = world.get_mut::<Text>(entity)
            && let Some(value) = &value
            && text.0 != *value
        {
            text.0.clone_from(value);
        }
        if let Some(mut node) = parent.and_then(|parent| world.get_mut::<Node>(parent)) {
            let display = if value.is_some() {
                Display::Flex
            } else {
                Display::None
            };
            if node.display != display {
                node.display = display;
            }
        }
    }
    let layer = world.resource::<AnimatorPanel>().layer;
    let weights: Vec<f32> = playing(world)
        .and_then(|proxy| world.get::<AnimatorPlayback>(proxy))
        .map(|playback| playback.weights(layer).map(|(_, weight)| weight).collect())
        .unwrap_or_default();
    let mut bars = world.query::<(&WeightBar, &mut Node)>();
    for (bar, mut node) in bars.iter_mut(world) {
        let width = percent(100.0 * weights.get(bar.0).copied().unwrap_or(0.0));
        if node.width != width {
            node.width = width;
        }
    }
}

// --- Pointer ----------------------------------------------------------------------------------

type GraphPlaces<'w, 's> = Query<'w, 's, GraphNode, With<Graph>>;

/// A place in the panel, from the position of a pointer in the window.
fn local(graphs: &GraphPlaces, pointer: Vec2) -> Option<Vec2> {
    let (node, transform) = graphs.single().ok()?;
    let corner = (transform.translation - node.size / 2.0) * node.inverse_scale_factor;
    Some(pointer - corner)
}

fn graph_size(world: &mut World) -> Vec2 {
    let mut graphs = world.query_filtered::<&ComputedNode, With<Graph>>();
    (graphs.single(world)).map_or(Vec2::ONE, |node| node.size * node.inverse_scale_factor)
}

fn press(event: On<PointerPress>, graphs: GraphPlaces, mut commands: Commands) {
    if let Some(at) = local(&graphs, event.pointer.position)
        && event.button == PointerButton::Primary
    {
        commands.queue(move |world: &mut World| start_press(world, at));
    }
}

/// The state at a place of the graph.
fn state_at(layer: &AnimatorLayer, at: Vec2) -> Option<usize> {
    let inside = |index: &usize| node_rect(layer, Some(*index)).is_some_and(|r| r.contains(at));
    (0..layer.states.len()).rev().find(inside)
}

fn start_press(world: &mut World, at: Vec2) {
    let Some(layer) = shown_layer(world) else {
        return;
    };
    let at = at + offset(world.resource::<AnimatorPanel>(), Some(layer));
    let port = |state: &Option<usize>| {
        let rect = node_rect(layer, *state);
        rect.is_some_and(|r| at.distance(Vec2::new(r.max.x, r.center().y)) <= PORT)
    };
    let mut nodes = (0..layer.states.len()).map(Some).chain([None]);
    let near = |index: &usize| arrow(layer, *index).map(|line| distance_to(at, line));
    let (press, chosen) = if layer.states.is_empty() {
        (Press::Pan, None)
    } else if let Some(from) = nodes.find(port) {
        (Press::Connect(from, at), from.map(Chosen::State))
    } else if let Some(state) = state_at(layer, at) {
        let grab = at - layer.states[state].position;
        (Press::Move { state, grab }, Some(Chosen::State(state)))
    } else {
        let line = (0..layer.transitions.len())
            .filter(|index| near(index).is_some_and(|distance| distance <= REACH))
            .min_by(|a, b| {
                near(a)
                    .partial_cmp(&near(b))
                    .unwrap_or(std::cmp::Ordering::Equal)
            });
        (Press::Pan, line.map(Chosen::Transition))
    };
    let mut panel = world.resource_mut::<AnimatorPanel>();
    (panel.press, panel.chosen) = (Some(press), chosen);
}

fn drag(event: On<PointerDrag>, graphs: GraphPlaces, mut commands: Commands) {
    let Some(at) = local(&graphs, event.pointer.position) else {
        return;
    };
    let (primary, delta) = (event.button == PointerButton::Primary, event.delta);
    let far = event.distance.length() >= 3.0;
    commands.queue(move |world: &mut World| {
        let place = place(world);
        let offset = offset(world.resource::<AnimatorPanel>(), shown_layer(world));
        let press = world.resource::<AnimatorPanel>().press;
        match press {
            Some(Press::Move { state, grab }) if primary => {
                if !far {
                    return;
                }
                let Some(mut animator) = shown_animator(world).cloned() else {
                    return;
                };
                let moved = (place.layer(&mut animator)).and_then(|l| l.states.get_mut(state));
                if let Some(moved) = moved {
                    moved.position = ((at + offset - grab) / GRID).round() * GRID;
                }
                let mut panel = world.resource_mut::<AnimatorPanel>();
                // The view must not follow the first state.
                panel.offset = Some(offset);
                panel.draft = Some(animator);
            }
            Some(Press::Connect(from, _)) if primary => {
                let press = Press::Connect(from, at + offset);
                world.resource_mut::<AnimatorPanel>().press = Some(press);
            }
            _ => world.resource_mut::<AnimatorPanel>().offset = Some(offset - delta),
        }
    });
}

fn scroll(mut event: On<PointerScroll>, mut commands: Commands) {
    event.propagate(false);
    let lines = wheel(&event);
    let sideways = match event.unit {
        bevy::input::mouse::MouseScrollUnit::Line => event.x,
        bevy::input::mouse::MouseScrollUnit::Pixel => event.x / 20.0,
    };
    commands.queue(move |world: &mut World| {
        let offset = offset(world.resource::<AnimatorPanel>(), shown_layer(world));
        let by = Vec2::new(sideways, lines) * 30.0;
        world.resource_mut::<AnimatorPanel>().offset = Some(offset - by);
    });
}

fn scroll_side(
    mut event: On<PointerScroll>,
    mut sides: Query<(&mut ScrollPosition, &ComputedNode), With<Side>>,
) {
    event.propagate(false);
    let lines = wheel(&event);
    let Ok((mut position, node)) = sides.get_mut(event.entity) else {
        return;
    };
    let room = (node.content_size.y - node.size.y).max(0.0) * node.inverse_scale_factor;
    position.y = (position.y - lines * ROW).clamp(0.0, room);
}

/// Dragging a number to the side changes it.
fn slide(mut event: On<PointerDrag>, acts: Query<&Act>, mut commands: Commands) {
    let Ok(&act) = acts.get(event.entity) else {
        return;
    };
    event.propagate(false);
    let (distance, primary) = (event.distance.x, event.button == PointerButton::Primary);
    if !primary {
        return;
    }
    commands.queue(move |world: &mut World| {
        let place = place(world);
        let start = match world.resource::<AnimatorPanel>().press {
            Some(Press::Slide(other, start)) if other == act => start,
            _ => {
                let Some(animator) = shown_animator(world) else {
                    return;
                };
                let value = match (act, playing(world)) {
                    (Act::Parameter(index), Some(_)) => match parameter(world, animator, index) {
                        Some(ParameterValue::Number(number)) => Some(number),
                        _ => None,
                    },
                    _ => place.number(&mut animator.clone(), act).copied(),
                };
                // A click can move a little.
                let Some(value) = value.filter(|_| distance.abs() >= 3.0) else {
                    return;
                };
                world.resource_mut::<AnimatorPanel>().press = Some(Press::Slide(act, value));
                value
            }
        };
        let (min, max) = limits(act);
        let value = ((start + distance * 0.01) * 100.0).round() / 100.0;
        set_number(world, place, act, value.clamp(min, max), false);
    });
}

/// Changes a number of the player or the file. A drag is only saved at its end.
fn set_number(world: &mut World, place: Place, act: Act, value: f32, save: bool) {
    if let (Act::Parameter(index), Some(proxy)) = (act, playing(world)) {
        return set_live(world, proxy, index, ParameterValue::Number(value));
    }
    let change = |animator: &mut Animator| {
        if let Some(number) = place.number(animator, act) {
            *number = value;
        }
    };
    if save {
        return edit(world, change);
    }
    if let Some(mut animator) = shown_animator(world).cloned() {
        change(&mut animator);
        world.resource_mut::<AnimatorPanel>().draft = Some(animator);
    }
}

fn set_live(world: &mut World, proxy: Entity, index: usize, value: ParameterValue) {
    let parameter = shown_animator(world).and_then(|animator| animator.parameters.get(index));
    if let Some(name) = parameter.map(|parameter| parameter.name.clone())
        && let Some(mut player) = world.get_mut::<AnimatorPlayer>(proxy)
    {
        player.set(&name, value);
    }
}

fn finish_press(world: &mut World) {
    let panel = world.resource::<AnimatorPanel>();
    if panel.press.is_none() && panel.draft.is_none() {
        return;
    }
    let canceled = (world.resource::<ButtonInput<KeyCode>>()).just_pressed(KeyCode::Escape);
    let held = world.resource::<ButtonInput<MouseButton>>();
    if !canceled && held.pressed(MouseButton::Left) {
        return;
    }
    let place = place(world);
    let mut panel = world.resource_mut::<AnimatorPanel>();
    let (press, draft) = (panel.press.take(), panel.draft.take());
    if canceled {
        return;
    }
    if let Some(draft) = draft {
        return edit(world, |animator| *animator = draft);
    }
    if let Some(Press::Connect(from, at)) = press {
        let to = shown_layer(world).and_then(|layer| state_at(layer, at));
        if let Some(to) = to.filter(|to| Some(*to) != from) {
            connect(world, place.layer, from, to);
        }
    }
}

fn connect(world: &mut World, layer: usize, from: Option<usize>, to: usize) {
    let mut added = None;
    edit(world, |animator| {
        let Some(layer) = animator.layers.get_mut(layer) else {
            return;
        };
        let name = |index: usize| layer.states.get(index).map(|state| state.name.clone());
        let (Some(from), Some(to)) = (from.map_or(Some(String::new()), name), name(to)) else {
            return;
        };
        layer.transitions.push(AnimatorTransition {
            from,
            to,
            ..default()
        });
        added = Some(layer.transitions.len() - 1);
    });
    if let Some(added) = added {
        world.resource_mut::<AnimatorPanel>().chosen = Some(Chosen::Transition(added));
    }
}

/// Delete is about the graph after a click in it.
fn follow_focus(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Query<&Window, With<PrimaryWindow>>,
    panels: Query<GraphNode, With<Panel>>,
    mut panel: ResMut<AnimatorPanel>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let window = window.single().ok();
    let cursor = window.and_then(Window::physical_cursor_position);
    let inside = panels.single().is_ok_and(|(node, transform)| {
        cursor.is_some_and(|cursor| node.contains_point(*transform, cursor))
    });
    if panel.focused != inside {
        panel.focused = inside;
    }
}

// --- Commands ---------------------------------------------------------------------------------

/// Changes the file as one step of undo.
fn edit(world: &mut World, change: impl FnOnce(&mut Animator)) {
    let Some(handle) = handle(world) else {
        return;
    };
    let Some(before) = world.resource::<Assets<Animator>>().get(&handle).cloned() else {
        return;
    };
    let mut after = before.clone();
    change(&mut after);
    change_file(world, &handle, before, after);
}

fn use_button(event: On<Activate>, acts: Query<&Act>, mut commands: Commands) {
    if let Ok(&act) = acts.get(event.entity) {
        commands.queue(move |world: &mut World| {
            // The end of a drag is no click.
            if !matches!(
                world.resource::<AnimatorPanel>().press,
                Some(Press::Slide(..))
            ) {
                run(world, act);
            }
        });
    }
}

/// Asks for a name and gives it to `then`.
fn ask_name(
    world: &mut World,
    title: &str,
    old: &str,
    then: impl FnOnce(&mut Animator, &str) + Send + Sync + 'static,
) {
    crate::dialog::prompt(world, title, old, "OK", move |world, name| {
        let name = name.trim();
        if !name.is_empty() {
            edit(world, |animator| then(animator, name));
        }
    });
}

fn pick_clip(
    world: &mut World,
    then: impl FnOnce(&mut Animator, ClipSource) + Send + Sync + 'static,
) {
    let model = world.resource::<AnimatorPanel>().model.clone();
    let (items, clips) = clip_choices(world, model.as_ref());
    if items.is_empty() {
        let text = "The model has no animations, and the project has no clips. Make one in the \
                    Timeline first.";
        return crate::dialog::message(world, "Animation", text);
    }
    picker::open(world, "Animation", items, move |world, index| {
        let clip = clips[index].load(world);
        edit(world, |animator| then(animator, clip));
    });
}

fn pick_parameter(
    world: &mut World,
    numbers: bool,
    then: impl FnOnce(&mut Animator, &AnimatorParameter) + Send + Sync + 'static,
) {
    let parameters = shown_animator(world).map(|animator| animator.parameters.clone());
    let mut parameters = parameters.unwrap_or_default();
    parameters.retain(|p| !numbers || matches!(p.value, ParameterValue::Number(_)));
    if parameters.is_empty() {
        let kind = if numbers { "number" } else { "parameter" };
        let text = format!("Add a {kind} to the parameters first. The game sets its value.");
        return crate::dialog::message(world, "Parameters", text);
    }
    let kind = |parameter: &AnimatorParameter| match parameter.value {
        ParameterValue::Number(_) => "Number",
        ParameterValue::Flag(_) => "Flag",
        ParameterValue::Trigger => "Trigger",
    };
    let items = parameters
        .iter()
        .map(|p| picker::Item::new(&p.name, kind(p)));
    let items = items.collect();
    picker::open(world, "Parameter", items, move |world, index| {
        edit(world, |animator| then(animator, &parameters[index]));
    });
}

/// Asks for a number that can also be dragged.
fn ask_number(world: &mut World, place: Place, act: Act, old: f32) {
    crate::dialog::prompt(world, "Value", old.to_string(), "OK", move |world, text| {
        if let Ok(value) = text.trim().parse::<f32>()
            && value.is_finite()
        {
            let (min, max) = limits(act);
            set_number(world, place, act, value.clamp(min, max), true);
        }
    });
}

fn run(world: &mut World, act: Act) {
    match act {
        Act::Choose => return choose(world),
        Act::Play => return play(world),
        _ => {}
    }
    let Some(animator) = shown_animator(world).cloned() else {
        return;
    };
    let place = place(world);
    let choose = |world: &mut World, chosen: Option<Chosen>| {
        world.resource_mut::<AnimatorPanel>().chosen = chosen;
    };
    let mut copy = animator.clone();
    let state = place.state(&mut copy).cloned();
    let transition = place.transition(&mut copy).cloned();
    let layer = animator.layers.get(place.layer);
    match act {
        Act::Choose | Act::Play => {}
        Act::AddState => {
            let offset = offset(world.resource::<AnimatorPanel>(), layer);
            let count = layer.map_or(0, |layer| layer.states.len());
            // Below the last one.
            let last = layer.and_then(|layer| node_rect(layer, count.checked_sub(1)));
            let at = last.map_or(offset + MARGIN, |rect| {
                rect.min + Vec2::new(0.0, NODE.y + 30.0)
            });
            let size = graph_size(world);
            let end = (at + NODE + MARGIN - size).max(offset);
            let offset = end.min(at - MARGIN);
            edit(world, |animator| {
                if let Some(layer) = place.layer(animator) {
                    edits::add_state(layer, "State", at);
                }
            });
            let mut panel = world.resource_mut::<AnimatorPanel>();
            (panel.chosen, panel.offset) = (Some(Chosen::State(count)), Some(offset));
        }
        Act::AddLayer => {
            let count = animator.layers.len();
            ask_name(
                world,
                "Name of the layer",
                "Layer",
                move |animator, name| {
                    let name = {
                        let names = animator.layers.iter().map(|layer| layer.name.as_str());
                        edits::free_name(name, names)
                    };
                    animator.layers.push(AnimatorLayer { name, ..default() });
                },
            );
            let mut panel = world.resource_mut::<AnimatorPanel>();
            (panel.chosen, panel.offset) = (None, None);
            if count == 0 {
                panel.layer = 0;
            }
        }
        Act::Layer(index) => {
            let mut panel = world.resource_mut::<AnimatorPanel>();
            if panel.layer != index {
                (panel.layer, panel.offset) = (index, None);
            }
            panel.chosen = None;
        }
        Act::LayerName => {
            let old = layer.map(|layer| layer.name.clone()).unwrap_or_default();
            ask_name(world, "Name of the layer", &old, move |animator, name| {
                if let Some(layer) = place.layer(animator) {
                    layer.name = name.into();
                }
            });
        }
        Act::AddPart => add_part(world, place),
        Act::RemovePart(index) => edit(world, |animator| {
            if let Some(layer) = place.layer(animator)
                && index < layer.parts.len()
            {
                layer.parts.remove(index);
            }
        }),
        Act::RemoveLayer => edit(world, |animator| {
            if place.layer < animator.layers.len() {
                animator.layers.remove(place.layer);
            }
        }),
        Act::AddParameter => add_parameter(world),
        Act::RenameParameter(index) => {
            let Some(parameter) = animator.parameters.get(index) else {
                return;
            };
            let title = "Name of the parameter";
            ask_name(world, title, &parameter.name, move |animator, name| {
                edits::rename_parameter(animator, index, name);
            });
        }
        Act::Parameter(index) => {
            let Some(value) = parameter(world, &animator, index) else {
                return;
            };
            let proxy = playing(world);
            match (value, proxy) {
                (ParameterValue::Number(number), _) => ask_number(world, place, act, number),
                (ParameterValue::Flag(on), Some(proxy)) => {
                    set_live(world, proxy, index, ParameterValue::Flag(!on));
                }
                (ParameterValue::Trigger, Some(proxy)) => {
                    set_live(world, proxy, index, ParameterValue::Trigger);
                }
                (ParameterValue::Flag(on), None) => edit(world, |animator| {
                    animator.parameters[index].value = ParameterValue::Flag(!on);
                }),
                (ParameterValue::Trigger, None) => {
                    let text = "Play the animator to pull its triggers.";
                    crate::dialog::message(world, "Trigger", text);
                }
            }
        }
        Act::RemoveParameter(index) => {
            let Some(parameter) = animator.parameters.get(index) else {
                return;
            };
            if edits::is_used(&animator, &parameter.name) {
                let text = format!(
                    "Blends or transitions use \"{}\". Remove it there first.",
                    parameter.name
                );
                return crate::dialog::message(world, "Parameters", text);
            }
            edit(world, |animator| {
                animator.parameters.remove(index);
            });
        }
        Act::StateName => {
            let Some(state) = state else {
                return;
            };
            ask_name(
                world,
                "Name of the state",
                &state.name,
                move |animator, name| {
                    if let (Some(Chosen::State(index)), Some(layer)) =
                        (place.chosen, place.layer(animator))
                    {
                        edits::rename_state(layer, index, name);
                    }
                },
            );
        }
        Act::StateMotion => choose_motion(world, place),
        Act::BlendParameter => pick_parameter(world, true, move |animator, chosen| {
            if let Some(state) = place.state(animator)
                && let Motion::Blend { parameter, .. } = &mut state.motion
            {
                parameter.clone_from(&chosen.name);
            }
        }),
        Act::BlendClip(index) => pick_clip(world, move |animator, clip| {
            if let Some(blend) = place.blend(animator).and_then(|clips| clips.get_mut(index)) {
                blend.clip = clip;
            }
        }),
        Act::AddBlend => pick_clip(world, move |animator, clip| {
            if let Some(clips) = place.blend(animator) {
                let last = clips.iter().map(|clip| clip.at).reduce(f32::max);
                let at = last.map_or(0.0, |last| last + 1.0);
                clips.push(BlendClip { at, clip });
            }
        }),
        Act::RemoveBlend(index) => edit(world, |animator| {
            if let Some(clips) = place.blend(animator).filter(|clips| index < clips.len()) {
                clips.remove(index);
            }
        }),
        Act::Repeat => edit(world, |animator| {
            if let Some(state) = place.state(animator) {
                state.repeat = !state.repeat;
            }
        }),
        Act::StartHere => {
            if let Some(Chosen::State(index)) = place.chosen {
                edit(world, |animator| {
                    if let Some(layer) = place.layer(animator) {
                        edits::start_with(layer, index);
                    }
                });
                choose(world, Some(Chosen::State(0)));
            }
        }
        Act::AddTransition => {
            let (Some(Chosen::State(from)), Some(layer)) = (place.chosen, layer) else {
                return;
            };
            let states: Vec<usize> = (0..layer.states.len())
                .filter(|index| *index != from)
                .collect();
            let items = states.iter().map(|index| {
                let state = &layer.states[*index];
                picker::Item::new(&state.name, "")
            });
            let items = items.collect();
            picker::open(world, "Go to", items, move |world, index| {
                connect(world, place.layer, Some(from), states[index]);
            });
        }
        Act::Transition(index) => choose(world, Some(Chosen::Transition(index))),
        Act::AtEnd => edit(world, |animator| {
            if let Some(transition) = place.transition(animator) {
                transition.at_end = !transition.at_end;
            }
        }),
        Act::AddCondition => pick_parameter(world, false, move |animator, chosen| {
            if let Some(transition) = place.transition(animator) {
                let condition = edits::condition(&chosen.name, chosen.value);
                transition.conditions.push(condition);
            }
        }),
        Act::ConditionParameter(index) => pick_parameter(world, false, move |animator, chosen| {
            let transition = place.transition(animator);
            if let Some(old) = transition.and_then(|t| t.conditions.get_mut(index))
                && old.parameter != chosen.name
            {
                *old = edits::condition(&chosen.name, chosen.value);
            }
        }),
        Act::ConditionTest(index) => {
            let condition = transition.and_then(|t| t.conditions.get(index).cloned());
            if let Some(condition) = condition {
                change_test(world, place, index, &animator, &condition);
            }
        }
        Act::RemoveCondition(index) => edit(world, |animator| {
            if let Some(transition) = place.transition(animator)
                && index < transition.conditions.len()
            {
                transition.conditions.remove(index);
            }
        }),
        Act::Delete => remove_chosen(world, place),
        Act::LayerWeight | Act::BlendAt(_) | Act::Speed | Act::Seconds => {
            if let Some(number) = place.number(&mut copy, act).copied() {
                ask_number(world, place, act, number);
            }
        }
    }
}

fn change_test(
    world: &mut World,
    place: Place,
    index: usize,
    animator: &Animator,
    condition: &AnimatorCondition,
) {
    let set = move |world: &mut World, test: ParameterTest| {
        edit(world, |animator| {
            let transition = place.transition(animator);
            if let Some(condition) = transition.and_then(|t| t.conditions.get_mut(index)) {
                condition.test = test;
            }
        });
    };
    let mut parameters = animator.parameters.iter();
    let parameter = parameters.find(|other| other.name == condition.parameter);
    if matches!(
        parameter.map(|parameter| parameter.value),
        Some(ParameterValue::Flag(_) | ParameterValue::Trigger)
    ) {
        return set(
            world,
            match condition.test {
                ParameterTest::On => ParameterTest::Off,
                _ => ParameterTest::On,
            },
        );
    }
    let title = "Above or below a number, such as > 0.5";
    let old = edits::test_text(condition.test);
    crate::dialog::prompt(
        world,
        title,
        old,
        "OK",
        move |world, text| match edits::parse_test(&text) {
            Some(test) => set(world, test),
            None => crate::dialog::message(world, "Condition", "Write > or < and a number."),
        },
    );
}

fn remove_chosen(world: &mut World, place: Place) {
    edit(world, |animator| {
        let Some(layer) = place.layer(animator) else {
            return;
        };
        match place.chosen {
            Some(Chosen::State(index)) => edits::remove_state(layer, index),
            Some(Chosen::Transition(index)) if index < layer.transitions.len() => {
                layer.transitions.remove(index);
            }
            _ => {}
        }
    });
    world.resource_mut::<AnimatorPanel>().chosen = None;
}

/// Deletes the chosen state or transition if the panel was used last.
pub(crate) fn delete(world: &mut World) -> bool {
    let panel = world.resource::<AnimatorPanel>();
    if !panel.focused || panel.chosen.is_none() {
        return false;
    }
    remove_chosen(world, place(world));
    true
}

fn choose_motion(world: &mut World, place: Place) {
    let model = world.resource::<AnimatorPanel>().model.clone();
    let (mut items, clips) = clip_choices(world, model.as_ref());
    items.insert(0, picker::Item::new("None", "Shows the layers below"));
    items.insert(1, picker::Item::new("Blend", "Several clips, by a number"));
    let number = shown_animator(world).and_then(|animator| {
        let mut numbers = animator.parameters.iter();
        let number = numbers.find(|p| matches!(p.value, ParameterValue::Number(_)))?;
        Some(number.name.clone())
    });
    picker::open(world, "Motion", items, move |world, index| {
        let clip = index.checked_sub(2).map(|index| clips[index].load(world));
        edit(world, |animator| {
            let Some(state) = place.state(animator) else {
                return;
            };
            state.motion = match (index, clip) {
                (_, Some(clip)) => Motion::Clip(clip),
                (0, _) => Motion::None,
                _ => {
                    // The clip that it had is the first one of the blend.
                    let clips = match std::mem::take(&mut state.motion) {
                        Motion::Clip(clip) => vec![BlendClip { at: 0.0, clip }],
                        Motion::Blend { clips, .. } => clips,
                        Motion::None => Vec::new(),
                    };
                    let parameter = number.unwrap_or_default();
                    Motion::Blend { parameter, clips }
                }
            };
        });
    });
}

fn add_parameter(world: &mut World) {
    const KINDS: [(&str, &str, ParameterValue); 3] = [
        ("Number", "Such as a speed", ParameterValue::Number(0.0)),
        ("Flag", "On or off", ParameterValue::Flag(false)),
        ("Trigger", "On for a moment", ParameterValue::Trigger),
    ];
    let items = KINDS.map(|(name, detail, _)| picker::Item::new(name, detail));
    picker::open(world, "Kind of parameter", items.into(), |world, index| {
        let value = KINDS[index].2;
        ask_name(
            world,
            "Name of the parameter",
            "speed",
            move |animator, name| {
                let name = {
                    let names = animator.parameters.iter().map(|p| p.name.as_str());
                    edits::free_name(name, names)
                };
                animator.parameters.push(AnimatorParameter { name, value });
            },
        );
    });
}

/// Lets the user choose one of the objects inside the player.
fn add_part(world: &mut World, place: Place) {
    let Some(player) = world.resource::<AnimatorPanel>().player else {
        return;
    };
    let mut parts = Vec::new();
    let mut next = vec![player];
    while let Some(entity) = next.pop() {
        if let Some(name) = world.get::<Name>(entity).filter(|_| entity != player) {
            let name = name.to_string();
            if !parts.contains(&name) {
                parts.push(name);
            }
        }
        let children = world.get::<Children>(entity);
        next.extend(children.into_iter().flat_map(|c| c.iter()).rev());
    }
    if parts.is_empty() {
        let text = "There are no named objects inside the animated one.";
        return crate::dialog::message(world, "Animated Parts", text);
    }
    let items = parts.iter().map(|part| picker::Item::new(part, ""));
    let items = items.collect();
    let title = "Part, with everything inside it";
    picker::open(world, title, items, move |world, index| {
        edit(world, |animator| {
            if let Some(layer) = place.layer(animator)
                && !layer.parts.contains(&parts[index])
            {
                layer.parts.push(parts[index].clone());
            }
        });
    });
}

fn play(world: &mut World) {
    if playing(world).is_some() {
        clip_preview::stop(world);
    } else if let Some(player) = world.resource::<AnimatorPanel>().player {
        clip_preview::start_animator(world, player);
    }
}

fn set_animator(world: &mut World, entity: Entity, animator: Handle<Animator>) {
    if world.get::<AnimatorPlayer>(entity).is_some() {
        edit_scene_field::<AnimatorPlayer>(world, entity, ".animator", animator);
    } else {
        let player = AnimatorPlayer {
            animator,
            ..default()
        };
        set_component(world, entity, &player);
    }
    world.resource_mut::<Selection>().select(entity);
}

fn choose(world: &mut World) {
    let Some(entity) = selected_player(world).or_else(|| new_player(world)) else {
        return crate::dialog::message(world, "Animator", "Select an object to animate.");
    };
    let files = project_files(world, ".animator.ron");
    let mut items = vec![picker::Item::new("New Animator…", "")];
    items.extend(files.iter().map(|file| {
        let name = file.rsplit('/').next().unwrap_or(file);
        picker::Item::new(name.trim_end_matches(".animator.ron"), file)
    }));
    picker::open(world, "Animator to play", items, move |world, index| {
        if let Some(index) = index.checked_sub(1) {
            let file = &files[index];
            let path = format!("{}://{file}", crate::project::PROJECT_ASSET_SOURCE);
            let animator = world.resource::<AssetServer>().load(path);
            return set_animator(world, entity, animator);
        }
        let animator = Animator {
            layers: vec![AnimatorLayer {
                name: "Base".into(),
                ..default()
            }],
            ..default()
        };
        let name = name_of(world, entity)
            .to_lowercase()
            .replace([' ', '/'], "-");
        new_file(world, animator, &name, move |world, path| {
            let animator = world.resource::<AssetServer>().load(path);
            set_animator(world, entity, animator);
        });
    });
}
