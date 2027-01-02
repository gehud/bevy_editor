//! Creates, renames, moves and deletes files and folders of the project in the Assets panel.

use std::{
    collections::{BTreeSet, HashSet},
    fs, io,
    path::{Path, PathBuf},
};

use bevy::{
    a11y::AccessibilityNode,
    asset::AssetPath,
    input_focus::{InputFocus, tab_navigation::TabIndex},
    picking::events::PointerDragDrop,
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    ui_widgets::Activate,
};

use super::{
    asset_browser::{
        AssetBrowserState, AssetColumn, Key, Layout, Rescan, Select, ShownItems, has_focus,
        show_in_panel, show_new, stem, target_folder,
    },
    hierarchy::{RowEntity, SceneTreeState},
    icons,
    inspector::{AssetSelection, AssetTarget, asset_roots, replace_shown_asset, selected_file},
    picker,
    style::{HoverBackground, colors},
    widgets::wide_button,
};
use crate::{
    editing::Selection,
    project::PROJECT_ASSET_SOURCE,
    project_assets::{AssetChange, AssetChangeContext, Mention, RootPath, Roots, TrashError},
};

type Error = Box<dyn std::error::Error>;

/// Files and folders with their new paths, or `None` to delete them.
type Changes = Vec<(RootPath, Option<RootPath>)>;

/// An entry of the Assets panel.
#[derive(Component, Clone, Default)]
pub(super) struct BrowserItem {
    pub key: Key,
    pub column: AssetColumn,
    /// Its color while it is not selected.
    pub background: Color,
}

/// A folder that entries can be dropped on.
#[derive(Component, Clone, Default)]
pub(super) struct FolderTarget(pub RootPath);

/// The selected entries of the Assets panel. Commands for assets work on them.
#[derive(Resource, Default)]
pub(super) struct MarkedAssets {
    keys: HashSet<Key>,
    /// The entry that was selected last.
    current: Option<Key>,
    /// Where a range starts.
    anchor: Option<Key>,
    /// The same folder can be in both columns.
    column: AssetColumn,
    /// The selected objects. Selecting others clears the marks.
    entities: Vec<Entity>,
    /// The asset the Inspector showed last.
    shown: Option<AssetPath<'static>>,
}

impl MarkedAssets {
    pub fn set(&mut self, key: Option<Key>, column: AssetColumn) {
        self.keys = key.iter().cloned().collect();
        self.anchor = key.clone();
        self.current = key;
        self.column = column;
    }

    pub fn clear(&mut self) {
        self.set(None, self.column);
    }

    pub fn contains(&self, key: &Key) -> bool {
        self.keys.contains(key)
    }

    pub fn keys(&self) -> &HashSet<Key> {
        &self.keys
    }

    pub fn current(&self) -> Option<&Key> {
        self.current.as_ref()
    }

    pub fn column(&self) -> AssetColumn {
        self.column
    }

    /// Changes the selection as a click on `key` does. `list` is what the column shows.
    pub fn select(&mut self, key: &Key, column: AssetColumn, how: Select, list: &[Key]) {
        if column != self.column || how == Select::Only {
            return self.set(Some(key.clone()), column);
        }
        if how == Select::Range {
            let position = |key: &Key| list.iter().position(|other| other == key);
            let anchor = self.anchor.as_ref().and_then(position);
            let Some((from, to)) = anchor.zip(position(key)) else {
                return self.set(Some(key.clone()), column);
            };
            let range = &list[from.min(to)..=from.max(to)];
            self.keys = range.iter().cloned().collect();
            self.current = Some(key.clone());
            return;
        }
        if !self.keys.remove(key) {
            self.keys.insert(key.clone());
        }
        self.current = Some(key.clone());
        self.anchor = Some(key.clone());
    }

    pub fn select_all(&mut self, column: AssetColumn, list: &[Key]) {
        // Favorites are no files.
        let all = list
            .iter()
            .filter(|key| matches!(key, Key::Folder(_) | Key::Asset(_)));
        self.keys = all.cloned().collect();
        self.column = column;
        if self
            .current
            .as_ref()
            .is_none_or(|key| !self.keys.contains(key))
        {
            self.current = list.iter().find(|key| self.keys.contains(key)).cloned();
            self.anchor = self.current.clone();
        }
    }

