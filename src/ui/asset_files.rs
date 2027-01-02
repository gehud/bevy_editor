//! Creates, renames, moves and deletes files and folders of the project in the Assets panel.

use std::{
    collections::BTreeSet,
    fs,
    path::{Path, PathBuf},
};

use bevy::{
    asset::AssetPath,
    ecs::change_detection::Tick,
    input_focus::tab_navigation::TabIndex,
    picking::events::{PointerClick, PointerDragDrop},
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    ui_widgets::Activate,
};

use super::{
    asset_browser::AssetBrowserState,
    context_menu, icons,
    inspector::{AssetSelection, AssetTarget, asset_roots, replace_shown_asset, selected_file},
    picker,
    style::colors,
    widgets::wide_button,
};
use crate::{
    editing::Selection,
    project::{PROJECT_ASSET_SOURCE, ProjectSettings},
    project_assets::{AssetChange, AssetChangeContext, Mention, RootPath},
};

type Error = Box<dyn std::error::Error>;

/// Files and folders with their new paths, or `None` to delete them.
type Changes = Vec<(RootPath, Option<RootPath>)>;

/// An entry of the Assets panel.
#[derive(Component, Clone, Default)]
pub(super) struct BrowserItem {
    pub path: RootPath,
    pub folder: bool,
}

/// A folder that entries can be dropped on.
#[derive(Component, Clone, Default)]
pub(super) struct FolderTarget(pub RootPath);

/// The files and folders that commands for assets work on.
#[derive(Resource, Default)]
pub(super) struct MarkedAssets {
    paths: BTreeSet<RootPath>,
    /// Where a range starts.
    anchor: Option<RootPath>,
    /// When the entity selection last changed. Selecting an entity clears the marks.
    entities: Option<Tick>,
    /// The asset the Inspector showed last.
    shown: Option<RootPath>,
}

impl MarkedAssets {
    fn set(&mut self, path: Option<RootPath>) {
        self.paths = path.iter().cloned().collect();
        self.anchor = path;
    }

    /// The marked entries if this is one of them, otherwise only this one.
    fn with(&self, path: &RootPath) -> Vec<RootPath> {
        if self.paths.contains(path) {
            self.paths.iter().cloned().collect()
        } else {
            vec![path.clone()]
        }
    }

    /// What to show next to the pointer while an entry is dragged.
    pub fn drag_name(
        &self,
        asset: Option<&AssetTarget>,
        item: Option<&BrowserItem>,
    ) -> Option<String> {
        if let Some(item) = item
            && let count @ 2.. = self.with(&item.path).len()
        {
            return Some(format!("{count} assets"));
        }
        let path = asset
            .map(|asset| asset.0.path())
            .or_else(|| item.map(|item| item.path.path.as_path()))?;
        asset
            .and_then(|asset| asset.0.label())
            .or_else(|| path.file_name()?.to_str())
            .map(str::to_owned)
    }
}

/// Whether a click adds to the marked entries instead of opening one.
pub(super) fn selects_more(keys: Option<&ButtonInput<KeyCode>>) -> bool {
    keys.is_some_and(|keys| toggles(keys) || extends(keys))
}

fn toggles(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ])
}

fn extends(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])
}

pub(super) fn mark_item(
    click: On<PointerClick>,
    items: Query<&BrowserItem>,
    parents: Query<&ChildOf>,
    children: Query<&Children>,
    keys: Res<ButtonInput<KeyCode>>,
    mut marks: ResMut<MarkedAssets>,
) {
    let Ok(item) = items.get(click.entity) else {
        return;
    };
    if click.button != PointerButton::Primary {
        return;
    }
    if extends(&keys) {
        // Expanded files keep their entry in a group of their own.
        let siblings: Vec<_> = parents
            .iter_ancestors(click.entity)
            .find_map(|parent| {
                let paths: Vec<_> = children
                    .iter_descendants_depth_first(parent)
                    .filter_map(|entity| Some(&items.get(entity).ok()?.path))
                    .collect();
                (paths.len() > 1).then_some(paths)
            })
            .unwrap_or_default();
        let position = |path: &RootPath| siblings.iter().position(|sibling| *sibling == path);
        let anchor = marks.anchor.as_ref().and_then(position);
        if let Some((from, to)) = anchor.zip(position(&item.path)) {
            let range = &siblings[from.min(to)..=from.max(to)];
            marks.paths = range.iter().copied().cloned().collect();
            return;
        }
    }
    if toggles(&keys) {
        if !marks.paths.remove(&item.path) {
            marks.paths.insert(item.path.clone());
        }
        marks.anchor = Some(item.path.clone());
    } else if item.folder && !extends(&keys) {
        // The click opens the folder.
        marks.set(None);
    } else {
        marks.set(Some(item.path.clone()));
    }
}

