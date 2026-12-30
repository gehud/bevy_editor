//! Turning a part of the scene into a linked scene, and a linked scene into ordinary entities.

use std::{any::TypeId, path::Path};

use bevy::{
    asset::AssetPath,
    ecs::entity::{EntityHashMap, EntityHashSet, EntityMapper},
    gltf::GltfSceneEntityKey,
    prelude::*,
    world_serialization::WorldInstance,
};
use bevy_editor_runtime::ModelMaterials;

use super::{
    HierarchyDrop, SceneClipboard, SceneEdit, cancel_previews,
    clipboard::{generated_entities, selected_roots, subtree},
    clone_value, grouped,
    hierarchy::siblings,
    is_authored, replace_component,
};
use crate::{
    editing::Selection,
    scene_instance::{InstanceMember, InstanceOverrides},
};

type Error = Box<dyn std::error::Error>;

/// A file name for a scene made of the selection.
pub(crate) fn scene_name(world: &mut World) -> Result<String, Error> {
    let (roots, _) = part(world)?;
    let name = world.get::<Name>(roots[0].0).map(ToString::to_string);
    let name = name.unwrap_or_default().replace(['/', '\\', ':'], " ");
    Ok(if name.trim().is_empty() {
        "New Scene".into()
    } else if roots.len() == 1 && world.get::<DynamicWorldRoot>(roots[0].0).is_some() {
        // A scene with only a link in it is based on the linked one.
        format!("{name} Variant")
    } else {
        name
    })
}

/// Writes a scene that is based on another one: it only has a link to it, whose overrides are the
/// differences.
pub(crate) fn create_variant(
    world: &mut World,
    base: AssetPath<'static>,
    file: &Path,
) -> Result<(), Error> {
    cancel_previews(world);
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = Name::new(name.trim_end_matches(".scn.ron").to_owned());
    let base: Handle<DynamicWorld> = world.resource::<AssetServer>().load(base);
    // The link is gone before Bevy fills it.
    let link = world
        .spawn((name, Transform::default(), DynamicWorldRoot(base)))
        .id();
    let entities = EntityHashSet::from_iter([link]);
    let roots = [(link, Transform::default())];
    let result = crate::scene_file::save_part(world, &entities, &roots, file);
    world.despawn(link);
    result
}

type Roots = Vec<(Entity, Transform)>;

/// The selected objects and their parent.
fn part(world: &mut World) -> Result<(Roots, Option<Entity>), Error> {
    let generated = generated_entities(world);
    let roots = selected_roots(world, &generated);
    let &(_, parent) = roots
        .first()
        .ok_or("Select the objects that the scene should contain.")?;
    if roots.iter().any(|&(_, other)| other != parent) {
        return Err("Select objects that have the same parent.".into());
    }
    let roots = roots
        .into_iter()
        .map(|(entity, _)| Some((entity, *world.get::<Transform>(entity)?)))
        .collect::<Option<_>>()
        .ok_or("Only objects with a transform can be in a linked scene of their own.")?;
    Ok((roots, parent))
}

/// Saves the selection as a scene file, and puts a link to it in its place.
pub(crate) fn extract_scene(
    world: &mut World,
    file: &Path,
    asset: AssetPath<'static>,
) -> Result<(), Error> {
    cancel_previews(world);
    let (roots, parent) = part(world)?;
    let entities = subtree(
        world,
        roots.iter().map(|root| root.0),
        &EntityHashSet::default(),
    );
    // The link takes the place of a single object, so that the object can be found at the origin of
    // the new scene. Several objects keep their distance to the first one.
    let (first, place) = roots[0];
    let (place, inner) = match roots.as_slice() {
        [_] => (place, vec![(first, Transform::IDENTITY)]),
        _ => {
            let origin = place.translation;
            let moved = |&(entity, transform): &(Entity, Transform)| {
                let translation = transform.translation - origin;
                (entity, transform.with_translation(translation))
            };
            let inner = roots.iter().map(moved).collect();
            (Transform::from_translation(origin), inner)
        }
    };
    let mut outside = authored_entities(world);
    outside.retain(|entity| !entities.contains(entity));
    let map = EntityHashMap::default();
    let (_, outward) = find_references(world, entities.iter().copied(), &map, &outside);
    let existed = file.exists();
    crate::scene_file::save_part(world, &entities, &inner, file)?;

    let server = world.resource::<AssetServer>().clone();
    let known = server.get_handle::<DynamicWorld>(asset.clone()).is_some();
    let handle: Handle<DynamicWorld> = server.load(asset.clone());
    if known {
        server.reload(asset);
    }
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let name = match world.get::<Name>(first) {
        Some(name) if roots.len() == 1 => name.clone(),
        _ => Name::new(name.trim_end_matches(".scn.ron").to_owned()),
    };
    let order: Vec<_> = roots.iter().map(|root| root.0).collect();
    let next = next_sibling(world, parent, &order);
    let result = grouped(world, "Make a linked scene", |world| {
        if !SceneEdit::Delete(order).commit(world) {
            return Err("The objects could not be replaced");
        }
        let link = SceneEdit::spawn(world, parent, (name, place, DynamicWorldRoot(handle)))?;
        move_before(world, link, next);
        // The objects inside get new entities when the scene is loaded, so only references to a
        // single object can follow it.
        let mut map = EntityHashMap::default();
        if roots.len() == 1 {
            map.insert(first, link);
        }
        Ok(redirect_references(world, &map, &entities))
    });
    match result.map(|lost| lost + outward) {
        Ok(0) => {}
        Ok(lost) => crate::console::append_log(
            world,
            &format!(
                "WARN {lost} references to or from objects in {} do not reach across the new \
                 scene. Undo brings them back.",
                file.display()
            ),
        ),
        Err(error) => {
            if !existed {
                let _ = std::fs::remove_file(file);
            }
            return Err(error.into());
        }
    }
    Ok(())
}

