//! Selecting and opening entries of the Assets panel, with the mouse and with the keyboard.

use std::time::Duration;

use bevy::{
    asset::AssetPath,
    input::{ButtonState, keyboard::KeyboardInput},
    input_focus::{FocusCause, FocusedInput, InputFocus},
    picking::events::PointerClick,
    prelude::*,
    text::EditableText,
};

use super::{
    AssetBrowserState, AssetColumn, AssetFilter, Layout, ShownItems,
    catalog::{Catalog, Folder},
    items::{Key, set_expanded},
    search::Search,
    view::{Toggle, selects},
};
use crate::{
    commands::Chord,
    project_assets::{RootPath, is_scene},
    scene_file::open_tab,
    ui::{
        asset_files::{self, BrowserItem, MarkedAssets},
        context_menu,
        inspector::{AssetSelection, asset_roots, is_asset_file, show_asset},
    },
};

/// How an entry becomes part of the selection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::ui) enum Select {
    Only,
    Toggle,
    /// Everything from where the selection started.
    Range,
}

/// Finds double-clicks. Bevy counts the clicks on an entity, but the first click on a folder can
/// replace the entities of all entries.
#[derive(Resource, Default)]
pub(super) struct LastClick(Option<(Key, AssetColumn, Duration)>);

impl LastClick {
    /// Returns whether a click at this time is the second one of a pair.
    fn is_double(&mut self, key: &Key, column: AssetColumn, now: Duration) -> bool {
        const LONGEST: Duration = Duration::from_millis(500);
        let double = self.0.take().is_some_and(|(last, place, time)| {
            last == *key && place == column && now.saturating_sub(time) <= LONGEST
        });
        if !double {
            self.0 = Some((key.clone(), column, now));
        }
        double
    }
}

pub(super) fn click_item(
    mut click: On<PointerClick>,
    items: Query<&BrowserItem>,
    keys: Res<ButtonInput<KeyCode>>,
    time: Res<Time<Real>>,
    mut last: ResMut<LastClick>,
    mut commands: Commands,
) {
    let Ok(item) = items.get(click.entity) else {
        return;
    };
    click.propagate(false);
    let BrowserItem { key, column, .. } = item.clone();
    let (button, position) = (click.button, click.pointer.position);
    let how = selects(&keys);
    let double = if button == PointerButton::Primary && how == Select::Only {
        last.is_double(&key, column, time.elapsed())
    } else {
        last.0 = None;
        false
    };
    commands.queue(move |world: &mut World| {
        focus(world, column);
        match button {
            PointerButton::Primary if double => open(world, column, &key),
            PointerButton::Primary => select(world, column, &key, how),
            PointerButton::Secondary => open_menu(world, column, &key, position),
            PointerButton::Middle => {}
        }
    });
}

/// Clicking next to the entries selects nothing.
pub(super) fn click_space(
    mut click: On<PointerClick>,
    columns: Query<&AssetColumn>,
    mut commands: Commands,
) {
    let Ok(&column) = columns.get(click.entity) else {
        return;
    };
    click.propagate(false);
    let (button, position) = (click.button, click.pointer.position);
    commands.queue(move |world: &mut World| {
        focus(world, column);
        if button == PointerButton::Middle {
            return;
        }
        world.resource_mut::<MarkedAssets>().clear();
        if button == PointerButton::Secondary {
            context_menu::open(world, position, context_menu::ASSETS, None);
        }
    });
}

/// Right-clicking an entry selects it, unless it is selected already.
fn open_menu(world: &mut World, column: AssetColumn, key: &Key, position: Vec2) {
    if !world.resource::<MarkedAssets>().contains(key) {
        select(world, column, key, Select::Only);
    }
    let split = world.resource::<AssetBrowserState>().is_split();
    let (ids, place) = match key {
        Key::Favorites => return,
        Key::Favorite(index) => return super::toolbar::favorite_menu(world, *index, position),
        // New folders go into the open folder, which this one is not.
        Key::Folder(_) if split && column == AssetColumn::Folder => {
            (context_menu::ASSET_FOLDER_TILE, None)
        }
        Key::Folder(_) => (context_menu::ASSET_FOLDER, None),
        Key::Asset(path) => {
            show_asset(world, path.clone());
            let place = crate::extensions::CommandPlace::AssetMenu;
            (context_menu::ASSET, Some(place))
        }
    };
    context_menu::open(world, position, ids, place);
}

