//! Plays the selected sound while its preview is shown.

use bevy::{
    audio::{AudioPlayer, AudioSource, PlaybackSettings},
    prelude::*,
    ui_widgets::Activate,
};

use super::preview::{InspectorPreview, PreviewTarget};
use crate::{
    editing::EditorOnly,
    ui::{icons, widgets::wide_button},
};

#[derive(Component, Clone)]
pub(super) struct Audition(std::sync::Arc<Handle<AudioSource>>);

#[derive(Component)]
pub(super) struct AuditionOwner(Entity);

pub(super) struct AudioPreview;

impl InspectorPreview for AudioPreview {
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        match target {
            PreviewTarget::Asset(path) => {
                Box::new(content(world.resource::<AssetServer>().load(path.clone())))
            }
            PreviewTarget::Entity(_) => Box::new(bsn! { Node {} }),
        }
    }
}

fn content(sound: Handle<AudioSource>) -> impl Scene {
    let audition = Audition(std::sync::Arc::new(sound));
    bsn! {
        Node { width: px(140), flex_direction: FlexDirection::Column, row_gap: px(4) }
        audition
        Children [
            @wide_button(icons::PLAY, "Play")
            on(play)
            --
            @wide_button(icons::SQUARE, "Stop")
            on(stop)
        ]
    }
}

fn play(
    event: On<Activate>,
    parents: Query<&ChildOf>,
    previews: Query<&Audition>,
    players: Query<Entity, With<AuditionOwner>>,
    mut commands: Commands,
) {
    let Ok(parent) = parents.get(event.entity) else {
        return;
    };
    let owner = parent.parent();
    let Ok(preview) = previews.get(owner) else {
        return;
    };
    for player in &players {
        commands.entity(player).despawn();
    }
    commands.spawn((
        EditorOnly,
        AuditionOwner(owner),
        AudioPlayer::new((*preview.0).clone()),
        PlaybackSettings::DESPAWN,
    ));
}

fn stop(_: On<Activate>, players: Query<Entity, With<AuditionOwner>>, mut commands: Commands) {
    for player in &players {
        commands.entity(player).despawn();
    }
}

pub(super) fn cleanup(
    previews: Query<&ComputedNode, With<Audition>>,
    players: Query<(Entity, &AuditionOwner)>,
    mut commands: Commands,
) {
    for (player, owner) in &players {
        if previews
            .get(owner.0)
            .map_or(true, |node| node.size == Vec2::ZERO)
        {
            commands.entity(player).despawn();
        }
    }
}
