//! Shows animations on the entities of the scene, and turns edits into keys while recording.
//!
//! The scene must never be saved in an animated pose. A player that belongs to the editor animates
//! the entities, and the values they had are kept here. [`leave_pose`] puts them back before
//! anything reads or changes the scene as a whole; the pose returns in the next frame.

use std::any::TypeId;

use bevy::{
    animation::{AnimatedBy, AnimationTargetId},
    mesh::morph::MorphWeights,
    prelude::*,
};
use bevy_editor_runtime::{
    AnimatorPlayer, Clip, ClipPlayer, ClipSource, Key, KeyValue, Track, animator,
    clip::{self, BakedClips, PlayedClip, PlaysFor},
    field::{field_value, read_field},
};

use crate::{
    editing::EditorOnly,
    scene_edit::{FieldPreview, SceneField, TransformPreview, is_active, record_file},
};

/// Frames until Bevy has noticed a new clip or graph.
const SETTLE: u8 = 4;
/// Keys closer than this are at the same time.
pub(crate) const SAME_TIME: f32 = 1e-3;

#[derive(Resource, Default)]
pub(crate) struct ClipPreview {
    /// The place in the clip in seconds.
    pub time: f32,
    pub playing: bool,
    pub recording: bool,
    active: Option<Active>,
}

struct Active {
    /// The entity of the scene that plays the clip.
    player: Entity,
    /// The editor's entity that plays it instead.
    proxy: Entity,
    source: Option<ClipSource>,
    originals: Vec<(SceneField, Box<dyn Reflect>)>,
    /// What imported targets had.
    connections: Vec<Connection>,
    /// Frames in which the pose has to be computed again.
    settle: u8,
    /// Whether Bevy may write the pose in this frame.
    pose: bool,
}

type Connection = (Entity, Option<AnimationTargetId>, Option<AnimatedBy>);

impl ClipPreview {
    /// The entity of the scene that is animated.
    pub fn player(&self) -> Option<Entity> {
        self.active.as_ref().map(|active| active.player)
    }

    /// The editor's entity that plays an animator.
    pub fn animator(&self) -> Option<Entity> {
        (self.active.as_ref())
            .filter(|active| active.source.is_none())
            .map(|active| active.proxy)
    }

    /// Computes the pose again.
    pub fn refresh(&mut self) {
        if let Some(active) = &mut self.active {
            active.settle = SETTLE;
        }
    }

    fn is_recording(&self) -> bool {
        self.recording && self.active.is_some()
    }
}

pub(crate) struct ClipPreviewPlugin;

impl Plugin for ClipPreviewPlugin {
    fn build(&self, app: &mut App) {
        let is_active = |preview: Res<ClipPreview>| preview.active.is_some();
        let previews_animator = |preview: Res<ClipPreview>| preview.animator().is_some();
        app.init_resource::<ClipPreview>()
            .add_systems(Update, follow.run_if(is_active))
            .add_systems(
                PostUpdate,
                (
                    clip::bake_clips,
                    (animator::build_animators, animator::update_animators)
                        .chain()
                        .run_if(previews_animator),
                    pose.run_if(is_active),
                )
                    .chain()
                    .before(bevy::app::AnimationSystems),
            )
            .configure_sets(
                PostUpdate,
                bevy::app::AnimationSystems.run_if(|preview: Res<ClipPreview>| {
                    preview.active.as_ref().is_none_or(|active| active.pose)
                }),
            );
    }
}

/// Shows the clip of a player at the current time.
pub(crate) fn start(world: &mut World, player: Entity) {
    let Some(source) = world.get::<ClipPlayer>(player).map(|p| p.clip.clone()) else {
        return;
    };
    let preview = world.resource::<ClipPreview>();
    if (preview.active.as_ref())
        .is_some_and(|active| active.player == player && active.source.as_ref() == Some(&source))
    {
        return;
    }
    let (playing, recording) = (preview.playing, preview.recording);
    stop(world);
    let bundle = ClipPlayer {
        clip: source.clone(),
        ..default()
    };
    let proxy = world.spawn((EditorOnly, PlaysFor(player), bundle)).id();
    let mut preview = world.resource_mut::<ClipPreview>();
    (preview.playing, preview.recording) = (playing, recording);
    preview.active = Some(Active::new(player, proxy, Some(source)));
}

