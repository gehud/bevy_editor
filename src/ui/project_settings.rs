//! **Project → Project Settings**: the settings that everybody who works on the project shares.

use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

use bevy::{
    feathers::controls::{FeathersCheckbox, FeathersTextInput, FeathersTextInputContainer},
    input_focus::{
        InputFocus,
        tab_navigation::{TabGroup, TabIndex},
    },
    prelude::*,
    text::EditableText,
    ui::Checked,
    ui_widgets::{Activate, Button, ScrollArea, ValueChange},
};
use bevy_editor_runtime::project::Delivery;
use rfd::AsyncFileDialog;
use ron::value::RawValue;

use crate::{
    ProjectRoot,
    extensions::Extensions,
    project::{PROJECT_ASSET_SOURCE, PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    project_assets::{collect_files, is_scene},
};

use super::{
    icons, picker,
    project_menu::{EditorRoot, InitialValue, settings_button},
    style::{HoverBackground, Weight, colors, icon_sq, ink, label, text},
    widgets::BlocksShortcuts,
};

#[derive(Component, Clone, Default)]
struct SettingsWindow;

#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum Field {
    StartupScene,
    Instances,
    Arguments,
    BuildCommand,
    ExportName,
}

#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum Switch {
    Mipmaps,
    CompressTextures,
    AllAssets,
}

/// A list of folders and files, with a row for each.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum List {
    AssetRoots,
    Include,
    Placed,
}

/// How the exported game stores assets. A click chooses the next way.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
struct DeliveryChoice(Delivery);

/// The text of the button for it.
#[derive(Component, Clone, Default)]
struct DeliveryText;

/// The name of an asset folder in asset paths.
#[derive(Component, Clone, Default)]
struct RowName;

#[derive(Component, Clone, Default)]
struct RowPath;

#[derive(Component, Clone, Copy)]
struct AddRow(List);

pub(crate) fn open(world: &mut World) {
    if let Err(error) = show(world) {
        show_error(world, error);
    }
}

fn show_error(world: &mut World, error: impl ToString) {
    crate::dialog::message(world, "Project Settings", error.to_string());
}

fn show(world: &mut World) -> ProjectResult<()> {
    let mut windows = world.query_filtered::<(), With<SettingsWindow>>();
    if windows.iter(world).next().is_some() {
        return Ok(());
    }
    let root = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a project first.")?;
    let settings = ProjectSettings::load(&root.0)?;
    let title = format!("Project Settings · {}", root.name());
    let mut content = form(&settings);
    let pages = world.resource::<Extensions>().settings.clone();
    for page in pages {
        content.push(heading(page.title));
        content.push((page.scene)(world));
    }
    let draft = ExtensionDraft(settings.extensions);
    let entity = world
        .query_filtered::<Entity, With<EditorRoot>>()
        .single(world)?;
    world.commands().spawn(ChildOf(entity)).apply_scene(bsn! {
        SettingsWindow
        draft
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
                width: px(600), max_width: percent(95), max_height: percent(92),
                flex_direction: FlexDirection::Column, row_gap: px(12),
                padding: UiRect::all(px(18)), border_radius: BorderRadius::all(px(8)),
            }
            BackgroundColor(colors::PANE_BG)
            Children [
                @text(title, 16.0, Weight::Medium, ink::E6)
                --
                Node {
                    flex_direction: FlexDirection::Column, row_gap: px(8),
                    min_height: px(0), overflow: Overflow::scroll_y(),
                }
                ScrollArea
                Children [ {content} ]
                --
                Node { column_gap: px(8), justify_content: JustifyContent::End, flex_shrink: 0.0 }
                Children [
                    @settings_button("Cancel") on(cancel)
                    --
                    @settings_button("Save Settings") on(save)
                ]
            ]
        ]
    });
    Ok(())
}

/// The settings of extensions while the window is open.
#[derive(Component, Clone)]
struct ExtensionDraft(BTreeMap<String, Box<RawValue>>);

pub(crate) fn settings_draft(world: &World) -> Option<&BTreeMap<String, Box<RawValue>>> {
    let mut drafts = world.try_query::<&ExtensionDraft>()?;
    drafts.iter(world).next().map(|draft| &draft.0)
}

