//! Right-click menus made of the editor's commands.

use bevy::{
    ecs::system::SystemState,
    feathers::{controls::FeathersMenuItem, display::caption},
    picking::events::PointerClick,
    prelude::*,
    ui::{InteractionDisabled, UiGlobalTransform},
    ui_widgets::Activate,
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
    widgets::{PopupMenu, scroll_to_focused_item, show_popup_menu},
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
    "bevy.show-asset-folder",
    "bevy.new-variant",
    "bevy.find-asset-uses",
    "bevy.rename-asset",
    "bevy.duplicate-asset",
    "bevy.move-asset",
    "bevy.delete-asset",
];

/// For a folder that new files go into, because it is open.
pub(super) const ASSET_FOLDER: &[&str] = &[
    "bevy.new-asset-folder",
    "bevy.new-asset",
    "bevy.add-favorite",
    "bevy.rename-asset",
    "bevy.duplicate-asset",
    "bevy.move-asset",
    "bevy.delete-asset",
];

pub(super) const ASSET_FOLDER_TILE: &[&str] = &[
    "bevy.add-favorite",
    "bevy.rename-asset",
    "bevy.duplicate-asset",
    "bevy.move-asset",
    "bevy.delete-asset",
];

/// For the empty space of the Assets panel.
pub(super) const ASSETS: &[&str] = &[
    "bevy.new-asset-folder",
    "bevy.new-asset",
    "bevy.import-files",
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
    open_items(world, Rect::from_corners(position, position), items);
}

/// Opens a menu next to a part of the window.
pub(super) fn open_items(world: &mut World, anchor: Rect, items: Vec<Box<dyn Scene>>) {
    let mut state: MenuState = SystemState::new(world);
    if let Ok((root, menus, mut commands)) = state.get_mut(world) {
        show_popup_menu("Context Menu", anchor, *root, &menus, items, &mut commands);
    }
    state.apply(world);
}

/// An item that does something which is not a command of its own.
pub(super) fn menu_item(
    title: impl Into<String>,
    enabled: bool,
    run: impl Fn(&mut World) + Send + Sync + 'static,
) -> Box<dyn Scene> {
    let title = title.into();
    let disabled = (!enabled).then_some(bsn! { InteractionDisabled });
    let run = std::sync::Arc::new(run);
    Box::new(bsn! {
        @FeathersMenuItem {
            @caption: bsn! { @caption(title) Pickable::IGNORE }
        }
        Node { flex_shrink: 0.0 }
        @{disabled}
        on(move |_: On<Activate>, mut commands: Commands| {
            let run = run.clone();
            commands.queue(move |world: &mut World| run(world));
        })
        on(scroll_to_focused_item)
    })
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