/// Plays the animator of an entity.
pub(crate) fn start_animator(world: &mut World, player: Entity) {
    stop(world);
    let Some(settings) = world.get::<AnimatorPlayer>(player).cloned() else {
        return;
    };
    let proxy = (world.spawn((EditorOnly, PlaysFor(player), settings))).id();
    world.resource_mut::<ClipPreview>().active = Some(Active::new(player, proxy, None));
}

impl Active {
    fn new(player: Entity, proxy: Entity, source: Option<ClipSource>) -> Self {
        Self {
            player,
            proxy,
            source,
            originals: Vec::new(),
            connections: Vec::new(),
            settle: SETTLE,
            pose: false,
        }
    }
}

/// Ends the preview and shows the scene as it is.
pub(crate) fn stop(world: &mut World) {
    leave_pose(world);
    let Some(mut preview) = world.get_resource_mut::<ClipPreview>() else {
        return;
    };
    if preview.playing || preview.recording {
        (preview.playing, preview.recording) = (false, false);
    }
    if preview.active.is_some()
        && let Some(active) = preview.active.take()
    {
        world.despawn(active.proxy);
    }
}

/// Puts the values of the scene back, until the next frame.
pub(crate) fn leave_pose(world: &mut World) {
    let Some(mut preview) = world.get_resource_mut::<ClipPreview>() else {
        return;
    };
    if preview.active.is_none() {
        return;
    }
    let Some(active) = &mut preview.active else {
        return;
    };
    active.settle = SETTLE;
    let originals = std::mem::take(&mut active.originals);
    let connections = std::mem::take(&mut active.connections);
    for (field, value) in originals {
        field.write(world, value.as_ref());
    }
    for (entity, id, by) in connections {
        let Ok(mut entity) = world.get_entity_mut(entity) else {
            continue;
        };
        entity.remove::<(AnimationTargetId, AnimatedBy)>();
        if let Some(id) = id {
            entity.insert(id);
        }
        if let Some(by) = by {
            entity.insert(by);
        }
    }
}

/// An edit that is not recorded is about the scene and not about the pose.
pub(crate) fn before_edit(world: &mut World) {
    if (world.get_resource::<ClipPreview>())
        .is_some_and(|preview| preview.active.is_some() && !preview.recording)
    {
        stop(world);
    }
}

/// The length of a clip in seconds.
pub(crate) fn length(world: &World, source: &ClipSource) -> f32 {
    (world.resource::<BakedClips>().get(source))
        .and_then(|clip| {
            Some(
                world
                    .resource::<Assets<AnimationClip>>()
                    .get(&clip)?
                    .duration(),
            )
        })
        .unwrap_or(0.0)
}

fn follow(
    world: &mut World,
    mut clips: Local<bevy::ecs::message::MessageCursor<AssetEvent<Clip>>>,
) {
    let changed = clips
        .read(world.resource::<Messages<AssetEvent<Clip>>>())
        .count()
        > 0;
    let Some(active) = &world.resource::<ClipPreview>().active else {
        return;
    };
    let (player, source) = (active.player, active.source.clone());
    let current = is_active(world, player).then(|| match &source {
        Some(_) => world
            .get::<ClipPlayer>(player)
            .map(|player| player.clip.clone()),
        None => None,
    });
    let animator =
        |entity: Entity| (world.get::<AnimatorPlayer>(entity)).map(|player| &player.animator);
    if source.is_none() && animator(player) != animator(active.proxy) {
        return stop(world);
    }
    match current {
        None => return stop(world),
        Some(current) if current != source => {
            if current.is_some() {
                return start(world, player);
            }
            return stop(world);
        }
        _ => {}
    }
    let delta = world.resource::<Time<Real>>().delta_secs();
    let length = source.map_or(0.0, |source| length(world, &source));
    let mut preview = world.resource_mut::<ClipPreview>();
    if changed {
        preview.refresh();
    }
    if preview.playing && length > 0.0 {
        preview.time = (preview.time + delta.min(0.1)) % length;
        preview.refresh();
    }
}

