//! Animation clips made in the editor. They animate any reflected field of an entity and the
//! entities inside it, and can include an imported animation.
//!
//! A [`Clip`] is turned into Bevy's [`AnimationClip`], so that it plays, blends and transitions like
//! imported ones.

use std::{any::TypeId, sync::Arc};

use bevy::{
    animation::{
        ActiveAnimation, AnimatedBy, AnimationEntityMut, AnimationEvaluationError,
        AnimationTargetId, VariableCurve, animated_field,
        animation_curves::{AnimationCurve, AnimationCurveEvaluator, EvaluatorId},
        graph::AnimationNodeIndex,
    },
    asset::UntypedAssetId,
    ecs::message::MessageCursor,
    platform::{
        collections::{HashMap, HashSet},
        hash::Hashed,
    },
    prelude::*,
    reflect::{
        TypeRegistry,
        serde::{TypedReflectDeserializer, TypedReflectSerializer},
    },
};
use serde::de::DeserializeSeed;

use crate::{
    AnimatorPlayer, AssetFileExt,
    animator::{AnimatorPlayback, connect_animator},
    field::{clone_value, field_value, same, set_value},
};

pub const CLIP_EXTENSION: &str = "clip.ron";

/// An animation made in the editor, in a `.clip.ron` file. Play it with a [`ClipPlayer`].
#[derive(Asset, Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct Clip {
    /// The length in seconds. With 0, the clip ends with its last key, event or imported animation.
    pub duration: f32,
    /// An imported animation that plays together with the tracks.
    #[dependency]
    pub base: Option<Handle<AnimationClip>>,
    /// The second of the imported animation at which this clip starts.
    pub base_start: f32,
    /// The second at which the imported animation ends. 0 plays all of it.
    pub base_end: f32,
    pub tracks: Vec<Track>,
    /// Moments that the game can react to, such as footsteps. See [`ClipEvent`].
    pub events: Vec<ClipMarker>,
}

impl Default for Clip {
    fn default() -> Self {
        Self {
            duration: 0.0,
            base: None,
            base_start: 0.0,
            base_end: 0.0,
            tracks: Vec::new(),
            events: Vec::new(),
        }
    }
}

/// Changes one field over time.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct Track {
    /// The names of the entities from the one that plays the clip to the animated one, separated by
    /// `/`. Empty for the entity that plays it.
    pub target: String,
    /// The type path of the component.
    pub component: String,
    /// The field, such as `.translation`.
    pub field: String,
    pub keys: Vec<Key>,
}

#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct Key {
    pub seconds: f32,
    pub value: KeyValue,
    /// How the value changes until the next key.
    pub easing: Easing,
}

/// A moment in a clip.
#[derive(Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub struct ClipMarker {
    pub seconds: f32,
    pub name: String,
    /// Any text for the game, such as the name of a sound.
    pub value: String,
}

/// Triggered on the entity that plays a clip when it reaches a [`ClipMarker`].
///
/// ```no_run,standalone_crate
/// # use bevy::prelude::*;
/// # use bevy_editor_runtime::ClipEvent;
/// fn play_footsteps(event: On<ClipEvent>) {
///     if event.name == "footstep" && event.weight > 0.5 {
///         println!("{} steps on {}", event.entity, event.value);
///     }
/// }
/// ```
#[derive(EntityEvent, Clone, Debug)]
pub struct ClipEvent {
    pub entity: Entity,
    pub name: String,
    pub value: String,
    /// How much of the clip is visible, from 0 to 1. Less than 1 while it blends with others.
    pub weight: f32,
}

#[derive(Reflect, Clone, Debug, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub enum KeyValue {
    Number(f32),
    Vec2(Vec2),
    Vec3(Vec3),
    Vec4(Vec4),
    Rotation(Quat),
    Color(Color),
    /// A length in the UI. Only values with the same unit blend.
    Length(Val),
    Flag(bool),
    Integer(i64),
    /// Text, or any other value as it is written in scene files. It changes at once.
    Text(String),
}

impl Default for KeyValue {
    fn default() -> Self {
        Self::Number(0.0)
    }
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq)]
#[reflect(Default, Clone, PartialEq)]
pub enum Easing {
    /// Keeps the value until the next key.
    Step,
    #[default]
    Linear,
    EaseIn,
    EaseOut,
    EaseInOut,
    /// Goes a little too far and comes back.
    Overshoot,
    Bounce,
    /// A curve from (0, 0) to (1, 1) with two control points, like `cubic-bezier` in CSS.
    Curve {
        start: Vec2,
        end: Vec2,
    },
}

impl Easing {
    /// How far the value is at a part of the time between two keys. Both are 0 to 1.
    pub fn at(self, time: f32) -> f32 {
        let function = match self {
            Self::Step => return if time < 1.0 { 0.0 } else { 1.0 },
            Self::Linear => return time,
            Self::EaseIn => EaseFunction::CubicIn,
            Self::EaseOut => EaseFunction::CubicOut,
            Self::EaseInOut => EaseFunction::CubicInOut,
            Self::Overshoot => EaseFunction::BackOut,
            Self::Bounce => EaseFunction::BounceOut,
            Self::Curve { start, end } => return bezier(start, end, time),
        };
        function.sample_clamped(time)
    }
}

fn bezier(start: Vec2, end: Vec2, time: f32) -> f32 {
    let at = |a: f32, b: f32, t: f32| {
        let s = 1.0 - t;
        3.0 * s * s * t * a + 3.0 * s * t * t * b + t * t * t
    };
    let (x1, x2) = (start.x.clamp(0.0, 1.0), end.x.clamp(0.0, 1.0));
    // Time only goes forward along the curve, so that halving finds the place.
    let (mut low, mut high) = (0.0, 1.0);
    for _ in 0..24 {
        let middle = (low + high) / 2.0;
        if at(x1, x2, middle) < time {
            low = middle;
        } else {
            high = middle;
        }
    }
    at(start.y, end.y, (low + high) / 2.0)
}

