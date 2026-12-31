//! Merges two versions of a scene that changed in different ways since a common one.
//!
//! Objects are compared by their ID in the file, then by component, and components by field. What
//! changed on one side only is taken from that side. What changed on both sides is a conflict, for
//! which the user chooses a side.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    hash::Hash,
};

use bevy::{
    ecs::{
        entity::{EntityHashMap, EntityMapper},
        reflect::ReflectMapEntities,
    },
    prelude::*,
};
use bevy_editor_runtime::{
    compat::{PathCollector, SceneText, serialize, split_fields},
    instance::SavedInstanceReference,
    overrides::{FieldOverride, InstanceOverrides, OverrideTarget},
    scene::{
        INSTANCE_OVERRIDES_HEADER, INSTANCE_REFERENCES_HEADER, SCENE_KEY_CURSOR_HEADER,
        SCENE_VERSION, SCENE_VERSION_HEADER, SavedOverrides, decode_with, instance_references,
        overrides_header, saved_key_cursor,
    },
};

type Error = Box<dyn std::error::Error>;
type Components = BTreeMap<String, String>;

const CHILD_OF: &str = "bevy_ecs::hierarchy::ChildOf";
const CHILDREN: &str = "bevy_ecs::hierarchy::Children";
const NAME: &str = "bevy_ecs::name::Name";

/// Whose version of a conflict the merged scene gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Side {
    Ours,
    Theirs,
}

pub(crate) struct Merged {
    pub text: String,
    /// What changed on both sides, for the user to read.
    pub conflicts: Vec<String>,
}

/// Merges the contents of three scene files.
pub(crate) fn merge(
    registry: &AppTypeRegistry,
    base: &[u8],
    ours: &[u8],
    theirs: &[u8],
    prefer: Side,
) -> Result<Merged, Error> {
    let nothing = HashMap::new();
    let base = Version::read(registry, base, &nothing)?;
    let ours = Version::read(registry, ours, &nothing)?;
    let first = Version::read(registry, theirs, &nothing)?;
    // Both sides number new objects in the same way, so different objects can have the same ID.
    let mut next = ours.next.max(first.next);
    let mut new_ids = HashMap::new();
    for (id, components) in &first.entities {
        let same = |version: &Version| version.entities.get(id) == Some(components);
        if !base.entities.contains_key(id) && ours.entities.contains_key(id) && !same(&ours) {
            new_ids.insert(*id, next);
            next = next
                .checked_add(1)
                .ok_or("Scene entity keys are exhausted")?;
        }
    }
    let theirs = if new_ids.is_empty() {
        first
    } else {
        Version::read(registry, theirs, &new_ids)?
    };

    let mut merge = Merge {
        prefer,
        conflicts: Vec::new(),
    };
    let mut entities = merge.entities(&base, &ours, &theirs);
    merge.keep_parents(&mut entities, &ours, &theirs);
    let order = merge.order(&mut entities, &ours, &theirs);

    let overrides = merge.overrides(&base, &ours, &theirs);
    let references = merge.three_way(&base.references, &ours.references, &theirs.references);
    let mut merged = SceneText::parse(b"(resources: {}, entities: {})").ok_or("Unreadable")?;
    merged.entities = order
        .into_iter()
        .filter_map(|id| Some((id, entities.remove(&id)?.into_iter().collect())))
        .collect();
    let exists: HashSet<u64> = merged.entities.iter().map(|(id, _)| *id).collect();

    let mut text =
        format!("{SCENE_VERSION_HEADER}{SCENE_VERSION}\n{SCENE_KEY_CURSOR_HEADER}{next}\n");
    let overrides: SavedOverrides = overrides
        .into_iter()
        .filter(|(root, _)| exists.contains(root))
        .collect();
    if !overrides.is_empty() {
        let overrides = ron::to_string(&overrides)?;
        text.push_str(&format!("{INSTANCE_OVERRIDES_HEADER}{overrides}\n"));
    }
    let references: Vec<SavedInstanceReference> = references
        .into_values()
        .filter_map(|reference| ron::from_str(&reference).ok())
        .filter(|reference: &SavedInstanceReference| exists.contains(&reference.root))
        .collect();
    if !references.is_empty() {
        let references = ron::to_string(&references)?;
        text.push_str(&format!("{INSTANCE_REFERENCES_HEADER}{references}\n"));
    }
    text.push_str(&merged.write());
    // A scene that cannot be opened would be worse than one with conflicts.
    decode_with(registry, text.as_bytes(), &mut PathCollector::default())?;
    Ok(Merged {
        text,
        conflicts: merge.conflicts,
    })
}