/// Replaces the selected link with ordinary entities that have the values the link shows. Links
/// inside it stay links.
pub(crate) fn unpack_link(world: &mut World) -> Result<(), Error> {
    cancel_previews(world);
    let mut root = world
        .resource::<Selection>()
        .primary()
        .ok_or("Select a linked scene or model.")?;
    while let Some(member) = world.get::<InstanceMember>(root) {
        root = member.root;
    }
    if world.get::<DynamicWorldRoot>(root).is_none() && world.get::<WorldAssetRoot>(root).is_none()
    {
        return Err("Select a linked scene or model.".into());
    }
    if !is_authored(world, root) {
        return Err("The link is not in the active scene.".into());
    }
    let instance = world.get::<WorldInstance>(root);
    let instance = **instance.ok_or("The linked scene has not loaded yet.")?;
    let mut inner = generated_entities(world);
    for entity in world
        .resource::<WorldInstanceSpawner>()
        .iter_instance_entities(instance)
    {
        inner.remove(&entity);
    }
    let parent = world.get::<ChildOf>(root).map(ChildOf::parent);
    let mut copy = SceneClipboard::capture_trees(world, vec![(root, parent)], &inner);
    for entry in copy.entities_mut() {
        entry
            .components
            .retain(|value| !value.represents::<GltfSceneEntityKey>());
        if entry.entity == root {
            entry.components.retain(|value| {
                !value.represents::<DynamicWorldRoot>()
                    && !value.represents::<WorldAssetRoot>()
                    && !value.represents::<InstanceOverrides>()
                    && !value.represents::<ModelMaterials>()
            });
        }
    }
    let removed = subtree(world, [root], &EntityHashSet::default());
    let next = next_sibling(world, parent, &[root]);
    let lost = grouped(world, "Unpack a linked scene", |world| {
        if !SceneEdit::Delete(vec![root]).commit(world) {
            return Err("The link could not be replaced");
        }
        let map = copy
            .insert(world, true)
            .ok_or("The contents of the link could not be copied")?;
        move_before(world, map[&root], next);
        let lost = redirect_references(world, &map, &removed);
        world.resource_mut::<Selection>().select(map[&root]);
        Ok(lost)
    })?;
    if lost > 0 {
        crate::console::append_log(
            world,
            &format!("WARN {lost} references into links inside the unpacked one are lost."),
        );
    }
    Ok(())
}

/// The first entity after these that has the same parent.
fn next_sibling(world: &World, parent: Option<Entity>, entities: &[Entity]) -> Option<Entity> {
    siblings(world, parent)
        .iter()
        .copied()
        .skip_while(|entity| !entities.contains(entity))
        .find(|entity| !entities.contains(entity))
}

fn move_before(world: &mut World, entity: Entity, next: Option<Entity>) {
    if let Some(next) = next {
        SceneEdit::MoveHierarchy(vec![entity], HierarchyDrop::Before(next)).commit(world);
    }
}

struct Redirect<'a> {
    map: &'a EntityHashMap<Entity>,
    removed: &'a EntityHashSet,
    changed: bool,
    lost: usize,
}

