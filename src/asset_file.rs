//! The asset file that is open in the Inspector: its values, its own undo history and saving.
//!
//! Every finished change is written to the file, so there is no unsaved state to lose.

use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{AssetPath, UntypedHandle},
    prelude::*,
};
use bevy_editor_runtime::asset_file::{AssetFile, Watch};

use crate::{
    editing::EditorOnly,
    scene_edit::{FieldChange, FieldPreview, SceneField},
};

const HISTORY_LIMIT: usize = 100;

/// The file being edited. The entity also has the `AssetDraft` with the values, whose fields are
/// edited like those of a scene component.
#[derive(Component)]
pub(crate) struct OpenAsset {
    pub asset: AssetPath<'static>,
    pub kind: AssetFile,
    handle: UntypedHandle,
    file: PathBuf,
    /// The file as last read or written, to notice changes made by other programs.
    saved: Vec<u8>,
    undo: Vec<FieldChange>,
    redo: Vec<FieldChange>,
}

/// Opens a loaded asset for editing and closes the one that was open.
pub(crate) fn open(
    world: &mut World,
    kind: AssetFile,
    asset: AssetPath<'static>,
    handle: UntypedHandle,
    file: PathBuf,
) -> Result<Entity, String> {
    close(world);
    let saved = fs::read(&file).map_err(|error| error.to_string())?;
    let value = (kind.copy)(world, handle.id()).ok_or("The asset is not loaded")?;
    let set_draft = kind.set_draft;
    let open = OpenAsset {
        asset,
        kind,
        handle,
        file,
        saved,
        undo: Vec::new(),
        redo: Vec::new(),
    };
    let entity = world.spawn((EditorOnly, open)).id();
    set_draft(world, entity, value);
    Ok(entity)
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
        .query_filtered::<Entity, With<OpenAsset>>()
        .iter(world)
        .next()
}

pub(crate) fn is_draft(world: &World, entity: Entity) -> bool {
    world.get::<OpenAsset>(entity).is_some()
}

/// The values of the open asset.
pub(crate) fn draft(world: &World, entity: Entity) -> Option<&dyn Reflect> {
    (world.get::<OpenAsset>(entity)?.kind.draft)(world, entity)
}

/// Whether the field is a texture that holds numbers instead of colors.
pub(crate) fn is_data_texture(world: &World, field: &SceneField) -> bool {
    world
        .get::<OpenAsset>(field.entity)
        .and_then(|open| open.kind.is_data_texture)
        .is_some_and(|is_data| is_data(field.path.rsplit('.').next().unwrap_or_default()))
}

/// Adds a finished change to the asset's history and saves the file.
pub(crate) fn record(world: &mut World, change: FieldChange) {
    let entity = change.entity();
    if let Some(mut file) = world.get_mut::<OpenAsset>(entity) {
        file.redo.clear();
        file.undo.push(change);
        if file.undo.len() > HISTORY_LIMIT {
            file.undo.remove(0);
        }
    }
    save(world, entity);
}

