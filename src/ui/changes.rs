//! The Changes panel: files of the project that differ from the last commit, and scenes that two
//! branches changed.

use std::{
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    ui_widgets::{Activate, Button, ScrollArea},
};

use crate::{
    ProjectRoot,
    extensions::EditorAppExt,
    git::{self, Change},
    project::{PROJECT_ASSET_SOURCE, ProjectSettings},
    project_assets::{asset_path, asset_root, is_scene},
    scene_file,
    scene_merge::{self, Side, merge},
};

use super::style::{HoverBackground, colors, hex, ink, label};

const REFRESH: Duration = Duration::from_secs(3);
/// More rows would make the panel slow.
const SHOWN: usize = 300;
const TITLE: &str = "Merge Scene";

pub(super) fn register(app: &mut App) {
    app.register_editor_panel("bevy.changes", "Changes", content)
        .add_systems(Update, update);
}

#[derive(Component, Clone, Default)]
struct ChangeRows;

#[derive(Component, Clone)]
struct ChangeRow(PathBuf, Change);

fn content() -> impl Scene {
    bsn! {
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
            overflow: Overflow::scroll_y(), padding: UiRect::all(px(6)), row_gap: px(1),
        }
        BackgroundColor(colors::PANE_BG)
        ScrollArea
        ChangeRows
    }
}

type Changes = Result<Vec<(PathBuf, Change)>, String>;

/// Asks Git from time to time while the panel is visible.
fn update(
    project: Option<Res<ProjectRoot>>,
    panel: Single<(Entity, &ComputedNode), With<ChangeRows>>,
    mut task: Local<Option<Task<Changes>>>,
    mut next: Local<Option<Instant>>,
    mut shown: Local<Option<Changes>>,
    mut commands: Commands,
) {
    let (panel, node) = panel.into_inner();
    let Some(project) = project.filter(|_| node.size.y > 0.0) else {
        return;
    };
    let now = Instant::now();
    if task.is_none() && next.is_none_or(|next| now >= next) {
        let root = project.0.clone();
        *task = Some(
            IoTaskPool::get()
                .spawn(async move { git::changes(&root).map_err(|error| error.to_string()) }),
        );
    }
    let Some(changes) = task.as_mut().and_then(check_ready) else {
        return;
    };
    *task = None;
    *next = Some(now + REFRESH);
    if shown.as_ref() == Some(&changes) {
        return;
    }
    let mut rows: Vec<Box<dyn Scene>> = Vec::new();
    match &changes {
        Ok(changes) if changes.is_empty() => {
            rows.push(message("Nothing changed since the last commit.".into()));
        }
        Ok(changes) => {
            rows.extend(
                changes
                    .iter()
                    .take(SHOWN)
                    .map(|(path, change)| row(path, *change)),
            );
            if changes.len() > SHOWN {
                rows.push(message(format!("and {} more", changes.len() - SHOWN)));
            }
        }
        Err(error) => rows.push(message(error.clone())),
    }
    commands
        .entity(panel)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {rows} ] });
    *shown = Some(changes);
}

fn message(text: String) -> Box<dyn Scene> {
    Box::new(bsn! {
        Node { padding: UiRect::all(px(4)) }
        Children [ @label(text, ink::DIM) ]
    })
}

fn row(path: &Path, change: Change) -> Box<dyn Scene> {
    let (state, color) = match change {
        Change::Conflict => ("Conflict", colors::REMOVED),
        Change::Modified => ("Changed", hex(0xE2B340)),
        Change::New => ("New", colors::ADDED),
        Change::Deleted => ("Deleted", colors::REMOVED),
        Change::Renamed => ("Renamed", colors::INSTANCE),
    };
    let action = ChangeRow(path.to_owned(), change);
    let path = path.display().to_string();
    Box::new(bsn! {
        Button
        action
        Node {
            height: px(22), flex_shrink: 0.0, padding: UiRect::horizontal(px(8)), column_gap: px(8),
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(Color::NONE)
        HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG }
        on(activate)
        Children [
            Node { width: px(58), flex_shrink: 0.0 }
            Pickable::IGNORE
            Children [ @label(state, color) Pickable::IGNORE ]
            --
            @label(path, ink::E6) Pickable::IGNORE
        ]
    })
}

