//! An extension as other people write them, for version 0.1 of the API. It has to compile without
//! changes until the next version that may break extensions, see `docs/extensions.md`. Add new API to
//! a file of its own instead of changing this one.

use std::{fs, path::Path};

use bevy::{
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    ui_widgets::{Activate, Button, ValueChange},
};
use bevy_editor::{
    editing::Selection,
    extensions::{
        CommandPlace, EditorAppExt, FieldEditorContext, ImportError, ValueEditorContext,
        ViewportSlot, delete_scene_entities, edit_scene_field, extension_settings,
        move_scene_entities, one_undo_step, remove_scene_component, run_editor_command,
        selected_asset, set_extension_settings, set_scene_component, spawn_scene_entity,
        viewport_ray,
    },
};
use serde::{Deserialize, Serialize};

const SETTINGS: &str = "test-extension";

#[derive(Component, Reflect, Default, Clone, PartialEq, Debug)]
#[reflect(Component, Default)]
struct Speed {
    value: Percent,
}

#[derive(Reflect, Default, Clone, Copy, PartialEq, Debug)]
struct Percent(f32);

#[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
struct Settings {
    gravity: f32,
}

#[derive(Asset, TypePath)]
struct Level;

struct Extension;

impl Plugin for Extension {
    fn build(&self, app: &mut App) {
        app.register_type::<Speed>()
            .init_asset::<Level>()
            .register_editor_panel("test.panel", "Test", || bsn! { Node {} Text::new("Panel") })
            .register_editor_command("test.run", Some(KeyCode::KeyY), edit)
            .register_menu_command("test.menu", "Test", "Run", edit)
            .place_editor_command("test.run", CommandPlace::EntityMenu)
            .place_editor_command("test.run", CommandPlace::SceneMenu)
            .place_editor_command("test.run", CommandPlace::AssetMenu)
            .place_editor_command("test.run", CommandPlace::ViewportToolbar { icon: None })
            .register_field_editor::<Speed, _>(component_controls)
            .register_value_editor::<Percent, _>(value_controls)
            .register_asset_preview::<Level, _>(|_, path| {
                let text = path.to_string();
                bsn! { Node {} Text::new(text) }
            })
            .register_importer(&["level"], import)
            .register_settings_page(SETTINGS, "Test", |world| {
                let settings: Settings = extension_settings(world, SETTINGS);
                let text = settings.gravity.to_string();
                bsn! {
                    Button
                    TabIndex(0)
                    on(save_settings)
                    Children [ Node {} Text::new(text) ]
                }
            })
            .register_viewport_tool("test.tool", |viewport| {
                let slot = ViewportSlot(viewport);
                let text = slot.0.to_string();
                vec![Box::new(bsn! { Node {} Text::new(text) })]
            });
    }
}

fn component_controls(context: FieldEditorContext, speed: &Speed) -> impl Scene + use<> {
    let text = format!("{} {} {}", context.entity, context.editable, speed.value.0);
    bsn! { Node {} Text::new(text) }
}

fn value_controls(context: ValueEditorContext, value: Percent) -> impl Scene {
    let text = format!(
        "{} {} {}",
        value.0,
        context.is_mixed(),
        context.is_editable()
    );
    bsn! { Node {} context on(change_value) Children [ Node {} Text::new(text) ] }
}

fn change_value(
    change: On<ValueChange<f32>>,
    contexts: Query<&ValueEditorContext>,
    mut commands: Commands,
) {
    if let Ok(context) = contexts.get(change.source) {
        let value = Percent(change.value);
        context.edit(&mut commands, change.source, value, change.is_final);
    }
}

fn save_settings(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let settings = Settings { gravity: 9.8 };
        if let Err(error) = set_extension_settings(world, SETTINGS, &settings) {
            warn!("{error}");
        }
    });
}

fn import(file: &Path, output: &Path) -> Result<(), ImportError> {
    let text = fs::read_to_string(file)?;
    fs::write(output.join("level.txt"), text.to_uppercase())?;
    Ok(())
}

fn edit(world: &mut World) {
    let _file = selected_asset(world);
    let Some(entity) = world.resource::<Selection>().primary() else {
        return;
    };
    let result = one_undo_step(world, "Test", |world| {
        let child = spawn_scene_entity(world, Some(entity), Transform::default())?;
        set_scene_component(world, child, Speed::default());
        edit_scene_field::<Speed>(world, child, ".value", Percent(2.0));
        remove_scene_component::<Speed>(world, &[child]);
        move_scene_entities(world, &[child], None);
        if delete_scene_entities(world, &[child]) {
            Ok(())
        } else {
            Err("The child is still there")
        }
    });
    if let Err(error) = result {
        warn!("{error}");
    }
    run_editor_command(world, "test.menu");
}

#[allow(dead_code)]
fn point(
    slot: Query<(&ComputedNode, &UiGlobalTransform), With<ViewportSlot>>,
    camera: Query<(&Camera, &GlobalTransform)>,
) {
    let _ = (slot, camera);
    let _ = viewport_ray;
}

#[test]
fn the_extension_registers() {
    let mut app = App::new();
    app.add_plugins((
        bevy::app::TaskPoolPlugin::default(),
        AssetPlugin::default(),
        Extension,
    ));
    assert!(!run_editor_command(app.world_mut(), "test.unknown"));
}