/// Changes the draft if the window is open, and the project's file otherwise.
pub(crate) fn store_extension_settings(
    world: &mut World,
    id: &str,
    value: Box<RawValue>,
) -> ProjectResult<()> {
    if let Some(mut draft) = world.query::<&mut ExtensionDraft>().iter_mut(world).next() {
        draft.0.insert(id.to_owned(), value);
        return Ok(());
    }
    let file = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a project to change its settings")?
        .0
        .clone();
    let mut settings = ProjectSettings::load(&file)?;
    settings.extensions.insert(id.to_owned(), value);
    save_settings(&file.join(PROJECT_FILE), &settings)?;
    if let Some(mut current) = world.get_resource_mut::<ProjectSettings>() {
        current.extensions = settings.extensions;
    }
    Ok(())
}

fn form(settings: &ProjectSettings) -> Vec<Box<dyn Scene>> {
    let path = |path: &Path| path.to_string_lossy().into_owned();
    let export = &settings.export;
    let roots = settings
        .asset_roots
        .iter()
        .map(|(name, folder)| list_row(List::AssetRoots, name.clone(), path(folder), None))
        .collect();
    let include = export
        .include
        .iter()
        .map(|file| list_row(List::Include, String::new(), path(file), None))
        .collect();
    let placed = export
        .placed
        .iter()
        .map(|(file, delivery)| list_row(List::Placed, String::new(), path(file), Some(*delivery)))
        .collect();
    let scene = settings
        .startup_scene
        .as_deref()
        .map_or_else(String::new, path);
    vec![
        heading("Game"),
        text_row(
            Field::StartupScene,
            "Startup scene",
            scene,
            Some(pick_scene),
        ),
        text_row(
            Field::Instances,
            "Games started by Play",
            settings.game_instances.to_string(),
            None,
        ),
        text_row(
            Field::Arguments,
            "Arguments for the game",
            join_words(&settings.launch_arguments),
            None,
        ),
        text_row(
            Field::BuildCommand,
            "Build command",
            join_words(&settings.build_command),
            None,
        ),
        note("Without a build command, the editor runs cargo build."),
        heading("Assets"),
        list(List::AssetRoots, roots),
        note(
            "Asset paths start with the name of the folder, such as project://textures/a.png. Changes take effect when the project reopens.",
        ),
        switch(
            Switch::Mipmaps,
            "Make mipmaps for textures",
            settings.mipmaps,
        ),
        heading("Export"),
        text_row(
            Field::ExportName,
            "Name of the game",
            export.name.clone().unwrap_or_default(),
            None,
        ),
        delivery_row(export.assets),
        note(
            "Files are the easiest to look at and to replace. A pack is one file next to the program. Embedded assets are in the program, and need a new build for every change.",
        ),
        note("Store these files and folders in another way:"),
        list(List::Placed, placed),
        switch(
            Switch::CompressTextures,
            "Compress the textures of materials and models",
            export.compress_textures,
        ),
        switch(
            Switch::AllAssets,
            "Export all assets, also unused ones",
            export.all_assets,
        ),
        note(
            "Always export these files and folders, for assets that code loads by paths it puts together:",
        ),
        list(List::Include, include),
    ]
}

fn heading(title: &'static str) -> Box<dyn Scene> {
    Box::new(bsn! {
        Node { padding: UiRect::top(px(6)), flex_shrink: 0.0 }
        Children [ @text(title, 13.0, Weight::Medium, ink::E6) ]
    })
}

fn note(value: &'static str) -> Box<dyn Scene> {
    Box::new(bsn! {
        @label(value, ink::DIM)
        TextLayout { linebreak: LineBreak::WordBoundary }
        Node { flex_shrink: 0.0 }
    })
}

/// A text field that fills the rest of its row.
fn field(marker: impl Scene, value: String) -> impl Scene {
    let value = InitialValue(value);
    bsn! {
        @FeathersTextInputContainer
        Node { min_width: px(0), height: px(25), padding: UiRect::horizontal(px(6)) }
        BackgroundColor(colors::ITEM_BG)
        Children [ @FeathersTextInput @{marker} value ]
    }
}