struct Version {
    entities: BTreeMap<u64, Components>,
    /// The IDs in the order of the file, which is the order of the Scene Tree.
    order: Vec<u64>,
    overrides: BTreeMap<u64, Vec<FieldOverride>>,
    /// Saved as text, by the ID that stands for the object.
    references: BTreeMap<u64, String>,
    /// The first ID that is free.
    next: u64,
}

struct NewIds<'a>(&'a HashMap<u64, u64>);

impl NewIds<'_> {
    fn id(&self, id: u64) -> u64 {
        self.0.get(&id).copied().unwrap_or(id)
    }
}

impl EntityMapper for NewIds<'_> {
    fn get_mapped(&mut self, source: Entity) -> Entity {
        Entity::try_from_bits(self.id(source.to_bits())).unwrap_or(source)
    }

    fn set_mapped(&mut self, _: Entity, _: Entity) {}
}

impl Version {
    /// Reads a scene and writes it again, so that equal values have equal texts.
    fn read(
        registry: &AppTypeRegistry,
        bytes: &[u8],
        new_ids: &HashMap<u64, u64>,
    ) -> Result<Self, Error> {
        let mut paths = PathCollector::default();
        let mut scene = decode_with(registry, bytes, &mut paths)?;
        let mut ids = NewIds(new_ids);
        let registry = registry.read();
        let mut seen = EntityHashMap::default();
        for entity in &mut scene.entities {
            entity.entity = ids.get_mapped(entity.entity);
            if seen.insert(entity.entity, ()).is_some() {
                return Err("Two objects have the same ID".into());
            }
            for component in &mut entity.components {
                if let Some(concrete) = component.try_as_reflect_mut()
                    && let Some(reflect) =
                        registry.get_type_data::<ReflectComponent>(concrete.as_any().type_id())
                {
                    reflect.map_entities(concrete, &mut ids);
                } else if let Some(info) = component.get_represented_type_info()
                    && let Some(reflect) =
                        registry.get_type_data::<ReflectMapEntities>(info.type_id())
                {
                    reflect.map_entities(component.as_partial_reflect_mut(), &mut ids);
                }
            }
        }
        let mut text = serialize(scene, &registry)?;
        for (uuid, path) in paths.placeholders() {
            let marker = ron::to_string(&bevy::asset::HandleReference::Uuid(uuid))?;
            let path = ron::to_string(&bevy::asset::HandleReference::Path(path))?;
            text = text.replace(&marker, &path);
        }
        let scene = SceneText::parse(text.as_bytes()).ok_or("The scene cannot be read")?;
        let order: Vec<u64> = scene.entities.iter().map(|(id, _)| *id).collect();
        let entities: BTreeMap<u64, Components> = scene
            .entities
            .into_iter()
            .map(|(id, components)| (id, components.into_iter().collect()))
            .collect();

        let overrides = overrides_header(bytes)?
            .unwrap_or_default()
            .into_iter()
            .map(|(root, data)| (ids.id(root), data.0))
            .collect();
        let mut references = BTreeMap::new();
        for mut reference in instance_references(bytes)? {
            reference.reference = ids.id(reference.reference);
            reference.root = ids.id(reference.root);
            references.insert(reference.reference, ron::to_string(&reference)?);
        }
        let used = entities.keys().chain(references.keys()).max();
        let next = used
            .map_or(Some(1), |id| id.checked_add(1))
            .ok_or("Scene entity keys are exhausted")?;
        Ok(Self {
            entities,
            order,
            overrides,
            references,
            next: next.max(saved_key_cursor(bytes)?.unwrap_or(1)),
        })
    }
}