/// Marks the asset shown in the Inspector, and nothing once an entity is selected.
pub(super) fn follow_selection(
    shown: Res<AssetSelection>,
    entities: Res<Selection>,
    settings: Option<Res<ProjectSettings>>,
    mut marks: ResMut<MarkedAssets>,
) {
    let tick = entities.last_changed();
    if marks.entities != Some(tick) {
        let had = marks.entities.replace(tick);
        if had.is_some() && shown.path().is_none() {
            marks.set(None);
        }
    }
    if !shown.is_changed() {
        return;
    }
    let path = shown
        .path()
        .and_then(|path| RootPath::of(path, settings.as_deref()));
    // Clicks mark their entry themselves. This is for assets shown by other means.
    if path == marks.shown {
        return;
    }
    if path.as_ref().is_none_or(|path| !marks.paths.contains(path)) && shown.path().is_some() {
        marks.set(path.clone());
    }
    marks.shown = path;
}

pub(super) fn show_marks(
    marks: Res<MarkedAssets>,
    items: Query<(Entity, Ref<BrowserItem>, Has<Outline>)>,
    mut commands: Commands,
) {
    for (entity, item, outlined) in &items {
        if !marks.is_changed() && !item.is_added() {
            continue;
        }
        let marked = marks.paths.contains(&item.path);
        if marked && !outlined {
            commands
                .entity(entity)
                .insert(Outline::new(px(1), px(-1), colors::ACCENT));
        } else if !marked && outlined {
            commands.entity(entity).remove::<Outline>();
        }
    }
}

/// Right-clicking an entry marks it, unless it is marked already. Files have a menu of their own.
pub(super) fn folder_menu(
    mut click: On<PointerClick>,
    items: Query<&BrowserItem>,
    mut marks: ResMut<MarkedAssets>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary {
        return;
    }
    let Ok(item) = items.get(click.entity) else {
        return;
    };
    if !marks.paths.contains(&item.path) {
        marks.set(Some(item.path.clone()));
    }
    if !item.folder {
        return;
    }
    click.propagate(false);
    let position = click.pointer.position;
    commands.queue(move |world: &mut World| {
        context_menu::open(world, position, context_menu::ASSET_FOLDER, None);
    });
}

pub(super) fn empty_space_menu(
    mut click: On<PointerClick>,
    mut marks: ResMut<MarkedAssets>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary {
        return;
    }
    click.propagate(false);
    marks.set(None);
    let position = click.pointer.position;
    commands.queue(move |world: &mut World| {
        context_menu::open(world, position, context_menu::ASSETS, None);
    });
}

pub(super) fn drop_on_folder(
    mut drop: On<PointerDragDrop>,
    folders: Query<&FolderTarget>,
    items: Query<&BrowserItem>,
    marks: Res<MarkedAssets>,
    mut commands: Commands,
) {
    if drop.button != PointerButton::Primary {
        return;
    }
    let (Ok(FolderTarget(folder)), Ok(item)) = (folders.get(drop.entity), items.get(drop.dropped))
    else {
        return;
    };
    drop.propagate(false);
    let folder = folder.clone();
    let paths = marks.with(&item.path);
    commands.queue(move |world: &mut World| move_into(world, paths, &folder));
}

#[derive(Component, Clone, Copy)]
struct FileButton(fn(&mut World));

/// The buttons for the file shown in the Inspector.
pub(super) fn buttons() -> Vec<Box<dyn Scene>> {
    [
        ("Rename…", FileButton(rename_asset)),
        ("Move…", FileButton(move_assets)),
        ("Delete…", FileButton(delete_assets)),
    ]
    .into_iter()
    .map(|(title, button)| -> Box<dyn Scene> {
        Box::new(bsn! { @wide_button(icons::FILE, title) button TabIndex(0) on(press) })
    })
    .collect()
}

fn press(event: On<Activate>, buttons: Query<&FileButton>, mut commands: Commands) {
    if let Ok(&FileButton(run)) = buttons.get(event.entity) {
        commands.queue(move |world: &mut World| {
            // The button is about the shown file, whatever else is marked.
            let shown = selected_file(world);
            world.resource_mut::<MarkedAssets>().set(shown);
            run(world);
        });
    }
}