/// Prepares the entities for the pose that Bevy computes next.
fn pose(world: &mut World) {
    let editing =
        world.contains_resource::<FieldPreview>() || world.contains_resource::<TransformPreview>();
    let mut preview = world.resource_mut::<ClipPreview>();
    let time = preview.time;
    let Some(active) = &mut preview.bypass_change_detection().active else {
        return;
    };
    active.pose = active.source.is_none() || active.settle > 0 && !editing;
    if !active.pose {
        return;
    }
    active.settle = active.settle.saturating_sub(1);
    let (proxy, player) = (active.proxy, active.player);
    let source = active.source.clone();
    let connect = active.connections.is_empty() || source.is_some();
    // `connect` replaces what the targets have.
    let mut before = world.query::<(Entity, &AnimationTargetId, &AnimatedBy)>();
    let before: Vec<Connection> = if connect {
        (before.iter(world))
            .map(|(entity, id, by)| (entity, Some(*id), Some(*by)))
            .filter(|(.., by)| by.is_none_or(|by| by.0 != proxy))
            .collect()
    } else {
        Vec::new()
    };
    if source.is_some() {
        if clip::start_player(world, proxy) {
            clip::connect_player(world, proxy);
        } else if let Some(active) = &mut world.resource_mut::<ClipPreview>().active {
            // Still loading.
            active.settle = SETTLE;
        }
        let node = world.get::<PlayedClip>(proxy).map(|played| played.node);
        if let (Some(node), Some(mut animation)) = (node, world.get_mut::<AnimationPlayer>(proxy))
            && let Some(active) = animation.animation_mut(node)
        {
            active.pause();
            active.seek_to(time);
        }
    } else if connect {
        animator::connect_animator(world, proxy);
    }
    let mut targets = world.query::<(Entity, &AnimationTargetId, &AnimatedBy)>();
    let targets: Vec<_> = (targets.iter(world))
        .filter(|(.., by)| by.0 == proxy)
        .map(|(entity, id, _)| (entity, *id))
        .collect();
    keep_originals(world, player, &targets, &before);
}

/// Remembers the values that the pose replaces.
fn keep_originals(
    world: &mut World,
    player: Entity,
    targets: &[(Entity, AnimationTargetId)],
    before: &[Connection],
) {
    let tracks: Vec<(AnimationTargetId, TypeId, String)> = {
        let registry = world.resource::<AppTypeRegistry>().read();
        let clips = world.resource::<Assets<Clip>>();
        shown_clips(world, player)
            .iter()
            .filter_map(|clip| clips.get(clip))
            .flat_map(|clip| &clip.tracks)
            .filter_map(|track| {
                let component = component_type(&registry, &track.component)?;
                Some((
                    clip::target_id(&track.target),
                    component,
                    track.field.clone(),
                ))
            })
            .collect()
    };
    let mut originals = Vec::new();
    let mut connections = Vec::new();
    let Some(active) = &world.resource::<ClipPreview>().active else {
        return;
    };
    for &(entity, id) in targets {
        if !active
            .connections
            .iter()
            .any(|(known, ..)| *known == entity)
        {
            let old = before.iter().find(|(known, ..)| *known == entity);
            connections.push(old.copied().unwrap_or((entity, None, None)));
        }
        let whole = [TypeId::of::<Transform>(), TypeId::of::<MorphWeights>()];
        let whole = whole.map(|component| (component, ""));
        let fields = tracks
            .iter()
            .filter(|(target, component, _)| *target == id && !whole.contains(&(*component, "")))
            .map(|(_, component, path)| (*component, path.as_str()));
        for (component, path) in whole.into_iter().chain(fields) {
            let field = SceneField {
                entity,
                component,
                path: path.into(),
                map_keys: Vec::new(),
            };
            if active.originals.iter().any(|(known, _)| *known == field) {
                continue;
            }
            if let Some(value) = field.read_unchecked(world) {
                originals.push((field, value));
            }
        }
    }
    if originals.is_empty() && connections.is_empty() {
        return;
    }
    if let Some(active) = &mut world.resource_mut::<ClipPreview>().active {
        active.originals.extend(originals);
        active.connections.extend(connections);
    }
}

