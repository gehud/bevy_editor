//! Reversible edits to the active scene document.

mod clipboard;
pub(crate) use clipboard::SceneClipboard;
mod component;
mod deletion;
mod field;
mod hierarchy;
mod links;
pub(crate) use links::{create_variant, extract_scene, scene_name, unpack_link};

use bevy::{
    ecs::entity::{EntityHashMap, MapEntities},
    prelude::*,
    reflect::TypeRegistry,
};

pub(crate) use component::{ComponentAction, editor_managed, replace_component, set_component};
use deletion::Deletion;
pub(crate) use deletion::{DeletedScene, quarantine_deleted_children};
pub(crate) use field::{
    CanceledScrub, FieldChange, FieldPreview, ListAction, MapKey, SceneField, cancel_previews,
    clone_value, entry_defaults, entry_types, field_value, handle_type, list_item_default,
    variant_available,
};
use hierarchy::HierarchyMove;
pub(crate) use hierarchy::{HierarchyDrop, RootOrder};

use crate::{
    clip_preview::{FileStep, before_edit, leave_pose, record_keys},
    editing::{SceneContent, Selection, belongs_to_scene},
    scene_file::{InactiveScene, SceneDocuments},
    scene_instance::{FieldOverride, InstanceMember, remove_from_instance},
};

pub(crate) enum SceneEdit {
    Rename(Vec<Entity>, String),
    /// Hides the entities, or shows them if all are hidden.
    ToggleVisibility(Vec<Entity>),
    MoveHierarchy(Vec<Entity>, HierarchyDrop),
    Delete(Vec<Entity>),
}

#[derive(PartialEq)]
enum Value {
    Name(Option<Name>),
    Visibility(Visibility),
    Transform(Transform, Option<Entity>),
}

impl Value {
    fn matches(&self, world: &World, entity: Entity) -> bool {
        match self {
            Self::Name(name) => world.get::<Name>(entity) == name.as_ref(),
            Self::Visibility(visibility) => world.get::<Visibility>(entity) == Some(visibility),
            Self::Transform(transform, parent) => {
                world.get::<Transform>(entity) == Some(transform)
                    && world.get::<ChildOf>(entity).map(ChildOf::parent) == *parent
            }
        }
    }

    fn write(&self, entity: &mut EntityWorldMut) {
        match self {
            Self::Name(Some(name)) => {
                entity.insert(name.clone());
            }
            Self::Name(None) => {
                entity.remove::<Name>();
            }
            Self::Visibility(visibility) => {
                entity.insert(*visibility);
            }
            Self::Transform(transform, _) => {
                entity
                    .get_mut::<Transform>()
                    .unwrap()
                    .set_if_neq(*transform);
            }
        }
    }
}

struct Change {
    entity: Entity,
    before: Value,
    after: Value,
}

enum HistoryEntry {
    Values(Vec<Change>),
    Hierarchy(HierarchyMove),
    Field(field::FieldChange),
    Overrides {
        root: Entity,
        before: crate::scene_instance::InstanceOverrides,
        after: crate::scene_instance::InstanceOverrides,
    },
    Fields(Vec<field::FieldChange>),
    Components(Vec<component::ComponentChange>),
    Deletion(Deletion),
    Creation {
        edit: Deletion,
        previous_selection: Selection,
    },
    /// A change of a clip or an animator, which have files of their own.
    File(Box<dyn FileStep>),
    /// Several edits that are one step for the user.
    Group(&'static str, Vec<HistoryEntry>),
}

impl HistoryEntry {
    fn title(&self) -> String {
        let count = |action: &str, count: usize, thing: &str| match count {
            1 => format!("{action} {thing}"),
            count => format!("{action} {count} {thing}s"),
        };
        match self {
            Self::Values(changes) => match changes.first().map(|change| &change.after) {
                Some(Value::Name(Some(name))) => format!("Rename to {name}"),
                Some(Value::Name(None)) => "Remove name".into(),
                Some(Value::Visibility(_)) => count("Show or hide", changes.len(), "object"),
                _ => count("Move", changes.len(), "object"),
            },
            Self::Hierarchy(_) => "Change hierarchy".into(),
            Self::Field(edit) => format!("Edit {}", edit.name()),
            Self::Fields(edits) => edits.first().map_or_else(String::new, |edit| {
                format!("Edit {} of {} objects", edit.name(), edits.len())
            }),
            Self::Overrides { .. } => "Change override".into(),
            Self::Components(edits) => edits.first().map_or_else(String::new, |edit| {
                format!(
                    "{} on {}",
                    edit.title(),
                    count("", edits.len(), "object").trim()
                )
            }),
            Self::Deletion(edit) => count("Delete", edit.count(), "object"),
            Self::Creation { edit, .. } => count("Add", edit.count(), "object"),
            Self::File(_) => "Edit animation".into(),
            Self::Group(title, _) => (*title).into(),
        }
    }