/// What to do with a value that exists in up to three versions.
enum Choice {
    Ours,
    Theirs,
    Conflict,
}

fn choose<T: PartialEq>(base: Option<&T>, ours: Option<&T>, theirs: Option<&T>) -> Choice {
    if ours == theirs || theirs == base {
        Choice::Ours
    } else if ours == base {
        Choice::Theirs
    } else {
        Choice::Conflict
    }
}

struct Merge {
    prefer: Side,
    conflicts: Vec<String>,
}

impl Merge {
    fn pick<T>(&self, ours: T, theirs: T) -> T {
        match self.prefer {
            Side::Ours => ours,
            Side::Theirs => theirs,
        }
    }

    /// Merges values that have no parts.
    fn three_way<K: Ord + Clone, V: PartialEq + Clone>(
        &self,
        base: &BTreeMap<K, V>,
        ours: &BTreeMap<K, V>,
        theirs: &BTreeMap<K, V>,
    ) -> BTreeMap<K, V> {
        let mut merged = BTreeMap::new();
        for key in ours.keys().chain(theirs.keys()) {
            let (our, their) = (ours.get(key), theirs.get(key));
            let value = match choose(base.get(key), our, their) {
                Choice::Ours => our,
                Choice::Theirs => their,
                Choice::Conflict => self.pick(our, their),
            };
            if let Some(value) = value {
                merged.insert(key.clone(), value.clone());
            }
        }
        merged
    }

    fn entities(
        &mut self,
        base: &Version,
        ours: &Version,
        theirs: &Version,
    ) -> BTreeMap<u64, Components> {
        let mut merged = BTreeMap::new();
        let ids: std::collections::BTreeSet<_> =
            ours.entities.keys().chain(theirs.entities.keys()).collect();
        for id in ids {
            let old = base.entities.get(id);
            let (our, their) = (ours.entities.get(id), theirs.entities.get(id));
            let components = match (our, their) {
                (Some(our), Some(their)) => {
                    Some(self.components(old.unwrap_or(&Components::new()), our, their))
                }
                (one, other) => {
                    // The other side deleted it, or never had it.
                    let kept = one.or(other);
                    let changed = kept.zip(old).is_some_and(|(kept, old)| changed(kept, old));
                    if old.is_none() {
                        kept.cloned()
                    } else if changed {
                        let name = name(kept);
                        self.conflicts.push(format!(
                            "{name}: changed on one side and deleted on the other"
                        ));
                        self.pick(our, their).cloned()
                    } else {
                        None
                    }
                }
            };
            if let Some(components) = components {
                merged.insert(*id, components);
            }
        }
        merged
    }

    fn components(
        &mut self,
        base: &Components,
        ours: &Components,
        theirs: &Components,
    ) -> Components {
        let mut merged = Components::new();
        let names: std::collections::BTreeSet<_> = ours.keys().chain(theirs.keys()).collect();
        for component in names {
            // `order` makes the lists of children again.
            if component == CHILDREN {
                continue;
            }
            let old = base.get(component);
            let (our, their) = (ours.get(component), theirs.get(component));
            let value = match choose(old, our, their) {
                Choice::Ours => our.cloned(),
                Choice::Theirs => their.cloned(),
                Choice::Conflict => {
                    let subject = format!("{}: {}", name(Some(ours)), short(component));
                    match (old, our, their) {
                        (Some(old), Some(our), Some(their)) => {
                            Some(self.value(&subject, 8, old, our, their))
                        }
                        _ => {
                            self.conflicts.push(subject);
                            self.pick(our, their).cloned()
                        }
                    }
                }
            };
            if let Some(value) = value {
                merged.insert(component.clone(), value);
            }
        }
        merged
    }