/// The clips made in the editor that the previewed player can show.
fn shown_clips(world: &World, player: Entity) -> Vec<Handle<Clip>> {
    let preview = world.resource::<ClipPreview>();
    let is_clip = |source: &ClipSource| match source {
        ClipSource::Clip(clip) => Some(clip.clone()),
        ClipSource::Imported(_) => None,
    };
    if preview.animator().is_none() {
        let source = preview
            .active
            .as_ref()
            .and_then(|active| active.source.as_ref());
        return source.and_then(is_clip).into_iter().collect();
    }
    let animator = (world.get::<AnimatorPlayer>(player)).and_then(|player| {
        world
            .resource::<Assets<bevy_editor_runtime::Animator>>()
            .get(&player.animator)
    });
    let clips = animator.into_iter().flat_map(|animator| animator.clips());
    clips.filter_map(is_clip).collect()
}

pub(crate) fn component_type(registry: &bevy::reflect::TypeRegistry, path: &str) -> Option<TypeId> {
    let registration = registry
        .get_with_type_path(path)
        .or_else(|| registry.get_with_short_type_path(path))?;
    Some(registration.type_id())
}

// --- Editing clips ----------------------------------------------------------------------------

/// The clip made in the editor that an entity plays.
pub(crate) fn clip_of(world: &World, player: Entity) -> Option<Handle<Clip>> {
    match &world.get::<ClipPlayer>(player)?.clip {
        ClipSource::Clip(clip) => Some(clip.clone()),
        ClipSource::Imported(_) => None,
    }
}

/// Changes a clip as one step of undo and saves its file.
pub(crate) fn edit_clip(world: &mut World, handle: &Handle<Clip>, edit: impl FnOnce(&mut Clip)) {
    let Some(before) = world.resource::<Assets<Clip>>().get(handle).cloned() else {
        return;
    };
    let mut after = before.clone();
    edit(&mut after);
    finish_edit(world, handle, before, after);
}

pub(crate) fn finish_edit(world: &mut World, handle: &Handle<Clip>, before: Clip, mut after: Clip) {
    for track in &mut after.tracks {
        track.sort();
    }
    after.events.sort_by(|a, b| a.seconds.total_cmp(&b.seconds));
    // A drag has shown other values already.
    show(world, handle, before.clone());
    change_file(world, handle, before, after);
}

/// Shows values without saving them.
pub(crate) fn show<A: Asset + PartialEq>(world: &mut World, handle: &Handle<A>, value: A) {
    let mut assets = world.resource_mut::<Assets<A>>();
    if assets.get(handle).is_some_and(|shown| *shown != value) {
        let _ = assets.insert(handle.id(), value);
        world.resource_mut::<ClipPreview>().refresh();
    }
}

/// Changes a clip or an animator as one step of undo and saves its file.
pub(crate) fn change_file<A: Asset + Reflect + Clone + PartialEq>(
    world: &mut World,
    handle: &Handle<A>,
    before: A,
    after: A,
) {
    if before == after {
        return;
    }
    let change = FileChange {
        handle: handle.clone(),
        before,
        after,
    };
    match change.write(world, true) {
        Ok(()) => record_file(world, Box::new(change)),
        Err(error) => crate::dialog::message(world, "Could not save the animation", error),
    }
}