pub(super) fn toggle_item(
    mut click: On<PointerClick>,
    toggles: Query<&Toggle>,
    keys: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
) {
    let Ok(Toggle(key, column)) = toggles.get(click.entity) else {
        return;
    };
    if click.button != PointerButton::Primary {
        return;
    }
    click.propagate(false);
    let (key, column) = (key.clone(), *column);
    let all = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    commands.queue(move |world: &mut World| {
        focus(world, column);
        let open = !world.resource::<AssetBrowserState>().is_expanded(&key);
        expand(world, &key, open, all);
    });
}

fn expand(world: &mut World, key: &Key, open: bool, all: bool) {
    world.resource_scope(|world, mut state: Mut<AssetBrowserState>| match key {
        Key::Favorites => state.favorites_closed = !open,
        Key::Favorite(_) => {}
        Key::Folder(folder) => {
            let catalog = world.resource::<Catalog>();
            set_expanded(&mut state.expanded, folder, open, all, catalog);
        }
        Key::Asset(path) => {
            if open {
                state.expanded_files.insert(path.clone());
            } else {
                state.expanded_files.remove(path);
            }
        }
    });
}

/// Gives a column the keys.
pub(super) fn focus(world: &mut World, column: AssetColumn) {
    let mut columns = world.query::<(Entity, &AssetColumn)>();
    let found = columns.iter(world).find(|(_, other)| **other == column);
    if let Some((entity, _)) = found
        && let Some(mut focus) = world.get_resource_mut::<InputFocus>()
    {
        focus.set(entity, FocusCause::Pressed);
    }
}

pub(in crate::ui) fn select(world: &mut World, column: AssetColumn, key: &Key, how: Select) {
    {
        let mut state = world.resource_mut::<AssetBrowserState>();
        if state.renaming.is_some() {
            state.renaming = None;
        }
    }
    world.resource_scope(|world, mut marks: Mut<MarkedAssets>| {
        marks.select(key, column, how, world.resource::<ShownItems>().of(column));
    });
    if how != Select::Only {
        return;
    }
    if let Key::Asset(path) = key {
        show_asset(world, path.clone());
        // The right column follows, so that new files go to where the user is.
        let folder = key.parent().filter(|_| column == AssetColumn::Tree);
        let mut state = world.resource_mut::<AssetBrowserState>();
        if let Some(folder) = folder
            && state.is_split()
            && state.folder != folder
        {
            state.show(folder);
        }
        return;
    }
    // Folders and favorites have nothing to show in the Inspector.
    if world.resource::<AssetSelection>().path().is_some() {
        asset_files::show_nothing(world);
    }
    if column != AssetColumn::Tree {
        return;
    }
    match key {
        Key::Folder(folder) if world.resource::<AssetBrowserState>().is_split() => {
            world
                .resource_mut::<AssetBrowserState>()
                .show(folder.clone());
        }
        Key::Favorite(index) => use_favorite(world, *index),
        _ => {}
    }
}

fn use_favorite(world: &mut World, index: usize) {
    let mut state = world.resource_mut::<AssetBrowserState>();
    let Some(favorite) = state.favorites().nth(index) else {
        return;
    };
    match favorite.folder().filter(|_| favorite.is_folder()) {
        Some(folder) => {
            state.show(folder.clone());
            // With one column, the folder is further down in the same tree.
            if !state.is_split() {
                state.reveal = Some(Key::Folder(folder));
            }
        }
        None => state.set_search(favorite.search()),
    }
}

/// Does what a double-click does.
pub(super) fn open(world: &mut World, column: AssetColumn, key: &Key) {
    let split = world.resource::<AssetBrowserState>().is_split();
    match key {
        Key::Favorites => {
            let open = world.resource::<AssetBrowserState>().favorites_closed;
            expand(world, key, open, false);
        }
        Key::Favorite(index) => use_favorite(world, *index),
        Key::Folder(folder) if split && column == AssetColumn::Folder => {
            world
                .resource_mut::<AssetBrowserState>()
                .show(folder.clone());
            world.resource_mut::<MarkedAssets>().clear();
        }
        // Found by a search, with the tree as the only other column.
        Key::Folder(_) if column == AssetColumn::Folder => {
            show_in_panel(world, key);
            focus(world, AssetColumn::Tree);
        }
        Key::Folder(_) => {
            let open = !world.resource::<AssetBrowserState>().is_expanded(key);
            expand(world, key, open, false);
        }
        Key::Asset(path) => open_asset(world, path),
    }
}