    fn remap(&mut self, replacements: &EntityHashMap<Entity>, registry: &TypeRegistry) {
        let mut mapper = replacements.clone();
        match self {
            Self::Values(changes) => {
                for change in changes {
                    change.entity.map_entities(&mut mapper);
                    for value in [&mut change.before, &mut change.after] {
                        if let Value::Transform(_, parent) = value {
                            parent.map_entities(&mut mapper);
                        }
                    }
                }
            }
            Self::Hierarchy(edit) => edit.remap_entities(&mut mapper),
            Self::Overrides { root, .. } => root.map_entities(&mut mapper),
            Self::Field(edit) => edit.remap_entities(&mut mapper, registry),
            Self::Fields(edits) => {
                for edit in edits {
                    edit.remap_entities(&mut mapper, registry);
                }
            }
            Self::Components(edits) => {
                for edit in edits {
                    edit.remap_entities(&mut mapper, registry);
                }
            }
            Self::Deletion(edit) => edit.remap_entities(&mut mapper),
            Self::Creation {
                edit,
                previous_selection,
            } => {
                edit.remap_entities(&mut mapper);
                previous_selection.remap(replacements);
            }
            Self::File(_) => {}
            Self::Group(_, entries) => {
                for entry in entries {
                    entry.remap(replacements, registry);
                }
            }
        }
    }

    /// Does or undoes the step. Changes nothing if that is not possible.
    fn apply(&self, world: &mut World, redo: bool) -> bool {
        match self {
            Self::Hierarchy(edit) => {
                RootOrder::refresh(world);
                edit.apply(world, redo)
            }
            Self::Values(changes) => apply_values(world, changes, redo),
            Self::Overrides {
                root,
                before,
                after,
            } => crate::scene_instance::replace_overrides(
                world,
                *root,
                if redo { after } else { before },
            ),
            Self::Field(edit) => edit.apply(world, redo),
            Self::Fields(edits) => field::apply_fields(world, edits, redo),
            Self::Components(edits) => component::apply_components(world, edits, redo),
            Self::File(change) => change.apply(world, redo),
            Self::Deletion(edit) => {
                RootOrder::refresh(world);
                edit.apply(world, redo)
            }
            Self::Creation {
                edit,
                previous_selection,
            } => {
                RootOrder::refresh(world);
                let applied = edit.apply(world, !redo);
                if applied && !redo {
                    deletion::restore_selection(world, previous_selection);
                }
                applied
            }
            Self::Group(_, entries) => {
                let mut order: Vec<_> = entries.iter().collect();
                if !redo {
                    order.reverse();
                }
                for (index, entry) in order.iter().enumerate() {
                    if !entry.apply(world, redo) {
                        for entry in order[..index].iter().rev() {
                            entry.apply(world, !redo);
                        }
                        return false;
                    }
                }
                true
            }
        }
    }

    /// Frees the entities that only this step can bring back: those it created if it is undone,
    /// and those it deleted if it is done.
    fn discard(self, world: &mut World, done: bool) {
        match self {
            Self::Creation { edit, .. } if !done => edit.discard_parked(world),
            Self::Deletion(edit) if done => edit.discard_parked(world),
            Self::Group(_, entries) => {
                for entry in entries {
                    entry.discard(world, done);
                }
            }
            _ => {}
        }
    }
}

/// Undo steps kept for each scene. Older ones are dropped.
const HISTORY_LIMIT: usize = 1000;

pub(crate) struct SceneHistory {
    entries: Vec<HistoryEntry>,
    cursor: usize,
    saved: Option<usize>,
    generation: u64,
}

impl Default for SceneHistory {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            cursor: 0,
            saved: Some(0),
            generation: 0,
        }
    }
}

impl SceneHistory {
    pub(crate) fn remap_entities(
        &mut self,
        replacements: &EntityHashMap<Entity>,
        registry: &TypeRegistry,
    ) {
        for entry in &mut self.entries {
            entry.remap(replacements, registry);
        }
    }

