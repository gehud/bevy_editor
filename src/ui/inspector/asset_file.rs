//! Creating asset files and editing the selected one.

use std::any::TypeId;

use bevy::{
    asset::{AssetPath, ReflectAsset, UntypedHandle},
    prelude::*,
    reflect::{TypeRegistration, TypeRegistry},
    ui_widgets::Activate,
};
use bevy_editor_runtime::asset_file::AssetFile;

use super::{
    FieldCx, FieldShape, collect_field_shapes,
    import::{place_for_new_files, wrapped_label},
    struct_fields,
    target::Target,
};
use crate::{
    asset_file::{self, OpenAsset},
    project::ProjectSettings,
    project_assets::RootPath,
    ui::{
        asset_browser::{Key, show_new},
        asset_files::new_place,
        picker,
        style::ink,
    },
};

/// Holds the fields of an asset file.
#[derive(Component, Clone)]
pub(in crate::ui) struct AssetFileBody(AssetPath<'static>);

/// The format of a file of the project that the Inspector can edit.
pub(super) fn editable(
    registry: &TypeRegistry,
    settings: Option<&ProjectSettings>,
    path: &AssetPath,
) -> Option<AssetFile> {
    let in_project = path.label().is_none() && RootPath::of(path, settings).is_some();
    AssetFile::find(registry, path.path()).filter(|_| in_project)
}

pub(super) fn content(path: &AssetPath<'static>) -> impl Scene {
    let body = AssetFileBody(path.clone());
    bsn! {
        body
        Node {
            flex_direction: FlexDirection::Column, row_gap: px(3), flex_shrink: 0.0,
            padding: UiRect::axes(px(10), px(8)),
        }
    }
}

/// Opens the shown asset and builds its fields again when their structure changes.
pub(in crate::ui) fn sync_asset_fields(
    world: &mut World,
    bodies: &mut QueryState<(Entity, &AssetFileBody)>,
    mut shown: Local<Option<(Entity, Entity, Vec<FieldShape>)>>,
    mut loading: Local<Option<UntypedHandle>>,
) {
    let body = bodies.iter(world).next();
    let Some((body, AssetFileBody(path))) = body.map(|(e, body)| (e, body.clone())) else {
        *loading = None;
        if shown.take().is_some() || asset_file::current(world).is_some() {
            asset_file::close(world);
        }
        return;
    };
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let open = asset_file::current(world).filter(|&draft| {
        world
            .get::<OpenAsset>(draft)
            .is_some_and(|open| open.asset == path)
    });
    let draft = match open {
        Some(draft) => draft,
        None => {
            let Some(kind) = editable(&registry, world.get_resource(), &path) else {
                return;
            };
            let server = world.resource::<AssetServer>();
            let handle = server
                .load_builder()
                .load_erased(kind.asset_type, path.clone());
            *loading = Some(handle.clone());
            let loaded = server.is_loaded(&handle);
            let file = crate::scene_instance::scene_asset_file(world, &path);
            let Some(file) = file.filter(|_| loaded) else {
                return;
            };
            match asset_file::open(world, kind, path, handle, file) {
                Ok(draft) => draft,
                Err(error) => {
                    world.entity_mut(body).remove::<AssetFileBody>();
                    return crate::dialog::message(world, "Could not open the asset", error);
                }
            }
        }
    };
    let (Some(value), Some(open)) = (
        asset_file::draft(world, draft),
        world.get::<OpenAsset>(draft),
    ) else {
        return;
    };
    let value = value.as_partial_reflect();
    let mut shapes = Vec::new();
    collect_field_shapes(value, 0, &mut shapes, &registry);
    let current = (body, draft, shapes);
    if shown.as_ref() == Some(&current) {
        return;
    }
    let extensions = world.resource::<crate::extensions::Extensions>();
    let cx = FieldCx {
        entity: draft,
        component: open.kind.draft_type,
        editable: true,
        override_only: false,
        registry: &registry,
        extensions,
        selection: &[draft],
        map_keys: Vec::new(),
        overrides: Vec::new(),
        indent: 0,
    };
    let mut fields = struct_fields(value, ".0", &cx, 0);
    fields.push(Box::new(wrapped_label(
        "Changes are saved at once. Undo works while the asset is shown.",
        ink::DIM,
    )));
    world
        .commands()
        .entity(body)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {fields} ] });
    world.flush();
    *shown = Some(current);
}