/// A step of undo that is about an animation file and not about the scene.
pub(crate) trait FileStep: Send + Sync {
    fn apply(&self, world: &mut World, forward: bool) -> bool;
}

struct FileChange<A: Asset> {
    handle: Handle<A>,
    before: A,
    after: A,
}

impl<A: Asset + Reflect + Clone + PartialEq> FileStep for FileChange<A> {
    fn apply(&self, world: &mut World, forward: bool) -> bool {
        match self.write(world, forward) {
            Ok(()) => true,
            Err(error) => {
                crate::dialog::message(world, "Could not change the animation", error);
                false
            }
        }
    }
}

impl<A: Asset + Reflect + Clone + PartialEq> FileChange<A> {
    fn write(&self, world: &mut World, forward: bool) -> Result<(), String> {
        let (from, to) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        let shown = world.resource::<Assets<A>>().get(&self.handle);
        if shown != Some(from) {
            return Err("The file was changed elsewhere.".into());
        }
        let path = world.resource::<AssetServer>().get_path(&self.handle);
        let path = path.ok_or("The animation has no file.")?.into_owned();
        crate::asset_file::replace(world, &path, to)?;
        show(world, &self.handle, to.clone());
        Ok(())
    }
}

/// The names from a player to an entity inside it, as tracks have them. `None` if one is missing.
pub(crate) fn target_path(world: &World, player: Entity, entity: Entity) -> Option<String> {
    let mut names = Vec::new();
    let mut next = entity;
    while next != player {
        let parent = world.get::<ChildOf>(next)?.parent();
        match world.get::<Name>(next) {
            Some(name) => names.push(name.as_str()),
            None if next == entity => return None,
            None => {}
        }
        next = parent;
    }
    names.reverse();
    Some(names.join("/"))
}

/// The entity that a track animates.
pub(crate) fn target_entity(world: &World, player: Entity, target: &str) -> Option<Entity> {
    let wanted = clip::target_id(target);
    let mut next = vec![(player, Vec::<String>::new())];
    while let Some((entity, path)) = next.pop() {
        if path.iter().collect::<AnimationTargetId>() == wanted {
            return Some(entity);
        }
        for child in world.get::<Children>(entity).into_iter().flatten().rev() {
            let mut path = path.clone();
            path.extend(world.get::<Name>(*child).map(|name| name.to_string()));
            next.push((*child, path));
        }
    }
    None
}

/// A field that a track can animate.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Animated {
    pub entity: Entity,
    pub component: TypeId,
    pub field: String,
}

impl Animated {
    pub fn value(&self, world: &World) -> Option<KeyValue> {
        let value = read_field(world, self.entity, self.component, &[], &self.field)?;
        let registry = world.resource::<AppTypeRegistry>().read();
        KeyValue::of(value.as_partial_reflect(), &registry)
    }
}