/// The marked files and folders, or the file in the Inspector.
fn selected(world: &mut World) -> Option<Vec<RootPath>> {
    let marks = &world.resource::<MarkedAssets>().paths;
    let paths: Vec<_> = if marks.is_empty() {
        selected_file(world).into_iter().collect()
    } else {
        marks.iter().cloned().collect()
    };
    if paths.is_empty() {
        show_error(
            world,
            "Select a file or folder of the project in the Assets panel first.",
        );
        return None;
    }
    Some(paths)
}

/// The files of the project whose names end with `ending`.
pub(super) fn project_files(world: &World, ending: &str) -> Vec<RootPath> {
    let Ok(roots) = asset_roots(world) else {
        return Vec::new();
    };
    let mut found = BTreeSet::new();
    let mut folders: Vec<_> = (roots.names().filter_map(|name| roots.folder(name).ok()))
        .map(Path::to_owned)
        .collect();
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder).into_iter().flatten().flatten() {
            let path = entry.path();
            // Links could lead back to a folder above.
            if entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push(path);
            } else if path.to_str().is_some_and(|path| path.ends_with(ending)) {
                found.extend(roots.find(&path));
            }
        }
    }
    found.into_iter().collect()
}

/// Marks an entry, for screenshots.
pub(crate) fn mark(world: &mut World, path: &str) {
    let path = AssetPath::parse(path);
    let root = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
    let path = RootPath::new(root, path.path());
    if let Some(folder) = path.parent() {
        super::asset_browser::show_folder(world, folder);
    }
    world.resource_mut::<MarkedAssets>().paths.insert(path);
}

fn show_error(world: &mut World, error: impl ToString) {
    crate::dialog::message(world, "Could not change the assets", error.to_string());
}

/// A name for a file or folder, without any folders in it.
fn check_name(name: &str) -> Result<(), Error> {
    if name.contains(['/', '\\']) || matches!(name, "." | "..") {
        return Err("A name cannot contain folders. Use Move for that.".into());
    }
    Ok(())
}

/// Creates a folder in the marked folder, or in the open one.
pub(crate) fn new_folder(world: &mut World) {
    let roots = match asset_roots(world) {
        Ok(roots) => roots,
        Err(error) => return show_error(world, error),
    };
    let marks = &world.resource::<MarkedAssets>().paths;
    let marked = marks.first().filter(|_| marks.len() == 1);
    let parent = marked
        .filter(|path| roots.full(path).is_ok_and(|path| path.is_dir()))
        .cloned()
        .unwrap_or_else(|| world.resource::<AssetBrowserState>().target_folder());
    crate::dialog::prompt(world, "New Folder", "", "Create", move |world, name| {
        let result = check_name(&name).and_then(|()| {
            fs::create_dir_all(roots.folder(&parent.root)?)?;
            let path = roots.full(&parent.join(&name))?;
            fs::create_dir(path).map_err(|error| format!("{name}: {error}").into())
        });
        if let Err(error) = result {
            show_error(world, error);
        }
    });
}

pub(crate) fn rename_asset(world: &mut World) {
    let Some(paths) = selected(world) else {
        return;
    };
    let [path] = paths.as_slice() else {
        return show_error(world, "Select only one file or folder to rename.");
    };
    let path = path.clone();
    let name = path.path.file_name().unwrap_or_default().to_string_lossy();
    let old = name.clone().into_owned();
    crate::dialog::prompt(
        world,
        "Rename",
        old.clone(),
        "Rename",
        move |world, name| {
            if name == old {
                return;
            }
            if let Err(error) = check_name(&name) {
                return show_error(world, error);
            }
            let target = RootPath::new(path.root.clone(), path.path.with_file_name(name));
            change(world, vec![(path, Some(target))]);
        },
    );
}