fn text_row(
    field_kind: Field,
    title: &'static str,
    value: String,
    pick: Option<fn(&mut World)>,
) -> Box<dyn Scene> {
    let pick = pick.map(|pick| {
        let action = PickAction(pick);
        bsn! {
            @settings_button("Choose…")
            Node { flex_shrink: 0.0 }
            action
            on(run_pick)
        }
    });
    Box::new(bsn! {
        Node { column_gap: px(8), min_height: px(27), align_items: AlignItems::Center, flex_shrink: 0.0 }
        Children [
            Node { width: px(170), flex_shrink: 0.0 }
            Children [ @label(title, ink::DADA) ]
            --
            @field(bsn! { field_kind }, value)
            --
            @{pick}
        ]
    })
}

fn switch(kind: Switch, title: &'static str, checked: bool) -> Box<dyn Scene> {
    let checked = checked.then_some(bsn! { Checked });
    Box::new(bsn! {
        Node { column_gap: px(8), min_height: px(24), align_items: AlignItems::Center, flex_shrink: 0.0 }
        Children [
            @FeathersCheckbox
            TabIndex(0)
            kind
            @{checked}
            on(toggle)
            --
            @label(title, ink::DADA)
        ]
    })
}

fn toggle(change: On<ValueChange<bool>>, mut commands: Commands) {
    if change.value {
        commands.entity(change.source).insert(Checked);
    } else {
        commands.entity(change.source).remove::<Checked>();
    }
}

fn list(kind: List, rows: Vec<Box<dyn Scene>>) -> Box<dyn Scene> {
    let add = AddRow(kind);
    Box::new(bsn! {
        Node { flex_direction: FlexDirection::Column, row_gap: px(4), flex_shrink: 0.0 }
        Children [
            Node { flex_direction: FlexDirection::Column, row_gap: px(4) }
            kind
            Children [ {rows} ]
            --
            Node { flex_direction: FlexDirection::Row }
            Children [
                @settings_button("Add") add on(add_row)
            ]
        ]
    })
}

fn delivery_name(delivery: Delivery) -> &'static str {
    match delivery {
        Delivery::Files => "Files",
        Delivery::Packed => "Pack",
        Delivery::Embedded => "Embedded",
    }
}

fn delivery_button(delivery: Delivery) -> impl Scene {
    let choice = DeliveryChoice(delivery);
    bsn! {
        Button
        Node {
            width: px(90), height: px(25), flex_shrink: 0.0,
            align_items: AlignItems::Center, justify_content: JustifyContent::Center,
            border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        choice
        on(next_delivery)
        Children [ @label(delivery_name(delivery), ink::E6) DeliveryText Pickable::IGNORE ]
    }
}

fn next_delivery(
    event: On<Activate>,
    mut choices: Query<(&mut DeliveryChoice, &Children)>,
    mut texts: Query<&mut Text, With<DeliveryText>>,
) {
    let Ok((mut choice, children)) = choices.get_mut(event.entity) else {
        return;
    };
    choice.0 = match choice.0 {
        Delivery::Files => Delivery::Packed,
        Delivery::Packed => Delivery::Embedded,
        Delivery::Embedded => Delivery::Files,
    };
    let mut texts = texts.iter_many_mut(children);
    while let Some(Ok(mut text)) = texts.fetch_next() {
        text.0 = delivery_name(choice.0).into();
    }
}

fn delivery_row(delivery: Delivery) -> Box<dyn Scene> {
    Box::new(bsn! {
        Node { column_gap: px(8), min_height: px(27), align_items: AlignItems::Center, flex_shrink: 0.0 }
        Children [
            Node { width: px(170), flex_shrink: 0.0 }
            Children [ @label("Store assets as", ink::DADA) ]
            --
            @delivery_button(delivery)
        ]
    })
}

fn list_row(kind: List, name: String, path: String, delivery: Option<Delivery>) -> Box<dyn Scene> {
    let delivery = delivery.map(delivery_button);
    let name = (kind == List::AssetRoots).then(|| {
        bsn! {
            Node { width: px(170), flex_shrink: 0.0 }
            Children [ @field(bsn! { RowName }, name) ]
        }
    });
    Box::new(bsn! {
        Node { column_gap: px(8), align_items: AlignItems::Center }
        Children [
            @{name}
            --
            @field(bsn! { RowPath }, path)
            --
            @{delivery}
            --
            Button
            Node {
                width: px(25), height: px(25), flex_shrink: 0.0,
                align_items: AlignItems::Center, justify_content: JustifyContent::Center,
                border_radius: BorderRadius::all(px(4)),
            }
            BackgroundColor(Color::NONE)
            HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
            on(remove_row)
            Children [ @icon_sq(icons::X, 9.0, ink::A4A4) Pickable::IGNORE ]
        ]
    })
}

/// Adds a folder or file that the user chooses.
fn add_row(event: On<Activate>, buttons: Query<&AddRow>, mut commands: Commands) {
    let Ok(&AddRow(kind)) = buttons.get(event.entity) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let root = world.resource::<ProjectRoot>().0.clone();
        let picker = AsyncFileDialog::new()
            .set_title("Choose a folder in the project")
            .set_directory(&root);
        crate::dialog::open_folder(world, picker, move |world, folder| {
            let Some(path) = inside(&root, &folder) else {
                return show_error(world, "Choose a folder in the project's folder.");
            };
            let name = folder.file_name().unwrap_or_default().to_string_lossy();
            let name = name.replace(|ch: char| !ch.is_ascii_alphanumeric(), "_");
            let delivery = (kind == List::Placed).then_some(Delivery::Embedded);
            let row = list_row(kind, name, path, delivery);
            let mut lists = world.query::<(Entity, &List)>();
            let list = lists.iter(world).find(|(_, list)| **list == kind);
            if let Some((list, _)) = list {
                world.commands().spawn(ChildOf(list)).apply_scene(row);
            }
        });
    });
}