    /// The selected files and folders that can be changed. What is in a selected folder goes with
    /// the folder.
    pub fn paths(&self) -> Vec<RootPath> {
        let paths: BTreeSet<_> = self.keys.iter().filter_map(Key::path).collect();
        let inside = |path: &RootPath| {
            std::iter::successors(path.parent(), RootPath::parent)
                .any(|folder| paths.contains(&folder))
        };
        paths.iter().filter(|path| !inside(path)).cloned().collect()
    }

    /// The selected entries if this is one of them, otherwise only this one.
    fn with(&self, key: &Key) -> Vec<RootPath> {
        if self.keys.contains(key) {
            self.paths()
        } else {
            key.path().into_iter().collect()
        }
    }

    /// What to show next to the pointer while an entry is dragged.
    pub fn drag_name(
        &self,
        asset: Option<&AssetTarget>,
        item: Option<&BrowserItem>,
    ) -> Option<String> {
        if let Some(item) = item
            && let count @ 2.. = self.with(&item.key).len()
        {
            return Some(format!("{count} assets"));
        }
        if let Some(AssetTarget(path)) = asset {
            let name = path.label().or_else(|| path.path().file_name()?.to_str());
            return name.map(str::to_owned);
        }
        match &item?.key {
            Key::Folder(folder) if folder.editable().is_some() => Some(folder.name()),
            _ => None,
        }
    }
}

pub(super) fn toggles(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([
        KeyCode::ControlLeft,
        KeyCode::ControlRight,
        KeyCode::SuperLeft,
        KeyCode::SuperRight,
    ])
}

pub(super) fn extends(keys: &ButtonInput<KeyCode>) -> bool {
    keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight])
}

/// Selects the asset shown in the Inspector, and nothing once an entity is selected.
pub(super) fn follow_selection(
    shown: Res<AssetSelection>,
    entities: Res<Selection>,
    browser: Res<AssetBrowserState>,
    mut marks: ResMut<MarkedAssets>,
) {
    // Saving a scene touches the selection too, without changing it.
    if entities.is_changed() && marks.entities != entities.entities() {
        marks.entities = entities.entities().to_vec();
        if !marks.entities.is_empty() && shown.path().is_none() {
            marks.clear();
        }
    }
    if !shown.is_changed() {
        return;
    }
    let path = shown.path().cloned();
    // Clicks select their entry themselves. This is for assets shown by other means.
    if path == marks.shown {
        return;
    }
    if let Some(path) = &path {
        let key = Key::Asset(path.clone());
        if !marks.contains(&key) {
            let column = match browser.layout() {
                Layout::OneColumn => AssetColumn::Tree,
                Layout::TwoColumns => AssetColumn::Folder,
            };
            marks.set(Some(key), column);
        }
    }
    marks.shown = path;
}

/// Empties the Inspector, for entries that it cannot show.
pub(super) fn show_nothing(world: &mut World) {
    replace_shown_asset(world, None);
    world.resource_mut::<MarkedAssets>().shown = None;
}

/// Colors the selected entries. They are gray while the keys go to another panel.
pub(super) fn show_marks(
    marks: Res<MarkedAssets>,
    focus: Res<InputFocus>,
    columns: Query<(), With<AssetColumn>>,
    mut items: Query<(
        Ref<BrowserItem>,
        &mut BackgroundColor,
        &mut HoverBackground,
        &mut AccessibilityNode,
    )>,
    mut had_focus: Local<bool>,
) {
    let focused = has_focus(&focus, &columns);
    let changed = marks.is_changed() || std::mem::replace(&mut *had_focus, focused) != focused;
    for (item, mut background, mut hover, mut node) in &mut items {
        if !changed && !item.is_added() {
            continue;
        }
        let marked = marks.contains(&item.key) && marks.column == item.column;
        let (normal, hovered) = match (marked, focused) {
            (true, true) => (colors::SELECTED, colors::SELECTED),
            (true, false) => (colors::ITEM_BG_ACTIVE, colors::ITEM_BG_ACTIVE),
            (false, _) => (item.background, colors::ITEM_BG),
        };
        if background.0 != normal {
            background.0 = normal;
        }
        if hover.normal != normal || hover.hover != hovered {
            hover.normal = normal;
            hover.hover = hovered;
        }
        if node.is_selected() != Some(marked) {
            node.set_selected(marked);
        }
    }
}