impl KeyValue {
    /// The value of a field. `None` if it cannot be animated.
    pub fn of(value: &dyn PartialReflect, registry: &TypeRegistry) -> Option<Self> {
        macro_rules! integer {
            ($($type:ty),*) => {
                $(if let Some(value) = value.try_downcast_ref::<$type>() {
                    return Some(Self::Integer(i64::try_from(*value).ok()?));
                })*
            };
        }
        integer!(i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
        if let Some(value) = value.try_downcast_ref::<f32>() {
            return Some(Self::Number(*value));
        }
        if let Some(value) = value.try_downcast_ref::<f64>() {
            return Some(Self::Number(*value as f32));
        }
        if let Some(value) = value.try_downcast_ref::<bool>() {
            return Some(Self::Flag(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Vec2>() {
            return Some(Self::Vec2(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Vec3>() {
            return Some(Self::Vec3(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Vec3A>() {
            return Some(Self::Vec3((*value).into()));
        }
        if let Some(value) = value.try_downcast_ref::<Vec4>() {
            return Some(Self::Vec4(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Quat>() {
            return Some(Self::Rotation(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Rot2>() {
            return Some(Self::Number(value.as_degrees()));
        }
        if let Some(value) = value.try_downcast_ref::<Color>() {
            return Some(Self::Color(*value));
        }
        if let Some(value) = value.try_downcast_ref::<Val>() {
            return Some(Self::Length(*value));
        }
        if let Some(value) = value.try_downcast_ref::<String>() {
            return Some(Self::Text(value.clone()));
        }
        // Only what can be read back.
        let text = ron::to_string(&TypedReflectSerializer::new(value, registry)).ok()?;
        let id = value.get_represented_type_info()?.type_id();
        decode(&text, id, registry)?;
        Some(Self::Text(text))
    }

    /// The value between two others.
    pub fn between(&self, other: &Self, amount: f32) -> Self {
        match (self, other) {
            (Self::Number(a), Self::Number(b)) => Self::Number(a.lerp(*b, amount)),
            (Self::Vec2(a), Self::Vec2(b)) => Self::Vec2(a.lerp(*b, amount)),
            (Self::Vec3(a), Self::Vec3(b)) => Self::Vec3(a.lerp(*b, amount)),
            (Self::Vec4(a), Self::Vec4(b)) => Self::Vec4(a.lerp(*b, amount)),
            (Self::Rotation(a), Self::Rotation(b)) => Self::Rotation(turn(*a, *b, amount)),
            // Easing can go beyond both colors.
            (Self::Color(a), Self::Color(b)) => Self::Color(a.mix(b, amount.clamp(0.0, 1.0))),
            (Self::Integer(a), Self::Integer(b)) => {
                Self::Integer((*a as f64 + (*b - *a) as f64 * f64::from(amount)).round() as i64)
            }
            (Self::Length(a), Self::Length(b)) => match blend_lengths(*a, *b, amount) {
                Some(length) => Self::Length(length),
                None if amount < 1.0 => self.clone(),
                None => other.clone(),
            },
            _ if amount < 1.0 => self.clone(),
            _ => other.clone(),
        }
    }

    /// The numbers that the curve editor draws.
    pub fn channels(&self) -> Vec<f32> {
        match self {
            Self::Number(value) => vec![*value],
            Self::Vec2(value) => value.to_array().into(),
            Self::Vec3(value) => value.to_array().into(),
            Self::Vec4(value) => value.to_array().into(),
            Self::Rotation(value) => {
                // Most things turn around Y, which has the whole range in this order.
                let (y, x, z) = value.to_euler(EulerRot::YXZ);
                [x, y, z].map(f32::to_degrees).into()
            }
            Self::Color(value) => value.to_srgba().to_f32_array().into(),
            Self::Length(value) => vec![length(*value).0],
            Self::Flag(value) => vec![f32::from(u8::from(*value))],
            Self::Integer(value) => vec![*value as f32],
            Self::Text(_) => Vec::new(),
        }
    }

    /// The opposite of [`channels`](Self::channels).
    pub fn set_channel(&mut self, channel: usize, number: f32) {
        match self {
            Self::Number(value) => *value = number,
            Self::Vec2(value) if channel < 2 => value[channel] = number,
            Self::Vec3(value) if channel < 3 => value[channel] = number,
            Self::Vec4(value) if channel < 4 => value[channel] = number,
            Self::Rotation(value) if channel < 3 => {
                let (y, x, z) = value.to_euler(EulerRot::YXZ);
                let mut angles = [x, y, z];
                angles[channel] = number.to_radians();
                *value = Quat::from_euler(EulerRot::YXZ, angles[1], angles[0], angles[2]);
            }
            Self::Color(value) if channel < 4 => {
                let mut color = value.to_srgba().to_f32_array();
                color[channel] = number.clamp(0.0, 1.0);
                *value = Srgba::from_f32_array(color).into();
            }
            Self::Length(value) => *value = length(*value).1(number),
            Self::Flag(value) => *value = number > 0.5,
            Self::Integer(value) => *value = number.round() as i64,
            _ => {}
        }
    }
}

/// The shorter way from one rotation to another. Continues beyond both, for easing that does.
fn turn(from: Quat, to: Quat, amount: f32) -> Quat {
    let (axis, angle) = (to * from.inverse()).to_axis_angle();
    let angle = if angle > std::f32::consts::PI {
        angle - std::f32::consts::TAU
    } else {
        angle
    };
    (Quat::from_axis_angle(axis, angle * amount) * from).normalize()
}

fn length(value: Val) -> (f32, fn(f32) -> Val) {
    match value {
        Val::Auto => (0.0, |_| Val::Auto),
        Val::Px(value) => (value, Val::Px),
        Val::Percent(value) => (value, Val::Percent),
        Val::Vw(value) => (value, Val::Vw),
        Val::Vh(value) => (value, Val::Vh),
        Val::VMin(value) => (value, Val::VMin),
        Val::VMax(value) => (value, Val::VMax),
        Val::Em(value) => (value, Val::Em),
        Val::Rem(value) => (value, Val::Rem),
    }
}

fn blend_lengths(a: Val, b: Val, amount: f32) -> Option<Val> {
    let same_unit = std::mem::discriminant(&a) == std::mem::discriminant(&b);
    let ((from, unit), (to, _)) = (length(a), length(b));
    same_unit.then(|| unit(from.lerp(to, amount)))
}

impl Track {
    /// The value at a time. Before the first key and after the last one, it does not change.
    pub fn sample(&self, seconds: f32) -> Option<KeyValue> {
        sample(&self.keys, seconds)
    }

    pub fn sort(&mut self) {
        self.keys.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    }
}

/// `keys` are sorted by time.
fn sample(keys: &[Key], seconds: f32) -> Option<KeyValue> {
    let next = keys.partition_point(|key| key.seconds <= seconds);
    let Some(from) = next.checked_sub(1).map(|index| &keys[index]) else {
        return Some(keys.first()?.value.clone());
    };
    let Some(to) = keys.get(next) else {
        return Some(from.value.clone());
    };
    let part = (seconds - from.seconds) / (to.seconds - from.seconds).max(f32::EPSILON);
    Some(from.value.between(&to.value, from.easing.at(part)))
}

impl Clip {
    /// The length in seconds, with that of the imported animation if it is loaded.
    pub fn seconds(&self, base: Option<&AnimationClip>) -> f32 {
        if self.duration > 0.0 {
            return self.duration;
        }
        let keys = self.tracks.iter().flat_map(|track| &track.keys);
        let keys = keys.map(|key| key.seconds);
        let events = self.events.iter().map(|event| event.seconds);
        let base = base.map_or(0.0, |base| self.base_end(base) - self.base_start);
        keys.chain(events).fold(base, f32::max)
    }

    fn base_end(&self, base: &AnimationClip) -> f32 {
        if self.base_end > self.base_start {
            self.base_end.min(base.duration())
        } else {
            base.duration()
        }
    }

    /// Makes the clip that Bevy plays. Also returns what is wrong with tracks that are left out.
    pub fn bake(
        &self,
        base: Option<&AnimationClip>,
        registry: &TypeRegistry,
    ) -> (AnimationClip, Vec<String>) {
        let mut clip = AnimationClip::default();
        let mut problems = Vec::new();
        if let Some(base) = base {
            for (target, curves) in base.curves() {
                for curve in curves {
                    let curve = TrimmedCurve {
                        inner: curve.clone(),
                        start: self.base_start,
                        end: self.base_end(base),
                    };
                    clip.add_curve_to_target(*target, curve);
                }
            }
        }
        for track in &self.tracks {
            if track.keys.is_empty() {
                continue;
            }
            match track.bake(registry) {
                Ok(curve) => clip.add_variable_curve_to_target(target_id(&track.target), curve),
                Err(problem) => problems.push(format!(
                    "The track {}{} cannot be played: {problem}",
                    track.component, track.field
                )),
            }
        }
        for event in self.events.iter().cloned() {
            clip.add_event_fn(event.seconds, move |commands, entity, _, weight| {
                if weight <= 0.0 {
                    return;
                }
                commands.trigger(ClipEvent {
                    entity,
                    name: event.name.clone(),
                    value: event.value.clone(),
                    weight,
                });
            });
        }
        clip.set_duration(self.seconds(base));
        (clip, problems)
    }
}

impl Track {
    fn bake(&self, registry: &TypeRegistry) -> Result<VariableCurve, String> {
        let mut keys = self.keys.clone();
        if keys.iter().any(|key| !key.seconds.is_finite()) {
            return Err("a key has no time".into());
        }
        keys.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
        let end = keys.last().map_or(0.0, |key| key.seconds);
        // A curve cannot have a length of zero, not even with only one key.
        let domain = Interval::new(0.0, end.max(f32::MIN_POSITIVE))
            .map_err(|_| "the times of the keys are wrong".to_owned())?;
        let component = registry
            .get_with_type_path(&self.component)
            .or_else(|| registry.get_with_short_type_path(&self.component))
            .ok_or("the project has no such component")?;
        let keys: Arc<[Key]> = keys.into();
        if component.type_id() == TypeId::of::<Transform>() {
            // The same curves as those of imported animations, so that they blend with them.
            let vector = |value: KeyValue| match value {
                KeyValue::Vec3(value) => value,
                _ => Vec3::ZERO,
            };
            let all = |test: fn(&KeyValue) -> bool| keys.iter().all(|key| test(&key.value));
            let is_vector = all(|value| matches!(value, KeyValue::Vec3(_)));
            let vectors = {
                let keys = keys.clone();
                move |time| sample(&keys, time).map_or(Vec3::ZERO, vector)
            };
            match self.field.as_str() {
                ".translation" if is_vector => {
                    let curve = FunctionCurve::new(domain, vectors);
                    let field = animated_field!(Transform::translation);
                    return Ok(VariableCurve::new(AnimatableCurve::new(field, curve)));
                }
                ".scale" if is_vector => {
                    let curve = FunctionCurve::new(domain, vectors);
                    let field = animated_field!(Transform::scale);
                    return Ok(VariableCurve::new(AnimatableCurve::new(field, curve)));
                }
                ".rotation" if all(|value| matches!(value, KeyValue::Rotation(_))) => {
                    let curve = FunctionCurve::new(domain, move |time| match sample(&keys, time) {
                        Some(KeyValue::Rotation(value)) => value,
                        _ => Quat::IDENTITY,
                    });
                    let field = animated_field!(Transform::rotation);
                    return Ok(VariableCurve::new(AnimatableCurve::new(field, curve)));
                }
                _ => {}
            }
        }
        let reflect = component
            .data::<ReflectComponent>()
            .ok_or("it is not a component")?
            .clone();
        let mut others = HashMap::default();
        if let Some(field) = component
            .data::<ReflectDefault>()
            .map(|default| default.default())
            .and_then(|value| {
                let field = field_value(value.as_partial_reflect(), &[], &self.field)?;
                clone_value(field, registry)
            })
            && !field.is::<String>()
        {
            let id = field.as_any().type_id();
            for key in &*keys {
                if let KeyValue::Text(text) = &key.value
                    && let Some(value) = decode(text, id, registry)
                {
                    others.insert(text.clone(), Arc::from(value));
                }
            }
        }
        let field = AnimatedAnyField {
            component: reflect,
            path: self.field.clone(),
            others: Arc::new(others),
        };
        // The index is a number of a field for Bevy. A hash does not get in its way.
        let hashed: Hashed<_> = Hashed::new(&self.field);
        let index = hashed.hash() as usize | 1 << (usize::BITS - 1);
        Ok(VariableCurve::new(FieldCurve {
            domain,
            id: Hashed::new((component.type_id(), index)),
            field,
            keys,
        }))
    }
}

fn decode(text: &str, id: TypeId, registry: &TypeRegistry) -> Option<Box<dyn Reflect>> {
    let registration = registry.get(id)?;
    let mut deserializer = ron::de::Deserializer::from_str(text).ok()?;
    let value = TypedReflectDeserializer::new(registration, registry)
        .deserialize(&mut deserializer)
        .ok()?;
    clone_value(value.as_ref(), registry)
}

/// The ID of an animated entity. Bevy gives the same ones to the nodes of imported models.
pub fn target_id(path: &str) -> AnimationTargetId {
    path.split('/').filter(|name| !name.is_empty()).collect()
}

// --- Curves -----------------------------------------------------------------------------------

/// A part of an imported curve.
#[derive(Debug, Clone)]
struct TrimmedCurve {
    inner: VariableCurve,
    start: f32,
    end: f32,
}

impl AnimationCurve for TrimmedCurve {
    fn clone_value(&self) -> Box<dyn AnimationCurve> {
        Box::new(self.clone())
    }

    fn domain(&self) -> Interval {
        Interval::new(0.0, (self.end - self.start).max(0.0)).unwrap_or(Interval::UNIT)
    }

    fn evaluator_id(&self) -> EvaluatorId<'_> {
        self.inner.0.evaluator_id()
    }

    fn create_evaluator(&self) -> Box<dyn AnimationCurveEvaluator> {
        self.inner.0.create_evaluator()
    }

    fn apply(
        &self,
        evaluator: &mut dyn AnimationCurveEvaluator,
        t: f32,
        weight: f32,
        graph_node: AnimationNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        let t = (t + self.start).min(self.end);
        self.inner.0.apply(evaluator, t, weight, graph_node)
    }

    fn sample_clamped(&self, t: f32) -> Box<dyn std::any::Any> {
        self.inner.0.sample_clamped((t + self.start).min(self.end))
    }
}

#[derive(Clone)]
struct AnimatedAnyField {
    component: ReflectComponent,
    path: String,
    /// The decoded values of [`KeyValue::Text`].
    others: Arc<HashMap<String, Arc<dyn Reflect>>>,
}

#[derive(Clone)]
struct FieldCurve {
    domain: Interval,
    id: Hashed<(TypeId, usize)>,
    field: AnimatedAnyField,
    keys: Arc<[Key]>,
}

impl std::fmt::Debug for FieldCurve {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FieldCurve")
            .field("path", &self.field.path)
            .field("keys", &self.keys)
            .finish_non_exhaustive()
    }
}

impl AnimationCurve for FieldCurve {
    fn clone_value(&self) -> Box<dyn AnimationCurve> {
        Box::new(self.clone())
    }

    fn domain(&self) -> Interval {
        self.domain
    }

    fn evaluator_id(&self) -> EvaluatorId<'_> {
        EvaluatorId::ComponentField(&self.id)
    }

    fn create_evaluator(&self) -> Box<dyn AnimationCurveEvaluator> {
        Box::new(FieldEvaluator {
            field: self.field.clone(),
            stack: Vec::new(),
            blended: None,
        })
    }

    fn apply(
        &self,
        evaluator: &mut dyn AnimationCurveEvaluator,
        t: f32,
        weight: f32,
        graph_node: AnimationNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        if let Some(evaluator) = evaluator.downcast_mut::<FieldEvaluator>()
            && let Some(value) = sample(&self.keys, t)
        {
            // Evaluators are shared by all clips that animate the field.
            if !Arc::ptr_eq(&evaluator.field.others, &self.field.others) {
                evaluator.field = self.field.clone();
            }
            let other = match &value {
                KeyValue::Text(text) => self.field.others.get(text).cloned(),
                _ => None,
            };
            evaluator.stack.push(Element {
                value,
                other,
                weight,
                graph_node,
            });
        }
        Ok(())
    }

    fn sample_clamped(&self, t: f32) -> Box<dyn std::any::Any> {
        Box::new(sample(&self.keys, t).unwrap_or_default())
    }
}

#[derive(Clone)]
struct Element {
    value: KeyValue,
    other: Option<Arc<dyn Reflect>>,
    weight: f32,
    graph_node: AnimationNodeIndex,
}

/// Blends values as Bevy does for its own types.
struct FieldEvaluator {
    field: AnimatedAnyField,
    stack: Vec<Element>,
    blended: Option<Element>,
}

impl AnimationCurveEvaluator for FieldEvaluator {
    fn blend(&mut self, graph_node: AnimationNodeIndex) -> Result<(), AnimationEvaluationError> {
        if (self.stack.last()).is_none_or(|top| top.graph_node != graph_node) {
            return Ok(());
        }
        let Some(top) = self.stack.pop() else {
            return Ok(());
        };
        self.blended = Some(match self.blended.take() {
            None => top,
            Some(before) => {
                let weight = before.weight + top.weight;
                let amount = top.weight / weight.max(f32::EPSILON);
                match top.value {
                    // The one with more weight wins.
                    KeyValue::Text(_) | KeyValue::Flag(_) if amount >= 0.5 => {
                        Element { weight, ..top }
                    }
                    KeyValue::Text(_) | KeyValue::Flag(_) => Element { weight, ..before },
                    _ => Element {
                        value: before.value.between(&top.value, amount),
                        weight,
                        ..before
                    },
                }
            }
        });
        Ok(())
    }

    fn add(&mut self, graph_node: AnimationNodeIndex) -> Result<(), AnimationEvaluationError> {
        self.blend(graph_node)
    }

    fn push_blend_register(
        &mut self,
        weight: f32,
        graph_node: AnimationNodeIndex,
    ) -> Result<(), AnimationEvaluationError> {
        if let Some(blended) = self.blended.take() {
            self.stack.push(Element {
                weight,
                graph_node,
                ..blended
            });
        }
        Ok(())
    }

    fn commit(&mut self, mut entity: AnimationEntityMut) -> Result<(), AnimationEvaluationError> {
        let Some(top) = self.stack.pop() else {
            return Ok(());
        };
        self.stack.clear();
        let Some(mut component) = self.field.component.reflect_mut(&mut entity) else {
            // The entity lost the component since. That is not worth a message in each frame.
            return Ok(());
        };
        let read = field_value(component.as_partial_reflect(), &[], &self.field.path);
        let Some(new) = read.and_then(|field| top.convert(field)) else {
            return Ok(());
        };
        // Unchanged components do not cause any work.
        let unchanged = read
            .and_then(|field| field.try_as_reflect())
            .is_some_and(|field| same(field, new.as_ref()));
        if !unchanged {
            let registry = TypeRegistry::empty();
            set_value(
                component.as_partial_reflect_mut(),
                &[],
                &self.field.path,
                new.as_ref(),
                &registry,
            );
        }
        Ok(())
    }
}

impl Element {
    /// The value in the type of the field.
    fn convert(&self, field: &dyn PartialReflect) -> Option<Box<dyn Reflect>> {
        let id = field.try_as_reflect()?.as_any().type_id();
        macro_rules! integer {
            ($value:expr, $($type:ty),*) => {
                $(if id == TypeId::of::<$type>() {
                    let value = $value.clamp(<$type>::MIN as i128, <$type>::MAX as i128);
                    return Some(Box::new(value as $type));
                })*
            };
        }
        let value: Option<Box<dyn Reflect>> = match &self.value {
            KeyValue::Number(value) if id == TypeId::of::<f64>() => {
                Some(Box::new(f64::from(*value)))
            }
            KeyValue::Number(value) if id == TypeId::of::<Rot2>() => {
                Some(Box::new(Rot2::degrees(*value)))
            }
            KeyValue::Number(value) => Some(Box::new(*value)),
            KeyValue::Vec2(value) => Some(Box::new(*value)),
            KeyValue::Vec3(value) if id == TypeId::of::<Vec3A>() => {
                Some(Box::new(Vec3A::from(*value)))
            }
            KeyValue::Vec3(value) => Some(Box::new(*value)),
            KeyValue::Vec4(value) => Some(Box::new(*value)),
            KeyValue::Rotation(value) => Some(Box::new(*value)),
            KeyValue::Color(value) => Some(Box::new(*value)),
            KeyValue::Length(value) => Some(Box::new(*value)),
            KeyValue::Flag(value) => Some(Box::new(*value)),
            KeyValue::Integer(value) => {
                let value = i128::from(*value);
                integer!(value, i8, i16, i32, i64, isize, u8, u16, u32, u64, usize);
                None
            }
            KeyValue::Text(value) if id == TypeId::of::<String>() => Some(Box::new(value.clone())),
            KeyValue::Text(_) => self.other.as_deref()?.reflect_clone().ok(),
        };
        value.filter(|value| value.as_any().type_id() == id)
    }
}

// --- Playing ----------------------------------------------------------------------------------

/// The animation that a [`ClipPlayer`] plays.
#[derive(Reflect, Clone, Debug, PartialEq, Eq, Hash)]
#[reflect(Default, Clone, PartialEq)]
pub enum ClipSource {
    /// Made in the editor.
    Clip(Handle<Clip>),
    /// Imported with a model.
    Imported(Handle<AnimationClip>),
}

impl ClipSource {
    pub fn id(&self) -> UntypedAssetId {
        match self {
            Self::Clip(clip) => clip.id().into(),
            Self::Imported(clip) => clip.id().into(),
        }
    }
}

impl Default for ClipSource {
    fn default() -> Self {
        Self::Clip(Handle::default())
    }
}

/// Plays a clip on an entity and the entities inside it. Game code can change all fields at any
/// time. Another clip starts from the beginning.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct ClipPlayer {
    pub clip: ClipSource,
    pub playing: bool,
    pub repeat: bool,
    pub speed: f32,
}

impl Default for ClipPlayer {
    fn default() -> Self {
        Self {
            clip: ClipSource::default(),
            playing: true,
            repeat: true,
            speed: 1.0,
        }
    }
}

/// The clips that Bevy plays for the ones made in the editor.
#[derive(Resource, Default)]
pub struct BakedClips {
    clips: HashMap<AssetId<Clip>, Handle<AnimationClip>>,
    events: MessageCursor<AssetEvent<Clip>>,
    imported: MessageCursor<AssetEvent<AnimationClip>>,
}

impl BakedClips {
    pub fn get(&self, source: &ClipSource) -> Option<Handle<AnimationClip>> {
        match source {
            ClipSource::Imported(clip) => Some(clip.clone()),
            ClipSource::Clip(clip) => self.clips.get(&clip.id()).cloned(),
        }
    }
}

/// Keeps [`BakedClips`] up to date.
pub fn bake_clips(world: &mut World) {
    world.resource_scope(|world, mut baked: Mut<BakedClips>| {
        let mut changed: HashSet<AssetId<Clip>> = HashSet::default();
        let mut removed = Vec::new();
        for event in baked
            .events
            .read(world.resource::<Messages<AssetEvent<Clip>>>())
        {
            match event {
                AssetEvent::Added { id } | AssetEvent::Modified { id } => {
                    changed.insert(*id);
                }
                AssetEvent::Removed { id } => removed.push(*id),
                _ => {}
            }
        }
        let imported: HashSet<_> = baked
            .imported
            .read(world.resource::<Messages<AssetEvent<AnimationClip>>>())
            .filter_map(|event| match event {
                AssetEvent::Added { id } | AssetEvent::Modified { id } => Some(*id),
                _ => None,
            })
            .collect();
        let clips = world.resource::<Assets<Clip>>();
        if !imported.is_empty() {
            let uses = |clip: &Clip| {
                (clip.base.as_ref()).is_some_and(|base| imported.contains(&base.id()))
            };
            changed.extend(
                clips
                    .iter()
                    .filter(|(_, clip)| uses(clip))
                    .map(|(id, _)| id),
            );
        }
        for id in removed {
            baked.clips.remove(&id);
        }
        for id in changed {
            let Some(clip) = world.resource::<Assets<Clip>>().get(id) else {
                continue;
            };
            let played = world.resource::<Assets<AnimationClip>>();
            let base = clip.base.as_ref().and_then(|base| played.get(base));
            let (played, problems) = clip.bake(base, &world.resource::<AppTypeRegistry>().read());
            for problem in problems {
                let path = world
                    .get_resource::<AssetServer>()
                    .and_then(|server| server.get_path(UntypedAssetId::from(id)));
                warn!(
                    "{}: {problem}",
                    path.map(|path| path.to_string()).unwrap_or_default()
                );
            }
            let mut assets = world.resource_mut::<Assets<AnimationClip>>();
            match baked.clips.get(&id) {
                Some(handle) => {
                    let _ = assets.insert(handle.id(), played);
                }
                None => {
                    baked.clips.insert(id, assets.add(played));
                }
            }
        }
    });
}

/// The graph that plays the clip of a [`ClipPlayer`].
#[derive(Component)]
pub struct PlayedClip {
    source: ClipSource,
    pub node: AnimationNodeIndex,
}

/// Starts the clip of a player, or changes how it plays. Returns `false` if it is not loaded yet.
pub fn start_player(world: &mut World, entity: Entity) -> bool {
    let Some(player) = world.get::<ClipPlayer>(entity).cloned() else {
        return true;
    };
    let current = world
        .get::<PlayedClip>(entity)
        .filter(|played| played.source == player.clip)
        .map(|played| played.node);
    let node = match current {
        Some(node) => node,
        None => {
            let clip = world.resource::<BakedClips>().get(&player.clip);
            let Some(clip) =
                clip.filter(|clip| world.resource::<Assets<AnimationClip>>().contains(clip))
            else {
                return false;
            };
            let (graph, node) = AnimationGraph::from_clip(clip);
            let graph = world.resource_mut::<Assets<AnimationGraph>>().add(graph);
            let mut animation = AnimationPlayer::default();
            animation.play(node);
            let source = player.clip.clone();
            world.entity_mut(entity).insert((
                AnimationGraphHandle(graph),
                animation,
                PlayedClip { source, node },
            ));
            node
        }
    };
    if let Some(mut animation) = world.get_mut::<AnimationPlayer>(entity)
        && let Some(active) = animation.animation_mut(node)
    {
        player.set_up(active);
    }
    true
}

impl ClipPlayer {
    fn set_up(&self, active: &mut ActiveAnimation) {
        active.set_speed(self.speed);
        active.set_repeat(if self.repeat {
            bevy::animation::RepeatAnimation::Forever
        } else {
            bevy::animation::RepeatAnimation::Never
        });
        if self.playing {
            active.resume();
        } else {
            active.pause();
        }
    }
}

/// Makes a player animate another entity and those inside it, for previews in the editor.
#[derive(Component)]
pub struct PlaysFor(pub Entity);

/// The entity whose clips a player plays.
pub(crate) fn animated_root(world: &World, player: Entity) -> Entity {
    (world.get::<PlaysFor>(player)).map_or(player, |target| target.0)
}

/// Finds the entities that the clips of a player animate, and connects them to it. `clips` are the
/// played ones.
pub fn connect_targets(
    world: &mut World,
    player: Entity,
    clips: &[Handle<AnimationClip>],
) -> Vec<Entity> {
    let assets = world.resource::<Assets<AnimationClip>>();
    let wanted: HashSet<_> = clips
        .iter()
        .filter_map(|clip| assets.get(clip))
        .flat_map(|clip| clip.curves().keys().copied())
        .collect();
    let mut found = Vec::new();
    let mut next = vec![(animated_root(world, player), Vec::<String>::new())];
    while let Some((entity, path)) = next.pop() {
        let imported = world.get::<AnimationTargetId>(entity).copied();
        let id = match imported {
            Some(id) if wanted.contains(&id) => id,
            _ => path.iter().collect(),
        };
        if wanted.contains(&id) {
            found.push((entity, id));
        }
        let Some(children) = world.get::<Children>(entity) else {
            continue;
        };
        for child in children.iter().rev() {
            // Others play their own animations.
            if world.get::<ClipPlayer>(child).is_some()
                || world.get::<AnimatorPlayer>(child).is_some()
            {
                continue;
            }
            let mut path = path.clone();
            path.extend(world.get::<Name>(child).map(|name| name.to_string()));
            next.push((child, path));
        }
    }
    let mut used: HashSet<AnimationTargetId> = HashSet::default();
    found.retain(|(_, id)| used.insert(*id));
    for (entity, id) in &found {
        let mut entity = world.entity_mut(*entity);
        if entity.get::<AnimatedBy>().map(|by| by.0) != Some(player)
            || entity.get::<AnimationTargetId>() != Some(id)
        {
            entity.insert((*id, AnimatedBy(player)));
        }
    }
    found.into_iter().map(|(entity, _)| entity).collect()
}

/// Players whose clip is not loaded yet.
#[derive(Component)]
struct WaitingForClip;

type NewPlayer = Or<(Changed<ClipPlayer>, With<WaitingForClip>)>;

fn start_players(world: &mut World, players: &mut QueryState<Entity, NewPlayer>) {
    let players: Vec<_> = players.iter(world).collect();
    for entity in players {
        let before = world
            .get::<PlayedClip>(entity)
            .map(|played| played.source.clone());
        if !start_player(world, entity) {
            world.entity_mut(entity).insert(WaitingForClip);
            continue;
        }
        world.entity_mut(entity).remove::<WaitingForClip>();
        let after = world
            .get::<PlayedClip>(entity)
            .map(|played| played.source.clone());
        if before != after {
            connect_player(world, entity);
        }
    }
}

pub fn connect_player(world: &mut World, entity: Entity) {
    if let Some(player) = world.get::<ClipPlayer>(entity)
        && let Some(clip) = world.resource::<BakedClips>().get(&player.clip)
    {
        connect_targets(world, entity, &[clip]);
    }
}

type NewTarget = (
    Or<(Added<Name>, Added<AnimationTargetId>, Changed<ChildOf>)>,
    With<ChildOf>,
);

/// Models load after the scene, so their nodes appear later than the player.
fn connect_new_targets(world: &mut World, added: &mut QueryState<Entity, NewTarget>) {
    let mut players = HashSet::<Entity>::default();
    for entity in added.iter(world).collect::<Vec<_>>() {
        let mut next = Some(entity);
        while let Some(entity) = next {
            if world.get::<PlayedClip>(entity).is_some()
                || world.get::<AnimatorPlayback>(entity).is_some()
            {
                players.insert(entity);
                break;
            }
            next = world.get::<ChildOf>(entity).map(ChildOf::parent);
        }
    }
    for player in players {
        connect_player(world, player);
        connect_animator(world, player);
    }
}

/// Leaves everything as it is when a player is removed.
fn stop_player(
    removed: On<Remove<ClipPlayer>>,
    players: Query<(), With<PlayedClip>>,
    mut commands: Commands,
) {
    if players.contains(removed.entity) {
        commands
            .entity(removed.entity)
            .try_remove::<(PlayedClip, AnimationPlayer, AnimationGraphHandle)>();
    }
}

pub fn register(app: &mut App) {
    // Tests have no animations.
    if !app.world().contains_resource::<Assets<AnimationClip>>() {
        app.init_asset::<AnimationClip>()
            .init_asset::<AnimationGraph>();
    }
    app.register_asset_file::<Clip>(CLIP_EXTENSION)
        .register_type::<ClipPlayer>()
        .init_resource::<BakedClips>();
}

#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct PlayClips;

/// Plays clips in a game.
pub fn add_systems(app: &mut App) {
    app.add_observer(stop_player).add_systems(
        PostUpdate,
        (bake_clips, start_players, connect_new_targets)
            .chain()
            .in_set(PlayClips)
            .before(bevy::app::AnimationSystems),
    );
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::{animation::AnimationPlugin, time::TimeUpdateStrategy};

    use super::*;

    fn key(seconds: f32, value: KeyValue) -> Key {
        Key {
            seconds,
            value,
            easing: Easing::Linear,
        }
    }

    fn track<C: Reflect + TypePath>(target: &str, field: &str, keys: Vec<Key>) -> Track {
        Track {
            target: target.into(),
            component: C::type_path().into(),
            field: field.into(),
            keys,
        }
    }

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                250,
            )))
            .register_type::<Transform>()
            .register_type::<PointLight>()
            .register_type::<Visibility>()
            .register_type::<BackgroundColor>();
        register(&mut app);
        add_systems(&mut app);
        app
    }

    #[test]
    fn clips_animate_any_field_of_entities_inside() {
        let mut app = app();
        let numbers = |a, b| vec![key(0.0, KeyValue::Number(a)), key(1.0, KeyValue::Number(b))];
        let clip = Clip {
            tracks: vec![
                track::<Transform>(
                    "Door",
                    ".translation",
                    vec![
                        key(1.0, KeyValue::Vec3(Vec3::X * 4.0)),
                        key(0.0, KeyValue::Vec3(Vec3::ZERO)),
                    ],
                ),
                track::<PointLight>("Door/Lamp", ".intensity", numbers(0.0, 100.0)),
                track::<Visibility>(
                    "Door/Lamp",
                    "",
                    vec![
                        key(0.0, KeyValue::Text("Hidden".into())),
                        key(0.5, KeyValue::Text("Visible".into())),
                    ],
                ),
                track::<PointLight>("Door/Lamp", ".range", vec![key(0.0, KeyValue::Number(3.0))]),
                track::<Name>("Door", ".nothing", numbers(0.0, 1.0)),
            ],
            events: vec![ClipMarker {
                seconds: 0.4,
                name: "creak".into(),
                value: "wood".into(),
            }],
            ..default()
        };
        let world = app.world_mut();
        let clip = world.resource_mut::<Assets<Clip>>().add(clip);
        let player = ClipPlayer {
            clip: ClipSource::Clip(clip),
            repeat: false,
            ..default()
        };
        let house = world
            .spawn((Name::new("House"), Transform::default(), player))
            .id();
        let door = (
            Name::new("Door"),
            Transform::from_xyz(0.0, 9.0, 0.0),
            ChildOf(house),
        );
        let door = world.spawn(door).id();
        let lamp = (
            Name::new("Lamp"),
            PointLight::default(),
            Visibility::Inherited,
            ChildOf(door),
        );
        let lamp = world.spawn(lamp).id();
        #[derive(Resource, Default)]
        struct Heard(Vec<(Entity, String)>);
        world.init_resource::<Heard>();
        world.add_observer(|event: On<ClipEvent>, mut heard: ResMut<Heard>| {
            heard
                .0
                .push((event.entity, format!("{} {}", event.name, event.value)));
        });
        for _ in 0..3 {
            app.update();
        }
        let world = app.world();
        let time = {
            let player = world.get::<AnimationPlayer>(house).unwrap();
            player.playing_animations().next().unwrap().1.seek_time()
        };
        assert!(time > 0.4 && time < 1.0, "{time}");
        let place = world.get::<Transform>(door).unwrap().translation;
        assert!(place.abs_diff_eq(Vec3::X * 4.0 * time, 1e-4), "{place}");
        let light = world.get::<PointLight>(lamp).unwrap().intensity;
        assert!((light - 100.0 * time).abs() < 1e-3);
        assert_eq!(world.get::<PointLight>(lamp).unwrap().range, 3.0);
        assert_eq!(world.get::<Visibility>(lamp), Some(&Visibility::Visible));
        let heard = &world.resource::<Heard>().0;
        assert_eq!(heard[..], [(house, "creak wood".to_owned())]);

        app.world_mut().entity_mut(house).remove::<ClipPlayer>();
        app.update();
        assert!(app.world().get::<AnimationPlayer>(house).is_none());
    }

    #[test]
    fn imported_animations_can_be_cut() {
        let mut base = AnimationClip::default();
        let curve = FunctionCurve::new(Interval::new(0.0, 4.0).unwrap(), |t: f32| Vec3::X * t);
        base.add_curve_to_target(
            target_id("Hip"),
            AnimatableCurve::new(animated_field!(Transform::translation), curve),
        );
        let clip = Clip {
            base_start: 1.0,
            base_end: 3.0,
            ..default()
        };
        let (baked, problems) = clip.bake(Some(&base), &TypeRegistry::empty());
        assert!(problems.is_empty());
        assert_eq!(baked.duration(), 2.0);
        let at = |time| {
            let field = animated_field!(Transform::translation);
            baked.sample_clamped(field, target_id("Hip"), time).unwrap()
        };
        assert_eq!(
            [at(0.0), at(1.5), at(9.0)],
            [1.0, 2.5, 3.0].map(|x| Vec3::X * x)
        );
        let whole = Clip::default().bake(Some(&base), &TypeRegistry::empty()).0;
        assert_eq!(whole.duration(), 4.0);
    }

    #[test]
    fn values_change_between_keys() {
        let mut track = Track {
            keys: vec![
                key(1.0, KeyValue::Number(0.0)),
                key(3.0, KeyValue::Number(10.0)),
            ],
            ..default()
        };
        let at = |track: &Track, time| match track.sample(time) {
            Some(KeyValue::Number(value)) => value,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            [0.0, 1.0, 2.0, 3.0, 4.0].map(|t| at(&track, t)),
            [0., 0., 5., 10., 10.]
        );
        track.keys[0].easing = Easing::Step;
        assert_eq!((at(&track, 2.9), at(&track, 3.0)), (0.0, 10.0));
        track.keys[0].easing = Easing::EaseIn;
        assert!(at(&track, 2.0) < 4.0);
        // The control points of a straight line.
        track.keys[0].easing = Easing::Curve {
            start: Vec2::splat(1.0 / 3.0),
            end: Vec2::splat(2.0 / 3.0),
        };
        assert!((at(&track, 1.5) - 2.5).abs() < 1e-3);
        assert_eq!(Track::default().sample(1.0), None);

        let half = |a: KeyValue, b: KeyValue| a.between(&b, 0.5);
        assert_eq!(
            half(KeyValue::Integer(1), KeyValue::Integer(4)),
            KeyValue::Integer(3)
        );
        assert_eq!(
            half(KeyValue::Length(px(10)), KeyValue::Length(px(20))),
            KeyValue::Length(px(15))
        );
        assert_eq!(
            half(KeyValue::Length(px(10)), KeyValue::Length(percent(20))),
            KeyValue::Length(px(10))
        );
        // The shorter way around.
        let turn = |degrees: f32| KeyValue::Rotation(Quat::from_rotation_y(degrees.to_radians()));
        let KeyValue::Rotation(middle) = half(turn(170.0), turn(-170.0)) else {
            panic!("a rotation");
        };
        assert!(middle.angle_between(Quat::from_rotation_y(180_f32.to_radians())) < 1e-3);
    }

    #[test]
    fn fields_become_values_and_channels() {
        let mut registry = TypeRegistry::default();
        registry.register::<Visibility>();
        let of = |value: &dyn PartialReflect| KeyValue::of(value, &registry);
        assert_eq!(of(&3_u8), Some(KeyValue::Integer(3)));
        assert_eq!(
            of(&Visibility::Hidden),
            Some(KeyValue::Text("Hidden".into()))
        );
        assert_eq!(
            of(&Rot2::degrees(90.0)).unwrap().channels()[0].round(),
            90.0
        );
        let mut value = KeyValue::Vec3(Vec3::ONE);
        value.set_channel(1, 5.0);
        value.set_channel(7, 5.0);
        assert_eq!(value.channels(), [1.0, 5.0, 1.0]);
        let mut turn = KeyValue::Rotation(Quat::from_rotation_y(-110_f32.to_radians()));
        turn.set_channel(0, 20.0);
        let angles = turn.channels();
        assert!((angles[0] - 20.0).abs() < 1e-3 && (angles[1] + 110.0).abs() < 1e-3);
        let mut length = KeyValue::Length(percent(5));
        length.set_channel(0, 50.0);
        assert_eq!(length, KeyValue::Length(percent(50)));
    }
}