    pub fn mark_saved(&mut self) {
        self.saved = Some(self.cursor);
    }

    pub fn mark_recovered(&mut self) {
        self.saved = None;
        self.generation += 1;
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// What each step did, and how many of them are done.
    pub fn steps(&self) -> (Vec<String>, usize) {
        let steps = self.entries.iter().map(HistoryEntry::title).collect();
        (steps, self.cursor)
    }

    pub fn is_dirty(&self) -> bool {
        let Some(saved) = self.saved else {
            return true;
        };
        // Their files are saved already.
        self.entries[saved.min(self.cursor)..saved.max(self.cursor)]
            .iter()
            .any(|entry| !matches!(entry, HistoryEntry::File(_)))
    }
}

impl SceneEdit {
    pub fn spawn(
        world: &mut World,
        parent: Option<Entity>,
        bundle: impl Bundle,
    ) -> Result<Entity, &'static str> {
        if parent.is_some_and(|parent| !is_authored(world, parent)) {
            return Err("The parent is no longer in the active scene");
        }
        cancel_previews(world);
        let previous_selection = world.resource::<Selection>().clone();
        let mut entity = world.spawn((SceneContent, bundle));
        if let Some(parent) = parent {
            entity.insert(ChildOf(parent));
        }
        let id = entity.id();
        world.resource_mut::<Selection>().select(id);
        RootOrder::refresh(world);
        let documents = world.resource::<SceneDocuments>();
        let document = documents.tabs[documents.active].id;
        let Some(edit) = Deletion::prepare(world, &[id], document) else {
            world.entity_mut(id).despawn();
            RootOrder::refresh(world);
            *world.resource_mut::<Selection>() = previous_selection;
            return Err("The new entity could not be added to scene history");
        };
        record(
            world,
            HistoryEntry::Creation {
                edit,
                previous_selection,
            },
        );
        Ok(id)
    }

    pub fn commit(self, world: &mut World) -> bool {
        if let Self::Delete(entities) = &self {
            let (members, authored): (Vec<_>, Vec<_>) = entities
                .iter()
                .partition(|&&entity| world.get::<InstanceMember>(entity).is_some());
            if !members.is_empty() {
                return delete_members(world, members, authored);
            }
        }
        let authored = match &self {
            Self::Rename(entities, _)
            | Self::ToggleVisibility(entities)
            | Self::Delete(entities)
            | Self::MoveHierarchy(entities, _) => {
                entities.iter().all(|&entity| is_authored(world, entity))
            }
        };
        if !authored {
            return false;
        }
        leave_pose(world);
        let mut changes = match self {
            Self::Rename(entities, name) => entities
                .into_iter()
                .map(|entity| Change {
                    entity,
                    before: Value::Name(world.get::<Name>(entity).cloned()),
                    after: Value::Name(Some(Name::new(name.clone()))),
                })
                .collect::<Vec<_>>(),
            Self::ToggleVisibility(entities) => {
                let current: Vec<_> = entities
                    .into_iter()
                    .filter_map(|entity| Some((entity, *world.get::<Visibility>(entity)?)))
                    .collect();
                let next = if current.iter().all(|(_, now)| *now == Visibility::Hidden) {
                    Visibility::Inherited
                } else {
                    Visibility::Hidden
                };
                current
                    .into_iter()
                    .map(|(entity, visibility)| Change {
                        entity,
                        before: Value::Visibility(visibility),
                        after: Value::Visibility(next),
                    })
                    .collect()
            }
            Self::Delete(entities) => {
                cancel_previews(world);
                RootOrder::refresh(world);
                let documents = world.resource::<SceneDocuments>();
                let Some(edit) =
                    Deletion::prepare(world, &entities, documents.tabs[documents.active].id)
                else {
                    return false;
                };
                if !edit.apply(world, true) {
                    return false;
                }
                record(world, HistoryEntry::Deletion(edit));
                return true;
            }
            Self::MoveHierarchy(entities, target) => {
                cancel_previews(world);
                RootOrder::refresh(world);
                let Some(edit) = HierarchyMove::prepare(world, &entities, target) else {
                    return false;
                };
                if !edit.apply(world, true) {
                    return false;
                }
                record(world, HistoryEntry::Hierarchy(edit));
                return true;
            }
        };
        if !changes.iter().all(|change| is_active(world, change.entity)) {
            return false;
        }
        changes.retain(|change| change.before != change.after);
        if changes.is_empty() || !apply_values(world, &changes, true) {
            return false;
        }
        record(world, HistoryEntry::Values(changes));
        true
    }
}