/// A path relative to the project, with slashes.
fn inside(root: &Path, path: &Path) -> Option<String> {
    let path = path.canonicalize().ok()?;
    let path = path.strip_prefix(root.canonicalize().ok()?).ok()?;
    let path = path.to_string_lossy().replace('\\', "/");
    (!path.is_empty()).then_some(path)
}

fn remove_row(event: On<Activate>, parents: Query<&ChildOf>, mut commands: Commands) {
    if let Ok(row) = parents.get(event.entity) {
        commands.entity(row.parent()).despawn();
    }
}

#[derive(Component, Clone, Copy)]
struct PickAction(fn(&mut World));

fn run_pick(event: On<Activate>, actions: Query<&PickAction>, mut commands: Commands) {
    if let Ok(&PickAction(pick)) = actions.get(event.entity) {
        commands.queue(pick);
    }
}

fn pick_scene(world: &mut World) {
    let root = world.resource::<ProjectRoot>().0.clone();
    let mut scenes = std::collections::BTreeSet::new();
    if let Err(error) = collect_files(&root, &mut scenes, &is_scene) {
        return show_error(world, error);
    }
    let scenes: Vec<String> = scenes
        .iter()
        .filter_map(|scene| inside(&root, scene))
        .collect();
    let items = scenes
        .iter()
        .map(|scene| picker::Item::new(scene.clone(), ""))
        .collect();
    picker::open(
        world,
        "Choose the startup scene",
        items,
        move |world, index| {
            let mut fields = world.query::<(&Field, &mut EditableText)>();
            for (field, mut text) in fields.iter_mut(world) {
                if *field == Field::StartupScene {
                    text.editor_mut().set_text(&scenes[index]);
                }
            }
        },
    );
}

fn close(world: &mut World) {
    let mut windows = world.query_filtered::<Entity, With<SettingsWindow>>();
    let windows: Vec<_> = windows.iter(world).collect();
    for window in windows {
        world.despawn(window);
    }
    world.resource_mut::<InputFocus>().clear();
}

fn cancel(_: On<Activate>, mut commands: Commands) {
    commands.queue(close);
}

fn save(_: On<Activate>, mut commands: Commands) {
    commands.queue(|world: &mut World| {
        if let Err(error) = save_form(world) {
            show_error(world, error);
        }
    });
}

fn save_form(world: &mut World) -> ProjectResult<()> {
    let root = world.resource::<ProjectRoot>().0.clone();
    let original = ProjectSettings::load(&root)?;
    let settings = read_form(world, original.clone())?;
    if settings != original || !root.join(PROJECT_FILE).exists() {
        save_settings(&root.join(PROJECT_FILE), &settings)?;
    }
    if let Some(mut current) = world.get_resource_mut::<ProjectSettings>() {
        current.extensions = settings.extensions;
    }
    close(world);
    Ok(())
}

