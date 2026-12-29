//! Clip authoring for selected scene entities and playback on a disposable preview mesh.

use bevy::{camera::visibility::RenderLayers, prelude::*, ui::UiSystems, ui_widgets::Activate};

use crate::{
    editing::{EditorOnly, SceneFilter, Selection},
    extensions::{EditorAppExt, edit_scene_field},
    game_runtime::{TransformClip, TransformKeyframe, animation::start_clip},
    scene_instance::InstanceMember,
};

use super::{
    icons,
    style::{Weight, ink, text},
    widgets::wide_button,
};

#[derive(Component, Clone, Default)]
struct AnimationPanel;

#[derive(Component, Clone, Default)]
struct ClipStatus;

#[derive(Component)]
struct ClipPreview(Entity);

pub(super) fn register(app: &mut App) {
    app.register_type::<TransformClip>()
        .register_editor_panel("bevy.animation", "Animation", content)
        .register_editor_command(
            "bevy.capture-keyframe",
            Some(KeyCode::KeyK),
            capture_keyframe,
        )
        .add_systems(Update, update_status)
        .add_systems(PostUpdate, cleanup.after(UiSystems::Layout));
}

fn content() -> impl Scene {
    bsn! {
        AnimationPanel
        Node { flex_direction: FlexDirection::Column, padding: UiRect::all(px(10)), row_gap: px(6) }
        Children [
            @text("", 12.0, Weight::Regular, ink::DCDC)
            ClipStatus
            --
            @wide_button(icons::PLUS, "Capture Keyframe")
            on(capture)
            --
            @wide_button(icons::PLAY, "Preview Mesh")
            on(play)
            --
            @wide_button(icons::SQUARE, "Stop Preview")
            on(stop)
        ]
    }
}

fn update_status(
    selection: Res<Selection>,
    tracks: Query<&TransformClip, SceneFilter>,
    mut status: Query<&mut Text, With<ClipStatus>>,
) {
    let message = match selection.entities() {
        [entity] => tracks.get(*entity).map_or_else(
            |_| "Add TransformClip in the Inspector.".into(),
            |track| {
                format!(
                    "{} keyframes · edit times and poses in the Inspector",
                    track.keyframes.len()
                )
            },
        ),
        _ => "Select one entity.".into(),
    };
    for mut label in &mut status {
        if label.0 != message {
            label.0.clone_from(&message);
        }
    }
}

fn capture(_: On<Activate>, mut commands: Commands) {
    commands.queue(capture_keyframe);
}

fn capture_keyframe(world: &mut World) {
    let &[entity] = world.resource::<Selection>().entities() else {
        return;
    };
    if world.get::<InstanceMember>(entity).is_some() {
        return;
    }
    let (Some(&transform), Some(track)) = (
        world.get::<Transform>(entity),
        world.get::<TransformClip>(entity),
    ) else {
        return;
    };
    let seconds = track
        .keyframes
        .iter()
        .filter_map(|key| key.seconds.is_finite().then_some(key.seconds))
        .reduce(f32::max)
        .map_or(0.0, |last| last + 1.0);
    let mut keys = track.keyframes.clone();
    keys.push(TransformKeyframe { seconds, transform });
    edit_scene_field::<TransformClip>(world, entity, ".keyframes", keys);
}

type MeshPreviewSource<'w> = (
    &'w TransformClip,
    &'w Transform,
    &'w Mesh3d,
    &'w MeshMaterial3d<StandardMaterial>,
    Option<&'w ChildOf>,
    Option<&'w RenderLayers>,
);

fn play(
    _: On<Activate>,
    selection: Res<Selection>,
    sources: Query<MeshPreviewSource, SceneFilter>,
    old_previews: Query<Entity, With<ClipPreview>>,
    mut clips: ResMut<Assets<AnimationClip>>,
    mut graphs: ResMut<Assets<AnimationGraph>>,
    mut commands: Commands,
) {
    let &[entity] = selection.entities() else {
        return;
    };
    let Ok((track, transform, mesh, material, parent, layers)) = sources.get(entity) else {
        return;
    };
    let Some(clip) = track.build() else {
        return;
    };
    for old in &old_previews {
        commands.entity(old).despawn();
    }
    let mut preview = commands.spawn((
        EditorOnly,
        ClipPreview(entity),
        *transform,
        mesh.clone(),
        material.clone(),
        layers.cloned().unwrap_or_default(),
    ));
    if let Some(parent) = parent {
        preview.insert(parent.clone());
    }
    start_clip(preview, clips.add(clip), &mut graphs, track.repeat);
}

fn stop(_: On<Activate>, previews: Query<Entity, With<ClipPreview>>, mut commands: Commands) {
    for entity in &previews {
        commands.entity(entity).despawn();
    }
}

fn cleanup(
    selection: Res<Selection>,
    panel: Query<&ComputedNode, With<AnimationPanel>>,
    tracks: Query<(), (SceneFilter, With<TransformClip>)>,
    previews: Query<(Entity, &ClipPreview)>,
    mut commands: Commands,
) {
    let visible = panel
        .single()
        .is_ok_and(|node| node.size.x > 0. && node.size.y > 0.);
    for (entity, preview) in &previews {
        if !visible || selection.entities() != [preview.0] || !tracks.contains(preview.0) {
            commands.entity(entity).despawn();
        }
    }
}
