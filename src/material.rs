//! The material file that is open in the Inspector: its values, its own undo history and saving.
//!
//! Every finished change is written to the file, so there is no unsaved state to lose.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use bevy::{asset::AssetPath, prelude::*};
use bevy_editor_runtime::{
    ModelMaterials,
    material::{self, load_with, update_culling},
    model_materials::material_name,
};

use crate::{
    editing::{EditorOnly, Selection},
    scene_edit::{FieldChange, FieldPreview, SceneField, set_component},
    scene_instance::InstanceMember,
};

const HISTORY_LIMIT: usize = 100;

/// The values shown in the Inspector. Fields are edited like those of a scene component.
#[derive(Component, Reflect)]
#[reflect(Component, from_reflect = false)]
pub(crate) struct MaterialDraft(pub StandardMaterial);

#[derive(Component)]
pub(crate) struct MaterialFile {
    pub asset: AssetPath<'static>,
    handle: Handle<StandardMaterial>,
    file: PathBuf,
    /// The file as last read or written, to notice changes made by other programs.
    saved: Vec<u8>,
    undo: Vec<FieldChange>,
    redo: Vec<FieldChange>,
}

/// Opens a loaded material for editing and closes the one that was open.
pub(crate) fn open(
    world: &mut World,
    asset: AssetPath<'static>,
    handle: Handle<StandardMaterial>,
    file: PathBuf,
) -> Result<Entity, String> {
    close(world);
    let saved = fs::read(&file).map_err(|error| error.to_string())?;
    let material = world
        .resource::<Assets<StandardMaterial>>()
        .get(&handle)
        .ok_or("The material is not loaded")?
        .clone();
    let file = MaterialFile {
        asset,
        handle,
        file,
        saved,
        undo: Vec::new(),
        redo: Vec::new(),
    };
    Ok(world
        .spawn((EditorOnly, MaterialDraft(material), file))
        .id())
}

pub(crate) fn close(world: &mut World) {
    if let Some(draft) = current(world) {
        FieldPreview::cancel(world);
        // Put the values back into the asset if a drag was canceled.
        apply(world, draft);
        world.despawn(draft);
    }
}

pub(crate) fn current(world: &mut World) -> Option<Entity> {
    world
        .query_filtered::<Entity, With<MaterialDraft>>()
        .iter(world)
        .next()
}

pub(crate) fn is_draft(world: &World, entity: Entity) -> bool {
    world.get::<MaterialDraft>(entity).is_some()
}

/// Whether the field is a texture that holds numbers instead of colors.
pub(crate) fn is_data_texture(world: &World, field: &SceneField) -> bool {
    is_draft(world, field.entity)
        && !material::is_color_texture(field.path.rsplit('.').next().unwrap_or_default())
}

/// Adds a finished change to the material's history and saves the file.
pub(crate) fn record(world: &mut World, change: FieldChange) {
    let entity = change.entity();
    if let Some(mut file) = world.get_mut::<MaterialFile>(entity) {
        file.redo.clear();
        file.undo.push(change);
        if file.undo.len() > HISTORY_LIMIT {
            file.undo.remove(0);
        }
    }
    save(world, entity);
}

/// Undoes or redoes a change of the open material. Returns `false` if no material is open.
pub(crate) fn step(world: &mut World, redo: bool) -> bool {
    let Some(entity) = current(world) else {
        return false;
    };
    let Some(mut file) = world.get_mut::<MaterialFile>(entity) else {
        return false;
    };
    let change = if redo {
        file.redo.pop()
    } else {
        file.undo.pop()
    };
    let Some(change) = change else {
        return true;
    };
    let applied = change.apply(world, redo);
    if let Some(mut file) = world.get_mut::<MaterialFile>(entity) {
        // A change that cannot be applied stays where it was.
        if redo == applied {
            file.undo.push(change);
        } else {
            file.redo.push(change);
        }
    }
    if applied {
        save(world, entity);
    }
    true
}

fn save(world: &mut World, entity: Entity) {
    if let Err(error) = try_save(world, entity) {
        crate::dialog::message(world, "Could not save the material", error);
    }
}