/// The field to animate for a change at `path`: all of a vector instead of one of its numbers.
fn animated_field(
    world: &World,
    tracks: &[Track],
    target: &str,
    field: &SceneField,
) -> Option<Animated> {
    if !field.map_keys.is_empty() {
        return None;
    }
    let registry = world.resource::<AppTypeRegistry>().read();
    let type_path = registry.get_type_info(field.component)?.type_path();
    let animated = |path: &str| Animated {
        entity: field.entity,
        component: field.component,
        field: path.into(),
    };
    let known = tracks.iter().find(|track| {
        track.target == target
            && track.component == type_path
            && (field.path.strip_prefix(&track.field))
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', '[']))
    });
    if let Some(track) = known {
        return Some(animated(&track.field));
    }
    let entity = world.get_entity(field.entity).ok()?;
    let component = registry.get_type_data::<ReflectComponent>(field.component)?;
    let component = component.reflect(entity)?;
    let value = |path: &str| {
        let value = field_value(component.as_partial_reflect(), &[], path)?;
        KeyValue::of(value, &registry)
    };
    if let Some((parent, _)) = field.path.rsplit_once('.') {
        let whole = value(parent).filter(|value| {
            !matches!(value, KeyValue::Text(_) | KeyValue::Flag(_)) && value.channels().len() > 1
        });
        if whole.is_some() {
            return Some(animated(parent));
        }
    }
    value(&field.path).map(|_| animated(&field.path))
}

/// Adds the current values of fields as keys at a time, with new tracks where they are missing.
pub(crate) fn set_keys(
    world: &mut World,
    player: Entity,
    fields: &[Animated],
) -> Result<(), String> {
    let Some(handle) = clip_of(world, player) else {
        return Err("Imported animations cannot be changed. Choose Edit as Clip first.".into());
    };
    let time = world.resource::<ClipPreview>().time;
    let mut keys = Vec::new();
    for field in fields {
        let target = target_path(world, player, field.entity)
            .ok_or("Give the object a name first. Tracks find objects by their names.")?;
        let Some(value) = field.value(world) else {
            continue;
        };
        let registry = world.resource::<AppTypeRegistry>().read();
        let Some(info) = registry.get_type_info(field.component) else {
            continue;
        };
        keys.push((target, info.type_path(), field.field.clone(), value));
    }
    edit_clip(world, &handle, |clip| {
        for (target, component, field, value) in keys {
            let same = |track: &Track| {
                track.target == target && track.component == component && track.field == field
            };
            let index = clip.tracks.iter().position(same).unwrap_or_else(|| {
                clip.tracks.push(Track {
                    target: target.clone(),
                    component: component.into(),
                    field: field.clone(),
                    keys: Vec::new(),
                });
                clip.tracks.len() - 1
            });
            set_key(&mut clip.tracks[index], time, value);
        }
    });
    Ok(())
}

pub(crate) fn set_key(track: &mut Track, seconds: f32, value: KeyValue) {
    let same = |key: &&mut Key| (key.seconds - seconds).abs() < SAME_TIME;
    if let Some(key) = track.keys.iter_mut().find(same) {
        key.value = value;
        return;
    }
    // A key in the middle of a movement keeps its easing.
    let before = track.keys.iter().rfind(|key| key.seconds < seconds);
    let easing = before.map(|key| key.easing).unwrap_or_default();
    track.keys.push(Key {
        seconds,
        value,
        easing,
    });
    track.sort();
}

/// Turns finished edits into keys while recording. Returns those that are not about the animated
/// entities.
pub(crate) fn record_keys(
    world: &mut World,
    changes: Vec<(SceneField, Box<dyn Reflect>)>,
) -> Vec<bool> {
    let nothing = vec![false; changes.len()];
    let Some(preview) = world.get_resource::<ClipPreview>() else {
        return nothing;
    };
    let Some(player) = preview.player().filter(|_| preview.is_recording()) else {
        return nothing;
    };
    let Some(handle) = clip_of(world, player) else {
        return nothing;
    };
    let clips = world.resource::<Assets<Clip>>();
    let tracks = clips
        .get(&handle)
        .map(|clip| clip.tracks.clone())
        .unwrap_or_default();
    let mut taken = Vec::new();
    let mut fields = Vec::new();
    for (field, _) in &changes {
        let found = target_path(world, player, field.entity)
            .and_then(|target| animated_field(world, &tracks, &target, field));
        taken.push(found.is_some());
        if let Some(found) = found.filter(|found| !fields.contains(found)) {
            fields.push(found);
        }
    }
    if fields.is_empty() {
        return nothing;
    }
    let result = set_keys(world, player, &fields);
    // What the pose replaces is kept already. Other fields get their value back here.
    for ((field, before), _) in changes.iter().zip(&taken).filter(|(_, taken)| **taken) {
        let kept = (world.resource::<ClipPreview>().active.iter())
            .flat_map(|active| &active.originals)
            .any(|(kept, _)| {
                kept.entity == field.entity
                    && kept.component == field.component
                    && field.path.starts_with(&kept.path)
            });
        if !kept {
            field.write(world, before.as_ref());
        }
    }
    world.resource_mut::<ClipPreview>().refresh();
    if let Err(error) = result {
        crate::dialog::message(world, "Could not add a key", error);
    }
    taken
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use bevy::{animation::AnimationPlugin, time::TimeUpdateStrategy};
    use bevy_editor_runtime::{ProjectRoot, asset_file::AssetFile, project::PROJECT_ASSET_SOURCE};

    use super::*;
    use crate::{
        editing::{SceneContent, Selection},
        extensions::edit_scene_field,
        scene_edit::{SceneEdit, step_history},
        scene_file::SceneDocuments,
    };

    #[test]
    fn poses_stay_out_of_the_scene_and_edits_become_keys() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        std::fs::create_dir(&assets).unwrap();
        let mut app = App::new();
        app.insert_resource(ProjectRoot(project.path().to_owned()));
        crate::project::register_asset_sources(&mut app, project.path(), &default());
        app.add_plugins((MinimalPlugins, AssetPlugin::default(), AnimationPlugin))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_millis(
                50,
            )))
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>()
            .init_resource::<crate::scene_edit::RootOrder>()
            .init_resource::<crate::dialog::Dialogs>()
            .register_type::<Transform>()
            .register_type::<PointLight>();
        clip::register(&mut app);
        animator::register(&mut app);
        app.add_plugins(ClipPreviewPlugin);

        // The door is at 5, and the clip moves it from 0 to 1.
        let key = |seconds, x| Key {
            seconds,
            value: KeyValue::Vec3(Vec3::X * x),
            ..default()
        };
        let clip = Clip {
            tracks: vec![Track {
                target: "Door".into(),
                component: Transform::type_path().into(),
                field: ".translation".into(),
                keys: vec![key(0.0, 0.0), key(1.0, 1.0)],
            }],
            ..default()
        };
        let world = app.world_mut();
        let kind = {
            let registry = world.resource::<AppTypeRegistry>().read();
            AssetFile::find(&registry, "door.clip.ron".as_ref()).unwrap()
        };
        let file = assets.join("door.clip.ron");
        crate::asset_file::create(world, &kind, &file, &clip).unwrap();
        let path = format!("{PROJECT_ASSET_SOURCE}://door.clip.ron");
        let handle: Handle<Clip> = world.resource::<AssetServer>().load(path);
        let player = ClipPlayer {
            clip: ClipSource::Clip(handle.clone()),
            ..default()
        };
        let house = (
            SceneContent,
            Name::new("House"),
            Transform::default(),
            player,
        );
        let house = world.spawn(house).id();
        let place = Transform::from_xyz(5.0, 0.0, 0.0);
        let door = (
            SceneContent,
            Name::new("Door"),
            place,
            PointLight::default(),
        );
        let door = world.spawn((door, ChildOf(house))).id();
        while app
            .world()
            .resource::<Assets<Clip>>()
            .get(&handle)
            .is_none()
        {
            app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
        let run = |app: &mut App| (0..8).for_each(|_| app.update());
        let x = |app: &App| app.world().get::<Transform>(door).unwrap().translation.x;
        let near = |a: f32, b: f32| (a - b).abs() < 1e-4;
        let clip = |app: &App| {
            app.world()
                .resource::<Assets<Clip>>()
                .get(&handle)
                .unwrap()
                .clone()
        };
        let dirty = |app: &mut App| {
            let mut documents = app.world_mut().resource_mut::<SceneDocuments>();
            documents.active_history_mut().is_dirty()
        };

        app.world_mut().resource_mut::<ClipPreview>().time = 0.5;
        start(app.world_mut(), house);
        run(&mut app);
        assert!(near(x(&app), 0.5));
        leave_pose(app.world_mut());
        assert_eq!(x(&app), 5.0);
        assert!(app.world().get::<AnimatedBy>(door).is_none());
        run(&mut app);
        assert!(near(x(&app), 0.5));

        // Recording: the edit becomes a key, and the scene keeps its value.
        app.world_mut().resource_mut::<ClipPreview>().recording = true;
        edit_scene_field::<Transform>(app.world_mut(), door, ".translation.y", 3.0_f32);
        edit_scene_field::<PointLight>(app.world_mut(), door, ".intensity", 7.0_f32);
        run(&mut app);
        let recorded = clip(&app);
        assert_eq!(recorded.tracks.len(), 2);
        assert_eq!(recorded.tracks[0].keys.len(), 3);
        let KeyValue::Vec3(middle) = recorded.tracks[0].keys[1].value else {
            panic!("a place");
        };
        assert!(middle.abs_diff_eq(Vec3::new(0.5, 3.0, 0.0), 1e-4));
        assert_eq!(recorded.tracks[1].keys[0].value, KeyValue::Number(7.0));
        assert!(!dirty(&mut app));
        assert_eq!(app.world().get::<PointLight>(door).unwrap().intensity, 7.0);
        let registry = app.world().resource::<AppTypeRegistry>().clone();
        let bytes = std::fs::read(&file).unwrap();
        let server = app.world().resource::<AssetServer>().clone();
        let saved = kind.load(&registry.read(), &bytes, &mut &server).unwrap();
        assert_eq!(saved.downcast_ref::<Clip>(), Some(&recorded));
        leave_pose(app.world_mut());
        assert_eq!(x(&app), 5.0);
        let light = PointLight::default().intensity;
        assert_eq!(
            app.world().get::<PointLight>(door).unwrap().intensity,
            light
        );

        for _ in 0..2 {
            step_history(app.world_mut(), false);
        }
        assert_eq!(clip(&app).tracks[0].keys.len(), 2);
        step_history(app.world_mut(), true);
        assert_eq!(clip(&app).tracks[0].keys.len(), 3);

        // Without recording, an edit is about the scene and ends the preview.
        app.world_mut().resource_mut::<ClipPreview>().recording = false;
        run(&mut app);
        assert!(near(x(&app), 0.5));
        edit_scene_field::<Transform>(app.world_mut(), door, ".translation.x", 6.0_f32);
        run(&mut app);
        assert_eq!(x(&app), 6.0);
        assert!(app.world().resource::<ClipPreview>().player().is_none());
        assert!(dirty(&mut app));

        // A deleted player ends the preview too.
        start(app.world_mut(), house);
        run(&mut app);
        assert!(SceneEdit::Delete(vec![house]).commit(app.world_mut()));
        run(&mut app);
        assert!(app.world().resource::<ClipPreview>().player().is_none());
        assert_eq!(x(&app), 6.0);
    }

    #[test]
    fn keys_replace_those_at_the_same_time() {
        let mut track = Track::default();
        set_key(&mut track, 1.0, KeyValue::Number(1.0));
        set_key(&mut track, 0.0, KeyValue::Number(0.0));
        track.keys[0].easing = bevy_editor_runtime::Easing::Step;
        set_key(&mut track, 0.5, KeyValue::Number(5.0));
        set_key(&mut track, 1.0, KeyValue::Number(2.0));
        let times: Vec<_> = track.keys.iter().map(|key| key.seconds).collect();
        assert_eq!(times, [0.0, 0.5, 1.0]);
        assert_eq!(track.keys[1].easing, bevy_editor_runtime::Easing::Step);
        assert_eq!(track.keys[2].value, KeyValue::Number(2.0));
    }
}