/// Asks for a folder, and moves the marked files and folders there.
pub(crate) fn move_assets(world: &mut World) {
    let Some(paths) = selected(world) else {
        return;
    };
    let folders = asset_roots(world).and_then(|roots| {
        let mut folders: Vec<_> = roots
            .names()
            .filter(|name| roots.folder(name).is_ok_and(Path::is_dir))
            .map(|name| RootPath::new(name, ""))
            .collect();
        let mut next = 0;
        while let Some(folder) = folders.get(next).cloned() {
            for entry in fs::read_dir(roots.folder(&folder.root)?.join(&folder.path))? {
                let entry = entry?;
                let path = folder.join(entry.file_name());
                // A folder cannot move into itself.
                if entry.file_type()?.is_dir() && !paths.contains(&path) {
                    folders.push(path);
                }
            }
            next += 1;
        }
        // The project's assets folder comes first.
        folders.sort_by_cached_key(|folder| (folder.root != PROJECT_ASSET_SOURCE, folder.clone()));
        Ok(folders)
    });
    let folders = match folders {
        Ok(folders) => folders,
        Err(error) => return show_error(world, error),
    };
    let items = folders
        .iter()
        .map(|folder| picker::Item::new(tree_path(folder), ""))
        .collect();
    picker::open(world, "Move to folder…", items, move |world, index| {
        move_into(world, paths, &folders[index]);
    });
}

/// The path as the tree of the Assets panel shows it, such as `project/textures`.
fn tree_path(folder: &RootPath) -> String {
    let parts = folder.path.iter().map(|part| part.to_string_lossy());
    let parts: Vec<_> = std::iter::once(folder.root.as_str().into())
        .chain(parts)
        .collect();
    parts.join("/")
}

fn move_into(world: &mut World, paths: Vec<RootPath>, folder: &RootPath) {
    let changes: Changes = paths
        .into_iter()
        .filter(|path| path.parent().as_ref() != Some(folder) && path != folder)
        .filter_map(|path| {
            let target = folder.join(path.path.file_name()?);
            Some((path, Some(target)))
        })
        .collect();
    if !changes.is_empty() {
        change(world, changes);
    }
}

pub(crate) fn delete_assets(world: &mut World) {
    if let Some(paths) = selected(world) {
        change(world, paths.into_iter().map(|path| (path, None)).collect());
    }
}

/// A change whose references are being read in the background.
#[derive(Resource)]
struct Pending(Task<Result<AssetChange, String>>, Changes);

fn change(world: &mut World, changes: Changes) {
    if world.contains_resource::<Pending>() {
        return show_error(
            world,
            "Another change of the assets is still being prepared.",
        );
    }
    match AssetChangeContext::capture(world) {
        Ok(context) => {
            let copy = changes.clone();
            let task = IoTaskPool::get()
                .spawn(async move { context.prepare(&copy).map_err(|error| error.to_string()) });
            world.insert_resource(Pending(task, changes));
        }
        Err(error) => show_error(world, error),
    }
}

pub(super) fn finish(world: &mut World) {
    let Some(result) = world
        .get_resource_mut::<Pending>()
        .and_then(|mut pending| check_ready(&mut pending.0))
    else {
        return;
    };
    let Some(Pending(_, changes)) = world.remove_resource::<Pending>() else {
        return;
    };
    match result {
        Ok(plan) => confirm(world, plan, changes),
        Err(error) => show_error(world, error),
    }
}

/// How many paths a dialog lists.
const LISTED: usize = 12;

fn list(message: &mut String, title: &str, paths: &[impl ToString]) {
    if paths.is_empty() {
        return;
    }
    message.push_str(&format!("\n\n{title}:"));
    for path in &paths[..paths.len().min(LISTED)] {
        message.push_str(&format!("\n{}", path.to_string()));
    }
    if paths.len() > LISTED {
        message.push_str(&format!("\nand {} more", paths.len() - LISTED));
    }
}

/// A line of code with its place, short enough for a dialog.
pub(super) fn code_line(mention: &Mention, root: &Path) -> String {
    const LONGEST: usize = 70;
    let file = mention.file.strip_prefix(root).unwrap_or(&mention.file);
    let mut text: String = mention.text.chars().take(LONGEST).collect();
    if text.len() < mention.text.len() {
        text.push('…');
    }
    format!("{}:{}: {text}", file.display(), mention.line)
}