/// Moves assets into the folder, and makes scenes of objects from the Scene Tree.
pub(super) fn drop_on_folder(
    mut drop: On<PointerDragDrop>,
    folders: Query<&FolderTarget>,
    items: Query<&BrowserItem>,
    rows: Query<(), With<RowEntity>>,
    tree: Res<SceneTreeState>,
    marks: Res<MarkedAssets>,
    mut commands: Commands,
) {
    if drop.button != PointerButton::Primary {
        return;
    }
    let Ok(FolderTarget(folder)) = folders.get(drop.entity) else {
        return;
    };
    let folder = folder.clone();
    if let Ok(item) = items.get(drop.dropped) {
        drop.propagate(false);
        let paths = marks.with(&item.key);
        commands.queue(move |world: &mut World| move_into(world, paths, &folder));
    } else if rows.contains(drop.dropped)
        && let Some(entities) = tree.dragged()
    {
        drop.propagate(false);
        let entities = entities.to_vec();
        commands.queue(move |world: &mut World| {
            super::inspector::make_scene(world, entities, &folder);
        });
    }
}

/// Keeps a folder above the tree.
pub(super) fn drop_on_favorites(
    mut drop: On<PointerDragDrop>,
    items: Query<&BrowserItem>,
    mut browser: ResMut<AssetBrowserState>,
) {
    if drop.button == PointerButton::Primary
        && let Ok(item) = items.get(drop.dropped)
        && let Key::Folder(folder) = &item.key
    {
        drop.propagate(false);
        browser.add_favorite_folder(folder.clone());
    }
}

#[derive(Component, Clone, Copy)]
struct FileButton(fn(&mut World));

/// The buttons for the file shown in the Inspector.
pub(super) fn buttons() -> Vec<Box<dyn Scene>> {
    [
        ("Rename", FileButton(rename_asset)),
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
            if let Some(shown) = world.resource::<AssetSelection>().path().cloned() {
                let mut marks = world.resource_mut::<MarkedAssets>();
                let column = marks.column;
                marks.set(Some(Key::Asset(shown)), column);
            }
            run(world);
        });
    }
}

