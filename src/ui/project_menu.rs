//! Project actions, shared settings, and build diagnostics.

use std::path::PathBuf;

use bevy::{
    feathers::{
        controls::{
            FeathersMenu, FeathersMenuButton, FeathersMenuItem, FeathersMenuPopup,
            FeathersTextInput, FeathersTextInputContainer,
        },
        display::caption,
    },
    input_focus::{AutoFocus, InputFocus, tab_navigation::TabGroup},
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{
    ProjectRoot,
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    project_host::{self, BuildStatus},
    workspace::{Shortcuts, Workspace},
};

use super::{
    dock::DockLayout,
    panels::{PanelKind, Panels, default_layout},
    style::{HoverBackground, Weight, colors, ink, label, text},
};

#[derive(Component, Clone, Default)]
pub(super) struct EditorRoot;

#[derive(Component, Clone)]
enum Action {
    Create,
    Open,
    Recent(PathBuf),
    Settings,
    Reopen,
    Build,
    Package,
    Restart,
    Console,
    ResetDock,
}

pub(super) fn project_menu(recents: Vec<PathBuf>) -> impl Scene {
    let mut items = vec![
        menu_item(Action::Create, "New Project…".into()),
        menu_item(Action::Open, "Open Project…".into()),
    ];
    items.extend(recents.into_iter().map(|path| {
        let title = format!("Open Recent · {}", path.display());
        menu_item(Action::Recent(path), title)
    }));
    items.extend([
        menu_item(Action::Settings, "Project Settings…".into()),
        menu_item(Action::Reopen, "Reopen Project".into()),
        menu_item(Action::Build, "Build and Restart Host".into()),
        menu_item(Action::Package, "Build Game…".into()),
        menu_item(Action::Restart, "Restart with Built Host".into()),
        menu_item(Action::Console, "Build Diagnostics".into()),
        menu_item(Action::ResetDock, "Reset Dock Layout".into()),
    ]);
    bsn! {
        @FeathersMenu
        Children [
            @FeathersMenuButton { @caption: bsn! { @text("Project", 13.0, Weight::Medium, ink::DADA) Pickable::IGNORE }, @arrow: false }
            --
            @FeathersMenuPopup
            Children [ {items} ]
        ]
    }
}

fn menu_item(action: Action, title: String) -> impl Scene {
    bsn! {
        @FeathersMenuItem { @caption: bsn! { @caption(title) Pickable::IGNORE } }
        action
        on(run_action)
    }
}

fn run_action(event: On<Activate>, actions: Query<&Action>, mut commands: Commands) {
    let Ok(action) = actions.get(event.entity).cloned() else {
        return;
    };
    commands.queue(move |world: &mut World| match action {
        Action::Create => {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Choose an empty project folder")
                .pick_folder()
            {
                match project_host::create_project(&path) {
                    Ok(()) => project_host::request_open(world, path),
                    Err(err) => show_error(&format!("Could not create project: {err}")),
                }
            }
        }
        Action::Open => {
            if let Some(path) = rfd::FileDialog::new()
                .set_title("Open project folder")
                .pick_folder()
            {
                project_host::request_open(world, path);
            }
        }
        Action::Recent(path) => project_host::request_open(world, path),
        Action::Settings => {
            if let Err(err) = show_settings(world) {
                show_error(&err.to_string());
            }
        }
        Action::Reopen => {
            if let Some(root) = world
                .get_resource::<ProjectRoot>()
                .map(|root| root.0.clone())
            {
                project_host::request_open(world, root);
            }
        }
        Action::Build => project_host::rebuild(world),
        Action::Package => {
            if let Err(error) = super::game_build::show(world) {
                project_host::report(world, format!("Could not build game: {error}"));
                show_console(world);
            }
        }
        Action::Restart => project_host::restart_ready(world),
        Action::Console => show_console(world),
        Action::ResetDock => {
            let layout = default_layout(world.resource::<Panels>());
            world.insert_resource(layout);
            if let Err(err) = crate::workspace::save_now(world) {
                show_error(&err.to_string());
            }
        }
    });
}

fn show_error(message: &str) {
    rfd::MessageDialog::new()
        .set_title("Project Settings")
        .set_level(rfd::MessageLevel::Error)
        .set_description(message)
        .show();
}

#[derive(Component, Clone, Default)]
pub(super) struct SettingsWindow;

#[derive(Clone, Copy, Component)]
enum Field {
    Package,
    Game,
    GameFeatures,
    Host,
    Features,
    Assets,
    Startup,
    Undo,
    Copy,
    Paste,
    Duplicate,
    Delete,
    Rename,
    Frame,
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

pub(super) fn settings_open(panels: Query<Entity, With<SettingsWindow>>) -> bool {
    !panels.is_empty()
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
    let shortcuts = &world.resource::<Workspace>().shortcuts;
    let heading = format!("Project Settings · {}", root.name());
    let fields = [
        (Field::Package, "Cargo package", settings.package),
        (Field::Game, "Game binary target", settings.game_target),
        (
            Field::GameFeatures,
            "Game features (comma-separated)",
            settings.game_features.join(", "),
        ),
        (Field::Host, "Editor binary target", settings.editor_target),
        (
            Field::Features,
            "Host features (comma-separated)",
            settings.editor_features.join(", "),
        ),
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
        (Field::Undo, "Undo / redo", shortcuts.undo.clone()),
        (Field::Copy, "Copy", shortcuts.copy.clone()),
        (Field::Paste, "Paste", shortcuts.paste.clone()),
        (Field::Duplicate, "Duplicate", shortcuts.duplicate.clone()),
        (Field::Delete, "Delete", shortcuts.delete.clone()),
        (Field::Rename, "Rename", shortcuts.rename.clone()),
        (Field::Frame, "Frame selection", shortcuts.frame.clone()),
    ];
    let mut fields = fields
        .into_iter()
        .map(|(field, label, value)| Box::new(setting_field(field, label, value)) as Box<dyn Scene>)
        .collect::<Vec<_>>();
    fields.insert(
        7,
        Box::new(bsn! {
            @text("Local shortcuts · physical key names", 13.0, Weight::Medium, ink::E6)
        }),
    );
    let entity = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)?;
    world.commands().spawn(ChildOf(entity)).apply_scene(bsn! {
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
    let focus = matches!(field, Field::Package).then(|| bsn! { AutoFocus });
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
            show_error(&err.to_string());
        }
    });
}