/// Deletes entities of linked scenes, which is saved as overrides, together with ordinary ones.
fn delete_members(world: &mut World, members: Vec<Entity>, authored: Vec<Entity>) -> bool {
    let overrides: Option<Vec<_>> = members
        .into_iter()
        .map(|entity| {
            let owner = world.get::<InstanceMember>(entity)?.owner?;
            Some((owner, remove_from_instance(world, entity, None)?))
        })
        .collect();
    let Some(overrides) = overrides else {
        return false;
    };
    grouped(world, "Delete objects", |world| {
        for (owner, entry) in overrides {
            set_override(world, owner, entry);
        }
        if authored.is_empty() || SceneEdit::Delete(authored).commit(world) {
            Ok(())
        } else {
            Err(())
        }
    })
    .is_ok()
}

/// Adds an override in place of those it includes.
pub(crate) fn set_override(world: &mut World, owner: Entity, entry: FieldOverride) {
    change_overrides(world, owner, |data| {
        data.0.retain(|old| !old.target.is_inside(&entry.target));
        data.0.push(entry);
    });
}

pub(crate) fn change_overrides(
    world: &mut World,
    root: Entity,
    update: impl FnOnce(&mut crate::scene_instance::InstanceOverrides),
) {
    use crate::scene_instance::{InstanceOverrides, replace_overrides};
    let before = world
        .get::<InstanceOverrides>(root)
        .cloned()
        .unwrap_or_default();
    let mut after = before.clone();
    update(&mut after);
    if before != after && replace_overrides(world, root, &after) {
        record(
            world,
            HistoryEntry::Overrides {
                root,
                before,
                after,
            },
        );
    }
}

fn record(world: &mut World, entry: HistoryEntry) {
    let entry = match entry {
        // A material file has its own history.
        HistoryEntry::Field(change) if crate::asset_file::is_draft(world, change.entity()) => {
            return crate::asset_file::record(world, change);
        }
        entry => entry,
    };
    let Some(entry) = record_as_keys(world, entry) else {
        return;
    };
    let (discarded, expired) = {
        let mut documents = world.resource_mut::<SceneDocuments>();
        let history = documents.active_history_mut();
        if history.saved.is_some_and(|saved| saved > history.cursor) {
            history.saved = (!history.is_dirty()).then_some(history.cursor);
        }
        let discarded = history.entries.split_off(history.cursor);
        history.entries.push(entry);
        history.cursor += 1;
        history.generation += 1;
        let excess = history.entries.len().saturating_sub(HISTORY_LIMIT);
        let expired: Vec<_> = history.entries.drain(..excess).collect();
        history.cursor -= excess;
        history.saved = history.saved.and_then(|saved| saved.checked_sub(excess));
        (discarded, expired)
    };
    for entry in discarded {
        entry.discard(world, false);
    }
    for entry in expired {
        entry.discard(world, true);
    }
}

pub(crate) fn record_file(world: &mut World, change: Box<dyn FileStep>) {
    record(world, HistoryEntry::File(change));
}

/// While an animation is recorded, edits of its objects become keys. Returns what is left.
fn record_as_keys(world: &mut World, entry: HistoryEntry) -> Option<HistoryEntry> {
    match entry {
        HistoryEntry::Field(change) => {
            let taken = record_keys(world, vec![change.for_keys(world)]);
            (!taken[0]).then_some(HistoryEntry::Field(change))
        }
        HistoryEntry::Fields(mut changes) => {
            let edits = changes.iter().map(|change| change.for_keys(world));
            let edits = edits.collect();
            let mut taken = record_keys(world, edits).into_iter();
            changes.retain(|_| taken.next() != Some(true));
            (!changes.is_empty()).then_some(HistoryEntry::Fields(changes))
        }
        HistoryEntry::Values(mut changes) => {
            changes.retain(|change| {
                let (Value::Transform(before, _), Value::Transform(after, _)) =
                    (&change.before, &change.after)
                else {
                    return true;
                };
                let mut edits: Vec<(SceneField, Box<dyn Reflect>)> = Vec::new();
                let mut add = |path: &str, value: Box<dyn Reflect>| {
                    let field = SceneField {
                        entity: change.entity,
                        component: std::any::TypeId::of::<Transform>(),
                        path: path.into(),
                        map_keys: Vec::new(),
                    };
                    edits.push((field, value));
                };
                if before.translation != after.translation {
                    add(".translation", Box::new(before.translation));
                }
                if before.rotation != after.rotation {
                    add(".rotation", Box::new(before.rotation));
                }
                if before.scale != after.scale {
                    add(".scale", Box::new(before.scale));
                }
                !record_keys(world, edits).contains(&true)
            });
            (!changes.is_empty()).then_some(HistoryEntry::Values(changes))
        }
        entry => Some(entry),
    }
}