fn confirm(world: &mut World, plan: AssetChange, changes: Changes) {
    let deleting = changes.iter().any(|(_, to)| to.is_none());
    let harmless = plan.documents.is_empty()
        && plan.models.is_empty()
        && plan.unreadable.is_empty()
        && plan.shaders.is_empty()
        && plan.shaders_by_hand.is_empty()
        && plan.code.is_empty()
        && plan.code_by_hand.is_empty()
        && plan.open_tabs.is_empty();
    // Moving something back is easy, so ask only if other files change with it.
    if !deleting && harmless {
        return finish_change(world, plan, changes);
    }
    let mut message = match changes.as_slice() {
        [(from, Some(to))] => format!("Move {from} to {to}?"),
        [(from, None)] => format!("Permanently delete {from}?"),
        _ if deleting => format!("Permanently delete {} files?", plan.file_count()),
        _ => format!("Move {} files?", plan.file_count()),
    };
    if deleting && changes.len() == 1 && plan.file_count() > 1 {
        message.push_str(&format!(" It contains {} files.", plan.file_count()));
    }
    let root = world
        .get_resource::<crate::ProjectRoot>()
        .and_then(|root| root.0.canonicalize().ok())
        .unwrap_or_default();
    let short = |paths: &[PathBuf]| -> Vec<String> {
        let paths = paths.iter();
        paths
            .map(|path| {
                path.strip_prefix(&root)
                    .unwrap_or(path)
                    .display()
                    .to_string()
            })
            .collect()
    };
    if deleting && changes.len() > 1 {
        let paths: Vec<_> = changes.iter().map(|(path, _)| path).collect();
        list(&mut message, "Selected", &paths);
    }
    let (documents, models) = (short(&plan.documents), short(&plan.models));
    let keeps = !deleting && !plan.updates.assets;
    let title = |updated, kept| if keeps { kept } else { updated };
    list(
        &mut message,
        title(
            "Files that refer to them",
            "Files that refer to them, and keep the old paths",
        ),
        &documents,
    );
    list(
        &mut message,
        title(
            "Models that refer to them",
            "Models that refer to them, and keep the old paths",
        ),
        &models,
    );
    list(
        &mut message,
        "These files could not be read. They do not mention the assets and stay unchanged",
        &short(&plan.unreadable),
    );
    list(
        &mut message,
        "Shaders that import them",
        &short(&plan.shaders),
    );
    list(
        &mut message,
        "Shaders whose imports you have to change yourself",
        &short(&plan.shaders_by_hand),
    );
    let lines = |lines: &[Mention]| -> Vec<String> {
        lines.iter().map(|line| code_line(line, &root)).collect()
    };
    list(
        &mut message,
        "Lines of code that change",
        &lines(&plan.code),
    );
    let title = match (deleting, plan.updates.code) {
        (true, _) => "Lines of code that may refer to them",
        (false, true) => "Lines of code that may refer to them. Check them yourself",
        (false, false) => "Lines of code that may refer to them, and stay as they are",
    };
    list(&mut message, title, &lines(&plan.code_by_hand));
    if !plan.code.is_empty() {
        message.push_str("\n\nBuild the game again afterwards. The paths are in the program.");
    }
    if plan.blocked {
        message.push_str("\n\nRemove these references before you delete the assets.");
        return crate::dialog::message(world, "Assets are in use", message);
    }
    if !plan.open_tabs.is_empty() {
        message.push_str("\n\nAffected open scenes will reload with a fresh undo history.");
    }
    let action = if deleting { "Delete" } else { "Move" };
    let title = format!("{action} Assets");
    crate::dialog::ask(
        world,
        &title,
        message,
        &[action, "Cancel"],
        move |world, choice| {
            if choice == Some(0) {
                finish_change(world, plan, changes);
            }
        },
    );
}

fn finish_change(world: &mut World, plan: AssetChange, changes: Changes) {
    if let Err(error) = apply(world, plan, changes) {
        show_error(world, error);
    }
}

