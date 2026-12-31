//! Right-click menus made of the editor's commands.

use bevy::{
    ecs::system::SystemState, picking::events::PointerClick, prelude::*, ui::UiGlobalTransform,
};

use crate::{
    editing::Selection,
    extensions::{CommandPlace, Extensions},
    workspace::Workspace,
};

use super::{
    dock::DockRoot,
    hierarchy::RowEntity,
    title_bar::command_item,
    widgets::{PopupMenu, show_popup_menu},
};

const ENTITY: &[&str] = &[
    "bevy.rename",
    "bevy.cut",
    "bevy.copy",
    "bevy.paste",
    "bevy.duplicate",
    "bevy.delete",
    "bevy.toggle-visibility",
    "bevy.frame",
    "bevy.add-entity",
    "bevy.add-component",
    "bevy.extract-scene",
    "bevy.unpack-link",
];

const SCENE: &[&str] = &["bevy.add-entity", "bevy.paste", "bevy.select-all"];

pub(super) const ASSET: &[&str] = &[
    "bevy.new-variant",
    "bevy.find-asset-uses",
    "bevy.rename-asset",
    "bevy.move-asset",
    "bevy.delete-asset",
    "bevy.new-asset-folder",
];

pub(super) const ASSET_FOLDER: &[&str] = &[
    "bevy.new-asset-folder",
    "bevy.rename-asset",
    "bevy.move-asset",
    "bevy.delete-asset",
];

/// For the empty space of the Assets panel.
pub(super) const ASSETS: &[&str] = &[
    "bevy.new-asset-folder",
    "bevy.new-asset",
    "bevy.import",
    "bevy.import-folder",
    "bevy.report-assets",
];

type MenuState<'w, 's> = SystemState<(
    Single<'w, 's, (Entity, &'static ComputedNode, &'static UiGlobalTransform), With<DockRoot>>,
    Query<'w, 's, Entity, With<PopupMenu>>,
    Commands<'w, 's>,
)>;

/// Opens a menu with these commands, and those that extensions put there, at a position in the
/// window.
pub(super) fn open(world: &mut World, position: Vec2, ids: &[&str], place: Option<CommandPlace>) {
    let workspace = world.resource::<Workspace>();
    let extensions = world.resource::<Extensions>();
    let items = ids
        .iter()
        .filter_map(|id| extensions.commands.iter().find(|command| command.id == *id))
        .chain(
            extensions
                .placed(|other| Some(other) == place)
                .map(|(_, command)| command),
        )
        .map(|command| {
            let chord = command.chord(workspace).map(|chord| chord.to_string());
            command_item(
                command.title.clone(),
                chord.unwrap_or_default(),
                command.run,
            )
        })
        .collect();
    let mut state: MenuState = SystemState::new(world);
    if let Ok((root, menus, mut commands)) = state.get_mut(world) {
        let anchor = Rect::from_corners(position, position);
        show_popup_menu("Context Menu", anchor, *root, &menus, items, &mut commands);
    }
    state.apply(world);
}

/// The menu for the selection, or for the scene if nothing is selected.
pub(crate) fn open_for_selection(world: &mut World, position: Vec2) {
    let empty = world.resource::<Selection>().entities().is_empty();
    let (ids, place) = if empty {
        (SCENE, CommandPlace::SceneMenu)
    } else {
        (ENTITY, CommandPlace::EntityMenu)
    };
    open(world, position, ids, Some(place));
}

/// Right-clicking a tree row selects it first, unless it is part of the selection.
pub(super) fn tree_menu(
    mut click: On<PointerClick>,
    rows: Query<&RowEntity>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary {
        return;
    }
    click.propagate(false);
    let entity = rows.get(click.entity).ok().map(|row| row.0);
    let position = click.pointer.position;
    commands.queue(move |world: &mut World| {
        let mut selection = world.resource_mut::<Selection>();
        match entity {
            Some(entity) if selection.contains(entity) => {}
            Some(entity) => selection.select(entity),
            None => selection.clear(),
        }
        open_for_selection(world, position);
    });
}