/// Makes one undo step of all the steps that `edits` records. If it returns an error, they are
/// undone.
pub(crate) fn grouped<T, E>(
    world: &mut World,
    title: &'static str,
    edits: impl FnOnce(&mut World) -> Result<T, E>,
) -> Result<T, E> {
    let start = world
        .resource_mut::<SceneDocuments>()
        .active_history_mut()
        .generation;
    let result = edits(world);
    let mut documents = world.resource_mut::<SceneDocuments>();
    let history = documents.active_history_mut();
    let count = (history.generation - start) as usize;
    if count > 0 {
        let entries = history.entries.split_off(history.entries.len() - count);
        history.entries.push(HistoryEntry::Group(title, entries));
        history.cursor = history.entries.len();
        if result.is_err() {
            step_history(world, false);
            let mut documents = world.resource_mut::<SceneDocuments>();
            let history = documents.active_history_mut();
            let undone = history.entries.split_off(history.cursor);
            for entry in undone {
                entry.discard(world, false);
            }
        }
    }
    result
}

/// One in-progress transform edit. A group drag is recorded as one history entry.
#[derive(Resource)]
pub(crate) struct TransformPreview(Vec<Change>);

impl TransformPreview {
    #[cfg(test)]
    pub fn begin(world: &mut World, entity: Entity, initial: Transform, parent: Option<Entity>) {
        Self::begin_group(world, vec![(entity, initial, parent)]);
    }

    pub fn begin_group(world: &mut World, initial: Vec<(Entity, Transform, Option<Entity>)>) {
        field::cancel_pending(world);
        before_edit(world);
        let changes: Vec<_> = initial
            .into_iter()
            .map(|(entity, transform, parent)| {
                // The preview of an animation may have shown another place.
                let transform = world.get::<Transform>(entity).copied().unwrap_or(transform);
                (entity, transform, parent)
            })
            .map(|(entity, transform, parent)| Change {
                entity,
                before: Value::Transform(transform, parent),
                after: Value::Transform(transform, parent),
            })
            .collect();
        let preview = Self(changes);
        if !preview.0.is_empty() && preview.is_current(world) {
            world.insert_resource(preview);
        }
    }

    #[cfg(test)]
    pub fn update(world: &mut World, entity: Entity, next: Transform) {
        Self::update_group(world, vec![(entity, next)]);
    }

    pub fn update_group(world: &mut World, next: Vec<(Entity, Transform)>) {
        let Some(mut preview) = world.remove_resource::<Self>() else {
            return;
        };
        if preview.0.len() == next.len()
            && preview
                .0
                .iter()
                .zip(&next)
                .all(|(change, (entity, _))| change.entity == *entity)
            && preview.is_current(world)
        {
            for (change, (entity, transform)) in preview.0.iter_mut().zip(next) {
                if let Value::Transform(current, _) = &mut change.after {
                    world
                        .get_mut::<Transform>(entity)
                        .unwrap()
                        .set_if_neq(transform);
                    *current = transform;
                }
            }
        }
        world.insert_resource(preview);
    }

    pub fn finish(world: &mut World, commit: bool) {
        let Some(preview) = world.remove_resource::<Self>() else {
            return;
        };
        if commit && preview.is_current(world) {
            let changes: Vec<_> = preview
                .0
                .into_iter()
                .filter(|change| change.before != change.after)
                .collect();
            if !changes.is_empty() {
                record(world, HistoryEntry::Values(changes));
            }
        } else {
            for change in preview.0 {
                if change.before != change.after
                    && is_active(world, change.entity)
                    && change.after.matches(world, change.entity)
                {
                    change.before.write(&mut world.entity_mut(change.entity));
                }
            }
        }
    }