/// An asset type in the list of **New Asset…**.
pub(in crate::ui) struct AssetKind {
    engine: bool,
    pub name: &'static str,
    module: &'static str,
    /// Types that the project registered for reflection only have no file format.
    pub file: Option<AssetFile>,
}

fn is_engine_type(registration: &TypeRegistration) -> bool {
    let path = registration.type_info().type_path_table();
    path.crate_name()
        .is_none_or(|name| name.starts_with("bevy"))
}

/// The asset types to choose from: first those of the project, then those of the engine.
pub(in crate::ui) fn asset_kinds(registry: &TypeRegistry) -> Vec<AssetKind> {
    let mut kinds: Vec<_> = registry
        .iter()
        .filter_map(|registration| {
            let engine = is_engine_type(registration);
            let file = registration.data::<AssetFile>().cloned();
            if file.is_none() && (engine || registration.data::<ReflectAsset>().is_none()) {
                return None;
            }
            let path = registration.type_info().type_path_table();
            Some(AssetKind {
                engine,
                name: path.short_path(),
                module: path.module_path().unwrap_or_default(),
                file,
            })
        })
        .collect();
    kinds.sort_by_key(|kind| (kind.engine, kind.file.is_none(), kind.name, kind.module));
    kinds
}

pub(crate) fn new_asset(world: &mut World) {
    let kinds = asset_kinds(&world.resource::<AppTypeRegistry>().read());
    let items = kinds
        .iter()
        .map(|kind| match &kind.file {
            Some(_) => picker::Item::new(kind.name, kind.module),
            None => picker::Item::new(format!("{} (no file format)", kind.name), kind.module),
        })
        .collect();
    picker::open(world, "Create an asset", items, move |world, index| {
        let AssetKind { name, file, .. } = &kinds[index];
        let Some(file) = file else {
            return show(
                world,
                &format!(
                    "The project registers {name} without a file format. In its shared plugin, \
                     call register_asset_file::<{name}>(\"{}\") or use another \
                     extension.",
                    name.to_lowercase()
                ),
            );
        };
        create_asset(
            world,
            file,
            (file.default)().as_ref(),
            &format!("New {name}"),
        );
    });
}

/// Whether an asset that is not a file of its own can be copied to one, such as a material of a
/// model.
pub(super) fn can_copy(
    registry: &TypeRegistry,
    settings: Option<&ProjectSettings>,
    asset_type: TypeId,
    path: &AssetPath,
) -> bool {
    registry.get_type_data::<AssetFile>(asset_type).is_some()
        && editable(registry, settings, path).is_none()
}

/// Makes a file with the values of the selected asset.
pub(super) fn copy_asset(_: On<Activate>, target: Res<Target>, mut commands: Commands) {
    let Some(path) = target.asset.clone() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let found = {
            let registry = world.resource::<AppTypeRegistry>().read();
            world
                .resource::<AssetServer>()
                .get_handles_untyped(&path)
                .into_iter()
                .find_map(|handle| {
                    let file = registry.get_type_data::<AssetFile>(handle.type_id())?;
                    let name = registry.get_type_info(handle.type_id())?;
                    let value = (file.copy)(world, handle.id())?;
                    Some((file.clone(), value, name.type_path_table().short_path()))
                })
        };
        match found {
            Some((file, value, name)) => create_asset(world, &file, value.as_ref(), name),
            None => show(world, "The asset has not loaded yet"),
        }
    });
}

