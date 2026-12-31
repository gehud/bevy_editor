//! The start screen: recent projects, new projects from templates, and opening a folder.

use std::path::{Path, PathBuf};

use bevy::{
    feathers::{
        FeathersPlugins,
        controls::{FeathersTextInput, FeathersTextInputContainer},
        theme::UiTheme,
    },
    input_focus::tab_navigation::{TabGroup, TabIndex},
    prelude::*,
    text::EditableText,
    ui_widgets::{Activate, Button, ScrollArea},
    winit::{UpdateMode, WinitSettings},
};
use rfd::AsyncFileDialog;

use crate::{
    create::{self, Source, Template},
    start::{Opening, Recent, begin, poll, project_folder},
};

use super::{
    icons, project_menu,
    style::{self, HoverBackground, Weight, colors, icon_sq, ink, label, text},
    text_fields, title_bar,
    widgets::{dialog_button, dialog_title},
    window_frame,
};

pub(crate) struct StartUiPlugin;

impl Plugin for StartUiPlugin {
    fn build(&self, app: &mut App) {
        app.add_plugins((FeathersPlugins, bevy_ui_svg::SvgPlugin))
            .insert_resource(UiTheme(super::editor_theme()))
            // Output of a build is picked up at this rate.
            .insert_resource(WinitSettings {
                focused_mode: UpdateMode::reactive(std::time::Duration::from_millis(100)),
                unfocused_mode: UpdateMode::reactive_low_power(std::time::Duration::from_millis(
                    250,
                )),
            })
            .init_resource::<window_frame::WindowMaximized>()
            .init_resource::<Chosen>()
            .init_resource::<ListVersion>()
            .add_systems(Startup, (camera, root.spawn()))
            .add_systems(
                Update,
                (
                    style::update_hover_backgrounds,
                    text_fields::fit,
                    project_menu::init_settings_fields,
                    crate::dialog::update,
                    crate::dialog::init_prompt,
                    poll,
                    list_projects,
                    show_choice,
                    show_progress,
                    (
                        window_frame::sync_window_maximized,
                        (
                            title_bar::update_maximize_icon,
                            window_frame::toggle_resize_handles,
                            window_frame::toggle_window_outline,
                        ),
                    )
                        .chain(),
                ),
            );
    }
}

/// The template of the next new project.
#[derive(Resource, Default)]
struct Chosen(Template);

/// Changes when the list of projects has to be read again.
#[derive(Resource, Default)]
struct ListVersion;

#[derive(Component, Clone, Default)]
struct ProjectList;

#[derive(Component, Clone)]
struct ProjectButton(PathBuf);

#[derive(Component, Clone, Copy)]
struct TemplateButton(Template);

#[derive(Component, Clone, Default)]
struct NameField;

#[derive(Component, Clone, Default)]
struct LocationField;

#[derive(Component, Clone, Default)]
struct Progress;

fn camera(mut commands: Commands) {
    commands.spawn((Camera2d, IsDefaultUiCamera));
}

/// Where new projects go unless the user chooses another folder.
fn default_location() -> PathBuf {
    let recent = Recent::load().projects;
    if let Some(parent) = recent.first().and_then(|project| project.parent()) {
        return parent.to_owned();
    }
    let home = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(home).map_or_else(PathBuf::new, PathBuf::from)
}

fn root() -> impl Scene {
    bsn! {
        Node {
            width: percent(100),
            height: percent(100),
            min_width: px(0),
            min_height: px(0),
            flex_direction: FlexDirection::Column,
            border: UiRect::all(px(1)),
        }
        BackgroundColor(colors::WINDOW_BG)
        BorderColor::all(colors::WINDOW_BORDER)
        project_menu::EditorRoot
        window_frame::WindowOutline
        TabGroup
        Children [
            @title_bar::plain_title_bar()
            --
            Node {
                flex_grow: 1.0, min_height: px(0), column_gap: px(6),
                padding: UiRect { left: px(6), right: px(6), bottom: px(6) },
            }
            Children [ @projects() -- @new_project() ]
            --
            @window_frame::resize_handles()
        ]
    }
}

fn column() -> impl Scene {
    bsn! {
        Node {
            flex_direction: FlexDirection::Column, row_gap: px(12), padding: UiRect::all(px(18)),
            min_width: px(0), min_height: px(0), border_radius: BorderRadius::all(px(6)),
        }
        BackgroundColor(colors::PANE_BG)
    }
}

fn projects() -> impl Scene {
    bsn! {
        @column()
        Node { flex_grow: 1.0, flex_basis: px(0) }
        Children [
            Node { justify_content: JustifyContent::SpaceBetween, align_items: AlignItems::Center, flex_shrink: 0.0 }
            Children [
                @dialog_title("Projects".to_owned())
                --
                @dialog_button("Open Folder…".to_owned())
                on(choose_project)
            ]
            --
            Node {
                flex_grow: 1.0, min_height: px(0), row_gap: px(4),
                flex_direction: FlexDirection::Column, overflow: Overflow::scroll_y(),
            }
            ScrollArea
            ProjectList
        ]
    }
}

