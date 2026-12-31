//! Project actions, and showing panels.

use bevy::{prelude::*, text::EditableText, ui_widgets::Button};
use bevy_editor_runtime::processing::Processing;

use crate::ProjectRoot;

use super::{
    dock::DockLayout,
    panels::{Panels, default_layout},
    style::{HoverBackground, colors, ink, label},
};

#[derive(Component, Clone, Default)]
pub(crate) struct EditorRoot;

pub(crate) fn reset_dock(world: &mut World) {
    let layout = default_layout(world.resource::<Panels>());
    world.insert_resource(layout);
    if let Err(error) = crate::workspace::save_now(world) {
        crate::dialog::message(world, "Reset Dock Layout", error.to_string());
    }
}

pub(crate) fn check_scenes(world: &mut World) {
    let Some(root) = world
        .get_resource::<ProjectRoot>()
        .map(|root| root.0.clone())
    else {
        return crate::dialog::message(world, "Check All Scenes", "Open a project first.");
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

/// Useful after the code of an asset processor changed, which Bevy does not notice.
pub(crate) fn process_assets(world: &mut World) {
    let Some(processing) = world.get_resource::<Processing>() else {
        let text = "This project does not process assets, or another program does. \
                    Project Settings turns it on.";
        return crate::dialog::message(world, "Process Assets Again", text);
    };
    match processing.restart() {
        Ok(()) => crate::console::append_log(world, "Processing all assets again…"),
        Err(error) => crate::dialog::message(world, "Process Assets Again", error.to_string()),
    }
}

/// The text that a field starts with.
#[derive(Component, Clone, Default)]
pub(super) struct InitialValue(pub String);

pub(super) fn init_settings_fields(
    mut fields: Query<(&InitialValue, &mut EditableText), Added<InitialValue>>,
) {
    for (initial, mut input) in &mut fields {
        input.editor_mut().set_text(&initial.0);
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