fn activate(event: On<Activate>, rows: Query<&ChangeRow>, mut commands: Commands) {
    let Ok(ChangeRow(path, change)) = rows.get(event.entity).cloned() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        let root = world.resource::<ProjectRoot>().clone();
        let file = root.0.join(&path);
        match change {
            Change::Conflict if is_scene(&path) => ask_to_merge(world, &root.0, path),
            Change::Conflict => crate::dialog::message(
                world,
                "Changes",
                format!(
                    "Two branches changed {}. Merge it in a text editor or with a Git program.",
                    path.display()
                ),
            ),
            Change::Deleted => {}
            _ if is_scene(&path) => scene_file::open_tab(world, &file),
            _ => {
                let folder = asset_root(&root, world.get_resource::<ProjectSettings>());
                if let Ok(folder) = folder
                    && let Ok(file) = file.canonicalize()
                    && let Ok(asset) = file.strip_prefix(folder)
                {
                    let asset = asset_path(asset).with_source(PROJECT_ASSET_SOURCE);
                    super::show_asset(world, asset);
                }
            }
        }
    });
}

/// Merges a scene, and asks about what both branches changed.
fn ask_to_merge(world: &mut World, root: &Path, path: PathBuf) {
    let versions = match git::versions(root, &path) {
        Ok(versions) => versions,
        Err(error) => return crate::dialog::message(world, TITLE, error.to_string()),
    };
    let merged = match merge_versions(world, &versions, Side::Ours) {
        Ok(merged) => merged,
        Err(error) => return crate::dialog::message(world, TITLE, error),
    };
    let name = path.display().to_string();
    let conflicts = merged.conflicts;
    let (text, buttons): (String, &[&str]) = if conflicts.is_empty() {
        (
            format!(
                "Two branches changed {name}, in different places. The editor can combine all \
                 changes. The scene then counts as merged for Git."
            ),
            &["Merge", "Cancel"],
        )
    } else {
        const LISTED: usize = 20;
        let mut list = conflicts[..conflicts.len().min(LISTED)].join("\n");
        if conflicts.len() > LISTED {
            list.push_str(&format!("\nand {} more", conflicts.len() - LISTED));
        }
        (
            format!(
                "Two branches changed {name}. The editor combines their changes, but these places \
                 changed on both sides:\n\n{list}\n\nWhich version should these places get? The \
                 scene then counts as merged for Git."
            ),
            &["Current Branch", "Other Branch", "Cancel"],
        )
    };
    let count = buttons.len();
    crate::dialog::ask(world, TITLE, text, buttons, move |world, choice| {
        let side = match choice {
            Some(0) => Side::Ours,
            Some(1) if count == 3 => Side::Theirs,
            _ => return,
        };
        if let Err(error) = finish_merge(world, &path, &versions, side) {
            crate::dialog::message(world, TITLE, error);
        }
    });
}

fn merge_versions(
    world: &World,
    [base, ours, theirs]: &[Vec<u8>; 3],
    side: Side,
) -> Result<scene_merge::Merged, String> {
    let base = if base.is_empty() {
        b"(resources: {}, entities: {})"
    } else {
        base.as_slice()
    };
    let registry = world.resource::<AppTypeRegistry>();
    merge(registry, base, ours, theirs, side)
        .map_err(|error| format!("The versions of the scene cannot be read: {error}"))
}

fn finish_merge(
    world: &mut World,
    path: &Path,
    versions: &[Vec<u8>; 3],
    side: Side,
) -> Result<(), String> {
    let merged = merge_versions(world, versions, side)?;
    let root = world.resource::<ProjectRoot>().0.clone();
    let file = root.join(path);
    // The user may have solved the conflict in another program in the meantime.
    let now = git::versions(&root, path).map_err(|error| error.to_string())?;
    if now != *versions {
        return Err("The scene changed in the meantime. Try again.".into());
    }
    std::fs::write(&file, merged.text).map_err(|error| error.to_string())?;
    git::mark_solved(&root, path).map_err(|error| error.to_string())?;
    scene_file::open_tab(world, &file);
    Ok(())
}