fn try_save(world: &mut World, entity: Entity) -> Result<(), String> {
    let (Some(draft), Some(file)) = (
        world.get::<MaterialDraft>(entity),
        world.get::<MaterialFile>(entity),
    ) else {
        return Ok(());
    };
    let text = material::encode(&world.resource::<AppTypeRegistry>().read(), &draft.0)?;
    if text.as_bytes() == file.saved {
        return Ok(());
    }
    if fs::read(&file.file).map_err(|error| error.to_string())? != file.saved {
        return Err("Another program changed the file. The editor will load its values.".into());
    }
    write(&file.file, &text, true).map_err(|error| error.to_string())?;
    if let Some(mut file) = world.get_mut::<MaterialFile>(entity) {
        file.saved = text.into_bytes();
    }
    Ok(())
}

fn write(path: &Path, text: &str, replace: bool) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing asset folder"))?;
    let mut file = tempfile::Builder::new()
        .prefix(".bevy-editor-material-")
        .tempfile_in(folder)?;
    file.write_all(text.as_bytes())?;
    file.as_file().sync_all()?;
    if replace {
        file.persist(path)?;
    } else {
        file.persist_noclobber(path)?;
    }
    Ok(())
}

/// Creates a material file. An existing file is not replaced.
pub(crate) fn create(
    world: &World,
    path: &Path,
    material: &StandardMaterial,
) -> Result<(), String> {
    let text = material::encode(&world.resource::<AppTypeRegistry>().read(), material)?;
    write(path, &text, false).map_err(|error| error.to_string())
}

