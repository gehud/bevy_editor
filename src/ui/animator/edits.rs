//! Changes of an animator that keep the names in it consistent, and where the graph shows things.

use bevy::prelude::*;
use bevy_editor_runtime::{
    Animator, AnimatorCondition, AnimatorLayer, AnimatorState, AnimatorTransition, Motion,
    ParameterTest, ParameterValue,
};

pub(super) const NODE: Vec2 = Vec2::new(150.0, 40.0);
/// The space between two transitions of the same states.
const LANE: f32 = 14.0;

/// A name that is not taken: "Run", "Run 2", "Run 3".
pub(super) fn free_name<'a>(name: &str, taken: impl Iterator<Item = &'a str> + Clone) -> String {
    let is_free = |name: &str| taken.clone().all(|other| other != name);
    let numbered = (2..).map(|number| format!("{name} {number}"));
    (std::iter::once(name.to_owned()).chain(numbered))
        .find(|name| is_free(name))
        .unwrap_or_default()
}

pub(super) fn add_state(layer: &mut AnimatorLayer, name: &str, position: Vec2) -> usize {
    let name = free_name(name, layer.states.iter().map(|state| state.name.as_str()));
    layer.states.push(AnimatorState {
        name,
        position,
        ..default()
    });
    layer.states.len() - 1
}

pub(super) fn rename_state(layer: &mut AnimatorLayer, index: usize, name: &str) {
    let others = layer.states.iter().enumerate();
    let others = others
        .filter(|(other, _)| *other != index)
        .map(|(_, state)| state.name.as_str());
    let name = free_name(name, others);
    let Some(state) = layer.states.get_mut(index) else {
        return;
    };
    let old = std::mem::replace(&mut state.name, name.clone());
    for transition in &mut layer.transitions {
        for end in [&mut transition.from, &mut transition.to] {
            if *end == old {
                end.clone_from(&name);
            }
        }
    }
}

pub(super) fn remove_state(layer: &mut AnimatorLayer, index: usize) {
    if index < layer.states.len() {
        let name = layer.states.remove(index).name;
        (layer.transitions).retain(|transition| transition.from != name && transition.to != name);
    }
}

/// Makes a state the one that is active at the beginning.
pub(super) fn start_with(layer: &mut AnimatorLayer, index: usize) {
    if index < layer.states.len() {
        let state = layer.states.remove(index);
        layer.states.insert(0, state);
    }
}

pub(super) fn rename_parameter(animator: &mut Animator, index: usize, name: &str) {
    let others = animator.parameters.iter().enumerate();
    let others = others
        .filter(|(other, _)| *other != index)
        .map(|(_, parameter)| parameter.name.as_str());
    let name = free_name(name, others);
    let Some(parameter) = animator.parameters.get_mut(index) else {
        return;
    };
    let old = std::mem::replace(&mut parameter.name, name.clone());
    for layer in &mut animator.layers {
        for state in &mut layer.states {
            if let Motion::Blend { parameter, .. } = &mut state.motion
                && *parameter == old
            {
                parameter.clone_from(&name);
            }
        }
        let conditions = layer.transitions.iter_mut().flat_map(|t| &mut t.conditions);
        for condition in conditions.filter(|condition| condition.parameter == old) {
            condition.parameter.clone_from(&name);
        }
    }
}

/// Whether a blend or a transition depends on a parameter.
pub(super) fn is_used(animator: &Animator, name: &str) -> bool {
    animator.layers.iter().any(|layer| {
        let blends = (layer.states.iter()).any(
            |state| matches!(&state.motion, Motion::Blend { parameter, .. } if parameter == name),
        );
        let mut conditions = layer.transitions.iter().flat_map(|t| &t.conditions);
        blends || conditions.any(|condition| condition.parameter == name)
    })
}

/// A condition that a parameter of this kind can have.
pub(super) fn condition(name: &str, value: ParameterValue) -> AnimatorCondition {
    AnimatorCondition {
        parameter: name.into(),
        test: match value {
            ParameterValue::Number(_) => ParameterTest::Above(0.5),
            ParameterValue::Flag(_) | ParameterValue::Trigger => ParameterTest::On,
        },
    }
}

/// Reads a test such as "> 0.5", "off" or "on".
pub(super) fn parse_test(text: &str) -> Option<ParameterTest> {
    let text = text.trim();
    let number = |text: &str| text.trim().parse::<f32>().ok().filter(|n| n.is_finite());
    match text.split_at_checked(1)? {
        (">", limit) => number(limit).map(ParameterTest::Above),
        ("<", limit) => number(limit).map(ParameterTest::Below),
        _ if text.eq_ignore_ascii_case("on") => Some(ParameterTest::On),
        _ if text.eq_ignore_ascii_case("off") => Some(ParameterTest::Off),
        _ => None,
    }
}

pub(super) fn test_text(test: ParameterTest) -> String {
    match test {
        ParameterTest::On => "on".into(),
        ParameterTest::Off => "off".into(),
        ParameterTest::Above(limit) => format!("> {limit}"),
        ParameterTest::Below(limit) => format!("< {limit}"),
    }
}

// --- Places -----------------------------------------------------------------------------------

/// The box of a state, or of "Any State" for `None`, which is above the others.
pub(super) fn node_rect(layer: &AnimatorLayer, state: Option<usize>) -> Option<Rect> {
    let corner = match state {
        Some(state) => layer.states.get(state)?.position,
        None => {
            let places = layer.states.iter().map(|state| state.position);
            places.reduce(Vec2::min).unwrap_or_default() - Vec2::new(0.0, NODE.y + 40.0)
        }
    };
    Some(Rect::from_corners(corner, corner + NODE))
}

