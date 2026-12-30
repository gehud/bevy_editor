//! Assigning materials to objects of the scene.

use bevy::{asset::AssetPath, prelude::*};
use bevy_editor_runtime::{ModelMaterials, model_materials::material_name};

use crate::{
    editing::Selection,
    scene_edit::{SceneField, set_component},
    scene_instance::InstanceMember,
};

/// Gives a material to an object of the scene. For a part of a model, the model remembers the
/// replacement by the name the material has in the model file.
pub(crate) fn assign(
    world: &mut World,
    entity: Entity,
    path: AssetPath<'static>,
) -> Result<(), &'static str> {
    let member = world.get::<InstanceMember>(entity).copied();
    let model = member.map_or(entity, |member| member.root);
    if world.get::<WorldAssetRoot>(entity).is_some() {
        return assign_to_model(world, entity, None, path);
    }
    if world.get::<WorldAssetRoot>(model).is_some() {
        return assign_to_model(world, model, Some(entity), path);
    }
    if member.is_some_and(|member| member.source.is_none()) {
        return Err(
            "The object is in a scene inside the linked scene. Open that one to change it.",
        );
    }
    if world
        .get::<MeshMaterial3d<StandardMaterial>>(entity)
        .is_none()
    {
        return Err("The object has no mesh with a standard material.");
    }
    world.resource_mut::<Selection>().select(entity);
    let field = SceneField {
        entity,
        component: std::any::TypeId::of::<MeshMaterial3d<StandardMaterial>>(),
        path: ".0".into(),
        map_keys: Vec::new(),
    };
    field.assign_asset(world, Entity::PLACEHOLDER, &[], Some(path));
    Ok(())
}