/// Gives a material to an object of the scene. For a part of a model, the model remembers the
/// replacement by the name the material has in the model file.
pub(crate) fn assign(
    world: &mut World,
    entity: Entity,
    path: AssetPath<'static>,
) -> Result<(), &'static str> {
    let member = world.get::<InstanceMember>(entity).copied();
    let model = member.map_or(entity, |member| member.root);
    if world.get::<WorldAssetRoot>(model).is_some() {
        if world.get::<InstanceMember>(model).is_some() {
            return Err("The model is part of a linked scene. Open that scene to change it.");
        }
        return assign_to_model(world, model, member.map(|_| entity), path);
    }
    if member.is_some() {
        return Err("The object is part of a linked scene. Open that scene to change it.");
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

fn apply(world: &mut World, entity: Entity) {
    let (Some(draft), Some(file)) = (
        world.get::<MaterialDraft>(entity),
        world.get::<MaterialFile>(entity),
    ) else {
        return;
    };
    let mut material = draft.0.clone();
    update_culling(&mut material);
    let id = file.handle.id();
    if let Some(mut asset) = world.resource_mut::<Assets<StandardMaterial>>().get_mut(id) {
        *asset = material;
    }
}

/// Shows changes in the viewports at once, and picks up changes made to the file elsewhere.
pub(crate) fn sync(
    world: &mut World,
    drafts: &mut QueryState<(Entity, Ref<MaterialDraft>, &MaterialFile)>,
    events: &mut bevy::ecs::system::SystemState<MessageReader<AssetEvent<StandardMaterial>>>,
) {
    let modified: Vec<_> = events
        .get_mut(world)
        .map(|mut events| {
            events
                .read()
                .filter_map(|event| match event {
                    AssetEvent::Modified { id } => Some(*id),
                    _ => None,
                })
                .collect()
        })
        .unwrap_or_default();
    let edited = drafts
        .iter(world)
        .find(|(_, draft, _)| draft.is_changed() && !draft.is_added())
        .map(|(entity, ..)| entity);
    if let Some(entity) = edited {
        apply(world, entity);
    }
    let Ok((entity, draft, file)) = drafts.single(world) else {
        return;
    };
    if !modified.contains(&file.handle.id()) {
        return;
    }
    let Ok(bytes) = fs::read(&file.file) else {
        return;
    };
    let registry = world.resource::<AppTypeRegistry>().clone();
    if bytes == file.saved {
        // A reload of our own file, or the event of our own change. The first can bring back
        // values that were replaced since.
        let shown = world
            .resource::<Assets<StandardMaterial>>()
            .get(&file.handle);
        let registry = registry.read();
        if shown.is_some_and(|shown| {
            material::encode(&registry, shown).ok() != material::encode(&registry, &draft.0).ok()
        }) {
            apply(world, entity);
        }
        return;
    }
    let server = world.resource::<AssetServer>().clone();
    let loaded = load_with(&registry.read(), &bytes, |field, path| {
        load_texture(&server, field, path)
    });
    if let Ok(material) = loaded {
        world.remove_resource::<FieldPreview>();
        let mut entity = world.entity_mut(entity);
        entity.get_mut::<MaterialDraft>().unwrap().0 = material;
        let mut file = entity.get_mut::<MaterialFile>().unwrap();
        file.saved = bytes;
        file.undo.clear();
        file.redo.clear();
    }
}

fn load_texture(server: &AssetServer, field: &str, path: AssetPath<'static>) -> Handle<Image> {
    if material::is_color_texture(field) {
        server.load(path)
    } else {
        server
            .load_builder()
            .with_settings(material::linear)
            .load(path)
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use bevy_editor_runtime::project::PROJECT_ASSET_SOURCE;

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
            .register_type::<MaterialDraft>()
            .register_type::<MeshMaterial3d<StandardMaterial>>()
            .register_type::<ModelMaterials>()
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>()
            .add_systems(Update, sync);
        app
    }

    fn field(entity: Entity, path: &str) -> SceneField {
        SceneField {
            entity,
            component: TypeId::of::<MaterialDraft>(),
            path: format!(".0.{path}"),
            map_keys: Vec::new(),
        }
    }

    #[test]
    fn edits_are_shown_saved_and_undone_apart_from_the_scene() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("assets")).unwrap();
        let file = folder.path().join("assets/stone.mat.ron");
        let mut app = app(folder.path());
        let world = app.world_mut();
        create(world, &file, &StandardMaterial::default()).unwrap();
        assert!(create(world, &file, &StandardMaterial::default()).is_err());
        let empty = fs::read_to_string(&file).unwrap();
        let handle = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let asset = AssetPath::from("stone.mat.ron").with_source(PROJECT_ASSET_SOURCE);
        let draft = open(world, asset, handle.clone(), file.clone()).unwrap();
        app.update();

        let world = app.world_mut();
        let set = |world: &mut World, value: f32, last: bool| {
            field(draft, "metallic").edit(world, Entity::PLACEHOLDER, last, |target| {
                *target.try_downcast_mut::<f32>().unwrap() = value;
            });
        };
        let shown = |app: &mut App| {
            app.update();
            let materials = app.world().resource::<Assets<StandardMaterial>>();
            materials.get(&handle).unwrap().metallic
        };
        // A drag shows its value, and only its end is saved.
        set(world, 0.5, false);
        assert_eq!(shown(&mut app), 0.5);
        assert_eq!(fs::read_to_string(&file).unwrap(), empty);
        set(app.world_mut(), 0.75, true);
        assert_eq!(shown(&mut app), 0.75);
        assert!(
            fs::read_to_string(&file)
                .unwrap()
                .contains("metallic: 0.75")
        );
        step_history(app.world_mut(), false);
        assert_eq!(shown(&mut app), 0.0);
        assert_eq!(fs::read_to_string(&file).unwrap(), empty);
        step_history(app.world_mut(), true);
        assert_eq!(shown(&mut app), 0.75);

        // An empty texture slot takes a texture, and can be emptied again.
        let texture = |world: &World| {
            let draft = &world.get::<MaterialDraft>(draft).unwrap().0;
            draft.normal_map_texture.clone()
        };
        let slot = || field(draft, "normal_map_texture");
        let world = app.world_mut();
        assert!(is_data_texture(world, &slot()));
        assert!(!is_data_texture(world, &field(draft, "base_color_texture")));
        slot().assign_asset(
            world,
            Entity::PLACEHOLDER,
            &[],
            Some("project://n.png".into()),
        );
        assert!(texture(world).is_some());
        assert!(fs::read_to_string(&file).unwrap().contains("n.png"));
        slot().assign_asset(world, Entity::PLACEHOLDER, &[], None);
        assert!(texture(world).is_none());

        // Another program changes the file, and the asset server loads it again.
        fs::write(&file, "(metallic: 0.25)").unwrap();
        set(world, 1.0, true);
        assert_eq!(fs::read_to_string(&file).unwrap(), "(metallic: 0.25)");
        app.world_mut()
            .resource_mut::<Assets<StandardMaterial>>()
            .get_mut(&handle)
            .unwrap()
            .into_inner()
            .metallic = 0.25;
        app.update();
        app.update();
        assert_eq!(shown(&mut app), 0.25);
        let world = app.world_mut();
        assert_eq!(world.get::<MaterialDraft>(draft).unwrap().0.metallic, 0.25);
        close(world);
        assert!(!step(world, false));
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
}