fn new_project() -> impl Scene {
    let templates: Vec<_> = Template::ALL
        .into_iter()
        .map(|template| Box::new(template_button(template)) as Box<dyn Scene>)
        .collect();
    let name = project_menu::InitialValue("my-game".into());
    let hover = colors::ACCENT.lighter(0.06);
    let location = project_menu::InitialValue(default_location().to_string_lossy().into_owned());
    bsn! {
        @column()
        Node { width: px(400), flex_shrink: 0.0 }
        Children [
            @dialog_title("New Project".to_owned())
            --
            Node { flex_direction: FlexDirection::Column, row_gap: px(6), flex_shrink: 0.0 }
            Children [ {templates} ]
            --
            @label("Name", ink::DADA)
            --
            @FeathersTextInputContainer
            Node { height: px(28), flex_grow: 0.0, flex_shrink: 0.0, padding: UiRect::horizontal(px(8)) }
            BackgroundColor(colors::ITEM_BG)
            Children [ @FeathersTextInput NameField name ]
            --
            @label("Location", ink::DADA)
            --
            Node { column_gap: px(6), align_items: AlignItems::Center, flex_shrink: 0.0 }
            Children [
                @FeathersTextInputContainer
                Node { height: px(28), min_width: px(0), padding: UiRect::horizontal(px(8)) }
                BackgroundColor(colors::ITEM_BG)
                Children [ @FeathersTextInput LocationField location ]
                --
                @dialog_button("Browse…".to_owned())
                Node { flex_shrink: 0.0 }
                on(choose_location)
            ]
            --
            Node { justify_content: JustifyContent::End, flex_shrink: 0.0 }
            Children [
                @dialog_button("Create Project".to_owned())
                BackgroundColor(colors::ACCENT)
                HoverBackground { normal: colors::ACCENT, hover: hover }
                on(create_project)
            ]
        ]
    }
}

fn template_button(template: Template) -> impl Scene {
    let button = TemplateButton(template);
    bsn! {
        Button
        TabIndex(0)
        button
        Node {
            flex_direction: FlexDirection::Column, row_gap: px(4),
            padding: UiRect::axes(px(12), px(9)),
            border: UiRect::all(px(1)), border_radius: BorderRadius::all(px(5)),
        }
        BackgroundColor(colors::ITEM_BG)
        BorderColor::all(colors::ITEM_BORDER)
        on(choose_template)
        Children [
            @text(template.title(), 13.0, Weight::Medium, ink::E6) Pickable::IGNORE
            --
            @label(template.description(), ink::A4A4) Pickable::IGNORE
        ]
    }
}

fn show_choice(chosen: Res<Chosen>, mut buttons: Query<(&TemplateButton, &mut BorderColor)>) {
    for (button, mut border) in &mut buttons {
        let color = if button.0 == chosen.0 {
            colors::ACCENT
        } else {
            colors::ITEM_BORDER
        };
        border.set_if_neq(BorderColor::all(color));
    }
}

fn choose_template(
    event: On<Activate>,
    buttons: Query<&TemplateButton>,
    mut chosen: ResMut<Chosen>,
) {
    if let Ok(button) = buttons.get(event.entity) {
        chosen.0 = button.0;
    }
}

fn list_projects(
    version: Res<ListVersion>,
    list: Query<Entity, With<ProjectList>>,
    added: Query<(), Added<ProjectList>>,
    mut commands: Commands,
) {
    if !version.is_changed() && added.is_empty() {
        return;
    }
    let mut rows: Vec<Box<dyn Scene>> = Recent::load()
        .projects
        .into_iter()
        .map(|project| Box::new(project_row(project)) as Box<dyn Scene>)
        .collect();
    if rows.is_empty() {
        rows.push(Box::new(label(
            "Projects that you open appear here.",
            ink::DIM,
        )));
    }
    if let Ok(list) = list.single() {
        commands
            .entity(list)
            .despawn_related::<Children>()
            .apply_scene(bsn! { Children [ {rows} ] });
    }
}

