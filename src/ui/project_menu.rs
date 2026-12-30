//! Project actions, shared settings, and console output.

use bevy::{
    feathers::controls::{FeathersTextInput, FeathersTextInputContainer},
    input_focus::{AutoFocus, InputFocus, tab_navigation::TabGroup},
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{
    ProjectRoot,
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
};

use super::{
    dock::DockLayout,
    panels::{Panels, default_layout},
    style::{HoverBackground, Weight, colors, ink, label, text},
    widgets::BlocksShortcuts,
};

#[derive(Component, Clone, Default)]
pub(crate) struct EditorRoot;

pub(crate) fn open_project_settings(world: &mut World) {
    if let Err(error) = show_settings(world) {
        show_error(world, error.to_string());
    }
}

pub(crate) fn reset_dock(world: &mut World) {
    let layout = default_layout(world.resource::<Panels>());
    world.insert_resource(layout);
    if let Err(error) = crate::workspace::save_now(world) {
        show_error(world, error.to_string());
    }
}

pub(crate) fn check_scenes(world: &mut World) {
    let Some(root) = world
        .get_resource::<ProjectRoot>()
        .map(|root| root.0.clone())
    else {
        return show_error(world, "Open a project first.".into());
    };
    let text = match bevy_editor_runtime::check::check_scenes(world, &root) {
        Ok((count, found)) if found.is_empty() => {
            format!("All {count} scenes can be read, and the assets they use exist.")
        }
        Ok((count, found)) => {
            for scene in &found {
                for problem in &scene.problems {
                    let line = format!("ERROR {}: {problem}", scene.path.display());
                    crate::console::append_log(world, &line);
                }
            }
            show_console(world);
            let names: Vec<_> = found
                .iter()
                .map(|scene| scene.path.display().to_string())
                .collect();
            format!(
                "{} of {count} scenes have problems. The Console lists them.\n\n{}",
                names.len(),
                names.join("\n")
            )
        }
        Err(error) => error.to_string(),
    };
    crate::dialog::message(world, "Check All Scenes", text);
}

fn show_error(world: &mut World, message: String) {
    crate::dialog::message(world, "Project Settings", message);
}

#[derive(Component, Clone, Default)]
pub(super) struct SettingsWindow;

#[derive(Clone, Copy, Component)]
enum Field {
    Assets,
    Startup,
    Arguments,
    Instances,
    Mipmaps,
}

#[derive(Component, Clone, Default)]
pub(super) struct InitialValue(pub String);

pub(super) fn init_settings_fields(
    mut fields: Query<(&InitialValue, &mut EditableText), Added<InitialValue>>,
) {
    for (initial, mut input) in &mut fields {
        input.editor_mut().set_text(&initial.0);
    }
}

fn show_settings(world: &mut World) -> ProjectResult<()> {
    if world
        .query_filtered::<Entity, With<SettingsWindow>>()
        .iter(world)
        .next()
        .is_some()
    {
        return Ok(());
    }
    let root = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a project first.")?;
    let settings = ProjectSettings::load(&root.0)?;
    let heading = format!("Project Settings · {}", root.name());
    let fields = [
        (
            Field::Assets,
            "Named asset roots (RON map)",
            ron::to_string(&settings.asset_roots)?,
        ),
        (
            Field::Startup,
            "Startup scene path (relative to project)",
            settings
                .startup_scene
                .map(|path| path.to_string_lossy().into_owned())
                .unwrap_or_default(),
        ),
        (
            Field::Arguments,
            "Launch arguments (RON list)",
            ron::to_string(&settings.launch_arguments)?,
        ),
        (
            Field::Instances,
            "Games started by Play",
            settings.game_instances.to_string(),
        ),
        (
            Field::Mipmaps,
            "Make mipmaps for textures (yes or no)",
            if settings.mipmaps { "yes" } else { "no" }.into(),
        ),
    ];
    let fields = fields
        .into_iter()
        .map(|(field, label, value)| Box::new(setting_field(field, label, value)) as Box<dyn Scene>)
        .collect::<Vec<_>>();
    let entity = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)?;
    world.commands().spawn(ChildOf(entity)).apply_scene(bsn! {
        SettingsWindow
        BlocksShortcuts
        GlobalZIndex(100)
        Node {
            position_type: PositionType::Absolute, width: percent(100), height: percent(100),
            justify_content: JustifyContent::Center, align_items: AlignItems::Center,
        }
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.58))
        Children [
            TabGroup { modal: true }
            Node {
                width: px(570), max_width: percent(95), max_height: percent(92),
                flex_direction: FlexDirection::Column, row_gap: px(10),
                padding: UiRect::all(px(18)), border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor(colors::PANE_BG)
            Children [
                @text(heading, 16.0, Weight::Medium, ink::E6)
                --
                @label("Shared settings take effect when the project reopens.", ink::DIM)
                --
                Node {
                    flex_direction: FlexDirection::Column, row_gap: px(6),
                    min_height: px(0), overflow: Overflow::scroll_y(),
                }
                ScrollArea
                Children [ {fields} ]
                --
                Node { column_gap: px(8), justify_content: JustifyContent::End, flex_shrink: 0.0 }
                Children [
                    @settings_button("Cancel") on(close_settings)
                    --
                    @settings_button("Save Settings") on(save)
                ]
            ]
        ]
    });
    Ok(())
}

