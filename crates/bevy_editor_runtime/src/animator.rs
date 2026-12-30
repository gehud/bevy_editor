//! State machines that choose, blend and layer the animations of a character.
//!
//! An [`Animator`] becomes one of Bevy's [`AnimationGraph`]s. All clips of its first layer hang on
//! one blend node. Each further layer is a blend node with its own clips and the layer below it.

use bevy::{
    animation::{ActiveAnimation, AnimationTargetId, RepeatAnimation, graph::AnimationNodeIndex},
    ecs::message::MessageCursor,
    platform::collections::{HashMap, HashSet},
    prelude::*,
};

use crate::{
    AssetFileExt,
    clip::{BakedClips, ClipSource, animated_root, connect_targets},
};

pub const ANIMATOR_EXTENSION: &str = "animator.ron";

/// Bevy has 64 mask groups.
const MAX_LAYERS: usize = 64;

/// Chooses and blends animations, in an `.animator.ron` file. Use it with an [`AnimatorPlayer`].
#[derive(Asset, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct Animator {
    /// Values that the game sets and that blends and transitions depend on.
    pub parameters: Vec<AnimatorParameter>,
    /// Each layer covers the ones before it.
    pub layers: Vec<AnimatorLayer>,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct AnimatorParameter {
    pub name: String,
    pub value: ParameterValue,
}

#[derive(Reflect, Clone, Copy, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub enum ParameterValue {
    Number(f32),
    Flag(bool),
    /// On for one frame, for example for a jump.
    Trigger,
}

impl Default for ParameterValue {
    fn default() -> Self {
        Self::Number(0.0)
    }
}

/// A state machine for the whole character or a part of it.
#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct AnimatorLayer {
    pub name: String,
    /// How much this layer covers the ones before it, from 0 to 1.
    pub weight: f32,
    /// Entities that this layer animates, together with everything inside them. Each is a name, or
    /// names separated by `/`. Empty for all.
    pub parts: Vec<String>,
    /// The first one is active at the beginning.
    pub states: Vec<AnimatorState>,
    pub transitions: Vec<AnimatorTransition>,
}

