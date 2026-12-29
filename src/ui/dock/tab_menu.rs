//! Menus for closing and adding dock tabs and configuring the active pane.

use bevy::{
    feathers::{controls::FeathersMenuItem, display::caption},
    picking::events::PointerClick,
    prelude::*,
    ui::{InteractionDisabled, UiGlobalTransform},
    ui_widgets::Activate,
};

use crate::ui::{
    asset_browser::{AssetBrowserState, AssetColumn},
    panels::Panels,
    widgets::{PopupMenu, scroll_to_focused_item, show_popup_menu},
};

use super::{
    layout::{DockLayout, NodeId, PanelId},
    view::{DockRoot, DockTabStrip, DragsPanel},
};

#[derive(Component, Clone)]
struct CloseTab(PanelId);

#[derive(Component, Clone)]
pub(super) struct AddTabButton(pub NodeId);

#[derive(Component, Clone, Default)]
pub(super) struct AssetsOptionsButton;

#[derive(Component, Clone, Copy)]
struct ToggleAssetColumn(AssetColumn);

#[derive(Component, Clone)]
struct AddTab {
    leaf: NodeId,
    panel: PanelId,
}

#[derive(Message)]
pub(super) struct PaneAdded(NodeId);

pub(super) fn open(
    mut click: On<PointerClick>,
    tabs: Query<&DragsPanel>,
    root: Single<(Entity, &ComputedNode, &UiGlobalTransform), With<DockRoot>>,
    menus: Query<Entity, With<PopupMenu>>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary {
        return;
    }
    let Ok(&DragsPanel(panel)) = tabs.get(click.entity) else {
        return;
    };
    click.propagate(false);
    let cursor = click.pointer.position;
    let close = CloseTab(panel);
    let item = bsn! {
        @FeathersMenuItem {
            @caption: bsn! { @caption("Close") Pickable::IGNORE }
        }
        close
        on(close_tab)
    };
    show_popup_menu(
        "Dock Tab Menu",
        Rect::from_corners(cursor, cursor),
        *root,
        &menus,
        vec![Box::new(item)],
        &mut commands,
    );
}

pub(super) fn open_add(
    activate: On<Activate>,
    buttons: Query<(&AddTabButton, &ComputedNode, &UiGlobalTransform)>,
    root: Single<(Entity, &ComputedNode, &UiGlobalTransform), With<DockRoot>>,
    menus: Query<Entity, With<PopupMenu>>,
    panels: Res<Panels>,
    layout: Res<DockLayout>,
    mut commands: Commands,
) {
    let Ok((&AddTabButton(leaf), node, transform)) = buttons.get(activate.entity) else {
        return;
    };
    let mut items: Vec<Box<dyn Scene>> = panels
        .ids()
        .filter(|panel| layout.leaf_of(*panel).is_none())
        .map(|panel| {
            let title = panels.get(panel).title();
            let action = AddTab { leaf, panel };
            Box::new(bsn! {
                @FeathersMenuItem {
                    @caption: bsn! { @caption(title) Pickable::IGNORE }
                }
                Node { flex_shrink: 0.0 }
                action
                on(add_tab)
                on(scroll_to_focused_item)
            }) as Box<dyn Scene>
        })
        .collect();
    if items.is_empty() {
        items.push(Box::new(bsn! {
            @FeathersMenuItem {
                @caption: bsn! { @caption("No panes to add") Pickable::IGNORE }
            }
            InteractionDisabled
        }));
    }
    let anchor = Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    );
    show_popup_menu("Dock Tab Menu", anchor, *root, &menus, items, &mut commands);
}

pub(super) fn open_assets_options(
    activate: On<Activate>,
    buttons: Query<(&ComputedNode, &UiGlobalTransform), With<AssetsOptionsButton>>,
    root: Single<(Entity, &ComputedNode, &UiGlobalTransform), With<DockRoot>>,
    menus: Query<Entity, With<PopupMenu>>,
    browser: Res<AssetBrowserState>,
    mut commands: Commands,
) {
    let Ok((node, transform)) = buttons.get(activate.entity) else {
        return;
    };
    let items = [
        (AssetColumn::Tree, "Tree"),
        (AssetColumn::ActiveFolder, "Active Folder"),
    ]
    .into_iter()
    .map(|(column, title)| {
        let title = if browser.shows_column(column) {
            format!("✓  {title}")
        } else {
            format!("    {title}")
        };
        let action = ToggleAssetColumn(column);
        let disabled = (!browser.can_toggle_column(column)).then_some(bsn! { InteractionDisabled });
        Box::new(bsn! {
            @FeathersMenuItem {
                @caption: bsn! { @caption(title) Pickable::IGNORE }
            }
            action
            @{disabled}
            on(toggle_asset_column)
        }) as Box<dyn Scene>
    })
    .collect();
    let anchor = Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    );
    show_popup_menu("Dock Tab Menu", anchor, *root, &menus, items, &mut commands);
}

fn toggle_asset_column(
    activate: On<Activate>,
    items: Query<&ToggleAssetColumn>,
    mut browser: ResMut<AssetBrowserState>,
) {
    if let Ok(&ToggleAssetColumn(column)) = items.get(activate.entity) {
        browser.toggle_column(column);
    }
}

fn close_tab(activate: On<Activate>, items: Query<&CloseTab>, mut layout: ResMut<DockLayout>) {
    if let Ok(&CloseTab(panel)) = items.get(activate.entity) {
        layout.remove_panel(panel);
    }
}

fn add_tab(
    activate: On<Activate>,
    items: Query<&AddTab>,
    mut layout: ResMut<DockLayout>,
    mut added: MessageWriter<PaneAdded>,
) {
    if let Ok(action) = items.get(activate.entity)
        && layout.add_panel(action.panel, action.leaf)
    {
        added.write(PaneAdded(action.leaf));
    }
}

pub(super) fn reveal_added_tab(
    mut added: MessageReader<PaneAdded>,
    mut strips: Query<(&DockTabStrip, &ComputedNode, &mut ScrollPosition)>,
) {
    for &PaneAdded(leaf) in added.read() {
        if let Some((_, node, mut offset)) = strips.iter_mut().find(|(strip, _, _)| strip.0 == leaf)
        {
            // The new tab and the plus button are at the end of the strip.
            offset.x = (node.content_size().x - node.size().x).max(0.0) * node.inverse_scale_factor;
        }
    }
}