/// Opens scenes in the editor, and other files in the program for them.
pub(in crate::ui) fn open_asset(world: &mut World, path: &AssetPath<'static>) {
    let Some(place) = Key::Asset(path.clone()).path() else {
        return;
    };
    // The Inspector shows these already.
    if is_asset_file(world, path) {
        return;
    }
    let result = asset_roots(world)
        .and_then(|roots| roots.full(&place))
        .map_err(|error| error.to_string());
    let result = result.and_then(|file| {
        if is_scene(path.path()) {
            open_tab(world, &file);
            return Ok(());
        }
        const TEXTS: &[&str] = &[
            "wgsl", "wesl", "glsl", "ron", "json", "toml", "txt", "md", "rs",
        ];
        let extension = file.extension().and_then(|ext| ext.to_str());
        if extension.is_some_and(|ext| TEXTS.contains(&ext)) {
            crate::source_code::open(&crate::source_code::Location {
                file,
                line: 1,
                column: 1,
            })
        } else {
            crate::ui::export::open_file(&file).map_err(|error| error.to_string())
        }
    });
    if let Err(error) = result {
        crate::dialog::message(world, "Could not open the file", error);
    }
}

// --- Keyboard ---------------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Open,
    Rename,
    Parent,
    Delete,
    DeleteAtOnce,
    Duplicate,
    SelectAll,
    SelectNone,
    Search,
    Reveal,
    /// For commands about entities, which mean nothing here.
    Nothing,
}

/// The keys that only mean something in this panel. They follow the file manager of the system.
fn panel_key(chord: Chord, mac: bool) -> Option<Action> {
    use KeyCode::*;
    let key = Chord::key;
    let command = Chord::command;
    let list = [
        (key(Enter), if mac { Action::Rename } else { Action::Open }),
        (key(NumpadEnter), Action::Open),
        (
            key(Backspace),
            if mac { Action::Nothing } else { Action::Parent },
        ),
        (
            key(Delete).shift(),
            if mac {
                Action::Nothing
            } else {
                Action::DeleteAtOnce
            },
        ),
        (command(KeyF), Action::Search),
    ];
    let on_mac = [
        (command(ArrowDown), Action::Open),
        (command(ArrowUp), Action::Parent),
        (command(Backspace), Action::Delete),
        (command(Delete), Action::Delete),
    ];
    list.into_iter()
        .chain(on_mac.into_iter().filter(|_| mac))
        .find_map(|(other, action)| (other == chord).then_some(action))
}

/// What the editor's commands do while the panel has the focus. This way their shortcuts stay the
/// ones that the user chose.
fn command_action(id: &str) -> Option<Action> {
    Some(match id {
        "bevy.rename" => Action::Rename,
        "bevy.delete" => Action::Delete,
        "bevy.duplicate" => Action::Duplicate,
        "bevy.select-all" => Action::SelectAll,
        "bevy.deselect" => Action::SelectNone,
        "bevy.frame" => Action::Reveal,
        "bevy.cut" | "bevy.copy" | "bevy.paste" => Action::Nothing,
        _ => return None,
    })
}

/// The column that has the focus.
fn focused_column(world: &World) -> Option<AssetColumn> {
    let focused = world.get_resource::<InputFocus>()?.get()?;
    world.get::<AssetColumn>(focused).copied()
}