/// The state that a name of a transition is about. The inner `None` is "Any State".
fn state_named(layer: &AnimatorLayer, name: &str) -> Option<Option<usize>> {
    if name.is_empty() {
        return Some(None);
    }
    (layer.states.iter())
        .position(|state| state.name == name)
        .map(Some)
}

/// The line of a transition, from the edge of one state to the edge of the other. Transitions
/// between the same states are next to each other.
pub(super) fn arrow(layer: &AnimatorLayer, index: usize) -> Option<(Vec2, Vec2)> {
    let transition = layer.transitions.get(index)?;
    let ends = |transition: &AnimatorTransition| {
        Some((
            state_named(layer, &transition.from)?,
            state_named(layer, &transition.to).filter(Option::is_some)?,
        ))
    };
    let (from, to) = ends(transition)?;
    let (start, end) = (node_rect(layer, from)?, node_rect(layer, to)?);
    if from == to {
        // A small loop below the state.
        let place = Vec2::new(start.center().x, start.max.y);
        return Some((place + Vec2::new(24.0, 0.0), place + Vec2::new(-24.0, 0.0)));
    }
    let same = |ends_of: (Option<usize>, Option<usize>)| {
        move |other: &&AnimatorTransition| ends(other) == Some(ends_of)
    };
    let lane = (layer.transitions[..index].iter())
        .filter(same((from, to)))
        .count();
    let returns = layer.transitions.iter().any(|t| same((to, from))(&t));
    let count = (layer.transitions.iter()).filter(same((from, to))).count();
    let along = (end.center() - start.center()).normalize_or(Vec2::X);
    let aside = Vec2::new(-along.y, along.x);
    // The ones back are on the other side of the middle.
    let offset = if returns {
        (lane as f32 + 0.5) * LANE
    } else {
        (lane as f32 - (count - 1) as f32 / 2.0) * LANE
    };
    let shift = aside * offset;
    Some((
        leave(start, start.center() + shift, along),
        leave(end, end.center() + shift, -along),
    ))
}

/// Where a line from inside a box crosses its edge.
fn leave(rect: Rect, from: Vec2, along: Vec2) -> Vec2 {
    let steps = |from: f32, along: f32, min: f32, max: f32| {
        if along > 1e-6 {
            (max - from) / along
        } else if along < -1e-6 {
            (min - from) / along
        } else {
            f32::INFINITY
        }
    };
    let x = steps(from.x, along.x, rect.min.x, rect.max.x);
    let y = steps(from.y, along.y, rect.min.y, rect.max.y);
    from + along * x.min(y).max(0.0)
}

pub(super) fn distance_to(at: Vec2, (a, b): (Vec2, Vec2)) -> f32 {
    let line = b - a;
    let place = ((at - a).dot(line) / line.length_squared().max(1e-6)).clamp(0.0, 1.0);
    at.distance(a + line * place)
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::AnimatorParameter;

    use super::*;

    fn layer() -> AnimatorLayer {
        let mut layer = AnimatorLayer::default();
        add_state(&mut layer, "Walk", Vec2::ZERO);
        add_state(&mut layer, "Jump", Vec2::new(300.0, 0.0));
        let transition = |from: &str, to: &str| AnimatorTransition {
            from: from.into(),
            to: to.into(),
            conditions: vec![condition("go", ParameterValue::Trigger)],
            ..default()
        };
        layer.transitions = vec![
            transition("Walk", "Jump"),
            transition("Jump", "Walk"),
            transition("", "Jump"),
        ];
        layer
    }

    #[test]
    fn renaming_and_removing_keep_transitions_valid() {
        let mut layer = layer();
        rename_state(&mut layer, 1, "Walk");
        assert_eq!(layer.states[1].name, "Walk 2");
        assert_eq!(layer.transitions[0].to, "Walk 2");
        assert_eq!(layer.transitions[1].from, "Walk 2");
        // Its own name is free for it.
        rename_state(&mut layer, 1, "Walk 2");
        assert_eq!(layer.states[1].name, "Walk 2");

        let mut animator = Animator {
            parameters: vec![AnimatorParameter {
                name: "go".into(),
                value: ParameterValue::Trigger,
            }],
            layers: vec![layer],
        };
        rename_parameter(&mut animator, 0, "jump");
        assert!(is_used(&animator, "jump") && !is_used(&animator, "go"));
        assert!(animator.problems().is_empty());

        remove_state(&mut animator.layers[0], 0);
        assert_eq!(animator.layers[0].transitions.len(), 1);
        assert!(animator.problems().is_empty());
    }

    #[test]
    fn arrows_end_at_the_states_and_do_not_cover_each_other() {
        let layer = layer();
        let (there, back) = (arrow(&layer, 0).unwrap(), arrow(&layer, 1).unwrap());
        assert_eq!((there.0.x, there.1.x), (150.0, 300.0));
        assert_eq!((back.0.x, back.1.x), (300.0, 150.0));
        assert_eq!((there.0.y - back.0.y).abs(), LANE);
        assert!(distance_to(there.0.midpoint(there.1), there) < 1e-3);
        let any = arrow(&layer, 2).unwrap();
        assert!(
            any.0.y < 0.0 && any.1.distance(node_rect(&layer, Some(1)).unwrap().center()) < 80.0
        );
    }

    #[test]
    fn tests_are_written_and_read() {
        for test in [
            ParameterTest::On,
            ParameterTest::Off,
            ParameterTest::Above(0.5),
            ParameterTest::Below(-2.0),
        ] {
            assert_eq!(parse_test(&test_text(test)), Some(test));
        }
        assert_eq!(parse_test(">0.25"), Some(ParameterTest::Above(0.25)));
        assert_eq!(parse_test("many"), None);
    }
}