fn read_form(world: &mut World, mut settings: ProjectSettings) -> ProjectResult<ProjectSettings> {
    let read = |text: &EditableText| text.value().to_string().trim().to_owned();
    for (field, input) in world.query::<(&Field, &EditableText)>().iter(world) {
        let value = read(input);
        match field {
            Field::StartupScene => {
                settings.startup_scene = (!value.is_empty()).then(|| value.into());
            }
            Field::Instances => {
                settings.game_instances = value
                    .parse()
                    .map_err(|_| "Enter a number for the games started by Play.")?;
            }
            Field::Arguments => settings.launch_arguments = split_words(&value)?,
            Field::BuildCommand => settings.build_command = split_words(&value)?,
            Field::ExportName => {
                settings.export.name = (!value.is_empty()).then_some(value);
            }
        }
    }
    if let Some(extensions) = settings_draft(world) {
        settings.extensions = extensions.clone();
    }
    for (switch, on) in world.query::<(&Switch, Has<Checked>)>().iter(world) {
        match switch {
            Switch::Mipmaps => settings.mipmaps = on,
            Switch::CompressTextures => settings.export.compress_textures = on,
            Switch::AllAssets => settings.export.all_assets = on,
        }
    }
    // The choices in rows are read with their lists.
    let mut rows = world.query::<(&DeliveryChoice, &ChildOf)>();
    let mut in_rows: BTreeMap<Entity, Delivery> = rows
        .iter(world)
        .map(|(choice, row)| (row.parent(), choice.0))
        .collect();
    let lists: Vec<_> = world
        .query::<(&List, Option<&Children>)>()
        .iter(world)
        .map(|(list, rows)| {
            let rows = rows.map(|rows| rows.to_vec()).unwrap_or_default();
            (*list, rows)
        })
        .collect();
    let mut names = world.query_filtered::<&EditableText, With<RowName>>();
    let mut paths = world.query_filtered::<&EditableText, With<RowPath>>();
    for (list, rows) in lists {
        let mut found: Vec<(String, PathBuf, Delivery)> = Vec::new();
        for row in rows {
            let delivery = in_rows.remove(&row).unwrap_or_default();
            let mut name = String::new();
            let mut path = String::new();
            for part in world.entity(row).get::<Children>().into_iter().flatten() {
                let mut parts = vec![*part];
                while let Some(part) = parts.pop() {
                    if let Ok(text) = names.get(world, part) {
                        name = read(text);
                    } else if let Ok(text) = paths.get(world, part) {
                        path = read(text);
                    }
                    parts.extend(world.entity(part).get::<Children>().into_iter().flatten());
                }
            }
            if !(name.is_empty() && path.is_empty()) {
                found.push((name, path.into(), delivery));
            }
        }
        match list {
            List::Include => {
                settings.export.include = found.into_iter().map(|(_, path, _)| path).collect();
            }
            List::Placed => {
                settings.export.placed = found
                    .into_iter()
                    .map(|(_, path, delivery)| (path, delivery))
                    .collect();
            }
            List::AssetRoots => {
                settings.asset_roots.clear();
                for (name, path, _) in found {
                    if settings.asset_roots.insert(name.clone(), path).is_some() {
                        return Err(format!("Two asset folders have the name {name}.").into());
                    }
                }
                if !settings.asset_roots.contains_key(PROJECT_ASSET_SOURCE) {
                    return Err(
                        "Keep an asset folder with the name project. New assets go there.".into(),
                    );
                }
            }
        }
    }
    // Only the choice for all other assets is left.
    if let Some(delivery) = in_rows.into_values().next() {
        settings.export.assets = delivery;
    }
    settings.validate()?;
    Ok(settings)
}

/// Writes a list as one line. Parts with spaces get quotes.
fn join_words(words: &[String]) -> String {
    let quoted = words.iter().map(|word| {
        if word.is_empty() || word.contains(|ch: char| ch.is_whitespace() || ch == '"') {
            format!("\"{}\"", word.replace('\\', "\\\\").replace('"', "\\\""))
        } else {
            word.clone()
        }
    });
    quoted.collect::<Vec<_>>().join(" ")
}