impl Default for AnimatorLayer {
    fn default() -> Self {
        Self {
            name: String::new(),
            weight: 1.0,
            parts: Vec::new(),
            states: Vec::new(),
            transitions: Vec::new(),
        }
    }
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct AnimatorState {
    pub name: String,
    pub motion: Motion,
    pub speed: f32,
    pub repeat: bool,
    /// Where the editor shows the state.
    pub position: Vec2,
}

impl Default for AnimatorState {
    fn default() -> Self {
        Self {
            name: String::new(),
            motion: Motion::None,
            speed: 1.0,
            repeat: true,
            position: Vec2::ZERO,
        }
    }
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub enum Motion {
    /// Shows the layers below.
    #[default]
    None,
    Clip(ClipSource),
    /// Blends between the two clips next to the value of a parameter. All clips play in step.
    Blend {
        parameter: String,
        clips: Vec<BlendClip>,
    },
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct BlendClip {
    /// The value at which only this clip is visible.
    pub at: f32,
    pub clip: ClipSource,
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct AnimatorTransition {
    /// The name of a state. Empty for any state.
    pub from: String,
    pub to: String,
    /// All of them have to be true.
    pub conditions: Vec<AnimatorCondition>,
    /// Waits for the end of the animation.
    pub at_end: bool,
    /// How long both states blend.
    pub seconds: f32,
}

impl Default for AnimatorTransition {
    fn default() -> Self {
        Self {
            from: String::new(),
            to: String::new(),
            conditions: Vec::new(),
            at_end: false,
            seconds: 0.2,
        }
    }
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct AnimatorCondition {
    pub parameter: String,
    pub test: ParameterTest,
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub enum ParameterTest {
    /// The flag or trigger is on.
    #[default]
    On,
    Off,
    Above(f32),
    Below(f32),
}

impl ParameterTest {
    fn passes(self, value: Value) -> bool {
        match self {
            Self::On => value.on,
            Self::Off => !value.on,
            Self::Above(limit) => value.number > limit,
            Self::Below(limit) => value.number < limit,
        }
    }
}

/// A parameter as conditions see it.
#[derive(Clone, Copy, Default)]
struct Value {
    number: f32,
    on: bool,
}

impl Animator {
    /// What is wrong with the names in it.
    pub fn problems(&self) -> Vec<String> {
        let mut problems = Vec::new();
        if self.layers.len() > MAX_LAYERS {
            problems.push(format!("only the first {MAX_LAYERS} layers are used"));
        }
        let known = |name: &str| self.parameters.iter().any(|other| other.name == name);
        for layer in &self.layers {
            let has = |name: &str| layer.states.iter().any(|state| state.name == name);
            let mut names = HashSet::<&str>::default();
            for state in &layer.states {
                if !names.insert(&state.name) {
                    problems.push(format!("two states are named \"{}\"", state.name));
                }
                if let Motion::Blend { parameter, .. } = &state.motion
                    && !known(parameter)
                {
                    problems.push(format!(
                        "\"{}\" blends with the unknown parameter \"{parameter}\"",
                        state.name
                    ));
                }
            }
            for transition in &layer.transitions {
                let from = Some(&transition.from).filter(|from| !from.is_empty());
                for name in from.into_iter().chain([&transition.to]) {
                    if !has(name) {
                        problems.push(format!("a transition uses the unknown state \"{name}\""));
                    }
                }
                for condition in &transition.conditions {
                    if !known(&condition.parameter) {
                        problems.push(format!(
                            "a transition to \"{}\" uses the unknown parameter \"{}\"",
                            transition.to, condition.parameter
                        ));
                    }
                }
            }
        }
        problems
    }

    /// All clips, in the order of the graph's nodes.
    pub fn clips(&self) -> impl Iterator<Item = &ClipSource> {
        (self.layers.iter())
            .flat_map(|layer| &layer.states)
            .flat_map(|state| state.motion.clips())
            .map(|clip| clip.1)
    }
}

impl Motion {
    /// The clips and the values at which they are visible.
    fn clips(&self) -> Vec<(f32, &ClipSource)> {
        match self {
            Self::None => Vec::new(),
            Self::Clip(clip) => vec![(0.0, clip)],
            Self::Blend { clips, .. } => clips.iter().map(|clip| (clip.at, &clip.clip)).collect(),
        }
    }
}

/// How much of each clip is visible at a value. The weights add up to 1.
pub fn blend_weights(places: &[f32], value: f32) -> Vec<f32> {
    let mut weights = vec![0.0; places.len()];
    let nearest = |test: &dyn Fn(f32) -> bool, better: fn(f32, f32) -> bool| {
        let mut best: Option<usize> = None;
        for (index, &place) in places.iter().enumerate() {
            if test(place) && best.is_none_or(|best| better(place, places[best])) {
                best = Some(index);
            }
        }
        best
    };
    let below = nearest(&|place| place <= value, |a, b| a > b);
    let above = nearest(&|place| place > value, |a, b| a < b);
    match (below, above) {
        (Some(a), Some(b)) => {
            let amount = (value - places[a]) / (places[b] - places[a]);
            weights[a] = 1.0 - amount;
            weights[b] = amount;
        }
        (Some(only), None) | (None, Some(only)) => weights[only] = 1.0,
        (None, None) => {}
    }
    weights
}

/// Plays an [`Animator`] on an entity and the entities inside it.
///
/// ```no_run,standalone_crate
/// # use bevy::prelude::*;
/// # use bevy_editor_runtime::AnimatorPlayer;
/// # #[derive(Component)] struct Velocity(Vec3);
/// fn animate(mut players: Query<(&mut AnimatorPlayer, &Velocity)>, keys: Res<ButtonInput<KeyCode>>) {
///     for (mut player, velocity) in &mut players {
///         player.set_number("speed", velocity.0.length());
///         if keys.just_pressed(KeyCode::Space) {
///             player.trigger("jump");
///         }
///     }
/// }
/// ```
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct AnimatorPlayer {
    pub animator: Handle<Animator>,
    /// Values that differ from those in the animator.
    pub parameters: Vec<AnimatorParameter>,
}

impl AnimatorPlayer {
    pub fn set_number(&mut self, name: &str, value: f32) {
        self.set(name, ParameterValue::Number(value));
    }

    pub fn set_flag(&mut self, name: &str, value: bool) {
        self.set(name, ParameterValue::Flag(value));
    }

    /// Turns a trigger on until the animator is updated.
    pub fn trigger(&mut self, name: &str) {
        self.set(name, ParameterValue::Trigger);
    }

    pub fn set(&mut self, name: &str, value: ParameterValue) {
        match self.parameters.iter_mut().find(|other| other.name == name) {
            Some(parameter) => parameter.value = value,
            None => self.parameters.push(AnimatorParameter {
                name: name.into(),
                value,
            }),
        }
    }

    fn value(&self, animator: &Animator, name: &str) -> Value {
        let find = |parameters: &[AnimatorParameter]| {
            let mut found = parameters.iter().filter(|other| other.name == name);
            found.next().map(|parameter| parameter.value)
        };
        match find(&self.parameters) {
            Some(ParameterValue::Trigger) => Value {
                number: 1.0,
                on: true,
            },
            Some(ParameterValue::Number(number)) => Value {
                number,
                on: number != 0.0,
            },
            Some(ParameterValue::Flag(on)) => Value {
                number: f32::from(u8::from(on)),
                on,
            },
            None => match find(&animator.parameters) {
                Some(ParameterValue::Number(number)) => Value {
                    number,
                    on: number != 0.0,
                },
                Some(ParameterValue::Flag(on)) => Value {
                    number: f32::from(u8::from(on)),
                    on,
                },
                Some(ParameterValue::Trigger) | None => Value::default(),
            },
        }
    }
}

/// What an [`AnimatorPlayer`] does at the moment.
#[derive(Component)]
pub struct AnimatorPlayback {
    animator: AssetId<Animator>,
    layers: Vec<LayerPlayback>,
    /// The clips of the graph, to find the entities they animate.
    clips: Vec<Handle<AnimationClip>>,
}

struct LayerPlayback {
    states: Vec<StatePlayback>,
    current: usize,
    /// The weights of the states when the last transition began.
    before: Vec<f32>,
    /// How much of the last transition is done, from 0 to 1.
    done: f32,
    seconds: f32,
}

struct StatePlayback {
    name: String,
    weight: f32,
    /// The clips and the values at which they are visible.
    nodes: Vec<(f32, AnimationNodeIndex, Handle<AnimationClip>)>,
}

impl AnimatorPlayback {
    /// The name of the active state of a layer.
    pub fn state(&self, layer: usize) -> Option<&str> {
        let layer = self.layers.get(layer)?;
        Some(&layer.states.get(layer.current)?.name)
    }

    /// The states of a layer and how much of each is visible.
    pub fn weights(&self, layer: usize) -> impl Iterator<Item = (&str, f32)> {
        (self.layers.get(layer).into_iter())
            .flat_map(|layer| &layer.states)
            .map(|state| (state.name.as_str(), state.weight))
    }
}

/// The time and length of a state's animation.
struct Progress {
    phase: f32,
    remaining: f32,
}

impl StatePlayback {
    fn is_silent(&self) -> bool {
        self.nodes.is_empty()
    }

    fn progress(&self, player: &AnimationPlayer, clips: &Assets<AnimationClip>) -> Progress {
        let mut longest = Progress {
            phase: 0.0,
            remaining: 0.0,
        };
        let mut most = 0.0;
        for (_, node, clip) in &self.nodes {
            let (Some(active), Some(clip)) = (player.animation(*node), clips.get(clip)) else {
                continue;
            };
            if active.weight() > most {
                most = active.weight();
                let length = clip.duration().max(f32::EPSILON);
                let left = if active.is_finished() {
                    0.0
                } else {
                    (length - active.seek_time()).max(0.0)
                };
                longest = Progress {
                    phase: (active.seek_time() / length).clamp(0.0, 1.0),
                    remaining: left / active.speed().abs().max(f32::EPSILON),
                };
            }
        }
        longest
    }

    fn start(&self, player: &mut AnimationPlayer) {
        for (_, node, _) in &self.nodes {
            player.start(*node).set_weight(0.0);
        }
    }

    fn stop(&self, player: &mut AnimationPlayer) {
        for (_, node, _) in &self.nodes {
            player.stop(*node);
        }
    }
}

impl LayerPlayback {
    fn enter(&mut self, state: usize, repeat: bool, seconds: f32, player: &mut AnimationPlayer) {
        // One that is still visible goes on, unless it plays once.
        if self.states[state].weight <= 0.0 || !repeat {
            self.states[state].start(player);
        }
        self.before = self.states.iter().map(|state| state.weight).collect();
        self.current = state;
        self.seconds = seconds.max(0.0);
        self.done = 0.0;
    }

    fn fade(&mut self, delta: f32, player: &mut AnimationPlayer) {
        if self.done < 1.0 {
            self.done = if self.seconds > 0.0 {
                (self.done + delta / self.seconds).min(1.0)
            } else {
                1.0
            };
        }
        for (index, state) in self.states.iter_mut().enumerate() {
            let before = self.before.get(index).copied().unwrap_or(0.0);
            let goal = if index == self.current { 1.0 } else { 0.0 };
            let weight = before.lerp(goal, self.done);
            if weight <= 0.0 && state.weight > 0.0 {
                state.stop(player);
            }
            state.weight = weight;
        }
    }

    /// Sets the weights and speeds of all clips. `covers` is the weight of the layer, or `None` for
    /// the first one.
    fn apply(
        &self,
        layer: &AnimatorLayer,
        covers: Option<f32>,
        value: impl Fn(&str) -> Value,
        player: &mut AnimationPlayer,
        clips: &Assets<AnimationClip>,
    ) {
        let visible: f32 = (self.states.iter())
            .filter(|state| !state.is_silent())
            .map(|state| state.weight)
            .sum();
        // The layers below have a weight of 1.
        let scale = covers.map_or(1.0, |covers| covers / (1.0 - covers * visible).max(1e-4));
        for (state, settings) in self.states.iter().zip(&layer.states) {
            if state.weight <= 0.0 || state.is_silent() {
                continue;
            }
            let places: Vec<_> = state.nodes.iter().map(|node| node.0).collect();
            let amount = match &settings.motion {
                Motion::Blend { parameter, .. } => value(parameter).number,
                _ => 0.0,
            };
            let weights = blend_weights(&places, amount);
            let lengths: Vec<_> = (state.nodes.iter())
                .map(|(_, _, clip)| clips.get(clip).map_or(0.0, AnimationClip::duration))
                .collect();
            let length: f32 = weights.iter().zip(&lengths).map(|(w, l)| w * l).sum();
            let phase = state.progress(player, clips).phase;
            for (((_, node, _), weight), own) in state.nodes.iter().zip(weights).zip(lengths) {
                let Some(active) = player.animation_mut(*node) else {
                    continue;
                };
                // Clips that are not visible still move on, so that they are in step when they
                // appear. Correct them if their length has changed.
                if own > 0.0 && length > 0.0 {
                    if weight > 0.0 && active.weight() <= 0.0 && !active.is_finished() {
                        let off = (active.seek_time() / own - phase).abs();
                        if off.min(1.0 - off) > 0.02 {
                            active.set_seek_time(phase * own);
                        }
                    }
                    active.set_speed(settings.speed * own / length);
                }
                set_repeat(active, settings.repeat);
                active.set_weight(state.weight * weight * scale);
            }
        }
    }
}

fn set_repeat(active: &mut ActiveAnimation, repeat: bool) {
    active.set_repeat(if repeat {
        RepeatAnimation::Forever
    } else {
        RepeatAnimation::Never
    });
}

/// Builds the graph of a player. Returns `false` if the animator or its clips are not loaded yet.
pub fn build_animator(world: &mut World, entity: Entity) -> bool {
    let Some(player) = world.get::<AnimatorPlayer>(entity).cloned() else {
        return true;
    };
    let id = player.animator.id();
    let Some(animator) = world.resource::<Assets<Animator>>().get(id).cloned() else {
        return false;
    };
    let baked = world.resource::<BakedClips>();
    let server = world.get_resource::<AssetServer>();
    let mut clips = HashMap::<ClipSource, Handle<AnimationClip>>::default();
    for source in animator.clips() {
        let clip = baked
            .get(source)
            .filter(|clip| world.resource::<Assets<AnimationClip>>().contains(clip));
        match clip {
            Some(clip) => {
                clips.insert(source.clone(), clip);
            }
            None => {
                let state = server.and_then(|server| server.get_load_state(source.id()));
                if state.is_some_and(|state| !state.is_failed()) {
                    return false;
                }
            }
        }
    }

    let mut graph = AnimationGraph::new();
    let mut below = None;
    let mut playback = AnimatorPlayback {
        animator: id,
        layers: Vec::new(),
        clips: clips.values().cloned().collect(),
    };
    // The last layer hangs on the root, and the others below it.
    let count = animator.layers.len().min(MAX_LAYERS);
    let mut nodes = vec![graph.root; count];
    for index in (0..count).rev() {
        nodes[index] = graph.add_blend(1.0, below.unwrap_or(graph.root));
        below = Some(nodes[index]);
    }
    for (index, layer) in animator.layers.iter().take(MAX_LAYERS).enumerate() {
        let states = layer.states.iter().map(|state| StatePlayback {
            name: state.name.clone(),
            weight: 0.0,
            nodes: (state.motion.clips().into_iter())
                .filter_map(|(at, source)| {
                    let clip = clips.get(source)?.clone();
                    let mask = 1 << index;
                    let node = graph.add_clip_with_mask(clip.clone(), mask, 1.0, nodes[index]);
                    Some((at, node, clip))
                })
                .collect(),
        });
        playback.layers.push(LayerPlayback {
            states: states.collect(),
            current: 0,
            before: Vec::new(),
            done: 0.0,
            seconds: 0.0,
        });
    }
    let mut animation = AnimationPlayer::default();
    let old = world.get::<AnimatorPlayback>(entity);
    for (index, layer) in playback.layers.iter_mut().enumerate() {
        // An animator that changes while it plays goes on with the same state.
        let current = old
            .filter(|old| old.animator == id)
            .and_then(|old| old.state(index))
            .and_then(|name| layer.states.iter().position(|state| state.name == name));
        if !layer.states.is_empty() {
            layer.enter(current.unwrap_or(0), true, 0.0, &mut animation);
        }
    }
    let graph = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
    world
        .entity_mut(entity)
        .insert((AnimationGraphHandle(graph), animation, playback));
    connect_animator(world, entity);
    true
}

/// Connects a player to the entities that its clips animate, and finds out which of them belong to
/// each layer.
pub fn connect_animator(world: &mut World, entity: Entity) {
    let Some(playback) = world.get::<AnimatorPlayback>(entity) else {
        return;
    };
    let (animator, clips) = (playback.animator, playback.clips.clone());
    let targets = connect_targets(world, entity, &clips);
    let root = animated_root(world, entity);
    let Some(animator) = world.resource::<Assets<Animator>>().get(animator) else {
        return;
    };
    let mut masks = HashMap::<AnimationTargetId, u64>::default();
    for (index, layer) in animator.layers.iter().take(MAX_LAYERS).enumerate() {
        if layer.parts.is_empty() {
            continue;
        }
        let parts: Vec<Vec<&str>> = (layer.parts.iter())
            .map(|part| part.split('/').filter(|name| !name.is_empty()).collect())
            .collect();
        for &target in &targets {
            if !parts
                .iter()
                .any(|part| is_inside(world, root, target, part))
                && let Some(&id) = world.get::<AnimationTargetId>(target)
            {
                *masks.entry(id).or_default() |= 1 << index;
            }
        }
    }
    let Some(handle) = world
        .get::<AnimationGraphHandle>(entity)
        .map(|handle| handle.0.clone())
    else {
        return;
    };
    let mut graphs = world.resource_mut::<Assets<AnimationGraph>>();
    if (graphs.get(&handle)).is_some_and(|graph| graph.mask_groups != masks)
        && let Some(mut graph) = graphs.get_mut(&handle)
    {
        graph.mask_groups = masks;
    }
}

/// Whether an entity is the one with these names inside `root`, or inside of it.
fn is_inside(world: &World, root: Entity, entity: Entity, part: &[&str]) -> bool {
    let mut names = Vec::new();
    let mut next = Some(entity);
    while let Some(entity) = next.filter(|&entity| entity != root) {
        names.extend(world.get::<Name>(entity).map(Name::as_str));
        next = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    names.reverse();
    !part.is_empty() && names.windows(part.len()).any(|names| names == part)
}

/// Players whose animator is not loaded yet.
#[derive(Component)]
pub struct WaitingForAnimator;

#[derive(Resource, Default)]
struct AnimatorChanges {
    animators: MessageCursor<AssetEvent<Animator>>,
}

type Players = (
    Entity,
    Ref<'static, AnimatorPlayer>,
    Option<&'static AnimatorPlayback>,
    Has<WaitingForAnimator>,
);

/// Builds the graphs of new players, and of those whose animator changed.
pub fn build_animators(world: &mut World, players: &mut QueryState<Players>) {
    let changed: HashSet<_> = world.resource_scope(|world, mut changes: Mut<AnimatorChanges>| {
        let messages = world.resource::<Messages<AssetEvent<Animator>>>();
        (changes.animators.read(messages))
            .filter_map(|event| match event {
                AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
                _ => None,
            })
            .collect()
    });
    for id in &changed {
        let Some(animator) = world.resource::<Assets<Animator>>().get(*id) else {
            continue;
        };
        let path = (world.get_resource::<AssetServer>()).and_then(|server| server.get_path(*id));
        let path = path.map(|path| path.to_string()).unwrap_or_default();
        for problem in animator.problems() {
            warn!("{path}: {problem}");
        }
    }
    let new: Vec<_> = players
        .iter(world)
        .filter(|(_, player, playback, waiting)| {
            let id = player.animator.id();
            *waiting
                || playback.is_none_or(|playback| playback.animator != id)
                || changed.contains(&id)
        })
        .map(|(entity, _, _, waiting)| (entity, waiting))
        .collect();
    for (entity, waiting) in new {
        let built = build_animator(world, entity);
        if built && waiting {
            world.entity_mut(entity).remove::<WaitingForAnimator>();
        } else if !built && !waiting {
            world.entity_mut(entity).insert(WaitingForAnimator);
        }
    }
}

/// Follows transitions and blends the clips.
pub fn update_animators(
    time: Res<Time>,
    animators: Res<Assets<Animator>>,
    clips: Res<Assets<AnimationClip>>,
    mut players: Query<(
        &mut AnimatorPlayer,
        &mut AnimatorPlayback,
        &mut AnimationPlayer,
    )>,
) {
    for (mut settings, mut playback, mut player) in &mut players {
        let Some(animator) = animators.get(playback.animator) else {
            continue;
        };
        let value = |name: &str| settings.value(animator, name);
        for (index, layer) in animator.layers.iter().take(MAX_LAYERS).enumerate() {
            let Some(state) = playback.layers.get_mut(index) else {
                break;
            };
            if state.states.is_empty() {
                continue;
            }
            let current = &state.states[state.current];
            let remaining = current.progress(&player, &clips).remaining;
            let next = layer.transitions.iter().find_map(|transition| {
                let to = (state.states.iter()).position(|state| state.name == transition.to)?;
                let from_any = transition.from.is_empty() && to != state.current;
                let passes = (from_any || transition.from == current.name)
                    && (!transition.at_end || remaining <= transition.seconds)
                    && (transition.conditions.iter())
                        .all(|condition| condition.test.passes(value(&condition.parameter)))
                    // Without any reason to change, two states would take turns in each frame.
                    && (transition.at_end || !transition.conditions.is_empty());
                passes.then_some((to, transition.seconds))
            });
            if let Some((to, seconds)) = next {
                let repeat = layer.states.get(to).is_none_or(|state| state.repeat);
                state.enter(to, repeat, seconds, &mut player);
            }
            state.fade(time.delta_secs(), &mut player);
            let covers = (index > 0).then_some(layer.weight.clamp(0.0, 1.0));
            state.apply(layer, covers, value, &mut player, &clips);
        }
        let is_trigger = |parameter: &AnimatorParameter| parameter.value == ParameterValue::Trigger;
        if settings.parameters.iter().any(is_trigger) {
            settings
                .parameters
                .retain(|parameter| !is_trigger(parameter));
        }
    }
}

/// Leaves everything as it is when a player is removed.
fn stop_player(
    removed: On<Remove<AnimatorPlayer>>,
    players: Query<(), With<AnimatorPlayback>>,
    mut commands: Commands,
) {
    if players.contains(removed.entity) {
        commands
            .entity(removed.entity)
            .try_remove::<(AnimatorPlayback, AnimationPlayer, AnimationGraphHandle)>();
    }
}

pub fn register(app: &mut App) {
    app.register_asset_file::<Animator>(ANIMATOR_EXTENSION)
        .register_type::<AnimatorPlayer>()
        .init_resource::<AnimatorChanges>();
}

/// Plays animators in a game.
pub fn add_systems(app: &mut App) {
    app.add_observer(stop_player).add_systems(
        PostUpdate,
        (build_animators, update_animators)
            .chain()
            .after(crate::clip::PlayClips)
            .before(bevy::app::AnimationSystems),
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::{animation::AnimationPlugin, time::TimeUpdateStrategy};

    use super::*;
    use crate::{Clip, ClipEvent, ClipMarker, Key, KeyValue, Track};

    /// Moves the entities to a height that grows from `from` to `from + 1`.
    fn clip(targets: &[&str], from: f32, seconds: f32) -> Clip {
        let key = |seconds, height| Key {
            seconds,
            value: KeyValue::Vec3(Vec3::Y * height),
            ..default()
        };
        Clip {
            tracks: (targets.iter())
                .map(|target| Track {
                    target: (*target).into(),
                    component: Transform::type_path().into(),
                    field: ".translation".into(),
                    keys: vec![key(0.0, from), key(seconds, from + 1.0)],
                })
                .collect(),
            events: vec![ClipMarker {
                seconds: seconds / 2.0,
                name: format!("half of {from}"),
                ..default()
            }],
            ..default()
        }
    }

    struct Fixture {
        app: App,
        player: Entity,
        hip: Entity,
        arm: Entity,
    }

    #[derive(Resource, Default)]
    struct Heard(Vec<String>);

    impl Fixture {
        fn new(make: impl FnOnce(&mut dyn FnMut(Clip) -> ClipSource) -> Animator) -> Self {
            let mut app = App::new();
            app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
                .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                    100,
                )))
                .init_resource::<Heard>()
                .register_type::<Transform>()
                .add_observer(|event: On<ClipEvent>, mut heard: ResMut<Heard>| {
                    heard.0.push(event.name.clone());
                });
            crate::clip::register(&mut app);
            crate::clip::add_systems(&mut app);
            register(&mut app);
            add_systems(&mut app);
            let world = app.world_mut();
            let animator =
                make(&mut |clip| ClipSource::Clip(world.resource_mut::<Assets<Clip>>().add(clip)));
            assert_eq!(animator.problems(), Vec::<String>::new());
            let animator = world.resource_mut::<Assets<Animator>>().add(animator);
            let player = world.spawn((
                Transform::default(),
                AnimatorPlayer {
                    animator,
                    ..default()
                },
            ));
            let player = player.id();
            let mut bone = |name: &'static str, parent| {
                let bone = (Name::new(name), Transform::default(), ChildOf(parent));
                world.spawn(bone).id()
            };
            let hip = bone("Hip", player);
            let arm = bone("Arm", hip);
            let mut fixture = Self {
                app,
                player,
                hip,
                arm,
            };
            // Loading takes a frame or two, and the first one has no time.
            for _ in 0..3 {
                fixture.app.update();
            }
            fixture
        }

        fn run(&mut self, frames: usize) {
            for _ in 0..frames {
                self.app.update();
            }
        }

        fn height(&self, entity: Entity) -> f32 {
            let place = self.app.world().get::<Transform>(entity).unwrap();
            place.translation.y
        }

        fn state(&self, layer: usize) -> &str {
            let playback = self.app.world().get::<AnimatorPlayback>(self.player);
            playback.unwrap().state(layer).unwrap()
        }

        fn player(&mut self) -> Mut<'_, AnimatorPlayer> {
            self.app.world_mut().get_mut(self.player).unwrap()
        }
    }

    fn parameter(name: &str, value: ParameterValue) -> AnimatorParameter {
        AnimatorParameter {
            name: name.into(),
            value,
        }
    }

    fn state(name: &str, motion: Motion) -> AnimatorState {
        AnimatorState {
            name: name.into(),
            motion,
            ..default()
        }
    }

    fn transition(from: &str, to: &str, test: Option<(&str, ParameterTest)>) -> AnimatorTransition {
        AnimatorTransition {
            from: from.into(),
            to: to.into(),
            conditions: (test.into_iter())
                .map(|(parameter, test)| AnimatorCondition {
                    parameter: parameter.into(),
                    test,
                })
                .collect(),
            at_end: test.is_none(),
            seconds: 0.2,
        }
    }

    #[test]
    fn values_blend_the_two_nearest_clips() {
        let places = [4.0, 0.0, 2.0];
        assert_eq!(blend_weights(&places, -1.0), [0.0, 1.0, 0.0]);
        assert_eq!(blend_weights(&places, 0.5), [0.0, 0.75, 0.25]);
        assert_eq!(blend_weights(&places, 2.0), [0.0, 0.0, 1.0]);
        assert_eq!(blend_weights(&places, 9.0), [1.0, 0.0, 0.0]);
        assert!(blend_weights(&[], 1.0).is_empty());
    }

    #[test]
    fn a_parameter_blends_clips_in_step() {
        let mut fixture = Fixture::new(|add| Animator {
            parameters: vec![parameter("speed", ParameterValue::Number(0.0))],
            layers: vec![AnimatorLayer {
                states: vec![state(
                    "Move",
                    Motion::Blend {
                        parameter: "speed".into(),
                        clips: vec![
                            BlendClip {
                                at: 0.0,
                                clip: add(clip(&["Hip"], 0.0, 2.0)),
                            },
                            BlendClip {
                                at: 1.0,
                                clip: add(clip(&["Hip"], 10.0, 1.0)),
                            },
                        ],
                    },
                )],
                ..default()
            }],
        });
        let hip = fixture.hip;
        let first = fixture.height(hip);
        fixture.run(5);
        // The slow clip needs 2 seconds.
        assert!((fixture.height(hip) - first - 0.25).abs() < 1e-3);
        fixture.player().set_number("speed", 0.5);
        fixture.run(1);
        let phase = fixture.height(hip).fract();
        assert!((fixture.height(hip) - phase - 5.0).abs() < 1e-3);
        // Both take 1.5 seconds now.
        fixture.run(3);
        let step = fixture.height(hip).fract() - phase;
        assert!((step - 0.2).abs() < 1e-2, "{step}");
    }

    #[test]
    fn transitions_fade_and_return_at_the_end() {
        let mut fixture = Fixture::new(|add| Animator {
            parameters: vec![parameter("jump", ParameterValue::Trigger)],
            layers: vec![AnimatorLayer {
                states: vec![
                    state("Idle", Motion::Clip(add(clip(&["Hip"], 0.0, 1.0)))),
                    AnimatorState {
                        repeat: false,
                        ..state("Jump", Motion::Clip(add(clip(&["Hip"], 10.0, 1.0))))
                    },
                ],
                transitions: vec![
                    transition("", "Jump", Some(("jump", ParameterTest::On))),
                    transition("Jump", "Idle", None),
                ],
                ..default()
            }],
        });
        let hip = fixture.hip;
        assert_eq!(fixture.state(0), "Idle");
        fixture.player().trigger("jump");
        fixture.run(1);
        assert_eq!(fixture.state(0), "Jump");
        // Half of both.
        let height = fixture.height(hip);
        assert!((5.0..6.5).contains(&height), "{height}");
        assert!(fixture.player().parameters.is_empty());
        fixture.run(3);
        assert!(fixture.height(hip) > 10.0);
        fixture.run(8);
        assert_eq!(fixture.state(0), "Idle");
        assert!(fixture.height(hip) < 1.0);
        let heard = &fixture.app.world().resource::<Heard>().0;
        let jumps = heard.iter().filter(|name| *name == "half of 10").count();
        assert_eq!(jumps, 1, "{heard:?}");
    }

    #[test]
    fn layers_cover_parts() {
        let mut fixture = Fixture::new(|add| Animator {
            parameters: vec![parameter("wave", ParameterValue::Flag(false))],
            layers: vec![
                AnimatorLayer {
                    states: vec![state(
                        "Idle",
                        Motion::Clip(add(clip(&["Hip", "Hip/Arm"], 0.0, 1.0))),
                    )],
                    ..default()
                },
                AnimatorLayer {
                    parts: vec!["Arm".into()],
                    states: vec![
                        state("Nothing", Motion::None),
                        state(
                            "Wave",
                            Motion::Clip(add(clip(&["Hip", "Hip/Arm"], 20.0, 1.0))),
                        ),
                    ],
                    transitions: vec![
                        transition("Nothing", "Wave", Some(("wave", ParameterTest::On))),
                        transition("Wave", "Nothing", Some(("wave", ParameterTest::Off))),
                    ],
                    ..default()
                },
            ],
        });
        let (hip, arm) = (fixture.hip, fixture.arm);
        assert_eq!(fixture.height(hip), fixture.height(arm));
        fixture.player().set_flag("wave", true);
        fixture.run(1);
        let height = fixture.height(arm);
        assert!((10.0..11.0).contains(&height), "{height}");
        fixture.run(3);
        assert!(fixture.height(arm) > 19.9 && fixture.height(hip) <= 1.0);
        fixture.player().set_flag("wave", false);
        fixture.run(4);
        assert!(fixture.height(arm) <= 1.0);
        // It is one of the parts because it has the name.
        let world = fixture.app.world();
        assert!(is_inside(world, fixture.player, arm, &["Hip", "Arm"]));
        assert!(!is_inside(world, fixture.player, hip, &["Arm"]));
    }

    #[test]
    fn unknown_names_are_reported() {
        let animator = Animator {
            layers: vec![AnimatorLayer {
                states: vec![state(
                    "Move",
                    Motion::Blend {
                        parameter: "speed".into(),
                        clips: Vec::new(),
                    },
                )],
                transitions: vec![transition(
                    "Move",
                    "Jump",
                    Some(("jump", ParameterTest::On)),
                )],
                ..default()
            }],
            ..default()
        };
        assert_eq!(animator.problems().len(), 3);
    }
}