    /// Merges a value that changed on both sides, field by field if it has fields.
    /// `indent` is that of the line where the value starts, as in saved scenes.
    fn value(
        &mut self,
        subject: &str,
        indent: usize,
        old: &str,
        ours: &str,
        theirs: &str,
    ) -> String {
        let fields = (split_fields(old), split_fields(ours), split_fields(theirs));
        if let (Some(old), Some(our), Some(their)) = fields
            && !old.is_empty()
            && old.len() == our.len()
            && old.len() == their.len()
            && old
                .iter()
                .zip(&our)
                .zip(&their)
                .all(|((a, b), c)| a.0 == b.0 && a.0 == c.0)
        {
            let fields: Vec<String> = old
                .iter()
                .zip(&our)
                .zip(&their)
                .map(|(((name, old), (_, our)), (_, their))| {
                    let value = match choose(Some(old), Some(our), Some(their)) {
                        Choice::Ours => our.clone(),
                        Choice::Theirs => their.clone(),
                        Choice::Conflict => {
                            self.value(&format!("{subject}.{name}"), indent + 2, old, our, their)
                        }
                    };
                    format!("{:1$}{name}: {value},\n", "", indent + 2)
                })
                .collect();
            return format!("(\n{}{:2$})", fields.concat(), "", indent);
        }
        self.conflicts.push(subject.to_owned());
        self.pick(ours, theirs).to_owned()
    }

    /// Brings back deleted objects to which the other side added something.
    fn keep_parents(
        &mut self,
        entities: &mut BTreeMap<u64, Components>,
        ours: &Version,
        theirs: &Version,
    ) {
        loop {
            let missing = entities
                .values()
                .filter_map(parent)
                .find(|id| !entities.contains_key(id));
            let Some(id) = missing else {
                break;
            };
            let version = ours.entities.get(&id).or_else(|| theirs.entities.get(&id));
            if let Some(components) = version {
                self.conflicts.push(format!(
                    "{}: deleted on one side, but kept because the other side has objects in it",
                    name(Some(components))
                ));
                let mut components = components.clone();
                components.remove(CHILDREN);
                entities.insert(id, components);
            } else {
                // The file was broken before.
                for components in entities.values_mut() {
                    if parent(components) == Some(id) {
                        components.remove(CHILD_OF);
                    }
                }
            }
        }
        // Each side can move one object into the other.
        let ids: Vec<u64> = entities.keys().copied().collect();
        for id in ids {
            let mut above = parent(&entities[&id]);
            let mut steps = 0;
            while let Some(next) = above.filter(|next| *next != id && steps < entities.len()) {
                above = entities.get(&next).and_then(parent);
                steps += 1;
            }
            if above == Some(id) {
                self.conflicts.push(format!(
                    "{}: moved into an object that was moved into it, so it is now at the top",
                    name(entities.get(&id))
                ));
                if let Some(components) = entities.get_mut(&id) {
                    components.remove(CHILD_OF);
                }
            }
        }
    }

    /// Lists the children of every object again, and returns the order of the file.
    fn order(
        &self,
        entities: &mut BTreeMap<u64, Components>,
        ours: &Version,
        theirs: &Version,
    ) -> Vec<u64> {
        let mut children: BTreeMap<u64, Vec<u64>> = BTreeMap::new();
        for (id, components) in entities.iter() {
            if let Some(parent) = parent(components) {
                children.entry(parent).or_default().push(*id);
            }
        }
        for (parent, list) in &mut children {
            let mut place = HashMap::new();
            for version in [ours, theirs] {
                let listed = version.entities.get(parent).map(listed_children);
                for child in listed.into_iter().flatten() {
                    let next = place.len();
                    place.entry(child).or_insert(next);
                }
            }
            list.sort_by_key(|id| (place.get(id).copied().unwrap_or(usize::MAX), *id));
            if let Some(components) = entities.get_mut(parent) {
                let mut text = String::from("([\n");
                for child in list {
                    text.push_str(&format!("          {child},\n"));
                }
                text.push_str("        ])");
                components.insert(CHILDREN.into(), text);
            }
        }
        unique(ours.order.iter().chain(&theirs.order).copied())
    }

