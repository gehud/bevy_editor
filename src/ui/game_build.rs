//! Game build form and output folder selection.

use bevy::{
    feathers::controls::{FeathersTextInput, FeathersTextInputContainer},
    input_focus::{
        InputFocus,
        tab_navigation::{TabGroup, TabIndex},
    },
    prelude::*,
    text::EditableText,
    ui_widgets::Activate,
};

use crate::{
    ProjectRoot,
    game_package::{self, PackageBuild, Profile},
    project::{ProjectResult, ProjectSettings},
    project_host,
    scene_file::SceneDocuments,
};

use super::{
    project_menu::{EditorRoot, InitialValue, SettingsWindow, settings_button, show_console},
    style::{Weight, colors, ink, label, text},
};

#[derive(Component, Clone, Default)]
struct BuildError;

#[derive(Component, Clone, Copy)]
enum Field {
    Binary,
    Target,
}

pub(super) fn show(world: &mut World) -> ProjectResult<()> {
    if world.resource::<PackageBuild>().busy() {
        return Err("A game package is already building".into());
    }
    if world
        .query_filtered::<Entity, With<SettingsWindow>>()
        .iter(world)
        .next()
        .is_some()
    {
        return Ok(());
    }
    let scene = world
        .resource::<SceneDocuments>()
        .current_path()
        .ok_or("Save the active scene before building")?;
    let scene_name = world
        .get_resource::<ProjectRoot>()
        .and_then(|root| scene.strip_prefix(&root.0).ok())
        .unwrap_or_else(|| scene.file_name().map_or(scene, std::path::Path::new));
    let summary = format!("Saved scene · {}", scene_name.display());
    let binary = world
        .get_resource::<ProjectSettings>()
        .ok_or("Open a game project first")?
        .game_target
        .clone();
    let root = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)?;
    let dev = Profile::Dev;
    let release = Profile::Release;
    world.commands().spawn(ChildOf(root)).apply_scene(bsn! {
        SettingsWindow
        GlobalZIndex(100)
        Node {
            position_type: PositionType::Absolute, width: percent(100), height: percent(100),
            justify_content: JustifyContent::Center, align_items: AlignItems::Center,
        }
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.58))
        Children [
            TabGroup { modal: true }
            Node {
                width: px(550), max_width: percent(95),
                flex_direction: FlexDirection::Column, row_gap: px(10),
                padding: UiRect::all(px(18)), border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor(colors::PANE_BG)
            Children [
                @text("Build Game", 16.0, Weight::Medium, ink::E6)
                --
                @label(summary, ink::DIM) TextLayout { linebreak: LineBreak::WordOrCharacter }
                --
                @field(Field::Binary, "Cargo binary", binary)
                --
                @field(Field::Target, "Target triple (blank for Cargo default)", String::new())
                --
                @label("", ink::DADA) BuildError Node { display: Display::None }
                --
                Node { column_gap: px(8), justify_content: JustifyContent::End }
                Children [
                    @settings_button("Cancel") TabIndex(0) on(close)
                    --
                    @settings_button("Build Dev…") TabIndex(0) dev on(build)
                    --
                    @settings_button("Build Release…") TabIndex(0) release on(build)
                ]
            ]
        ]
    });
    Ok(())
}

fn field(field: Field, title: &'static str, value: String) -> impl Scene {
    let value = InitialValue(value);
    bsn! {
        Node { column_gap: px(8), align_items: AlignItems::Center }
        Children [
            Node { width: px(230), flex_shrink: 0.0 }
            Children [ @label(title, ink::DADA) ]
            --
            @FeathersTextInputContainer
            Node { min_width: px(0), height: px(25) }
            BackgroundColor(colors::ITEM_BG)
            Children [ @FeathersTextInput field value ]
        ]
    }
}

fn close(
    _: On<Activate>,
    dialog: Single<Entity, With<SettingsWindow>>,
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
) {
    commands.entity(*dialog).despawn();
    focus.clear();
}

fn build(event: On<Activate>, profiles: Query<&Profile>, mut commands: Commands) {
    let Ok(&profile) = profiles.get(event.entity) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let mut binary = String::new();
        let mut target = String::new();
        for (field, text) in world.query::<(&Field, &EditableText)>().iter(world) {
            let value = text.value().to_string().trim().to_owned();
            match field {
                Field::Binary => binary = value,
                Field::Target => target = value,
            }
        }
        let Some(output) = rfd::FileDialog::new()
            .set_title("Choose a parent folder for the game package")
            .pick_folder()
        else {
            return;
        };
        match game_package::request(world, binary, target, profile, output) {
            Ok(()) => {
                if let Ok(dialog) = world
                    .query_filtered::<Entity, With<SettingsWindow>>()
                    .single(world)
                {
                    world.despawn(dialog);
                }
                world.resource_mut::<InputFocus>().clear();
                show_console(world);
            }
            Err(error) => {
                let message = format!("Could not build game: {error}");
                for (mut text, mut node) in world
                    .query_filtered::<(&mut Text, &mut Node), With<BuildError>>()
                    .iter_mut(world)
                {
                    text.0.clone_from(&message);
                    node.display = Display::Flex;
                }
                project_host::report(world, message);
            }
        }
    });
}