fn show(world: &mut World, error: &str) {
    crate::dialog::message(world, "Could not create the asset", error);
}

/// Creates a file in the open folder of the Assets panel, where the user can name it.
pub(in crate::ui) fn create_asset(
    world: &mut World,
    kind: &AssetFile,
    value: &dyn Reflect,
    name: &str,
) {
    let name = format!("{name}.{}", kind.extension);
    let result = new_place(world, &name)
        .map_err(|error| error.to_string())
        .and_then(|(place, file)| {
            asset_file::create(world, kind, &file, value)?;
            Ok(place)
        });
    match result {
        Ok(place) => show_new(world, Key::new(place, false)),
        Err(error) => show(world, &error),
    }
}

/// Whether the Inspector can edit this file.
pub(in crate::ui) fn is_asset_file(world: &World, path: &AssetPath) -> bool {
    let registry = world.resource::<AppTypeRegistry>().read();
    editable(&registry, world.get_resource::<ProjectSettings>(), path).is_some()
}

/// Asks for the name of a new asset file and goes on with its path.
pub(in crate::ui) fn new_file<T: Asset + Reflect>(
    world: &mut World,
    value: T,
    name: &str,
    then: impl FnOnce(&mut World, AssetPath<'static>) + Send + Sync + 'static,
) {
    let kind = {
        let registry = world.resource::<AppTypeRegistry>().read();
        registry
            .get_type_data::<AssetFile>(TypeId::of::<T>())
            .cloned()
    };
    if let Some(kind) = kind {
        create_then(world, kind, Box::new(value), name, then);
    }
}

fn create_then(
    world: &mut World,
    kind: AssetFile,
    value: Box<dyn Reflect>,
    name: &str,
    then: impl FnOnce(&mut World, AssetPath<'static>) + Send + Sync + 'static,
) {
    let (roots, folder) = match place_for_new_files(world) {
        Ok(place) => place,
        Err(error) => return show(world, &error.to_string()),
    };
    let picker = rfd::AsyncFileDialog::new()
        .set_title("Create asset")
        .set_directory(folder)
        .set_file_name(format!("{name}.{}", kind.extension))
        .add_filter(name, &[kind.extension]);
    crate::dialog::save_file(world, picker, move |world, path| {
        let Some(path) = path else {
            return;
        };
        let result = (|| -> Result<_, String> {
            let path = kind.with_extension(&path);
            let place = roots.locate(&path).map_err(|error| error.to_string())?;
            let file = roots.full(&place).map_err(|error| error.to_string())?;
            asset_file::create(world, &kind, &file, value.as_ref())?;
            Ok(place.asset())
        })();
        match result {
            Ok(path) => then(world, path),
            Err(error) => show(world, &error),
        }
    });
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::AssetFileExt;

    use super::*;

    #[derive(Asset, Reflect, Default)]
    #[type_path = "game"]
    struct Weapon {
        damage: f32,
    }

    #[derive(Asset, Reflect, Default)]
    #[type_path = "game"]
    struct Unsaved;

    #[test]
    fn asset_types_of_the_project_are_listed_first() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<StandardMaterial>()
            .register_asset_reflect::<Image>()
            .register_asset_reflect::<StandardMaterial>()
            .init_asset::<Unsaved>()
            .register_asset_reflect::<Unsaved>()
            .register_asset_file::<Weapon>("weapon");
        bevy_editor_runtime::material::register(&mut app);
        let kinds = asset_kinds(&app.world().resource::<AppTypeRegistry>().read());
        let names: Vec<_> = kinds
            .iter()
            .map(|kind| (kind.name, kind.file.is_some()))
            .collect();
        // Images are assets too, but nothing can write them.
        assert_eq!(
            names,
            [
                ("Weapon", true),
                ("Unsaved", false),
                ("StandardMaterial", true)
            ]
        );
    }
}