fn project_row(project: PathBuf) -> impl Scene {
    let name = project
        .file_name()
        .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
    let exists = project_folder(&project).is_ok();
    let (path, color) = if exists {
        (project.display().to_string(), ink::E6)
    } else {
        (format!("Not found: {}", project.display()), ink::DIM)
    };
    let remove = ProjectButton(project.clone());
    let open = ProjectButton(project);
    bsn! {
        Node { align_items: AlignItems::Center, flex_shrink: 0.0, border_radius: BorderRadius::all(px(5)) }
        BackgroundColor(colors::ITEM_BG)
        Children [
            Button
            TabIndex(0)
            open
            Node {
                flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip_x(),
                flex_direction: FlexDirection::Column, row_gap: px(4),
                padding: UiRect::axes(px(12), px(9)), border_radius: BorderRadius::all(px(5)),
            }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
            on(open_project)
            Children [
                @text(name, 13.0, Weight::Medium, color) Pickable::IGNORE
                --
                @label(path, ink::A4A4) Pickable::IGNORE
            ]
            --
            Button
            remove
            Node {
                width: px(30), height: px(30), margin: UiRect::horizontal(px(6)), flex_shrink: 0.0,
                align_items: AlignItems::Center, justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
            on(forget_project)
            Children [ @icon_sq(icons::X, 9.0, ink::A4A4) Pickable::IGNORE ]
        ]
    }
}

fn open_project(event: On<Activate>, buttons: Query<&ProjectButton>, mut commands: Commands) {
    if let Ok(ProjectButton(project)) = buttons.get(event.entity).cloned() {
        commands.queue(move |world: &mut World| begin(world, &project));
    }
}

/// Takes a project off the list. Its files stay.
fn forget_project(event: On<Activate>, buttons: Query<&ProjectButton>, mut commands: Commands) {
    if let Ok(ProjectButton(project)) = buttons.get(event.entity).cloned() {
        commands.queue(move |world: &mut World| {
            if let Err(error) = Recent::remove(&project) {
                crate::dialog::message(world, "Projects", error.to_string());
            }
            world.resource_mut::<ListVersion>().set_changed();
        });
    }
}

fn choose_project(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let picker = AsyncFileDialog::new().set_title("Open Project");
        crate::dialog::open_folder(world, picker, |world, folder| begin(world, &folder));
    });
}

fn choose_location(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let mut picker = AsyncFileDialog::new().set_title("Location of the New Project");
        let current = PathBuf::from(field::<LocationField>(world));
        if current.is_dir() {
            picker = picker.set_directory(current);
        }
        crate::dialog::open_folder(world, picker, |world, folder| {
            let mut fields = world.query_filtered::<&mut EditableText, With<LocationField>>();
            for mut text in fields.iter_mut(world) {
                text.editor_mut().set_text(&folder.to_string_lossy());
            }
        });
    });
}

fn field<F: Component>(world: &mut World) -> String {
    let mut fields = world.query_filtered::<&EditableText, With<F>>();
    fields
        .iter(world)
        .next()
        .map_or_else(String::new, |text| text.value().to_string().trim().into())
}

fn create_project(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        let (name, location) = (field::<NameField>(world), field::<LocationField>(world));
        let template = world.resource::<Chosen>().0;
        match try_create(&name, Path::new(&location), template) {
            Ok(folder) => begin(world, &folder),
            Err(error) => crate::dialog::message(world, "New Project", error.to_string()),
        }
    });
}

fn try_create(
    name: &str,
    location: &Path,
    template: Template,
) -> crate::project::ProjectResult<PathBuf> {
    if name.is_empty() || name.contains(['/', '\\']) || name.starts_with('.') {
        return Err("Enter a name for the project.".into());
    }
    if !location.is_absolute() {
        return Err("Enter the full path of the location.".into());
    }
    let folder = location.join(name);
    create::create(&folder, template, &Source::current()?)?;
    // If it does not compile, it is still in the list.
    Recent::add(&folder)?;
    Ok(folder)
}

/// Lines of the build that fit on the screen.
const LINES: usize = 14;

/// Covers the screen while a project is being built.
fn show_progress(
    opening: Option<Res<Opening>>,
    layers: Query<Entity, With<Progress>>,
    root: Query<Entity, With<project_menu::EditorRoot>>,
    mut commands: Commands,
) {
    let Some(opening) = opening else {
        for layer in &layers {
            commands.entity(layer).despawn();
        }
        return;
    };
    let (Ok(root), true) = (root.single(), opening.is_changed()) else {
        return;
    };
    for layer in &layers {
        commands.entity(layer).despawn();
    }
    let name = opening.folder.file_name().unwrap_or_default();
    let title = format!("Building {}…", name.to_string_lossy());
    let first = opening.output.len().saturating_sub(LINES);
    let lines: Vec<_> = opening.output[first..]
        .iter()
        .map(|line| Box::new(label(line.trim().to_owned(), ink::A4A4)) as Box<dyn Scene>)
        .collect();
    commands.spawn(ChildOf(root)).apply_scene(bsn! {
        Progress
        Node {
            position_type: PositionType::Absolute, width: percent(100), height: percent(100),
            justify_content: JustifyContent::Center, align_items: AlignItems::Center,
        }
        GlobalZIndex(100)
        BackgroundColor(Color::srgba(0.0, 0.0, 0.0, 0.58))
        Children [
            TabGroup { modal: true }
            @column()
            Node { width: px(640), height: px(400) }
            Children [
                @dialog_title(title)
                --
                @label("The first build of a project compiles Bevy, which takes several minutes.", ink::DADA)
                --
                Node {
                    flex_grow: 1.0, min_height: px(0), row_gap: px(4), overflow: Overflow::clip(),
                    flex_direction: FlexDirection::Column, justify_content: JustifyContent::End,
                }
                Children [ {lines} ]
                --
                Node { justify_content: JustifyContent::End, flex_shrink: 0.0 }
                Children [ @dialog_button("Cancel".to_owned()) on(cancel) ]
            ]
        ]
    });
}

/// Dropping the process ends the build.
fn cancel(_: On<Activate>, mut commands: Commands) {
    commands.remove_resource::<Opening>();
}