/// Undoes or redoes a change of the open asset. Returns `false` if no asset is open.
pub(crate) fn step(world: &mut World, redo: bool) -> bool {
    let Some(entity) = current(world) else {
        return false;
    };
    let Some(mut file) = world.get_mut::<OpenAsset>(entity) else {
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
    if let Some(mut file) = world.get_mut::<OpenAsset>(entity) {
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
        crate::dialog::message(world, "Could not save the asset", error);
    }
}

fn try_save(world: &mut World, entity: Entity) -> Result<(), String> {
    let (Some(draft), Some(file)) = (draft(world, entity), world.get::<OpenAsset>(entity)) else {
        return Ok(());
    };
    let text = file
        .kind
        .encode(&world.resource::<AppTypeRegistry>().read(), draft)?;
    if text.as_bytes() == file.saved {
        return Ok(());
    }
    if fs::read(&file.file).map_err(|error| error.to_string())? != file.saved {
        return Err("Another program changed the file. The editor will load its values.".into());
    }
    write(&file.file, &text, true).map_err(|error| error.to_string())?;
    if let Some(mut file) = world.get_mut::<OpenAsset>(entity) {
        file.saved = text.into_bytes();
    }
    Ok(())
}

fn write(path: &Path, text: &str, replace: bool) -> std::io::Result<()> {
    let folder = path
        .parent()
        .ok_or_else(|| std::io::Error::other("Missing asset folder"))?;
    let mut file = tempfile::Builder::new()
        .prefix(".bevy-editor-asset-")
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

/// Creates an asset file. An existing file is not replaced.
pub(crate) fn create(
    world: &World,
    kind: &AssetFile,
    path: &Path,
    asset: &dyn Reflect,
) -> Result<(), String> {
    let text = kind.encode(&world.resource::<AppTypeRegistry>().read(), asset)?;
    write(path, &text, false).map_err(|error| error.to_string())
}

/// Writes new values to the file of an asset.
pub(crate) fn replace(
    world: &World,
    path: &AssetPath<'_>,
    asset: &dyn Reflect,
) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let kind = registry
        .get_type_data::<AssetFile>(asset.as_any().type_id())
        .ok_or("This type has no file format.")?;
    let file = crate::scene_instance::scene_asset_file(world, path)
        .ok_or_else(|| format!("{path} is not a file of the project."))?;
    let text = kind.encode(&registry, asset)?;
    write(&file, &text, true).map_err(|error| error.to_string())
}

fn apply(world: &mut World, entity: Entity) {
    if let Some(open) = world.get::<OpenAsset>(entity) {
        let (kind, id) = (open.kind.clone(), open.handle.id());
        kind.apply_draft(world, entity, id);
    }
}

/// Whether the values were changed after the asset was opened, since this system last ran.
fn is_edited(world: &World, entity: Entity, draft_type: std::any::TypeId) -> bool {
    let ticks = world
        .components()
        .get_id(draft_type)
        .and_then(|id| world.entity(entity).get_change_ticks_by_id(id));
    let (last, this) = (world.last_change_tick(), world.read_change_tick());
    ticks.is_some_and(|ticks| ticks.is_changed(last, this) && !ticks.is_added(last, this))
}

/// Shows changes in the viewports at once, and picks up changes made to the file elsewhere.
pub(crate) fn sync(
    world: &mut World,
    drafts: &mut QueryState<(Entity, &OpenAsset)>,
    mut watched: Local<Option<(Entity, Watch)>>,
) {
    let Ok((entity, open)) = drafts.single(world) else {
        *watched = None;
        return;
    };
    let (kind, handle) = (open.kind.clone(), open.handle.clone());
    if watched
        .as_ref()
        .is_none_or(|(watched, _)| *watched != entity)
    {
        *watched = Some((entity, (kind.watch)(handle.id())));
    }
    let modified = watched.as_mut().is_some_and(|(_, watch)| watch(world));
    if is_edited(world, entity, kind.draft_type) {
        apply(world, entity);
    }
    if !modified {
        return;
    }
    let Some(open) = world.get::<OpenAsset>(entity) else {
        return;
    };
    let Ok(bytes) = fs::read(&open.file) else {
        return;
    };
    let registry = world.resource::<AppTypeRegistry>().clone();
    if bytes == open.saved {
        // A reload of our own file, or the event of our own change. The first can bring back
        // values that were replaced since.
        let shown = (kind.copy)(world, handle.id());
        let encode = |value: &dyn Reflect| kind.encode(&registry.read(), value).ok();
        let differs = shown
            .is_some_and(|shown| encode(shown.as_ref()) != draft(world, entity).and_then(encode));
        if differs {
            apply(world, entity);
        }
        return;
    }
    let server = world.resource::<AssetServer>().clone();
    let loaded = kind.load(&registry.read(), &bytes, &mut &server);
    if let Ok(value) = loaded {
        world.remove_resource::<FieldPreview>();
        (kind.set_draft)(world, entity, value);
        if let Some(mut open) = world.get_mut::<OpenAsset>(entity) {
            open.saved = bytes;
            open.undo.clear();
            open.redo.clear();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::any::TypeId;

    use bevy_editor_runtime::project::PROJECT_ASSET_SOURCE;

    use bevy_editor_runtime::{AssetFileExt, asset_file::AssetDraft};

    use super::*;
    use crate::{editing::Selection, scene_edit::step_history, scene_file::SceneDocuments};

    fn app(folder: &Path) -> App {
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, folder);
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>()
            .init_resource::<SceneDocuments>()
            .init_resource::<Selection>()
            .add_systems(Update, sync);
        bevy_editor_runtime::material::register(&mut app);
        app
    }

    fn kind(world: &World, name: &str) -> AssetFile {
        let registry = world.resource::<AppTypeRegistry>().read();
        AssetFile::find(&registry, Path::new(name)).unwrap()
    }

    fn field(entity: Entity, path: &str) -> SceneField {
        SceneField {
            entity,
            component: TypeId::of::<AssetDraft<StandardMaterial>>(),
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
        let kind = kind(world, "stone.mat.ron");
        create(world, &kind, &file, &StandardMaterial::default()).unwrap();
        assert!(create(world, &kind, &file, &StandardMaterial::default()).is_err());
        let empty = fs::read_to_string(&file).unwrap();
        let handle = world
            .resource_mut::<Assets<StandardMaterial>>()
            .add(StandardMaterial::default());
        let asset = AssetPath::from("stone.mat.ron").with_source(PROJECT_ASSET_SOURCE);
        let draft = open(world, kind, asset, handle.clone().untyped(), file.clone()).unwrap();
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
            let draft = &world.get::<AssetDraft<StandardMaterial>>(draft).unwrap().0;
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
        assert_eq!(
            world
                .get::<AssetDraft<StandardMaterial>>(draft)
                .unwrap()
                .0
                .metallic,
            0.25
        );
        close(world);
        assert!(!step(world, false));
    }

    #[derive(Asset, Reflect, Default)]
    struct Weapon {
        damage: f32,
        effects: Vec<String>,
        next: Option<Handle<Weapon>>,
    }

    #[test]
    fn assets_of_the_game_are_edited_like_materials() {
        let folder = tempfile::tempdir().unwrap();
        fs::create_dir(folder.path().join("assets")).unwrap();
        let file = folder.path().join("assets/axe.weapon.ron");
        let mut app = app(folder.path());
        app.register_asset_file::<Weapon>("weapon.ron");
        let world = app.world_mut();
        let kind = kind(world, "axe.weapon.ron");
        create(world, &kind, &file, (kind.default)().as_ref()).unwrap();
        let handle = world
            .resource_mut::<Assets<Weapon>>()
            .add(Weapon::default());
        let asset = AssetPath::from("axe.weapon.ron").with_source(PROJECT_ASSET_SOURCE);
        let draft_type = kind.draft_type;
        let draft = open(world, kind, asset, handle.clone().untyped(), file.clone()).unwrap();
        app.update();
        let field = |path: &str| SceneField {
            entity: draft,
            component: draft_type,
            path: format!(".0.{path}"),
            map_keys: Vec::new(),
        };
        let world = app.world_mut();
        field("damage").edit(world, Entity::PLACEHOLDER, true, |target| {
            *target.try_downcast_mut::<f32>().unwrap() = 4.0;
        });
        field("effects").edit(world, Entity::PLACEHOLDER, true, |target| {
            let effects = target.try_downcast_mut::<Vec<String>>().unwrap();
            effects.push("burn".into());
        });
        let next = Some("project://bow.weapon.ron".into());
        field("next").assign_asset(world, Entity::PLACEHOLDER, &[], next);
        app.update();
        let weapon = app.world().resource::<Assets<Weapon>>().get(&handle);
        let weapon = weapon.unwrap();
        assert_eq!((weapon.damage, weapon.effects.len()), (4.0, 1));
        assert!(weapon.next.is_some());
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.contains("project://bow.weapon.ron") && text.contains("\"burn\""));

        for _ in 0..3 {
            step_history(app.world_mut(), false);
        }
        app.update();
        let weapon = app.world().resource::<Assets<Weapon>>().get(&handle);
        assert_eq!(weapon.unwrap().damage, 0.0);
        let text = fs::read_to_string(&file).unwrap();
        assert_eq!(text, "// bevy_editor_asset_version 1\n(\n)\n");
    }
}