fn apply(world: &mut World, plan: AssetChange, changes: Changes) -> Result<(), Error> {
    use crate::scene_file::{SceneDocuments, close_tab, open_tab, select_tab};

    let documents = world.resource::<SceneDocuments>();
    let active = documents.tabs[documents.active].id;
    let mut reopen: Vec<_> = documents
        .tabs
        .iter()
        .filter(|tab| plan.open_tabs.contains(&tab.id))
        .filter_map(|tab| {
            let path = tab.path.clone()?;
            let path = match plan.target(&path) {
                Some(target) => target?,
                None => path,
            };
            Some((tab.id, path))
        })
        .collect();
    // The tab opened last becomes the active one.
    reopen.sort_by_key(|(id, _)| *id == active);
    let close = plan.open_tabs.clone();
    let shown = selected_file(world);
    plan.commit(world)?;
    for id in close {
        close_tab(world, id);
    }
    for (_, path) in &reopen {
        open_tab(world, path);
    }
    select_tab(world, active);

    // Keep showing the file, wherever it is now.
    let moved = shown.and_then(|shown| {
        changes.iter().find_map(|(from, to)| {
            let rest = shown.inside(from)?;
            Some(to.as_ref().map(|to| {
                let inside = rest != Path::new("");
                if inside { to.join(rest) } else { to.clone() }
            }))
        })
    });
    if let Some(path) = moved {
        replace_shown_asset(world, path);
    }
    let shown = selected_file(world);
    let mut marks = world.resource_mut::<MarkedAssets>();
    marks.set(None);
    marks.shown = shown;
    marks.paths = changes.into_iter().filter_map(|(_, to)| to).collect();
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::{
        ProjectRoot,
        dialog::{Dialogs, answer_prompt_with, answer_with},
        scene_file::SceneDocuments,
    };

    /// Waits until the references are read.
    fn settle(app: &mut App) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while app.world().contains_resource::<Pending>() {
            assert!(Instant::now() < deadline, "the change is not ready");
            app.update();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn marked(app: &App) -> Vec<RootPath> {
        let marks = &app.world().resource::<MarkedAssets>().paths;
        marks.iter().cloned().collect()
    }

    #[test]
    fn folders_are_created_renamed_moved_and_deleted() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("a.png"), "a").unwrap();
        fs::write(assets.join("b.png"), "b").unwrap();
        let model = r#"{"images":[{"uri":"b.png"}]}"#;
        fs::write(assets.join("ship.gltf"), model).unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::world_serialization::WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ))
        .init_resource::<Selection>()
        .init_resource::<Dialogs>()
        .init_resource::<AssetSelection>()
        .init_resource::<AssetBrowserState>()
        .init_resource::<MarkedAssets>()
        .insert_resource(ProjectRoot(project.path().into()))
        .add_systems(Update, (finish, follow_selection).chain());
        assert!(!app.world().resource::<SceneDocuments>().tabs.is_empty());

        new_folder(app.world_mut());
        answer_prompt_with(app.world_mut(), "textures");
        assert!(assets.join("textures").is_dir());
        new_folder(app.world_mut());
        answer_prompt_with(app.world_mut(), "../outside");
        answer_with(app.world_mut(), "OK");
        assert!(!project.path().join("outside").exists());

        // Nothing refers to this file, so it moves without a question.
        let shown = AssetPath::from("a.png").with_source(PROJECT_ASSET_SOURCE);
        crate::ui::show_asset(app.world_mut(), shown);
        app.update();
        assert_eq!(marked(&app), ["a.png".into()]);
        move_into(app.world_mut(), vec!["a.png".into()], &"textures".into());
        settle(&mut app);
        assert!(assets.join("textures/a.png").exists());
        let shown = selected_file(app.world()).unwrap();
        assert_eq!(shown, "textures/a.png".into());

        // The model that uses the other one changes too, so the editor asks first.
        let paths = vec!["b.png".into()];
        move_into(app.world_mut(), paths, &"textures".into());
        settle(&mut app);
        assert!(assets.join("b.png").exists());
        answer_with(app.world_mut(), "Move");
        assert!(assets.join("textures/b.png").exists());
        let model = fs::read_to_string(assets.join("ship.gltf")).unwrap();
        assert!(model.contains("textures/b.png"));

        let marks = |app: &mut App, path: &str| {
            let mut marks = app.world_mut().resource_mut::<MarkedAssets>();
            marks.set(Some(path.into()));
        };
        marks(&mut app, "textures");
        rename_asset(app.world_mut());
        answer_prompt_with(app.world_mut(), "images");
        settle(&mut app);
        answer_with(app.world_mut(), "Move");
        assert_eq!(marked(&app), ["images".into()]);
        let shown = selected_file(app.world()).unwrap();
        assert_eq!(shown, "images/a.png".into());

        delete_assets(app.world_mut());
        settle(&mut app);
        // The model still uses a texture in it.
        answer_with(app.world_mut(), "OK");
        assert!(assets.join("images").exists());
        fs::remove_file(assets.join("ship.gltf")).unwrap();
        delete_assets(app.world_mut());
        settle(&mut app);
        answer_with(app.world_mut(), "Delete");
        assert!(!app.world().resource::<Dialogs>().is_busy());
        assert!(!assets.join("images").exists());
        assert!(selected_file(app.world()).is_none());
    }
}