    fn is_current(&self, world: &World) -> bool {
        self.0.iter().all(|change| {
            is_authored(world, change.entity) && change.after.matches(world, change.entity)
        })
    }
}

pub(crate) fn step_history(world: &mut World, redo: bool) {
    cancel_previews(world);
    if crate::asset_file::step(world, redo) {
        return;
    }
    world.resource_scope(|world, mut documents: Mut<SceneDocuments>| {
        // Failed and empty steps leave the scene and the history cursor untouched.
        let history = &documents.tabs[documents.active].history;
        let index = if redo {
            history.cursor
        } else {
            let Some(index) = history.cursor.checked_sub(1) else {
                return;
            };
            index
        };
        let Some(entry) = history.entries.get(index) else {
            return;
        };
        let applied = entry.apply(world, redo);
        if !applied {
            warn!("Cannot replay a scene edit because its targets have changed");
            return;
        }
        let history = documents.active_history_mut();
        history.cursor = index + usize::from(redo);
        history.generation += 1;
    });
}

fn apply_values(world: &mut World, changes: &[Change], forward: bool) -> bool {
    if !changes.iter().all(|change| {
        let expected = if forward {
            &change.before
        } else {
            &change.after
        };
        is_active(world, change.entity) && expected.matches(world, change.entity)
    }) {
        return false;
    }
    for change in changes {
        let value = if forward {
            &change.after
        } else {
            &change.before
        };
        value.write(&mut world.entity_mut(change.entity));
    }
    true
}

pub(crate) fn is_authored(world: &World, entity: Entity) -> bool {
    is_active(world, entity)
        && world
            .get::<crate::scene_instance::InstanceMember>(entity)
            .is_none()
}

