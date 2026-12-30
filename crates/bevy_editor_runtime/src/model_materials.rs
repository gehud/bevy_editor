//! Materials that replace those of a placed model.

use std::collections::BTreeMap;

use bevy::{gltf::GltfMaterialName, prelude::*};

/// Replaces materials of the model on this entity, or of the models in the linked scene on it. The
/// outermost replacement applies. The keys are the names of the materials in the
/// model file, so the replacements stay when the model is exported again.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, Clone, PartialEq)]
pub struct ModelMaterials(pub BTreeMap<String, Handle<StandardMaterial>>);

/// The material the model came with.
#[derive(Component, Clone)]
pub struct OriginalMaterial(pub Handle<StandardMaterial>);

type Part = (
    Option<&'static GltfMaterialName>,
    &'static MeshMaterial3d<StandardMaterial>,
    Option<&'static OriginalMaterial>,
);

/// What [`ModelMaterials`] calls the material of a part: its name in the model, or the label of
/// the asset if it has none.
pub fn material_name(
    name: Option<&GltfMaterialName>,
    material: &MeshMaterial3d<StandardMaterial>,
    original: Option<&OriginalMaterial>,
) -> Option<String> {
    if let Some(name) = name {
        return Some(name.0.clone());
    }
    let handle = original.map_or(&material.0, |original| &original.0);
    handle.path()?.label().map(str::to_owned)
}

pub(crate) fn register(app: &mut App) {
    app.register_type::<ModelMaterials>()
        .add_systems(PostUpdate, replace_materials);
}

/// Runs when a model is spawned, also after its file changed, and when the replacements change.
fn replace_materials(
    changed: Query<(), Changed<ModelMaterials>>,
    mut removed: RemovedComponents<ModelMaterials>,
    spawned: Query<(), Added<MeshMaterial3d<StandardMaterial>>>,
    models: Query<&ModelMaterials>,
    parents: Query<&ChildOf>,
    parts: Query<(Entity, Part)>,
    mut commands: Commands,
) {
    let removed = removed.read().count() > 0;
    if changed.is_empty() && !removed && (models.is_empty() || spawned.is_empty()) {
        return;
    }
    for (entity, (name, material, original)) in &parts {
        let replacement = if models.is_empty() {
            None
        } else {
            material_name(name, material, original).and_then(|name| {
                parents
                    .iter_ancestors(entity)
                    .filter_map(|parent| models.get(parent).ok()?.0.get(&name))
                    .last()
            })
        };
        match (replacement, original) {
            (Some(new), _) if *new != material.0 => {
                let mut part = commands.entity(entity);
                part.try_insert(MeshMaterial3d(new.clone()));
                if original.is_none() {
                    part.try_insert(OriginalMaterial(material.0.clone()));
                }
            }
            (None, Some(original)) => {
                commands
                    .entity(entity)
                    .try_insert(MeshMaterial3d(original.0.clone()))
                    .try_remove::<OriginalMaterial>();
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replacements_follow_material_names_and_can_be_removed() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<StandardMaterial>();
        register(&mut app);
        let mut materials = app.world_mut().resource_mut::<Assets<StandardMaterial>>();
        let [old, other, new] = [0; 3].map(|_| materials.add(StandardMaterial::default()));
        let model = app.world_mut().spawn_empty().id();
        let part = |world: &mut World, name: &str, material: &Handle<StandardMaterial>| {
            let node = world.spawn(ChildOf(model)).id();
            let name = GltfMaterialName(name.into());
            let material = MeshMaterial3d(material.clone());
            world.spawn((ChildOf(node), name, material)).id()
        };
        let red = part(app.world_mut(), "Red", &old);
        let blue = part(app.world_mut(), "Blue", &other);
        let materials = ModelMaterials([("Red".to_owned(), new.clone())].into());
        app.world_mut().entity_mut(model).insert(materials);
        let read = |app: &mut App, entity| {
            app.update();
            let world = app.world();
            world
                .get::<MeshMaterial3d<StandardMaterial>>(entity)
                .unwrap()
                .0
                .clone()
        };
        assert_eq!(read(&mut app, red), new);
        assert_eq!(read(&mut app, blue), other);
        // A replacement on a scene that contains the model comes first.
        let outer = ModelMaterials([("Red".to_owned(), other.clone())].into());
        let scene = app.world_mut().spawn(outer).add_child(model).id();
        assert_eq!(read(&mut app, red), other);
        app.world_mut().entity_mut(scene).remove::<ModelMaterials>();
        assert_eq!(read(&mut app, red), new);
        // The model was exported again: its parts are new entities.
        let again = part(app.world_mut(), "Red", &old);
        assert_eq!(read(&mut app, again), new);
        app.world_mut().entity_mut(model).remove::<ModelMaterials>();
        assert_eq!(read(&mut app, red), old);
        assert_eq!(read(&mut app, again), old);
    }
}