    fn overrides(&mut self, base: &Version, ours: &Version, theirs: &Version) -> SavedOverrides {
        let roots: std::collections::BTreeSet<_> = ours
            .overrides
            .keys()
            .chain(theirs.overrides.keys())
            .collect();
        let mut merged = SavedOverrides::new();
        for root in roots {
            let list = |version: &Version| version.overrides.get(root).cloned().unwrap_or_default();
            let (old, our, their) = (list(base), list(ours), list(theirs));
            let mut result = Vec::new();
            for target in unique(our.iter().chain(&their).map(|entry| entry.target.clone())) {
                let find = |list: &'_ [FieldOverride]| -> Option<FieldOverride> {
                    list.iter().find(|entry| entry.target == target).cloned()
                };
                let (old, our, their) = (find(&old), find(&our), find(&their));
                result.extend(match choose(old.as_ref(), our.as_ref(), their.as_ref()) {
                    Choice::Ours => our,
                    Choice::Theirs => their,
                    Choice::Conflict => {
                        let entity = ours.entities.get(root).or(theirs.entities.get(root));
                        self.conflicts.push(override_subject(entity, &target));
                        self.pick(our, their)
                    }
                });
            }
            if !result.is_empty() {
                merged.push((*root, InstanceOverrides(result)));
            }
        }
        merged
    }
}

fn override_subject(root: Option<&Components>, target: &OverrideTarget) -> String {
    let component = short(&target.component);
    format!("{}: override of {component}{}", name(root), target.field)
}

fn unique<T: Clone + Eq + Hash>(items: impl Iterator<Item = T>) -> Vec<T> {
    let mut seen = HashSet::new();
    items.filter(|item| seen.insert(item.clone())).collect()
}

/// Whether anything but the list of children changed. New and deleted children are compared on
/// their own.
fn changed(new: &Components, old: &Components) -> bool {
    let without = |components: &Components| {
        let mut components = components.clone();
        components.remove(CHILDREN);
        components
    };
    without(new) != without(old)
}

fn name(components: Option<&Components>) -> String {
    components
        .and_then(|components| components.get(NAME))
        .and_then(|name| ron::from_str(name).ok())
        .unwrap_or_else(|| "Unnamed object".into())
}

fn parent(components: &Components) -> Option<u64> {
    components
        .get(CHILD_OF)?
        .trim_matches(['(', ')', ' '])
        .parse()
        .ok()
}

fn listed_children(components: &Components) -> Vec<u64> {
    components
        .get(CHILDREN)
        .and_then(|list| ron::from_str::<(Vec<u64>,)>(list).ok())
        .map(|list| list.0)
        .unwrap_or_default()
}