/// Splits a line at its spaces, except inside of quotes.
fn split_words(line: &str) -> ProjectResult<Vec<String>> {
    let mut words = Vec::new();
    let mut word: Option<String> = None;
    let mut quoted = false;
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '"' => {
                quoted = !quoted;
                word.get_or_insert_default();
            }
            // Outside of quotes, a backslash is part of a path on Windows.
            '\\' if quoted && matches!(chars.peek(), Some('"' | '\\')) => {
                word.get_or_insert_default().extend(chars.next());
            }
            ch if ch.is_whitespace() && !quoted => words.extend(word.take()),
            ch => word.get_or_insert_default().push(ch),
        }
    }
    if quoted {
        return Err(format!("A quote is missing in: {line}").into());
    }
    words.extend(word);
    Ok(words)
}

#[cfg(test)]
mod tests {
    use bevy::text::{FontCx, LayoutCx};

    use super::*;

    #[test]
    fn lines_split_into_words_and_back() {
        let words = |list: &[&str]| {
            list.iter()
                .map(|word| (*word).to_owned())
                .collect::<Vec<_>>()
        };
        for (list, line) in [
            (words(&[]), ""),
            (words(&["--level", "2"]), "--level 2"),
            (words(&["a b", "", "c\"d\\"]), r#""a b" "" "c\"d\\""#),
            (words(&[r"C:\games\x"]), r"C:\games\x"),
        ] {
            assert_eq!(join_words(&list), line);
            assert_eq!(split_words(line).unwrap(), list);
        }
        assert_eq!(split_words("  a\t--b=\"c d\" ").unwrap(), ["a", "--b=c d"]);
        assert!(split_words("\"a").is_err());
    }

    #[test]
    fn the_form_changes_only_what_the_user_changed() {
        let mut world = World::new();
        world.init_resource::<FontCx>();
        world.init_resource::<LayoutCx>();
        let input = |text: &str| EditableText::new(text);
        let original = ProjectSettings {
            version: 1,
            ..default()
        };
        world.spawn((Field::StartupScene, input(" assets/a.bsn ")));
        world.spawn((Field::Instances, input("2")));
        world.spawn((Field::Arguments, input("--fast \"a b\"")));
        world.spawn((Field::ExportName, input("")));
        world.spawn((Switch::Mipmaps, Checked));
        world.spawn(Switch::CompressTextures);
        let roots = world.spawn(List::AssetRoots).id();
        let row = |world: &mut World, list, name: &str, path: &str| {
            let row = world.spawn(ChildOf(list)).id();
            let name_field = world.spawn(ChildOf(row)).id();
            world.spawn((RowName, input(name), ChildOf(name_field)));
            world.spawn((RowPath, input(path), ChildOf(row)));
            row
        };
        let project = row(&mut world, roots, "project", "assets");
        row(&mut world, roots, "shared", "art");
        let include = world.spawn(List::Include).id();
        row(&mut world, include, "", "assets/voices");
        row(&mut world, include, "", "");

        let other = world.spawn_empty().id();
        world.spawn((DeliveryChoice(Delivery::Packed), ChildOf(other)));
        let placed = world.spawn(List::Placed).id();
        let ui = row(&mut world, placed, "", "assets/ui");
        world.spawn((DeliveryChoice(Delivery::Embedded), ChildOf(ui)));

        let settings = read_form(&mut world, original.clone()).unwrap();
        assert_eq!(settings.export.assets, Delivery::Packed);
        assert_eq!(
            settings.export.delivery("assets/a".as_ref()),
            Delivery::Packed
        );
        assert_eq!(
            settings.export.delivery("assets/ui/a".as_ref()),
            Delivery::Embedded
        );
        assert_eq!(settings.startup_scene, Some("assets/a.bsn".into()));
        assert_eq!(settings.game_instances, 2);
        assert_eq!(settings.launch_arguments, ["--fast", "a b"]);
        assert_eq!(settings.asset_roots["shared"], Path::new("art"));
        assert_eq!(settings.export.include, [PathBuf::from("assets/voices")]);
        assert_eq!(settings.export.name, None);
        assert!(settings.mipmaps && !settings.export.compress_textures);

        let twice = row(&mut world, roots, "shared", "other");
        assert!(read_form(&mut world, original.clone()).is_err());
        world.despawn(twice);
        world.despawn(project);
        assert!(read_form(&mut world, original).is_err());
    }
}