pub(crate) fn is_active(world: &World, entity: Entity) -> bool {
    world.get_entity(entity).is_ok_and(|entity| {
        (belongs_to_scene(entity) || entity.contains::<crate::asset_file::OpenAsset>())
            && !entity.contains::<InactiveScene>()
            && !entity.contains::<DeletedScene>()
            && !entity.contains::<bevy::ecs::entity_disabling::Disabled>()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::editing::EditorOnly;

    #[test]
    fn batch_edits_restore_missing_names_and_track_saved_history() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        let named = world
            .spawn((Transform::default(), Name::new("Before")))
            .id();
        let unnamed = world.spawn(Transform::default()).id();

        SceneEdit::Rename(vec![named, unnamed], "After".into()).commit(&mut world);
        world
            .resource_mut::<SceneDocuments>()
            .active_history_mut()
            .mark_saved();

        step_history(&mut world, false);
        assert_eq!(world.get::<Name>(named).unwrap().as_str(), "Before");
        assert!(world.get::<Name>(unnamed).is_none());
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        step_history(&mut world, true);
        assert_eq!(world.get::<Name>(unnamed).unwrap().as_str(), "After");
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        step_history(&mut world, false);
        SceneEdit::Rename(vec![named], "Different branch".into()).commit(&mut world);
        step_history(&mut world, true);
        assert_eq!(
            world.get::<Name>(named).unwrap().as_str(),
            "Different branch"
        );
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
    }

    #[test]
    fn creation_replays_and_discards_an_abandoned_parked_entity() {
        let mut world = World::new();
        world.register_disabling_component::<DeletedScene>();
        world.init_resource::<SceneDocuments>();
        world.init_resource::<RootOrder>();
        world.init_resource::<Selection>();
        let parent = world.spawn((Transform::IDENTITY, Name::new("Parent"))).id();
        world.resource_mut::<Selection>().select(parent);

        let created = SceneEdit::spawn(&mut world, Some(parent), Transform::IDENTITY).unwrap();
        assert_eq!(world.resource::<Selection>().primary(), Some(created));
        step_history(&mut world, false);
        assert!(world.get::<DeletedScene>(created).is_some());
        assert!(world.get::<Children>(parent).is_none());
        assert_eq!(world.resource::<Selection>().primary(), Some(parent));
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        step_history(&mut world, true);
        assert_eq!(world.get::<ChildOf>(created).unwrap().parent(), parent);
        assert_eq!(world.resource::<Selection>().primary(), Some(created));
        step_history(&mut world, false);
        assert!(SceneEdit::Rename(vec![parent], "Renamed".into()).commit(&mut world));
        assert!(world.get_entity(created).is_err());
        step_history(&mut world, true);
        assert!(world.get::<Children>(parent).is_none());
    }

    #[test]
    fn transform_preview_commits_only_the_final_value_as_one_edit() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        let parent = world.spawn(Transform::from_xyz(4., 5., 6.)).id();
        let initial = Transform::from_xyz(1., 2., 3.);
        let entity = world.spawn((initial, ChildOf(parent))).id();
        let final_transform = initial.with_translation(Vec3::Y);

        TransformPreview::begin(&mut world, entity, initial, Some(parent));
        TransformPreview::update(&mut world, entity, initial.with_translation(Vec3::X));
        TransformPreview::update(&mut world, entity, final_transform);
        assert_eq!(world.get::<Transform>(entity), Some(&final_transform));
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        TransformPreview::finish(&mut world, true);
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
        step_history(&mut world, false);
        assert_eq!(world.get::<Transform>(entity), Some(&initial));
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
        step_history(&mut world, true);
        assert_eq!(world.get::<Transform>(entity), Some(&final_transform));
        assert_eq!(world.get::<ChildOf>(entity).unwrap().parent(), parent);
    }

    #[test]
    fn canceled_or_unchanged_transform_preview_leaves_history_untouched() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        let initial = Transform::IDENTITY;
        let entity = world.spawn(initial).id();
        let changed = initial.with_translation(Vec3::X);

        TransformPreview::begin(&mut world, entity, initial, None);
        TransformPreview::update(&mut world, entity, changed);
        TransformPreview::finish(&mut world, false);
        TransformPreview::update(&mut world, entity, changed);
        TransformPreview::finish(&mut world, true);
        assert_eq!(world.get::<Transform>(entity), Some(&initial));

        TransformPreview::begin(&mut world, entity, initial, None);
        TransformPreview::update(&mut world, entity, changed);
        TransformPreview::update(&mut world, entity, initial);
        TransformPreview::finish(&mut world, true);
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
    }

    #[test]
    fn undo_restores_explicit_visibility_and_clears_the_dirty_marker() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        let entity = world
            .spawn((Transform::default(), Visibility::Visible))
            .id();

        SceneEdit::ToggleVisibility(vec![entity]).commit(&mut world);
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        step_history(&mut world, false);
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Visible));
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );

        step_history(&mut world, true);
        assert_eq!(world.get::<Visibility>(entity), Some(&Visibility::Hidden));
    }

    #[test]
    fn batch_edit_rejects_an_invalid_target_before_changing_any_names() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        let authored = world.spawn(Transform::default()).id();
        let editor = world.spawn((EditorOnly, Transform::default())).id();
        SceneEdit::Rename(vec![authored, editor], "After".into()).commit(&mut world);
        assert!(world.get::<Name>(authored).is_none());
        assert!(
            !world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
    }

    #[test]
    fn history_drops_the_oldest_steps_and_their_deleted_entities() {
        let mut world = World::new();
        world.init_resource::<SceneDocuments>();
        world.init_resource::<Selection>();
        world.init_resource::<RootOrder>();
        world.register_disabling_component::<DeletedScene>();
        let first = world
            .spawn((Transform::IDENTITY, Visibility::Inherited))
            .id();
        let second = world.spawn(Transform::IDENTITY).id();
        assert!(SceneEdit::Delete(vec![second]).commit(&mut world));
        for _ in 0..HISTORY_LIMIT - 1 {
            assert!(SceneEdit::ToggleVisibility(vec![first]).commit(&mut world));
        }
        assert!(world.get_entity(second).is_ok(), "still undoable");
        assert!(SceneEdit::ToggleVisibility(vec![first]).commit(&mut world));
        assert!(world.get_entity(second).is_err());
        let history = &world.resource::<SceneDocuments>().tabs[0].history;
        assert_eq!(history.entries.len(), HISTORY_LIMIT);
        assert_eq!(history.cursor, HISTORY_LIMIT);
        assert!(history.is_dirty());
        for _ in 0..HISTORY_LIMIT + 5 {
            step_history(&mut world, false);
        }
        // The saved state is out of reach, so the scene stays unsaved.
        assert!(
            world.resource::<SceneDocuments>().tabs[0]
                .history
                .is_dirty()
        );
        assert_eq!(world.get::<Visibility>(first), Some(&Visibility::Inherited));
    }
}