/// `bevy_transform::components::transform::Transform` becomes `Transform`.
fn short(type_path: &str) -> &str {
    let outer = type_path.split('<').next().unwrap_or(type_path);
    outer.rsplit("::").next().unwrap_or(outer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn app() -> App {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()));
        bevy_editor_runtime::scene::register_scene_loader(&mut app);
        bevy_editor_runtime::scene::register_scene_types(&mut app);
        app
    }

    /// An object: ID, name, parent, and x and y of its position.
    type Object = (u64, &'static str, Option<u64>, [f32; 2]);

    fn scene(objects: &[Object]) -> String {
        let mut text = "(resources: {}, entities: {".to_owned();
        for (id, name, parent, [x, y]) in objects {
            let children: Vec<String> = objects
                .iter()
                .filter(|object| object.2 == Some(*id))
                .map(|object| object.0.to_string())
                .collect();
            text.push_str(&format!("{id}: (components: {{\"{NAME}\": \"{name}\","));
            if let Some(parent) = parent {
                text.push_str(&format!("\"{CHILD_OF}\": ({parent}),"));
            }
            if !children.is_empty() {
                text.push_str(&format!("\"{CHILDREN}\": ([{}]),", children.join(",")));
            }
            text.push_str(&format!(
                "\"bevy_transform::components::transform::Transform\": \
                 (translation: ({x}, 0.0, 0.0), scale: ({y}, 1.0, 1.0)),}}),"
            ));
        }
        text + "})"
    }

    fn run(
        base: &[Object],
        ours: &[Object],
        theirs: &[Object],
        side: Side,
    ) -> (Version, Vec<String>) {
        let app = app();
        let registry = app.world().resource::<AppTypeRegistry>();
        let [base, ours, theirs] = [base, ours, theirs].map(scene);
        let merged = merge(
            registry,
            base.as_bytes(),
            ours.as_bytes(),
            theirs.as_bytes(),
            side,
        )
        .unwrap();
        let version = Version::read(registry, merged.text.as_bytes(), &HashMap::new()).unwrap();
        (version, merged.conflicts)
    }

    fn names(version: &Version) -> Vec<String> {
        let entities = version.order.iter().map(|id| &version.entities[id]);
        entities.map(|entity| name(Some(entity))).collect()
    }

    fn transform(version: &Version, id: u64) -> Transform {
        let text = &version.entities[&id]["bevy_transform::components::transform::Transform"];
        let fields: BTreeMap<_, _> = split_fields(text).unwrap().into_iter().collect();
        Transform {
            translation: ron::from_str(&fields["translation"]).unwrap(),
            scale: ron::from_str(&fields["scale"]).unwrap(),
            ..default()
        }
    }

    #[test]
    fn changes_to_different_parts_are_combined() {
        let base = [(1, "A", None, [0.0, 1.0]), (2, "B", None, [0.0, 1.0])];
        let ours = [(1, "A", None, [5.0, 1.0]), (2, "B", None, [0.0, 1.0])];
        let theirs = [(1, "A2", None, [0.0, 3.0])];
        let (merged, conflicts) = run(&base, &ours, &theirs, Side::Ours);
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert_eq!(names(&merged), ["A2"]);
        let transform = transform(&merged, 1);
        assert_eq!((transform.translation.x, transform.scale.x), (5.0, 3.0));
    }

    #[test]
    fn merged_scenes_look_like_saved_ones() {
        let app = app();
        let registry = app.world().resource::<AppTypeRegistry>();
        let saved = |position, scale| {
            let text = scene(&[(1, "A", None, [position, scale])]);
            let scene = decode_with(registry, text.as_bytes(), &mut PathCollector::default());
            serialize(scene.unwrap(), &registry.read()).unwrap()
        };
        let [base, ours, theirs] = [[0.0, 1.0], [5.0, 1.0], [0.0, 3.0]].map(|[x, y]| saved(x, y));
        let merged = merge(
            registry,
            base.as_bytes(),
            ours.as_bytes(),
            theirs.as_bytes(),
            Side::Ours,
        );
        let merged = merged.unwrap().text;
        assert!(merged.ends_with(&saved(5.0, 3.0)), "{merged}");
    }

    #[test]
    fn the_same_field_changed_twice_is_a_conflict() {
        let base = [(1, "A", None, [0.0, 1.0])];
        let ours = [(1, "A", None, [5.0, 1.0])];
        let theirs = [(1, "A", None, [6.0, 1.0])];
        for (side, x) in [(Side::Ours, 5.0), (Side::Theirs, 6.0)] {
            let (merged, conflicts) = run(&base, &ours, &theirs, side);
            assert_eq!(conflicts, ["A: Transform.translation"]);
            assert_eq!(transform(&merged, 1).translation.x, x);
        }
        // Deleted on one side.
        for (side, count) in [(Side::Ours, 1), (Side::Theirs, 0)] {
            let (merged, conflicts) = run(&base, &ours, &[], side);
            assert_eq!(conflicts.len(), 1);
            assert_eq!(merged.entities.len(), count);
        }
    }

    #[test]
    fn new_objects_with_the_same_id_are_both_kept() {
        let base = [(1, "Root", None, [0.0, 1.0])];
        let ours = [base[0], (2, "Ours", Some(1), [0.0, 1.0])];
        let theirs = [
            base[0],
            (2, "Theirs", Some(1), [0.0, 1.0]),
            (3, "Inside", Some(2), [0.0, 1.0]),
        ];
        let (merged, conflicts) = run(&base, &ours, &theirs, Side::Ours);
        assert!(conflicts.is_empty(), "{conflicts:?}");
        assert_eq!(merged.entities.len(), 4);
        let find = |wanted: &str| {
            let found = merged
                .entities
                .iter()
                .find(|(_, entity)| name(Some(entity)) == wanted);
            *found.unwrap().0
        };
        assert_eq!(find("Ours"), 2);
        assert_eq!(listed_children(&merged.entities[&1]), [2, find("Theirs")]);
        assert_eq!(
            parent(&merged.entities[&find("Inside")]),
            Some(find("Theirs"))
        );
        assert!(merged.next > find("Theirs"));
        // The same object on both sides is one object.
        let (merged, _) = run(&base, &ours, &ours, Side::Ours);
        assert_eq!(merged.entities.len(), 2);
    }

    #[test]
    fn the_hierarchy_stays_whole() {
        let (one, two) = ((1, "A", None, [0.0, 1.0]), (2, "B", None, [0.0, 1.0]));
        // One side deletes an object, the other puts something into it.
        let theirs = [one, two, (3, "C", Some(1), [0.0, 1.0])];
        let (merged, conflicts) = run(&[one, two], &[two], &theirs, Side::Ours);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(listed_children(&merged.entities[&1]), [3]);
        // Each side moves one object into the other.
        let ours = [one, (2, "B", Some(1), [0.0, 1.0])];
        let theirs = [(1, "A", Some(2), [0.0, 1.0]), two];
        let (merged, conflicts) = run(&[one, two], &ours, &theirs, Side::Ours);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(merged.entities.len(), 2);
    }

    #[test]
    fn asset_paths_and_overrides_survive() {
        let app = app();
        let registry = app.world().resource::<AppTypeRegistry>();
        let link = |x: &str, value: &str| {
            let entry = format!(
                "(target: (source: 4, component: \"bevy_ecs::name::Name\", field: \"\", \
                 value_type: \"alloc::string::String\"), source_name: None, value: \"{value}\")"
            );
            format!(
                "{INSTANCE_OVERRIDES_HEADER}[(1,([{entry}]))]\n(resources: {{}}, entities: {{1: (\
                 components: {{\"bevy_world_serialization::components::DynamicWorldRoot\": \
                 (Path(\"project://a.scn.ron\")), \
                 \"bevy_transform::components::transform::Transform\": \
                 (translation: ({x}, 0.0, 0.0)),}}),}})"
            )
        };
        let [base, ours, theirs] = [link("0.0", "a"), link("1.0", "a"), link("0.0", "b")];
        let merged = merge(
            registry,
            base.as_bytes(),
            ours.as_bytes(),
            theirs.as_bytes(),
            Side::Ours,
        )
        .unwrap();
        assert!(merged.conflicts.is_empty(), "{:?}", merged.conflicts);
        assert!(merged.text.contains("Path(\"project://a.scn.ron\")"));
        assert!(merged.text.contains("value:\"b\""));
        assert!(merged.text.contains("translation: (1.0"));
    }
}
