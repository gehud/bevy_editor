//! Creating material files and editing the selected one.

use bevy::{asset::AssetPath, prelude::*, ui_widgets::Activate};
use bevy_editor_runtime::material::{EXTENSION, is_material};

use super::{
    FieldCx, FieldShape, collect_field_shapes,
    import::{AssetSelection, project_assets_folder, show_asset, wrapped_label},
    struct_fields,
};
use crate::{
    material::{self, MaterialDraft, MaterialFile},
    project::PROJECT_ASSET_SOURCE,
    ui::style::ink,
};

/// Holds the fields of a material file.
#[derive(Component, Clone)]
pub(in crate::ui) struct MaterialBody(AssetPath<'static>);

pub(super) fn is_editable(path: &AssetPath) -> bool {
    path.source().as_str() == Some(PROJECT_ASSET_SOURCE)
        && path.label().is_none()
        && is_material(path.path())
}

pub(super) fn content(path: &AssetPath<'static>) -> impl Scene {
    let body = MaterialBody(path.clone());
    bsn! {
        body
        Node { flex_direction: FlexDirection::Column, row_gap: px(4), flex_shrink: 0.0 }
    }
}

/// Opens the shown material and builds its fields again when their structure changes.
pub(in crate::ui) fn sync_material_fields(
    world: &mut World,
    bodies: &mut QueryState<(Entity, &MaterialBody)>,
    mut shown: Local<Option<(Entity, Entity, Vec<FieldShape>)>>,
    mut loading: Local<Option<Handle<StandardMaterial>>>,
) {
    let body = bodies.iter(world).next();
    let Some((body, MaterialBody(path))) = body.map(|(e, body)| (e, body.clone())) else {
        *loading = None;
        if shown.take().is_some() || material::current(world).is_some() {
            material::close(world);
        }
        return;
    };
    let open = material::current(world).filter(|&draft| {
        world
            .get::<MaterialFile>(draft)
            .is_some_and(|file| file.asset == path)
    });
    let draft = match open {
        Some(draft) => draft,
        None => {
            let handle = world.resource::<AssetServer>().load(path.clone());
            *loading = Some(handle.clone());
            let file = crate::scene_instance::scene_asset_file(world, &path);
            let loaded = world
                .resource::<Assets<StandardMaterial>>()
                .contains(&handle);
            let Some(file) = file.filter(|_| loaded) else {
                return;
            };
            match material::open(world, path, handle, file) {
                Ok(draft) => draft,
                Err(error) => {
                    world.entity_mut(body).remove::<MaterialBody>();
                    return crate::dialog::message(world, "Could not open the material", error);
                }
            }
        }
    };
    let registry = world.resource::<AppTypeRegistry>().clone();
    let registry = registry.read();
    let Some(MaterialDraft(material)) = world.get::<MaterialDraft>(draft) else {
        return;
    };
    let mut shapes = Vec::new();
    collect_field_shapes(material, 0, &mut shapes, &registry);
    let current = (body, draft, shapes);
    if shown.as_ref() == Some(&current) {
        return;
    }
    let cx = FieldCx {
        entity: draft,
        component: std::any::TypeId::of::<MaterialDraft>(),
        editable: true,
        override_only: false,
        registry: &registry,
        selection: &[draft],
        map_keys: Vec::new(),
    };
    let mut fields = struct_fields(material, ".0", &cx, 0);
    fields.push(Box::new(wrapped_label(
        "Changes are saved at once. Undo works while the material is shown.",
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

pub(in crate::ui) fn new_material_button(_: On<Activate>, mut commands: Commands) {
    commands.queue(new_material);
}

pub(crate) fn new_material(world: &mut World) {
    create(world, StandardMaterial::default(), "New Material");
}

/// Makes a material file with the values of the selected material, such as one of a model.
pub(super) fn copy_material(
    _: On<Activate>,
    selection: Res<AssetSelection>,
    mut commands: Commands,
) {
    let Some(path) = selection.path().cloned() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let material = world
            .resource::<AssetServer>()
            .get_handle::<StandardMaterial>(&path)
            .and_then(|handle| {
                world
                    .resource::<Assets<StandardMaterial>>()
                    .get(&handle)
                    .cloned()
            });
        match material {
            Some(material) => create(world, material, "Material"),
            None => show(world, "The material has not loaded yet"),
        }
    });
}

fn show(world: &mut World, error: &str) {
    crate::dialog::message(world, "Could not create the material", error);
}

fn create(world: &mut World, material: StandardMaterial, name: &str) {
    use crate::project_assets::{asset_file, relative_to};
    let root = match project_assets_folder(world) {
        Ok(root) => root,
        Err(error) => return show(world, &error.to_string()),
    };
    let picker = rfd::AsyncFileDialog::new()
        .set_title("Create material")
        .set_directory(&root)
        .set_file_name(format!("{name}.{EXTENSION}"))
        .add_filter("Material", &[EXTENSION]);
    crate::dialog::save_file(world, picker, move |world, path| {
        let Some(path) = path else {
            return;
        };
        let result = (|| -> Result<_, String> {
            let relative = relative_to(&root, &path).map_err(|error| error.to_string())?;
            let file = asset_file(&root, &relative).map_err(|error| error.to_string())?;
            if !is_material(&file) {
                return Err(format!("Give the material a .{EXTENSION} extension"));
            }
            material::create(world, &file, &material)?;
            Ok(AssetPath::from_path_buf(relative).with_source(PROJECT_ASSET_SOURCE))
        })();
        match result {
            Ok(path) => show_asset(world, path),
            Err(error) => show(world, &error),
        }
    });
}