impl EntityMapper for Redirect<'_> {
    fn get_mapped(&mut self, entity: Entity) -> Entity {
        if let Some(&next) = self.map.get(&entity) {
            self.changed = true;
            return next;
        }
        self.lost += usize::from(self.removed.contains(&entity));
        entity
    }

    fn set_mapped(&mut self, _: Entity, _: Entity) {}
}

fn authored_entities(world: &mut World) -> EntityHashSet {
    world
        .query_filtered::<Entity, crate::editing::SceneFilter>()
        .iter(world)
        .filter(|&entity| is_authored(world, entity))
        .collect()
}

/// Points references in the scene at the entities that replace others, as undoable edits. Returns
/// how many references to removed entities are left.
fn redirect_references(
    world: &mut World,
    map: &EntityHashMap<Entity>,
    removed: &EntityHashSet,
) -> usize {
    let entities = authored_entities(world);
    let (changes, lost) = find_references(world, entities, map, removed);
    for (entity, type_id, value) in changes {
        replace_component(world, &[entity], type_id, value.as_ref());
    }
    lost
}

type ComponentValue = (Entity, TypeId, Box<dyn Reflect>);

/// The components with references that `map` changes, and the number of other references to
/// `removed` entities.
fn find_references(
    world: &World,
    entities: impl IntoIterator<Item = Entity>,
    map: &EntityHashMap<Entity>,
    removed: &EntityHashSet,
) -> (Vec<ComponentValue>, usize) {
    let registry = world.resource::<AppTypeRegistry>();
    let mut lost = 0;
    let mut changes = Vec::new();
    {
        let registry = registry.read();
        for entity in entities {
            let entity = world.entity(entity);
            for &id in entity.archetype().components() {
                let Some(type_id) = world.components().get_info(id).and_then(|i| i.type_id())
                else {
                    continue;
                };
                if type_id == TypeId::of::<ChildOf>() || type_id == TypeId::of::<Children>() {
                    continue;
                }
                let Some(component) = registry.get_type_data::<ReflectComponent>(type_id) else {
                    continue;
                };
                let value = component.reflect(entity);
                let Some(mut value) =
                    value.and_then(|value| clone_value(value.as_partial_reflect(), &registry))
                else {
                    continue;
                };
                let mut redirect = Redirect {
                    map,
                    removed,
                    changed: false,
                    lost: 0,
                };
                component.map_entities(value.as_mut(), &mut redirect);
                lost += redirect.lost;
                if redirect.changed {
                    changes.push((entity.id(), type_id, value));
                }
            }
        }
    }
    (changes, lost)
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use bevy::world_serialization::WorldSerializationPlugin;

    use super::*;
    use crate::{
        ProjectRoot,
        scene_edit::{SceneField, step_history},
        scene_file::{SceneFilePlugin, save_tab},
    };

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Target(#[entities] Entity);

    fn members(world: &mut World) -> Vec<(Entity, Transform)> {
        world
            .query_filtered::<(Entity, &Transform), With<InstanceMember>>()
            .iter(world)
            .map(|(entity, transform)| (entity, *transform))
            .collect()
    }

    #[track_caller]
    fn wait_for(app: &mut App, condition: impl Fn(&mut World) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !condition(app.world_mut()) {
            assert!(Instant::now() < deadline, "the linked scene did not load");
            app.update();
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    fn project_app(project: &Path) -> (App, std::path::PathBuf) {
        let assets = project.canonicalize().unwrap().join("assets");
        std::fs::create_dir(&assets).unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project);
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            SceneFilePlugin,
        ))
        .init_asset::<Image>()
        .register_asset_reflect::<Image>()
        .register_type::<Target>()
        .register_type::<Kit>()
        .init_resource::<Selection>()
        .insert_resource(ProjectRoot(project.into()));
        (app, assets)
    }

    #[derive(Reflect, Clone, Debug, PartialEq, Default)]
    enum Mode {
        #[default]
        Idle,
        Patrol {
            speed: f32,
            stops: Vec<f32>,
        },
    }

    #[derive(Component, Reflect, Default)]
    #[reflect(Component)]
    struct Kit {
        mode: Mode,
        numbers: Vec<u32>,
        prices: bevy::platform::collections::HashMap<String, u32>,
        icons: Vec<Handle<Image>>,
        friends: Vec<Entity>,
    }

    /// Makes a linked scene of a new object, and returns the link and the object in it.
    fn linked_kit(app: &mut App, assets: &Path) -> (Entity, Entity) {
        let world = app.world_mut();
        let kit = Kit {
            numbers: vec![1, 2, 3],
            prices: [("gold".to_owned(), 1)].into_iter().collect(),
            ..default()
        };
        let object = world.spawn((Transform::default(), kit)).id();
        world.resource_mut::<Selection>().select(object);
        let file = assets.join("kit.scn.ron");
        extract_scene(world, &file, "project://kit.scn.ron".into()).unwrap();
        let link = world.resource::<Selection>().primary().unwrap();
        wait_for(app, |world| !members(world).is_empty());
        (link, members(app.world_mut())[0].0)
    }

    #[test]
    fn collections_and_enums_can_be_overridden() {
        let project = tempfile::tempdir().unwrap();
        let (mut app, assets) = project_app(project.path());
        std::fs::write(assets.join("a.png"), []).unwrap();
        let (link, inner) = linked_kit(&mut app, &assets);
        let world = app.world_mut();
        let field = |entity, path: &str| SceneField {
            entity,
            component: TypeId::of::<Kit>(),
            path: path.into(),
            map_keys: Vec::new(),
        };
        let none = Entity::PLACEHOLDER;
        field(inner, ".mode").edit(world, none, true, |value| {
            let stops = vec![1.0, 2.0];
            value.apply(&Mode::Patrol { speed: 1.0, stops });
        });
        field(inner, ".mode.speed").edit(world, none, true, |value| {
            value.apply(&5.0_f32);
        });
        field(inner, ".numbers").edit(world, none, true, |value| {
            value.try_downcast_mut::<Vec<u32>>().unwrap().pop();
        });
        field(inner, ".numbers[0]").edit(world, none, true, |value| value.apply(&7_u32));
        let gold = SceneField {
            map_keys: vec![crate::scene_edit::MapKey {
                path: ".prices".into(),
                key: std::sync::Arc::new("gold".to_owned()),
            }],
            ..field(inner, "")
        };
        gold.edit(world, none, true, |value| value.apply(&9_u32));
        let image: Handle<Image> = world.resource::<AssetServer>().load("project://a.png");
        field(inner, ".icons").edit(world, none, true, |value| {
            value
                .try_downcast_mut::<Vec<Handle<Image>>>()
                .unwrap()
                .push(image);
        });
        // IDs of entities have no meaning in another scene.
        field(inner, ".friends").edit(world, none, true, |value| {
            value.try_downcast_mut::<Vec<Entity>>().unwrap().push(link);
        });
        let check = |world: &World, entity: Entity, icon: &str| {
            let kit = world.get::<Kit>(entity).unwrap();
            let stops = vec![1.0, 2.0];
            assert_eq!(kit.mode, Mode::Patrol { speed: 5.0, stops });
            assert_eq!(kit.numbers, [7, 2]);
            assert_eq!(kit.prices["gold"], 9);
            assert_eq!(kit.icons[0].path().unwrap().to_string(), icon);
            assert!(kit.friends.is_empty());
        };
        check(world, inner, "project://a.png");
        // One for each field, although some were changed twice.
        assert_eq!(world.get::<InstanceOverrides>(link).unwrap().0.len(), 4);

        let main = assets.join("main.scn.ron");
        save_tab(world, &main).unwrap();
        crate::project_assets::AssetChangeContext::capture(world)
            .unwrap()
            .prepare(&[("a.png".into(), Some("b.png".into()))])
            .unwrap()
            .commit(world)
            .unwrap();
        assert!(std::fs::read_to_string(&main).unwrap().contains("b.png"));
        let world = app.world_mut();
        crate::scene_file::close_active_tab(world);
        crate::scene_file::try_open_tab(world, &main).unwrap();
        let loaded = |world: &mut World| {
            let mut kits = world.query_filtered::<&Kit, With<InstanceMember>>();
            kits.iter(world).any(|kit| !kit.icons.is_empty())
        };
        wait_for(&mut app, loaded);
        let world = app.world_mut();
        let inner = members(world)[0].0;
        check(world, inner, "project://b.png");

        let link = world.get::<InstanceMember>(inner).unwrap().root;
        crate::scene_edit::change_overrides(world, link, |data| data.0.clear());
        let kit = world.get::<Kit>(inner).unwrap();
        assert_eq!((&kit.mode, kit.numbers.len()), (&Mode::Idle, 3));
        assert_eq!((kit.prices["gold"], kit.icons.len()), (1, 0));
        step_history(world, false);
        app.update();
        check(app.world(), inner, "project://b.png");
    }

    fn set_place(world: &mut World, entity: Entity, x: f32) {
        let field = SceneField {
            entity,
            component: TypeId::of::<Transform>(),
            path: ".translation.x".into(),
            map_keys: Vec::new(),
        };
        field.edit(world, Entity::PLACEHOLDER, true, |value| value.apply(&x));
    }

    fn place(world: &World, entity: Entity) -> f32 {
        world.get::<Transform>(entity).unwrap().translation.x
    }

    #[test]
    fn links_inside_links_and_models_can_be_overridden() {
        use bevy::gltf::GltfSceneEntityKey;

        let project = tempfile::tempdir().unwrap();
        let (mut app, assets) = project_app(project.path());
        app.register_type::<GltfSceneEntityKey>();
        let (link, inner) = linked_kit(&mut app, &assets);
        let world = app.world_mut();
        set_place(world, inner, 2.0);
        world.resource_mut::<Selection>().select(link);
        let file = assets.join("outer.scn.ron");
        extract_scene(world, &file, "project://outer.scn.ron".into()).unwrap();
        let outer = world.resource::<Selection>().primary().unwrap();
        let kit = |world: &mut World| {
            let mut kits =
                world.query_filtered::<(Entity, &InstanceMember), (With<Kit>, Without<super::super::DeletedScene>)>();
            kits.iter(world)
                .find(|(_, member)| member.owner == Some(outer))
                .map(|(entity, _)| entity)
        };
        // The override in the outer scene applies to the link inside it.
        wait_for(&mut app, |world| {
            kit(world).is_some_and(|kit| place(world, kit) == 2.0)
        });
        let world = app.world_mut();
        let nested = kit(world).unwrap();
        set_place(world, nested, 5.0);
        assert!(world.get::<InstanceOverrides>(outer).is_some());
        let main = assets.join("main.scn.ron");
        save_tab(world, &main).unwrap();
        crate::scene_file::close_active_tab(world);
        crate::scene_file::try_open_tab(world, &main).unwrap();
        let find = |world: &mut World| {
            world
                .query_filtered::<(Entity, &InstanceMember), With<Kit>>()
                .iter(world)
                .next()
                .and_then(|(entity, member)| Some((entity, member.owner?)))
        };
        wait_for(&mut app, |world| {
            find(world).is_some_and(|(kit, _)| place(world, kit) == 5.0)
        });
        let world = app.world_mut();
        let (nested, outer) = find(world).unwrap();
        // Without it, the value of the inner override is back.
        let data = world.get::<InstanceOverrides>(outer).unwrap().clone();
        crate::scene_edit::change_overrides(world, outer, |data| data.0.clear());
        assert_eq!(place(world, nested), 2.0);
        step_history(world, false);
        assert_eq!(place(world, nested), 5.0);

        // Applied to the source, it is an override of the link in there.
        let documents = world.resource::<crate::scene_file::SceneDocuments>();
        let tab = documents.tabs[documents.active].id;
        crate::scene_file::apply_override_to_source(world, tab, &file, &data.0[0]).unwrap();
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("5.0") && !text.contains("2.0"));

        let mut model = World::new();
        let node = GltfSceneEntityKey::Node(3);
        model.spawn((Transform::from_xyz(1.0, 0.0, 0.0), node));
        let handle: Handle<WorldAsset> = world
            .resource::<AssetServer>()
            .load("project://model.gltf#Scene0");
        world
            .resource_mut::<Assets<WorldAsset>>()
            .insert(handle.id(), WorldAsset::new(model))
            .unwrap();
        let root = SceneEdit::spawn(world, None, (Transform::default(), WorldAssetRoot(handle)));
        let root = root.unwrap();
        wait_for(&mut app, |world| world.get::<Children>(root).is_some());
        app.update();
        let world = app.world_mut();
        let part = world.get::<Children>(root).unwrap()[0];
        set_place(world, part, 8.0);
        assert_eq!(world.get::<InstanceOverrides>(root).unwrap().0.len(), 1);
        crate::scene_edit::change_overrides(world, root, |data| data.0.clear());
        assert_eq!(place(world, part), 1.0);
        step_history(world, false);
        assert_eq!(place(world, part), 8.0);
        save_tab(world, &main).unwrap();
        crate::scene_file::try_open_tab(world, &main).unwrap();
    }

    #[test]
    fn components_and_objects_can_be_added_and_removed_on_a_link() {
        use crate::scene_edit::ComponentAction;

        #[derive(Component, Reflect, Default)]
        #[reflect(Component, Default)]
        struct Shield {
            strength: f32,
        }

        let project = tempfile::tempdir().unwrap();
        let (mut app, assets) = project_app(project.path());
        app.register_type::<Shield>();
        let world = app.world_mut();
        let object = world.spawn((Name::new("Body"), Transform::default())).id();
        world.spawn((
            Name::new("Hat"),
            Transform::from_xyz(1.0, 0.0, 0.0),
            Shield::default(),
            ChildOf(object),
        ));
        world.resource_mut::<Selection>().select(object);
        let file = assets.join("unit.scn.ron");
        extract_scene(world, &file, "project://unit.scn.ron".into()).unwrap();
        let link = world.resource::<Selection>().primary().unwrap();
        wait_for(&mut app, |world| members(world).len() == 2);
        let find = |world: &mut World, name: &str| {
            world
                .query_filtered::<(Entity, &Name), With<InstanceMember>>()
                .iter(world)
                .find_map(|(entity, found)| (found.as_str() == name).then_some(entity))
        };
        let shield = TypeId::of::<Shield>();
        let strength = |world: &World, entity: Option<Entity>| {
            world.get::<Shield>(entity?).map(|shield| shield.strength)
        };
        let world = app.world_mut();
        let (body, hat) = (find(world, "Body").unwrap(), find(world, "Hat").unwrap());
        assert!(ComponentAction::Add.commit(world, &[body], shield));
        let field = SceneField {
            entity: body,
            component: shield,
            path: ".strength".into(),
            map_keys: Vec::new(),
        };
        field.edit(world, Entity::PLACEHOLDER, true, |value| {
            value.apply(&4.0_f32)
        });
        assert!(ComponentAction::Remove.commit(world, &[hat], shield));
        assert!(world.get::<Shield>(hat).is_none());
        let kinds = |world: &World, link| {
            let data = world.get::<InstanceOverrides>(link).unwrap();
            data.0
                .iter()
                .map(|entry| entry.target.kind)
                .collect::<Vec<_>>()
        };
        use crate::scene_instance::OverrideKind::*;
        assert_eq!(kinds(world, link), [AddedComponent, RemovedComponent]);

        // Undo loads the contents again, because only the file knows the removed component.
        step_history(world, false);
        wait_for(&mut app, |world| {
            let (body, hat) = (find(world, "Body"), find(world, "Hat"));
            strength(world, hat) == Some(0.0) && strength(world, body) == Some(4.0)
        });
        let world = app.world_mut();
        let hat = find(world, "Hat").unwrap();
        assert!(SceneEdit::Delete(vec![hat]).commit(world));
        assert!(find(world, "Hat").is_none());
        for _ in 0..5 {
            app.update();
        }
        let world = app.world_mut();
        assert_eq!(kinds(world, link), [AddedComponent, RemovedEntity]);
        let problems = world.get::<crate::scene_instance::OverrideProblems>(link);
        assert!(problems.unwrap().0.is_empty());

        let main = assets.join("main.scn.ron");
        save_tab(world, &main).unwrap();
        crate::scene_file::close_active_tab(world);
        crate::scene_file::try_open_tab(world, &main).unwrap();
        wait_for(&mut app, |world| {
            let body = find(world, "Body");
            strength(world, body) == Some(4.0) && find(world, "Hat").is_none()
        });

        // Applied to the source, the changes are part of the scene.
        let world = app.world_mut();
        let body = find(world, "Body").unwrap();
        let link = world.get::<InstanceMember>(body).unwrap().root;
        let documents = world.resource::<crate::scene_file::SceneDocuments>();
        let tab = documents.tabs[documents.active].id;
        for entry in world.get::<InstanceOverrides>(link).unwrap().clone().0 {
            crate::scene_file::apply_override_to_source(world, tab, &file, &entry).unwrap();
        }
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("Shield") && !text.contains("Hat"));
        crate::scene_edit::change_overrides(world, link, |data| data.0.clear());
        wait_for(&mut app, |world| {
            let body = find(world, "Body");
            strength(world, body) == Some(4.0) && find(world, "Hat").is_none()
        });
    }

    #[test]
    fn a_variant_of_a_nested_scene_follows_changes_of_its_sources() {
        let project = tempfile::tempdir().unwrap();
        let (mut app, assets) = project_app(project.path());
        let x = |world: &mut World, name: &str| {
            world
                .query_filtered::<(&Name, &Transform), With<InstanceMember>>()
                .iter(world)
                .find_map(|(found, place)| (found.as_str() == name).then_some(place.translation.x))
        };
        let edit = |world: &mut World, name: &str, path: &str, value: f32| {
            let entity = world
                .query::<(Entity, &Name)>()
                .iter(world)
                .find_map(|(entity, found)| (found.as_str() == name).then_some(entity));
            let field = SceneField {
                entity: entity.unwrap(),
                component: TypeId::of::<Transform>(),
                path: path.into(),
                map_keys: Vec::new(),
            };
            field.edit(world, Entity::PLACEHOLDER, true, |old| old.apply(&value));
        };
        let y = |world: &mut World, name: &str| {
            world
                .query_filtered::<(&Name, &Transform), With<InstanceMember>>()
                .iter(world)
                .find_map(|(found, place)| (found.as_str() == name).then_some(place.translation.y))
        };

        // An enemy with a weapon that is a scene of its own.
        let world = app.world_mut();
        let enemy = world.spawn((Name::new("Enemy"), Transform::default())).id();
        let weapon = world
            .spawn((Name::new("Weapon"), Transform::default(), ChildOf(enemy)))
            .id();
        world.spawn((Name::new("Blade"), Transform::default(), ChildOf(weapon)));
        world.resource_mut::<Selection>().select(weapon);
        let weapon_file = assets.join("weapon.scn.ron");
        extract_scene(world, &weapon_file, "project://weapon.scn.ron".into()).unwrap();
        let world = app.world_mut();
        world.resource_mut::<Selection>().select(enemy);
        let enemy_file = assets.join("enemy.scn.ron");
        extract_scene(world, &enemy_file, "project://enemy.scn.ron".into()).unwrap();
        save_tab(world, &assets.join("start.scn.ron")).unwrap();
        crate::scene_file::close_active_tab(world);

        // The variant moves the blade.
        let elite_file = assets.join("elite.scn.ron");
        let base = || AssetPath::from("project://enemy.scn.ron");
        create_variant(world, base(), &elite_file).unwrap();
        assert!(create_variant(world, "project://elite.scn.ron".into(), &elite_file).is_err());
        crate::scene_file::try_open_tab(world, &elite_file).unwrap();
        wait_for(&mut app, |world| x(world, "Blade").is_some());
        edit(app.world_mut(), "Blade", ".translation.x", 1.0);
        save_tab(app.world_mut(), &elite_file).unwrap();
        crate::scene_file::close_active_tab(app.world_mut());

        // The level uses the variant, and moves the same blade in another direction.
        let world = app.world_mut();
        let server = world.resource::<AssetServer>().clone();
        let elite = DynamicWorldRoot(server.load("project://elite.scn.ron"));
        world.spawn((Name::new("Boss"), Transform::default(), elite));
        wait_for(&mut app, |world| x(world, "Blade") == Some(1.0));
        edit(app.world_mut(), "Blade", ".translation.y", 2.0);
        let level = assets.join("level.scn.ron");
        save_tab(app.world_mut(), &level).unwrap();

        // Changes of the sources arrive, but the differences stay.
        for (file, name, value) in [(&weapon_file, "Blade", 7.0), (&enemy_file, "Enemy", 3.0)] {
            let world = app.world_mut();
            crate::scene_file::try_open_tab(world, file).unwrap();
            let entity = world
                .query_filtered::<(Entity, &Name), Without<InstanceMember>>()
                .iter(world)
                .find_map(|(entity, found)| (found.as_str() == name).then_some(entity));
            let field = SceneField {
                entity: entity.unwrap(),
                component: TypeId::of::<Transform>(),
                path: ".translation".into(),
                map_keys: Vec::new(),
            };
            let place = Vec3::splat(value);
            field.edit(world, Entity::PLACEHOLDER, true, |old| old.apply(&place));
            save_tab(world, file).unwrap();
            crate::scene_file::close_active_tab(world);
        }
        crate::scene_file::try_open_tab(app.world_mut(), &level).unwrap();
        let z = |world: &mut World| {
            world
                .query_filtered::<(&Name, &Transform), With<InstanceMember>>()
                .iter(world)
                .any(|(name, place)| name.as_str() == "Blade" && place.translation.z == 7.0)
        };
        let check = |world: &mut World| {
            z(world)
                && x(world, "Blade") == Some(1.0)
                && y(world, "Blade") == Some(2.0)
                && x(world, "Enemy") == Some(3.0)
        };
        wait_for(&mut app, check);

        // The same after the level is saved and opened again.
        let world = app.world_mut();
        save_tab(world, &level).unwrap();
        crate::scene_file::close_active_tab(world);
        crate::scene_file::try_open_tab(world, &level).unwrap();
        wait_for(&mut app, check);
    }

    fn named(world: &mut World, name: &str) -> Vec<Entity> {
        world
            .query_filtered::<(Entity, &Name), Without<super::super::DeletedScene>>()
            .iter(world)
            .filter(|(entity, found)| found.as_str() == name && is_authored(world, *entity))
            .map(|(entity, _)| entity)
            .collect()
    }

    #[test]
    fn a_part_of_the_scene_becomes_a_link_and_ordinary_entities_again() {
        let project = tempfile::tempdir().unwrap();
        let (mut app, assets) = project_app(project.path());
        let world = app.world_mut();
        let object = |name: &'static str, x| (Name::new(name), Transform::from_xyz(x, 0.0, 0.0));
        let first = world.spawn(object("First", 0.0)).id();
        let turret = world.spawn(object("Turret", 5.0)).id();
        let barrel = world.spawn((object("Barrel", 1.0), ChildOf(turret))).id();
        let last = world.spawn((object("Last", 9.0), Target(turret))).id();
        world.entity_mut(barrel).insert(Target(turret));
        for entity in [first, turret, last] {
            crate::scene_edit::RootOrder::refresh(world);
            assert!(is_authored(world, entity));
        }
        save_tab(world, &assets.join("main.scn.ron")).unwrap();

        world.resource_mut::<Selection>().select(turret);
        assert_eq!(scene_name(world).unwrap(), "Turret");
        let file = assets.join("turret.scn.ron");
        let asset = AssetPath::from("project://turret.scn.ron");
        extract_scene(world, &file, asset).unwrap();
        // The object is at the origin of its scene, and the link is where the object was.
        assert_eq!(world.get::<Transform>(turret).unwrap().translation.x, 5.0);
        let link = world.resource::<Selection>().primary().unwrap();
        assert_eq!(world.get::<Transform>(link).unwrap().translation.x, 5.0);
        assert_eq!(world.get::<Target>(last).unwrap().0, link);
        assert_eq!(siblings(world, None), [first, link, last]);
        wait_for(&mut app, |world| members(world).len() == 2);
        let world = app.world_mut();
        let mut places: Vec<_> = members(world).iter().map(|m| m.1.translation.x).collect();
        places.sort_by(f32::total_cmp);
        assert_eq!(places, [0.0, 1.0]);

        // One step brings everything back, and one makes the link again.
        step_history(world, false);
        assert_eq!(siblings(world, None), [first, turret, last]);
        assert_eq!(world.get::<Target>(last).unwrap().0, turret);
        step_history(world, true);
        assert_eq!(siblings(world, None), [first, link, last]);
        wait_for(&mut app, |world| members(world).len() == 2);

        // An override is kept when the link is unpacked.
        let world = app.world_mut();
        let (inner, _) = *members(world)
            .iter()
            .find(|member| member.1.translation.x == 1.0)
            .unwrap();
        let field = SceneField {
            entity: inner,
            component: TypeId::of::<Transform>(),
            path: ".translation.y".into(),
            map_keys: Vec::new(),
        };
        field.edit(world, Entity::PLACEHOLDER, true, |value| {
            *value.try_downcast_mut::<f32>().unwrap() = 3.0;
        });
        world.resource_mut::<Selection>().select(inner);
        unpack_link(world).unwrap();
        app.update();
        let world = app.world_mut();
        let root = world.resource::<Selection>().primary().unwrap();
        assert!(world.get::<DynamicWorldRoot>(root).is_none());
        assert!(world.get::<InstanceOverrides>(root).is_none());
        assert_eq!(siblings(world, None), [first, root, last]);
        assert_eq!(world.get::<Target>(last).unwrap().0, root);
        let barrel = named(world, "Barrel")[0];
        assert_eq!(world.get::<Transform>(barrel).unwrap().translation.y, 3.0);
        let turret = world.get::<ChildOf>(barrel).unwrap().parent();
        assert_eq!(world.get::<Target>(barrel).unwrap().0, turret);
        assert_eq!(world.get::<ChildOf>(turret).unwrap().parent(), root);
        save_tab(world, &assets.join("main.scn.ron")).unwrap();
        step_history(world, false);
        assert_eq!(siblings(world, None), [first, link, last]);
        assert!(named(world, "Barrel").is_empty());
    }

    #[test]
    fn a_scene_needs_objects_with_one_parent() {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            WorldSerializationPlugin,
            SceneFilePlugin,
        ))
        .init_resource::<Selection>();
        let world = app.world_mut();
        assert!(scene_name(world).is_err());
        let parent = world.spawn(Transform::default()).id();
        let child = world.spawn((Transform::default(), ChildOf(parent))).id();
        let other = world.spawn(Transform::default()).id();
        let mut selection = world.resource_mut::<Selection>();
        selection.add(child);
        selection.add(other);
        assert!(scene_name(world).is_err());
        world.resource_mut::<Selection>().select(other);
        assert_eq!(scene_name(world).unwrap(), "New Scene");
        assert!(unpack_link(world).is_err());
    }
}