fn setting_field(field: Field, title: &'static str, initial: String) -> impl Scene {
    let value = InitialValue(initial);
    let focus = matches!(field, Field::Assets).then(|| bsn! { AutoFocus });
    bsn! {
        Node { column_gap: px(8), min_height: px(27), align_items: AlignItems::Center, flex_shrink: 0.0 }
        Children [
            Node { width: px(220), flex_shrink: 0.0 }
            Children [ @label(title, ink::DADA) ]
            --
            @FeathersTextInputContainer
            Node { min_width: px(0), height: px(25) }
            BackgroundColor(colors::ITEM_BG)
            Children [ @FeathersTextInput field value @{focus} ]
        ]
    }
}

pub(super) fn settings_button(title: &'static str) -> impl Scene {
    bsn! {
        Button
        Node { padding: UiRect::axes(px(12), px(6)), border_radius: BorderRadius::all(px(4)) }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @label(title, ink::E6) Pickable::IGNORE ]
    }
}

fn close_settings(
    _: On<Activate>,
    settings: Single<Entity, With<SettingsWindow>>,
    mut commands: Commands,
    mut focus: ResMut<InputFocus>,
) {
    commands.entity(*settings).despawn();
    focus.clear();
}

fn save(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        if let Err(err) = save_form(world) {
            show_error(world, err.to_string());
        }
    });
}

fn save_form(world: &mut World) -> ProjectResult<()> {
    let root = world.resource::<ProjectRoot>().0.clone();
    let original = ProjectSettings::load(&root)?;
    let mut settings = original.clone();
    for (field, input) in world.query::<(&Field, &EditableText)>().iter(world) {
        let value = input.value().to_string().trim().to_owned();
        match field {
            Field::Assets => settings.asset_roots = ron::from_str(&value)?,
            Field::Startup => settings.startup_scene = (!value.is_empty()).then(|| value.into()),
            Field::Arguments => settings.launch_arguments = ron::from_str(&value)?,
            Field::Instances => settings.game_instances = value.parse()?,
            Field::Mipmaps => {
                settings.mipmaps = match value.to_lowercase().as_str() {
                    "yes" | "true" => true,
                    "no" | "false" | "" => false,
                    _ => return Err("Answer yes or no for mipmaps.".into()),
                }
            }
        }
    }
    settings.validate()?;
    if settings != original || !root.join(PROJECT_FILE).exists() {
        save_settings(&root.join(PROJECT_FILE), &settings)?;
    }
    let entity = world
        .query_filtered::<Entity, With<SettingsWindow>>()
        .single(world)?;
    world.despawn(entity);
    world.resource_mut::<InputFocus>().clear();
    Ok(())
}

pub(crate) fn show_console(world: &mut World) {
    show_panel(world, "console");
}

/// Brings a docked panel to the front, or docks it again if it was closed.
pub(crate) fn show_panel(world: &mut World, id: &str) {
    let panels = world.resource::<Panels>();
    let Some(panel) = panels.ids().find(|panel| panels.get(*panel).id == id) else {
        return;
    };
    // Most panels are wide. The canvas is large too.
    let beside = match id {
        super::canvas::PANEL => "viewport",
        _ => "assets",
    };
    let beside: Vec<_> = panels
        .ids()
        .filter(|panel| panels.get(*panel).id == beside)
        .collect();
    let mut dock = world.resource_mut::<DockLayout>();
    if let Some(leaf) = dock.leaf_of(panel) {
        if let super::dock::DockNode::Leaf { tabs, .. } = dock.node(leaf)
            && let Some(index) = tabs.iter().position(|id| *id == panel)
        {
            dock.activate(leaf, index);
        }
    } else {
        let leaf = beside.into_iter().find_map(|panel| dock.leaf_of(panel));
        let leaf = leaf.unwrap_or_else(|| dock.first_leaf());
        dock.add_panel(panel, leaf);
    }
}
