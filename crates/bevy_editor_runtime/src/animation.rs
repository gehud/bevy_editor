//! Authored transform clips shared by the editor and the project's game runner.

use bevy::{
    animation::{AnimatedBy, AnimationTargetId, animated_field},
    prelude::*,
};

/// A local transform at a time measured in seconds from the beginning of a clip.
#[derive(Reflect, Default, Clone, PartialEq)]
#[reflect(Default, PartialEq)]
#[type_path = "bevy_editor::scene_animation"]
pub struct TransformKeyframe {
    pub seconds: f32,
    pub transform: Transform,
}

/// An authored clip. The game plays it on load using Bevy's animation system.
#[derive(Component, Reflect, Default, Clone, PartialEq)]
#[reflect(Component, Default, PartialEq)]
// Saved in scene files, so it has to stay the same.
#[type_path = "bevy_editor::scene_animation"]
#[require(Transform)]
pub struct TransformClip {
    pub repeat: bool,
    pub keyframes: Vec<TransformKeyframe>,
}

impl TransformClip {
    pub fn build(&self) -> Option<AnimationClip> {
        let mut keys: Vec<_> = self.keyframes.iter().collect();
        if keys.len() < 2
            || keys.iter().any(|key| {
                !key.seconds.is_finite()
                    || key.seconds < 0.0
                    || !key.transform.translation.is_finite()
                    || !key.transform.rotation.is_normalized()
                    || !key.transform.scale.is_finite()
            })
        {
            return None;
        }
        keys.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
        if keys
            .windows(2)
            .any(|pair| pair[0].seconds == pair[1].seconds)
        {
            return None;
        }
        let mut clip = AnimationClip::default();
        let target = clip_target();
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(Transform::translation),
                UnevenSampleAutoCurve::new(
                    keys.iter()
                        .map(|key| (key.seconds, key.transform.translation)),
                )
                .ok()?,
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(Transform::rotation),
                UnevenSampleAutoCurve::new(
                    keys.iter().map(|key| (key.seconds, key.transform.rotation)),
                )
                .ok()?,
            ),
        );
        clip.add_curve_to_target(
            target,
            AnimatableCurve::new(
                animated_field!(Transform::scale),
                UnevenSampleAutoCurve::new(
                    keys.iter().map(|key| (key.seconds, key.transform.scale)),
                )
                .ok()?,
            ),
        );
        Some(clip)
    }
}

fn clip_target() -> AnimationTargetId {
    AnimationTargetId::from_iter(["bevy-editor.transform-clip"])
}

pub fn start_clip(
    mut entity: EntityCommands,
    clip: Handle<AnimationClip>,
    graphs: &mut Assets<AnimationGraph>,
    repeat: bool,
) {
    let (graph, index) = AnimationGraph::from_clip(clip);
    let mut player = AnimationPlayer::default();
    let active = player.play(index);
    if repeat {
        active.repeat();
    }
    let id = entity.id();
    entity.insert((
        AnimationGraphHandle(graphs.add(graph)),
        player,
        clip_target(),
        AnimatedBy(id),
    ));
}

type NewClipFilter = (
    Added<TransformClip>,
    Without<AnimatedBy>,
    Without<AnimationPlayer>,
);

pub fn play_scene_clips(
    tracks: Query<(Entity, &TransformClip), NewClipFilter>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut commands: Commands,
) {
    for (entity, track) in &tracks {
        if let Some(clip) = track.build() {
            start_clip(
                commands.entity(entity),
                clips.add(clip),
                &mut graphs,
                track.repeat,
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_samples_local_transform_and_rejects_duplicate_times() {
        let mut track = TransformClip {
            repeat: false,
            keyframes: vec![
                TransformKeyframe {
                    seconds: 2.0,
                    transform: Transform::from_xyz(4., 0., 0.),
                },
                TransformKeyframe::default(),
            ],
        };
        let clip = track.build().unwrap();
        let translation =
            clip.sample_clamped(animated_field!(Transform::translation), clip_target(), 1.);
        assert_eq!(translation, Some(Vec3::X * 2.));
        track.keyframes[0].seconds = 0.;
        assert!(track.build().is_none());
    }
}