/// The selected files and folders, or the file in the Inspector.
fn selected(world: &mut World) -> Option<Vec<RootPath>> {
    let marks = world.resource::<MarkedAssets>();
    let paths: Vec<_> = if marks.keys.is_empty() {
        selected_file(world).into_iter().collect()
    } else {
        marks.paths()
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

/// Shows and selects an entry, for screenshots.
pub(crate) fn mark(world: &mut World, path: &str) {
    let path = AssetPath::parse(path).into_owned();
    let root = path.source().as_str().unwrap_or(PROJECT_ASSET_SOURCE);
    let place = RootPath::new(root, path.path());
    let folder = asset_roots(world)
        .and_then(|roots| roots.full(&place))
        .is_ok_and(|path| path.is_dir());
    let key = if folder {
        Key::Folder(place.into())
    } else {
        Key::Asset(path)
    };
    let more = world.resource::<MarkedAssets>().keys.clone();
    show_in_panel(world, &key);
    world.resource_mut::<MarkedAssets>().keys.extend(more);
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

/// A name that is not taken in a folder: `crate.png`, then `crate 1.png`.
pub(super) fn free_name(folder: &Path, name: &str) -> String {
    let stem = stem(name);
    let extension = &name[stem.len()..];
    // A copy of `crate 1.png` is `crate 2.png`.
    let base = match stem.rsplit_once(' ') {
        Some((base, number)) if number.parse::<u32>().is_ok() && !base.is_empty() => base,
        _ => stem,
    };
    let taken = |name: &str| fs::symlink_metadata(folder.join(name)).is_ok();
    if !taken(name) {
        return name.to_owned();
    }
    (1u32..)
        .map(|number| format!("{base} {number}{extension}"))
        .find(|name| !taken(name))
        .expect("a folder does not have that many files")
}

/// The place for a new file in the folder that is open in the Assets panel.
pub(super) fn new_place(world: &World, name: &str) -> Result<(RootPath, PathBuf), Error> {
    let roots = asset_roots(world)?;
    let folder = target_folder(world).ok_or("Files cannot be added to this folder.")?;
    // The folder of a root is created with its first file.
    fs::create_dir_all(roots.folder(&folder.root)?)?;
    let path = roots.folder(&folder.root)?.join(&folder.path);
    let place = folder.join(free_name(&path, name));
    let file = roots.full(&place)?;
    Ok((place, file))
}

pub(crate) fn new_folder(world: &mut World) {
    let result = new_place(world, "New Folder").and_then(|(place, folder)| {
        fs::create_dir(folder)?;
        Ok(place)
    });
    match result {
        Ok(place) => show_new(world, Key::new(place, true)),
        Err(error) => show_error(world, error),
    }
}

/// Shows the selected asset in the folder that it is in.
pub(crate) fn show_asset_folder(world: &mut World) {
    let current = world.resource::<MarkedAssets>().current().cloned();
    let shown = || world.resource::<AssetSelection>().path().cloned();
    let Some(key) = current.or_else(|| shown().map(Key::Asset)) else {
        return show_error(world, "Select an asset first.");
    };
    super::project_menu::show_panel(world, "assets");
    show_in_panel(world, &key);
}

/// Keeps the selected folders above the tree.
pub(crate) fn add_favorite(world: &mut World) {
    let marks = world.resource::<MarkedAssets>().keys.iter();
    let folders: Vec<_> = marks
        .filter_map(|key| match key {
            Key::Folder(folder) => Some(folder.clone()),
            _ => None,
        })
        .collect();
    if folders.is_empty() {
        return show_error(world, "Select a folder in the Assets panel first.");
    }
    let mut browser = world.resource_mut::<AssetBrowserState>();
    for folder in folders {
        browser.add_favorite_folder(folder);
    }
}

/// Turns the name of the selected entry into a text field.
pub(crate) fn rename_asset(world: &mut World) {
    let Some(paths) = selected(world) else {
        return;
    };
    let [path] = paths.as_slice() else {
        return show_error(world, "Select only one file or folder to rename.");
    };
    let folder = world
        .resource::<MarkedAssets>()
        .keys
        .contains(&Key::new(path.clone(), true));
    let key = Key::new(path.clone(), folder);
    super::project_menu::show_panel(world, "assets");
    let listed = world.resource::<ShownItems>();
    let column = world.resource::<MarkedAssets>().column;
    if !listed.of(column).contains(&key) {
        show_in_panel(world, &key);
    }
    let column = world.resource::<MarkedAssets>().column;
    world
        .resource_mut::<AssetBrowserState>()
        .start_renaming(key, column);
}

/// Ends the renaming of an entry. Without a name, the user gave up.
pub(super) fn rename_item(world: &mut World, key: Key, name: Option<String>) {
    let mut state = world.resource_mut::<AssetBrowserState>();
    if !state.stop_renaming(&key) {
        return;
    }
    let Some(name) = name else {
        return;
    };
    if let Key::Favorite(index) = key {
        return state.name_favorite(index, &name);
    }
    let Some(path) = key.path() else {
        return;
    };
    if let Err(error) = check_name(&name) {
        return show_error(world, error);
    }
    let target = RootPath::new(path.root.clone(), path.path.with_file_name(name));
    change(world, vec![(path, Some(target))], Deletion::Ask);
}

/// Copies of files and folders that are made in the background.
#[derive(Resource)]
struct Copies(Task<Result<Vec<(RootPath, bool)>, String>>);

/// Copies the selected files and folders next to themselves, with the settings in their `.meta`
/// files. The copies refer to the same assets as the originals.
pub(crate) fn duplicate_assets(world: &mut World) {
    let Some(paths) = selected(world) else {
        return;
    };
    if world.contains_resource::<Copies>() {
        return show_error(world, "Other assets are still being copied.");
    }
    let roots = match asset_roots(world) {
        Ok(roots) => roots,
        Err(error) => return show_error(world, error),
    };
    let task = IoTaskPool::get()
        .spawn(async move { copy_all(&roots, &paths).map_err(|error| error.to_string()) });
    world.insert_resource(Copies(task));
}

fn copy_all(roots: &Roots, paths: &[RootPath]) -> Result<Vec<(RootPath, bool)>, Error> {
    let mut copies = Vec::new();
    for path in paths {
        let file = roots.full(path)?;
        let name = path.path.file_name().ok_or("This has no name")?;
        let folder = file.parent().ok_or("This is in no folder")?;
        let name = free_name(folder, &name.to_string_lossy());
        let copy = folder.join(&name);
        let is_folder = file.is_dir();
        let result = if is_folder {
            copy_folder(&file, &copy)
        } else {
            copy_file(&file, &copy).and_then(|()| {
                let meta = crate::project_assets::sidecar(&file);
                if meta.is_file() {
                    copy_file(&meta, &crate::project_assets::sidecar(&copy))?;
                }
                Ok(())
            })
        };
        result.map_err(|error| format!("{path}: {error}"))?;
        copies.push((
            RootPath::new(&path.root, path.path.with_file_name(name)),
            is_folder,
        ));
    }
    Ok(copies)
}

/// Copies a file, and never replaces one.
fn copy_file(from: &Path, to: &Path) -> io::Result<()> {
    let mut source = fs::File::open(from)?;
    let mut target = fs::File::create_new(to)?;
    io::copy(&mut source, &mut target)?;
    Ok(())
}

fn copy_folder(from: &Path, to: &Path) -> io::Result<()> {
    fs::create_dir(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            copy_folder(&entry.path(), &target)?;
        } else if kind.is_file() {
            copy_file(&entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Shows the copies once they are made.
pub(super) fn finish_copies(world: &mut World) {
    let Some(result) = world
        .get_resource_mut::<Copies>()
        .and_then(|mut copies| check_ready(&mut copies.0))
    else {
        return;
    };
    world.remove_resource::<Copies>();
    world.resource_mut::<Rescan>().0 = true;
    match result {
        Ok(copies) => {
            let mut marks = world.resource_mut::<MarkedAssets>();
            let keys: Vec<_> = copies
                .into_iter()
                .map(|(path, folder)| Key::new(path, folder))
                .collect();
            let column = marks.column;
            marks.set(keys.first().cloned(), column);
            marks.keys.extend(keys.iter().cloned());
            match keys.as_slice() {
                [Key::Asset(path)] => super::show_asset(world, path.clone()),
                _ => show_nothing(world),
            }
        }
        Err(error) => show_error(world, error),
    }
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
        change(world, changes, Deletion::Ask);
    }
}

pub(crate) fn delete_assets(world: &mut World) {
    if let Some(paths) = selected(world) {
        delete(world, paths, Deletion::Ask);
    }
}

/// Deletes without asking.
pub(super) fn delete_at_once(world: &mut World) {
    if let Some(paths) = selected(world) {
        delete(world, paths, Deletion::AtOnce);
    }
}

/// How files are deleted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Deletion {
    Ask,
    AtOnce,
    /// For files that the trash did not take.
    ForGood,
}

fn delete(world: &mut World, paths: Vec<RootPath>, how: Deletion) {
    change(
        world,
        paths.into_iter().map(|path| (path, None)).collect(),
        how,
    );
}

/// A change whose references are being read in the background.
#[derive(Resource)]
struct Pending {
    task: Task<Result<AssetChange, String>>,
    changes: Changes,
    deletion: Deletion,
}

fn change(world: &mut World, changes: Changes, deletion: Deletion) {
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
            world.insert_resource(Pending {
                task,
                changes,
                deletion,
            });
        }
        Err(error) => show_error(world, error),
    }
}

pub(super) fn finish(world: &mut World) {
    let Some(result) = world
        .get_resource_mut::<Pending>()
        .and_then(|mut pending| check_ready(&mut pending.task))
    else {
        return;
    };
    let Some(Pending {
        changes, deletion, ..
    }) = world.remove_resource::<Pending>()
    else {
        return;
    };
    match result {
        Ok(plan) => confirm(world, plan, changes, deletion),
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

fn confirm(world: &mut World, plan: AssetChange, changes: Changes, how: Deletion) {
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
    if harmless && !(deleting && how == Deletion::Ask) {
        return finish_change(world, plan, changes, how);
    }
    let mut message = match changes.as_slice() {
        [(from, Some(to))] => format!("Move {from} to {to}?"),
        [(from, None)] => format!("Move {from} to the trash?"),
        _ if deleting => format!("Move {} files to the trash?", plan.file_count()),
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
                finish_change(world, plan, changes, how);
            }
        },
    );
}

/// Gives a file or folder to the trash of the system.
#[cfg(not(test))]
fn move_to_trash(path: &Path) -> Result<(), String> {
    #[cfg_attr(not(target_os = "macos"), expect(unused_mut, reason = "set on macOS"))]
    let mut trash = trash::TrashContext::new();
    // The Finder would first have to allow the editor to control it.
    #[cfg(target_os = "macos")]
    {
        use trash::macos::{DeleteMethod, TrashContextExtMacos};
        trash.set_delete_method(DeleteMethod::NsFileManager);
    }
    trash.delete(path).map_err(|error| match error {
        trash::Error::Unknown { description } | trash::Error::Os { description, .. } => description,
        error => error.to_string(),
    })
}

#[cfg(test)]
thread_local! {
    static NO_TRASH: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Tests leave the trash of the user alone.
#[cfg(test)]
fn move_to_trash(path: &Path) -> Result<(), String> {
    if NO_TRASH.get() {
        return Err("no trash".into());
    }
    let result = if path.is_dir() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(|error| error.to_string())
}

fn finish_change(world: &mut World, plan: AssetChange, changes: Changes, how: Deletion) {
    let result = apply(world, plan, changes.clone(), how);
    // Even a change that failed may have changed some files.
    world.resource_mut::<Rescan>().0 = true;
    let Err(error) = result else {
        return;
    };
    let Some(TrashError(reason)) = error.downcast_ref() else {
        return show_error(world, error);
    };
    let message = format!(
        "The system could not move the files to the trash.\n\n{reason}\n\nDelete them permanently \
         instead? This cannot be undone."
    );
    crate::dialog::ask(
        world,
        "Delete Assets",
        message,
        &["Delete Permanently", "Cancel"],
        move |world, choice| {
            if choice == Some(0) {
                change(world, changes, Deletion::ForGood);
            }
        },
    );
}

fn apply(
    world: &mut World,
    plan: AssetChange,
    changes: Changes,
    how: Deletion,
) -> Result<(), Error> {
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
    if how == Deletion::ForGood {
        plan.commit(world)?;
    } else {
        plan.commit_to_trash(world, &move_to_trash)?;
    }
    for id in close {
        close_tab(world, id);
    }
    for (_, path) in &reopen {
        open_tab(world, path);
    }
    select_tab(world, active);

    // Keep showing the file, wherever it is now.
    let new_place = |old: &RootPath| {
        changes.iter().find_map(|(from, to)| {
            let rest = old.inside(from)?;
            Some(to.as_ref().map(|to| {
                let inside = rest != Path::new("");
                if inside { to.join(rest) } else { to.clone() }
            }))
        })
    };
    if let Some(path) = shown.as_ref().and_then(new_place) {
        replace_shown_asset(world, path);
    }
    world
        .resource_mut::<AssetBrowserState>()
        .follow(|folder| Some(new_place(&folder.editable()?)??.into()));
    let roots = asset_roots(world)?;
    let keys: Vec<_> = changes
        .into_iter()
        .filter_map(|(_, to)| to)
        .map(|path| {
            let folder = roots.full(&path).is_ok_and(|path| path.is_dir());
            Key::new(path, folder)
        })
        .collect();
    let shown = world.resource::<AssetSelection>().path().cloned();
    let mut marks = world.resource_mut::<MarkedAssets>();
    let column = marks.column;
    marks.set(keys.first().cloned(), column);
    marks.keys.extend(keys);
    marks.shown = shown;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use super::*;
    use crate::ui::asset_browser::Folder;
    use crate::{
        ProjectRoot,
        dialog::{Dialogs, answer_with},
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
        app.world().resource::<MarkedAssets>().paths()
    }

    /// Types a name for the entry whose name is a text field.
    fn type_name(app: &mut App, name: &str) {
        let marks = app.world().resource::<MarkedAssets>();
        let key = marks.current().unwrap().clone();
        rename_item(app.world_mut(), key, Some(name.into()));
        settle(app);
    }

    fn mark_folder(app: &mut App, path: &str) {
        let mut marks = app.world_mut().resource_mut::<MarkedAssets>();
        marks.set(Some(Key::new(path.into(), true)), AssetColumn::Folder);
    }

    fn project_app(project: &Path) -> App {
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project);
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
        .init_resource::<ShownItems>()
        .init_resource::<Rescan>()
        .insert_resource(ProjectRoot(project.into()))
        .add_systems(Update, (finish, finish_copies, follow_selection).chain());
        app
    }

    #[test]
    fn free_names_count_up() {
        let folder = tempfile::tempdir().unwrap();
        let name = |name: &str| {
            let free = free_name(folder.path(), name);
            fs::write(folder.path().join(&free), "").unwrap();
            free
        };
        assert_eq!(name("crate.png"), "crate.png");
        assert_eq!(name("crate.png"), "crate 1.png");
        assert_eq!(name("crate 1.png"), "crate 2.png");
        assert_eq!(name("New Folder"), "New Folder");
        assert_eq!(name("New Folder"), "New Folder 1");
        assert_eq!(name("7"), "7");
        assert_eq!(name("7"), "7 1");
    }

    #[test]
    fn copies_keep_settings_and_replace_nothing() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir_all(assets.join("props/inner")).unwrap();
        fs::write(assets.join("props/inner/a.png"), "inner").unwrap();
        fs::write(assets.join("a.png"), "a").unwrap();
        fs::write(assets.join("a.png.meta"), "settings").unwrap();
        fs::write(assets.join("a 1.png"), "other").unwrap();
        let mut app = project_app(project.path());
        let mut copy = |key: Key| {
            let world = app.world_mut();
            let mut marks = world.resource_mut::<MarkedAssets>();
            marks.set(Some(key), AssetColumn::Folder);
            duplicate_assets(world);
            let deadline = Instant::now() + Duration::from_secs(5);
            while app.world().contains_resource::<Copies>() {
                assert!(Instant::now() < deadline, "the copy is not ready");
                app.update();
                std::thread::sleep(Duration::from_millis(5));
            }
            app.update();
            marked(&app)
        };
        let read = |path: &str| fs::read_to_string(assets.join(path)).unwrap();
        assert_eq!(copy(Key::new("a.png".into(), false)), ["a 2.png".into()]);
        assert_eq!(read("a 2.png"), "a");
        assert_eq!(read("a 2.png.meta"), "settings");
        assert_eq!(read("a 1.png"), "other");
        assert_eq!(copy(Key::new("props".into(), true)), ["props 1".into()]);
        assert!(selected_file(app.world()).is_none());
        assert_eq!(read("props 1/inner/a.png"), "inner");
        assert_eq!(read("props/inner/a.png"), "inner");
    }

    #[test]
    fn files_are_deleted_for_good_only_after_a_question() {
        let project = tempfile::tempdir().unwrap();
        let assets = project.path().join("assets");
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join("a.png"), "a").unwrap();
        let mut app = project_app(project.path());
        let mut marks = app.world_mut().resource_mut::<MarkedAssets>();
        marks.set(Some(Key::new("a.png".into(), false)), AssetColumn::Folder);
        NO_TRASH.set(true);
        delete_at_once(app.world_mut());
        settle(&mut app);
        answer_with(app.world_mut(), "Cancel");
        assert!(assets.join("a.png").exists());
        delete_at_once(app.world_mut());
        settle(&mut app);
        answer_with(app.world_mut(), "Delete Permanently");
        settle(&mut app);
        NO_TRASH.set(false);
        assert!(!app.world().resource::<Dialogs>().is_busy());
        assert!(!assets.join("a.png").exists());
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
        let mut app = project_app(project.path());
        assert!(!app.world().resource::<SceneDocuments>().tabs.is_empty());

        new_folder(app.world_mut());
        assert!(assets.join("New Folder").is_dir());
        type_name(&mut app, "textures");
        assert!(assets.join("textures").is_dir());
        new_folder(app.world_mut());
        type_name(&mut app, "../outside");
        answer_with(app.world_mut(), "OK");
        assert!(!project.path().join("outside").exists());
        assert!(assets.join("New Folder").is_dir());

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

        let folder = || Folder::from(RootPath::from("textures"));
        let mut browser = app.world_mut().resource_mut::<AssetBrowserState>();
        browser.add_favorite_folder(folder());
        mark_folder(&mut app, "textures");
        let key = Key::Folder(folder());
        let mut browser = app.world_mut().resource_mut::<AssetBrowserState>();
        browser.start_renaming(key, AssetColumn::Folder);
        type_name(&mut app, "images");
        answer_with(app.world_mut(), "Move");
        assert_eq!(marked(&app), ["images".into()]);
        let shown = selected_file(app.world()).unwrap();
        assert_eq!(shown, "images/a.png".into());
        let browser = app.world().resource::<AssetBrowserState>();
        let favorite = browser.first_favorite_folder();
        assert_eq!(favorite, Some(Folder::from(RootPath::from("images"))));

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