/// Uses a key for the panel if it has the focus. `command` is the one with this shortcut.
pub(crate) fn press_assets_key(world: &mut World, chord: Chord, command: Option<&str>) -> bool {
    let Some(column) = focused_column(world) else {
        return false;
    };
    let action =
        panel_key(chord, cfg!(target_os = "macos")).or_else(|| command.and_then(command_action));
    let Some(action) = action else {
        // The arrow keys move in the panel, whatever command they are for elsewhere.
        return Step::of(chord).is_some();
    };
    let current = world.resource::<MarkedAssets>().current().cloned();
    match (action, current) {
        (Action::Open, Some(key)) => open(world, column, &key),
        (Action::Rename, Some(Key::Favorite(index))) => rename_favorite(world, index),
        (Action::Rename, _) => asset_files::rename_asset(world),
        (Action::Parent, _) => show_parent(world),
        (Action::Delete | Action::DeleteAtOnce, Some(Key::Favorite(index))) => {
            world
                .resource_mut::<AssetBrowserState>()
                .remove_favorite(index);
        }
        (Action::Delete, _) => asset_files::delete_assets(world),
        (Action::DeleteAtOnce, _) => asset_files::delete_at_once(world),
        (Action::Duplicate, _) => asset_files::duplicate_assets(world),
        (Action::SelectAll, _) => {
            world.resource_scope(|world, mut marks: Mut<MarkedAssets>| {
                marks.select_all(column, world.resource::<ShownItems>().of(column));
            });
        }
        (Action::SelectNone, _) => world.resource_mut::<MarkedAssets>().clear(),
        (Action::Search, _) => focus_search(world),
        (Action::Reveal, Some(key)) => show_in_panel(world, &key),
        (Action::Open | Action::Reveal | Action::Nothing, _) => {}
    }
    true
}

pub(super) fn rename_favorite(world: &mut World, index: usize) {
    let mut state = world.resource_mut::<AssetBrowserState>();
    if state.own_favorite(index).is_some() {
        state.renaming = Some((Key::Favorite(index), AssetColumn::Tree));
    }
}

/// Opens the folder above the open one, and selects where it came from.
fn show_parent(world: &mut World) {
    let mut state = world.resource_mut::<AssetBrowserState>();
    if !state.search.is_empty() {
        return state.set_search(Search::default());
    }
    if !state.is_split() {
        let current = world.resource::<MarkedAssets>().current().cloned();
        if let Some(folder) = current.as_ref().and_then(Key::parent)
            && folder != Folder::Sources
        {
            let key = Key::Folder(folder);
            select(world, AssetColumn::Tree, &key, Select::Only);
            world.resource_mut::<AssetBrowserState>().reveal = Some(key);
        }
        return;
    }
    let old = state.folder.clone();
    if old.is_root() {
        return;
    }
    let Some(parent) = old.parent() else {
        return;
    };
    state.show(parent);
    let key = Key::Folder(old);
    state.reveal = Some(key.clone());
    let column = focused_column(world).unwrap_or(AssetColumn::Folder);
    if column == AssetColumn::Tree {
        let parent = key.parent().map(Key::Folder);
        select(world, column, &parent.unwrap_or(key), Select::Only);
    } else {
        select(world, column, &key, Select::Only);
    }
}

/// Shows an entry in the folder that it is in, without a search.
pub(in crate::ui) fn show_in_panel(world: &mut World, key: &Key) {
    let Some(folder) = key.parent().filter(|folder| *folder != Folder::Sources) else {
        return;
    };
    // An asset in a file is shown with the file.
    let key = match key {
        Key::Asset(path) => {
            if let Some(file) = path.label().map(|_| path.without_label().into_owned()) {
                let mut state = world.resource_mut::<AssetBrowserState>();
                state.expanded_files.insert(file);
            }
            key.clone()
        }
        key => key.clone(),
    };
    let mut state = world.resource_mut::<AssetBrowserState>();
    state.show(folder);
    let column = if state.is_split() {
        AssetColumn::Folder
    } else {
        AssetColumn::Tree
    };
    state.reveal = Some(key.clone());
    world.resource_mut::<MarkedAssets>().set(Some(key), column);
}

fn focus_search(world: &mut World) {
    let mut inputs = world.query_filtered::<Entity, With<EditableText>>();
    let mut parents = world.query::<&ChildOf>();
    let mut filters = world.query_filtered::<(), With<AssetFilter>>();
    let inputs: Vec<_> = inputs.iter(world).collect();
    let (parents, filters) = (parents.query(world), filters.query(world));
    let input = inputs.into_iter().find(|input| {
        parents
            .iter_ancestors(*input)
            .any(|parent| filters.contains(parent))
    });
    if let Some(input) = input {
        world
            .resource_mut::<InputFocus>()
            .set(input, FocusCause::Navigated);
    }
}