/// Replaces the material of one part of a model, or of all parts.
fn assign_to_model(
    world: &mut World,
    model: Entity,
    part: Option<Entity>,
    path: AssetPath<'static>,
) -> Result<(), &'static str> {
    let parts = match part {
        Some(part) => vec![part],
        None => world
            .query::<(Entity, &InstanceMember)>()
            .iter(world)
            .filter(|(_, member)| member.root == model)
            .map(|(entity, _)| entity)
            .collect(),
    };
    let names: Vec<_> = parts
        .into_iter()
        .filter_map(|part| {
            let material = world.get::<MeshMaterial3d<StandardMaterial>>(part)?;
            material_name(world.get(part), material, world.get(part))
        })
        .collect();
    if names.is_empty() {
        return Err("The model has no material here.");
    }
    // The contents of a linked scene are not saved here, but its root is.
    let mut model = model;
    while let Some(member) = world.get::<InstanceMember>(model) {
        model = member.root;
    }
    let handle: Handle<StandardMaterial> = world.resource::<AssetServer>().load(path);
    let mut materials = world
        .get::<ModelMaterials>(model)
        .cloned()
        .unwrap_or_default();
    for name in names {
        materials.0.insert(name, handle.clone());
    }
    world.resource_mut::<Selection>().select(model);
    set_component(world, model, &materials);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{fs, path::Path};

    use super::*;
    use crate::{scene_edit::step_history, scene_file::SceneDocuments};

    fn app(folder: &Path) -> App {
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, folder);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>()
            .register_type::<MeshMaterial3d<StandardMaterial>>()
            .register_type::<ModelMaterials>()
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>();
        app
    }

    #[test]
    fn a_material_dropped_on_a_part_of_a_model_is_kept_by_name() {
        let folder = tempfile::tempdir().unwrap();
        let mut app = app(folder.path());
        let world = app.world_mut();
        let model = world
            .spawn((Transform::default(), WorldAssetRoot::default()))
            .id();
        let part = world
            .spawn((
                Transform::default(),
                InstanceMember {
                    root: model,
                    source: None,
                },
                bevy::gltf::GltfMaterialName("Scales".into()),
                MeshMaterial3d::<StandardMaterial>::default(),
            ))
            .id();
        let path = || AssetPath::from("project://gold.mat.ron");
        assign(world, part, path()).unwrap();
        let materials = world.get::<ModelMaterials>(model).unwrap();
        assert_eq!(materials.0["Scales"].path(), Some(&path()));
        assert_eq!(world.resource::<Selection>().primary(), Some(model));
        step_history(world, false);
        assert!(world.get::<ModelMaterials>(model).is_none());

        let object = world
            .spawn((
                Transform::default(),
                MeshMaterial3d::<StandardMaterial>::default(),
            ))
            .id();
        assign(world, object, path()).unwrap();
        let material = |world: &World| {
            let material = world.get::<MeshMaterial3d<StandardMaterial>>(object);
            material.unwrap().0.path().cloned()
        };
        assert_eq!(material(world), Some(path()));
        step_history(world, false);
        assert_eq!(material(world), None);
        let empty = world.spawn(Transform::default()).id();
        assert!(assign(world, empty, path()).is_err());
    }

    #[test]
    fn objects_in_linked_scenes_keep_their_new_material() {
        use crate::{
            ProjectRoot,
            project_assets::AssetChangeContext,
            scene_file::{SceneDocuments, close_tab, save_tab, try_open_tab},
            scene_instance::{InstanceOverrides, SceneAsset},
        };

        fn child(app: &mut App) -> Entity {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            loop {
                app.update();
                let world = app.world_mut();
                let mut members = world.query_filtered::<Entity, With<InstanceMember>>();
                if let Some(entity) = members.iter(world).next() {
                    app.update();
                    return entity;
                }
                assert!(
                    std::time::Instant::now() < deadline,
                    "the link did not load"
                );
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
        fn material(app: &mut App, entity: Entity) -> Option<String> {
            app.update();
            let material = app
                .world()
                .get::<MeshMaterial3d<StandardMaterial>>(entity)?;
            Some(material.0.path()?.to_string())
        }
        fn close_all(world: &mut World) {
            let tabs = &world.resource::<SceneDocuments>().tabs;
            for id in tabs.iter().map(|tab| tab.id).collect::<Vec<_>>() {
                close_tab(world, id);
            }
        }

        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().canonicalize().unwrap();
        let assets = root.join("assets");
        fs::create_dir_all(&assets).unwrap();
        for name in ["old.mat.ron", "gold.mat.ron"] {
            fs::write(assets.join(name), "(metallic: 0.5)").unwrap();
        }
        let mut app = app(&root);
        app.add_plugins((
            bevy::world_serialization::WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ))
        .insert_resource(ProjectRoot(root.clone()));
        let world = app.world_mut();
        let old = world
            .resource::<AssetServer>()
            .load("project://old.mat.ron");
        world.spawn((
            Name::new("Crate"),
            Transform::default(),
            MeshMaterial3d::<StandardMaterial>(old),
        ));
        save_tab(world, &assets.join("crate.scn.ron")).unwrap();
        close_all(world);
        SceneAsset::Dynamic("project://crate.scn.ron".into())
            .instantiate(world, None, Vec3::ZERO)
            .unwrap();

        let object = child(&mut app);
        assert_eq!(
            material(&mut app, object).as_deref(),
            Some("project://old.mat.ron")
        );
        assign(app.world_mut(), object, "project://gold.mat.ron".into()).unwrap();
        let gold = Some("project://gold.mat.ron");
        assert_eq!(material(&mut app, object).as_deref(), gold);
        step_history(app.world_mut(), false);
        assert_ne!(material(&mut app, object).as_deref(), gold);
        step_history(app.world_mut(), true);
        assert_eq!(material(&mut app, object).as_deref(), gold);

        let world = app.world_mut();
        let level = assets.join("level.scn.ron");
        save_tab(world, &level).unwrap();
        let change = AssetChangeContext::capture(world)
            .unwrap()
            .prepare(&[("gold.mat.ron".into(), Some("brass.mat.ron".into()))])
            .unwrap();
        assert_eq!(change.documents, std::slice::from_ref(&level));
        change.commit(world).unwrap();
        close_all(world);
        try_open_tab(world, &level).unwrap();
        let object = child(&mut app);
        assert_eq!(
            material(&mut app, object).as_deref(),
            Some("project://brass.mat.ron")
        );
        let world = app.world_mut();
        let mut overrides = world.query::<&InstanceOverrides>();
        assert_eq!(
            overrides
                .iter(world)
                .map(|data| data.0.len())
                .sum::<usize>(),
            1
        );

        fs::remove_file(assets.join("brass.mat.ron")).unwrap();
        let (_, found) = bevy_editor_runtime::check::check_scenes(world, &root).unwrap();
        let problems: Vec<_> = found.iter().flat_map(|scene| &scene.problems).collect();
        assert_eq!(problems, ["Missing asset project://brass.mat.ron"]);
    }
}