fn save_form(world: &mut World) -> ProjectResult<()> {
    let root = world.resource::<ProjectRoot>().0.clone();
    let original = ProjectSettings::load(&root)?;
    let mut settings = original.clone();
    let mut shortcuts = Shortcuts::default();
    for (field, input) in world.query::<(&Field, &EditableText)>().iter(world) {
        let value = input.value().to_string().trim().to_owned();
        match field {
            Field::Package => settings.package = value,
            Field::Game => settings.game_target = value,
            Field::GameFeatures => settings.game_features = parse_features(&value),
            Field::Host => settings.editor_target = value,
            Field::Features => settings.editor_features = parse_features(&value),
            Field::Assets => settings.asset_roots = ron::from_str(&value)?,
            Field::Startup => settings.startup_scene = (!value.is_empty()).then(|| value.into()),
            Field::Undo => shortcuts.undo = value,
            Field::Copy => shortcuts.copy = value,
            Field::Paste => shortcuts.paste = value,
            Field::Duplicate => shortcuts.duplicate = value,
            Field::Delete => shortcuts.delete = value,
            Field::Rename => shortcuts.rename = value,
            Field::Frame => shortcuts.frame = value,
        }
    }
    shortcuts.validate()?;
    settings.validate()?;
    if settings != original || !root.join(PROJECT_FILE).exists() {
        save_settings(&root.join(PROJECT_FILE), &settings)?;
    }
    world.resource_mut::<Workspace>().shortcuts = shortcuts;
    crate::workspace::save_now(world)?;
    let entity = world
        .query_filtered::<Entity, With<SettingsWindow>>()
        .single(world)?;
    world.despawn(entity);
    world.resource_mut::<InputFocus>().clear();
    Ok(())
}

#[derive(Component, Clone, Default)]
pub(super) struct ConsoleText;

pub(super) fn console_content() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
            overflow: Overflow::scroll(), padding: UiRect::all(px(8)),
        }
        BackgroundColor(colors::PANE_BG)
        ScrollArea
        Children [ @label("No build diagnostics", ink::DADA) ConsoleText ]
    }
}

pub(super) fn refresh_console(
    status: Res<BuildStatus>,
    mut text: Query<&mut Text, With<ConsoleText>>,
) {
    for mut text in &mut text {
        let value = if status.text.is_empty() {
            "No build diagnostics"
        } else {
            &status.text
        };
        if text.0 != value {
            text.0 = value.to_owned();
        }
    }
}

pub(crate) fn show_console(world: &mut World) {
    let panels = world.resource::<Panels>();
    let Some(panel) = panels
        .ids()
        .find(|id| panels.get(*id).is(PanelKind::Console))
    else {
        return;
    };
    let mut dock = world.resource_mut::<DockLayout>();
    if let Some(leaf) = dock.leaf_of(panel) {
        if let super::dock::DockNode::Leaf { tabs, .. } = dock.node(leaf)
            && let Some(index) = tabs.iter().position(|id| *id == panel)
        {
            dock.activate(leaf, index);
        }
    } else {
        let leaf = dock.first_leaf();
        dock.add_panel(panel, leaf);
    }
}

fn parse_features(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|feature| !feature.is_empty())
        .map(str::to_owned)
        .collect()
}