/// A move with the arrow keys.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Step {
    Up,
    Down,
    Left,
    Right,
    First,
    Last,
    /// Opens or closes, with Alt.
    Expand(bool),
}

impl Step {
    fn of(chord: Chord) -> Option<Self> {
        use KeyCode::*;
        Some(match (chord.key, chord.alt, chord.command) {
            (ArrowRight, true, false) => Self::Expand(true),
            (ArrowLeft, true, false) => Self::Expand(false),
            (ArrowUp, false, false) => Self::Up,
            (ArrowDown, false, false) => Self::Down,
            (ArrowLeft, false, false) => Self::Left,
            (ArrowRight, false, false) => Self::Right,
            (Home, false, false) => Self::First,
            (End, false, false) => Self::Last,
            _ => return None,
        })
    }

    /// The position after a step between tiles in rows of `columns`.
    fn apply(self, current: Option<usize>, count: usize, columns: usize) -> Option<usize> {
        let last = count.checked_sub(1)?;
        let Some(current) = current else {
            return Some(if self == Self::Last { last } else { 0 });
        };
        let target = match self {
            Self::Up => current.checked_sub(columns),
            // The last row can be shorter.
            Self::Down if current / columns < last / columns => Some((current + columns).min(last)),
            Self::Left => current.checked_sub(1),
            Self::Right if current < last => Some(current + 1),
            Self::First => Some(0),
            Self::Last => Some(last),
            _ => None,
        };
        Some(target.unwrap_or(current))
    }
}

/// Moves the selection while a key is held, and goes to the other column with Tab.
pub(super) fn press_key(
    mut event: On<FocusedInput<KeyboardInput>>,
    columns: Query<&AssetColumn>,
    keys: Res<ButtonInput<KeyCode>>,
    state: Res<AssetBrowserState>,
    mut commands: Commands,
) {
    // Not while a name is typed in an entry.
    let Ok(&column) = columns.get(event.focused_entity) else {
        return;
    };
    if event.input.state != ButtonState::Pressed {
        return;
    }
    let chord = Chord::with_held(&keys, event.input.key_code);
    if chord == Chord::key(KeyCode::Tab) && state.is_split() {
        event.propagate(false);
        commands.queue(move |world: &mut World| switch_column(world, column));
        return;
    }
    let Some(step) = Step::of(chord) else {
        return;
    };
    event.propagate(false);
    commands.queue(move |world: &mut World| move_selection(world, column, step, chord.shift));
}

fn switch_column(world: &mut World, from: AssetColumn) {
    let to = match from {
        AssetColumn::Tree => AssetColumn::Folder,
        AssetColumn::Folder => AssetColumn::Tree,
    };
    focus(world, to);
    let key = match to {
        AssetColumn::Tree => Some(Key::Folder(
            world.resource::<AssetBrowserState>().folder.clone(),
        )),
        AssetColumn::Folder => world.resource::<ShownItems>().of(to).first().cloned(),
    };
    match key {
        // This does not open the folder again, which would end a search.
        Some(key) => world.resource_mut::<MarkedAssets>().set(Some(key), to),
        None => world.resource_mut::<MarkedAssets>().clear(),
    }
}

fn move_selection(world: &mut World, column: AssetColumn, step: Step, extend: bool) {
    let shown = world.resource::<ShownItems>();
    let list = shown.of(column).to_vec();
    let tiles = shown.tiles && column == AssetColumn::Folder;
    let columns = if tiles { shown.columns.max(1) } else { 1 };
    let marks = world.resource::<MarkedAssets>();
    let current = marks
        .current()
        .filter(|_| marks.column() == column)
        .cloned();
    let position = current
        .as_ref()
        .and_then(|key| list.iter().position(|other| other == key));
    let state = world.resource::<AssetBrowserState>();
    let expanded = current.as_ref().map(|key| state.is_expanded(key));
    let openable = position.is_some_and(|index| shown.openable(column, index));
    if let (Step::Expand(open), Some(key)) = (step, &current) {
        return expand(world, key, open, column == AssetColumn::Tree);
    }
    let mut target = None;
    if !tiles && let (Step::Left | Step::Right, Some(key)) = (step, &current) {
        match (step, expanded) {
            (Step::Right, Some(false)) if openable => return expand(world, key, true, false),
            (Step::Left, Some(true)) if openable => return expand(world, key, false, false),
            // To the first entry inside.
            (Step::Right, _) if openable => target = position.map(|index| index + 1),
            (Step::Left, _) => target = position.and_then(|index| shown.parent(column, index)),
            _ => {}
        }
        if target.is_none() {
            return;
        }
    }
    let target = target.or_else(|| step.apply(position, list.len(), columns));
    let Some(key) = target.and_then(|index| list.get(index)).cloned() else {
        return;
    };
    let how = if extend { Select::Range } else { Select::Only };
    select(world, column, &key, how);
    world.resource_mut::<AssetBrowserState>().reveal = Some(key);
}

