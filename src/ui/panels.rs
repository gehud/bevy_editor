//! The editor's built-in panels and the default dock arrangement.

use std::sync::Arc;

use crate::extensions::{Extensions, PanelRegistration};
use bevy::prelude::*;

use super::{
    asset_browser,
    dock::{Axis, DockLayout, PanelId},
    hierarchy, inspector, viewport,
};

/// Viewports that can be open at once.
pub(crate) const VIEWPORTS: u8 = 8;

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PanelKey {
    kind: String,
    instance: u32,
}

impl PanelRegistration {
    pub(crate) fn key(&self) -> PanelKey {
        PanelKey {
            kind: self.id.into(),
            instance: self.instance,
        }
    }

    pub(crate) fn title(&self) -> String {
        self.title.clone()
    }

    /// The panel's contents. Spawned once and kept alive while the layout changes.
    pub(crate) fn content(&self, extensions: &Extensions) -> Box<dyn Scene> {
        (self.scene)(extensions)
    }
}

/// Registers the editor's own panels through the same registry game projects use.
pub(crate) fn register_builtin_panels(app: &mut App) {
    app.init_resource::<Extensions>();
    let mut extensions = app.world_mut().resource_mut::<Extensions>();
    register_builtin_panels_into(&mut extensions);
}

fn register_builtin_panels_into(extensions: &mut Extensions) {
    extensions.register_panel(PanelRegistration {
        id: "scene-tree",
        instance: 0,
        title: "Scene Tree".into(),
        scene: Arc::new(|_| Box::new(hierarchy::scene_tree_content())),
    });
    for index in 0..VIEWPORTS {
        extensions.register_panel(PanelRegistration {
            id: "viewport",
            instance: u32::from(index),
            title: format!("Viewport {}", index + 1),
            scene: Arc::new(move |extensions: &Extensions| {
                Box::new(viewport::viewport_content(
                    index,
                    extensions.overlays(index),
                    viewport::command_buttons(extensions),
                ))
            }),
        });
    }
    extensions.register_panel(PanelRegistration {
        id: "console",
        instance: 0,
        title: "Console".into(),
        scene: Arc::new(|_| Box::new(super::console_panel::content())),
    });
    extensions.register_panel(PanelRegistration {
        id: "game",
        instance: 0,
        title: "Game".into(),
        scene: Arc::new(|_| Box::new(super::live_panel::content())),
    });
    extensions.register_panel(PanelRegistration {
        id: "assets",
        instance: 0,
        title: "Assets".into(),
        scene: Arc::new(|_| Box::new(asset_browser::asset_browser_content())),
    });
    extensions.register_panel(PanelRegistration {
        id: "inspector",
        instance: 0,
        title: "Inspector".into(),
        scene: Arc::new(|_| Box::new(inspector::inspector_content())),
    });
    extensions.register_panel(PanelRegistration {
        id: "resources",
        instance: 0,
        title: "Resources".into(),
        scene: Arc::new(|_| {
            Box::new(super::game_debug::content(
                super::game_debug::Data::Resources,
            ))
        }),
    });
    extensions.register_panel(PanelRegistration {
        id: "systems",
        instance: 0,
        title: "Systems".into(),
        scene: Arc::new(|_| Box::new(super::game_debug::content(super::game_debug::Data::Systems))),
    });
}

/// All panels; a [`PanelId`] indexes into this list.
#[derive(Resource)]
pub struct Panels(pub(crate) Vec<PanelRegistration>);

impl Panels {
    pub(crate) fn get(&self, id: PanelId) -> &PanelRegistration {
        &self.0[id.0 as usize]
    }

    pub fn ids(&self) -> impl Iterator<Item = PanelId> + '_ {
        (0..self.0.len() as u32).map(PanelId)
    }

    pub(crate) fn resolve(&self, key: &PanelKey) -> Option<PanelId> {
        self.ids().find(|&id| self.get(id).key() == *key)
    }

    fn id_of(&self, kind: &str, instance: u32) -> PanelId {
        self.ids()
            .find(|&id| {
                let panel = self.get(id);
                panel.id == kind && panel.instance == instance
            })
            .unwrap_or_else(|| panic!("editor panel {kind}#{instance} is not registered"))
    }
}

impl Default for Panels {
    fn default() -> Self {
        let mut extensions = Extensions::default();
        register_builtin_panels_into(&mut extensions);
        Self(extensions.panels)
    }
}

pub(super) fn restore_layout(world: &mut World) {
    let panels = Panels(world.resource::<Extensions>().panels.clone());
    let layout = world
        .resource::<crate::workspace::Workspace>()
        .dock(&panels)
        .unwrap_or_else(|| default_layout(&panels));
    world.insert_resource(panels);
    world.insert_resource(layout);
}

/// The arrangement from the design. Sizes are the design's pixel sizes, used as weights.
pub fn default_layout(panels: &Panels) -> DockLayout {
    let id = |kind, instance| panels.id_of(kind, instance);
    let mut layout = DockLayout::default();

    let scene_tree = layout.add_leaf(vec![id("scene-tree", 0)]);

    let main_view = layout.add_leaf(vec![id("viewport", 0)]);
    let side_view_top = layout.add_leaf(vec![id("viewport", 1)]);
    let side_view_bottom = layout.add_leaf(vec![id("viewport", 2)]);
    let side_views = layout.add_split(
        Axis::Vertical,
        vec![(side_view_top, 284.5), (side_view_bottom, 284.5)],
    );
    let views = layout.add_split(
        Axis::Horizontal,
        vec![(main_view, 713.0), (side_views, 351.0)],
    );
    // The bottom area opens on the asset browser.
    let assets = layout.add_leaf(vec![id("console", 0), id("assets", 0), id("game", 0)]);
    layout.activate(assets, 1);
    let middle = layout.add_split(Axis::Vertical, vec![(views, 573.0), (assets, 245.0)]);

    let inspector = layout.add_leaf(vec![
        id("inspector", 0),
        id("resources", 0),
        id("systems", 0),
    ]);

    let root = layout.add_split(
        Axis::Horizontal,
        vec![(scene_tree, 266.0), (middle, 1068.0), (inspector, 310.0)],
    );
    layout.set_root(root);
    layout
}