/// The folder that new files go to: the open one, or with one column the selected one.
pub(in crate::ui) fn target_folder(world: &World) -> Option<RootPath> {
    let Some(state) = world.get_resource::<AssetBrowserState>() else {
        return Folder::project().editable();
    };
    if state.view.layout == Layout::TwoColumns {
        return state.folder.editable();
    }
    match world
        .get_resource::<MarkedAssets>()
        .and_then(MarkedAssets::current)
    {
        Some(Key::Folder(folder)) => folder.editable(),
        Some(key @ Key::Asset(_)) => key.parent()?.editable(),
        _ => Folder::project().editable(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use KeyCode::*;

    #[test]
    fn clicks_count_in_pairs() {
        let folder = |name: &str| Key::Folder(Folder::parse(name));
        let (a, b) = (folder("project://a"), folder("project://b"));
        let mut last = LastClick::default();
        let mut click =
            |key: &Key, column, time| last.is_double(key, column, Duration::from_millis(time));
        assert!(!click(&a, AssetColumn::Tree, 0));
        assert!(click(&a, AssetColumn::Tree, 200));
        // Two more clicks are another pair.
        assert!(!click(&a, AssetColumn::Tree, 300));
        assert!(click(&a, AssetColumn::Tree, 400));
        assert!(!click(&a, AssetColumn::Tree, 1000));
        assert!(!click(&b, AssetColumn::Tree, 1100));
        assert!(!click(&b, AssetColumn::Folder, 1200));
        assert!(!click(&b, AssetColumn::Folder, 1800));
    }

    #[test]
    fn keys_follow_the_system() {
        let key = Chord::key;
        let command = Chord::command;
        for (chord, mac, expected) in [
            (key(Enter), false, Some(Action::Open)),
            (key(Enter), true, Some(Action::Rename)),
            (command(ArrowDown), false, None),
            (command(ArrowDown), true, Some(Action::Open)),
            (key(Backspace), false, Some(Action::Parent)),
            (key(Backspace), true, Some(Action::Nothing)),
            (command(ArrowUp), true, Some(Action::Parent)),
            (key(Delete).shift(), false, Some(Action::DeleteAtOnce)),
            (key(Delete).shift(), true, Some(Action::Nothing)),
            (command(Backspace), true, Some(Action::Delete)),
            (command(Backspace), false, None),
            (command(KeyF), false, Some(Action::Search)),
            (key(KeyF), false, None),
        ] {
            assert_eq!(panel_key(chord, mac), expected, "{chord} on mac: {mac}");
        }
    }

    #[test]
    fn steps_follow_the_rows_of_tiles() {
        // 0 1 2
        // 3 4
        let step = |step: Step, from| step.apply(Some(from), 5, 3);
        assert_eq!(step(Step::Down, 0), Some(3));
        assert_eq!(step(Step::Down, 2), Some(4));
        assert_eq!(step(Step::Down, 3), Some(3));
        assert_eq!(step(Step::Up, 4), Some(1));
        assert_eq!(step(Step::Up, 1), Some(1));
        assert_eq!(step(Step::Right, 2), Some(3));
        assert_eq!(step(Step::Right, 4), Some(4));
        assert_eq!(step(Step::Left, 0), Some(0));
        assert_eq!(Step::Down.apply(None, 5, 3), Some(0));
        assert_eq!(Step::Last.apply(None, 5, 3), Some(4));
        assert_eq!(Step::Down.apply(None, 0, 3), None);
    }
}
