//! The editor's panels and the default dock arrangement.

use crate::extensions::{Extensions, PanelRegistration};
use bevy::prelude::*;

use super::{
    asset_browser,
    dock::{Axis, DockLayout, PanelId},
    hierarchy, inspector, viewport,
};

/// Every kind of panel the editor can show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PanelKind {
    SceneTree,
    Viewport(u8),
    Console,
    Assets,
    Inspector,
    Resources,
    Systems,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PanelKey {
    kind: String,
    instance: u32,
}

impl PanelKind {
    pub(crate) fn key(self) -> PanelKey {
        let (kind, instance) = match self {
            Self::SceneTree => ("scene-tree", 0),
            Self::Viewport(index) => ("viewport", u32::from(index)),
            Self::Console => ("console", 0),
            Self::Assets => ("assets", 0),
            Self::Inspector => ("inspector", 0),
            Self::Resources => ("resources", 0),
            Self::Systems => ("systems", 0),
        };
        PanelKey {
            kind: kind.into(),
            instance,
        }
    }

    pub fn title(self) -> String {
        match self {
            PanelKind::SceneTree => "Scene Tree".into(),
            PanelKind::Viewport(index) => format!("Viewport {}", index + 1),
            PanelKind::Console => "Console".into(),
            PanelKind::Assets => "Assets".into(),
            PanelKind::Inspector => "Inspector".into(),
            PanelKind::Resources => "Resources".into(),
            PanelKind::Systems => "Systems".into(),
        }
    }

    /// The panel's contents. Spawned once and kept alive while the layout changes.
    fn content(self, extensions: &Extensions) -> Box<dyn Scene> {
        match self {
            PanelKind::SceneTree => Box::new(hierarchy::scene_tree_content()),
            PanelKind::Viewport(index) => Box::new(viewport::viewport_content(
                index,
                extensions.overlays(index),
            )),
            PanelKind::Assets => Box::new(asset_browser::asset_browser_content()),
            PanelKind::Inspector => Box::new(inspector::inspector_content()),
            PanelKind::Console => Box::new(super::project_menu::console_content()),
            PanelKind::Resources => Box::new(super::game_debug::content(
                super::game_debug::Data::Resources,
            )),
            PanelKind::Systems => {
                Box::new(super::game_debug::content(super::game_debug::Data::Systems))
            }
        }
    }
}

#[derive(Clone)]
pub(crate) enum Panel {
    Builtin(PanelKind),
    Extension(PanelRegistration),
}

impl Panel {
    pub(crate) fn is(&self, kind: PanelKind) -> bool {
        matches!(self, Self::Builtin(panel) if *panel == kind)
    }

    pub(crate) fn key(&self) -> PanelKey {
        match self {
            Self::Builtin(kind) => kind.key(),
            Self::Extension(panel) => PanelKey {
                kind: panel.id.into(),
                instance: 0,
            },
        }
    }

    pub(crate) fn title(&self) -> String {
        match self {
            Self::Builtin(kind) => kind.title(),
            Self::Extension(panel) => panel.title.into(),
        }
    }

    pub(crate) fn content(&self, extensions: &Extensions) -> Box<dyn Scene> {
        match self {
            Self::Builtin(kind) => kind.content(extensions),
            Self::Extension(panel) => (panel.scene)(),
        }
    }
}

/// All panels; a [`PanelId`] indexes into this list.
#[derive(Resource)]
pub struct Panels(pub(crate) Vec<Panel>);

impl Panels {
    pub(crate) fn get(&self, id: PanelId) -> &Panel {
        &self.0[id.0 as usize]
    }

    pub fn ids(&self) -> impl Iterator<Item = PanelId> + '_ {
        (0..self.0.len() as u32).map(PanelId)
    }

    pub(crate) fn has_kind(&self, kind: &str) -> bool {
        self.0.iter().any(|panel| panel.key().kind == kind)
    }

    pub(crate) fn resolve(&self, key: &PanelKey) -> Option<PanelId> {
        self.ids().find(|&id| self.get(id).key() == *key)
    }

    fn id_of(&self, kind: PanelKind) -> PanelId {
        self.ids().find(|&id| self.get(id).is(kind)).unwrap()
    }
}

impl Default for Panels {
    fn default() -> Self {
        Self(
            [
                PanelKind::SceneTree,
                PanelKind::Viewport(0),
                PanelKind::Viewport(1),
                PanelKind::Viewport(2),
                PanelKind::Console,
                PanelKind::Assets,
                PanelKind::Inspector,
                PanelKind::Resources,
                PanelKind::Systems,
            ]
            .into_iter()
            .map(Panel::Builtin)
            .collect(),
        )
    }
}

pub(super) fn restore_layout(world: &mut World) {
    let mut panels = Panels::default();
    panels.0.extend(
        world
            .resource::<Extensions>()
            .panels
            .iter()
            .cloned()
            .map(Panel::Extension),
    );
    let layout = world
        .resource::<crate::workspace::Workspace>()
        .dock(&panels)
        .unwrap_or_else(|| default_layout(&panels));
    world.insert_resource(panels);
    world.insert_resource(layout);
}

/// The arrangement from the design. Sizes are the design's pixel sizes, used as weights.
pub fn default_layout(panels: &Panels) -> DockLayout {
    use PanelKind::*;
    let id = |kind| panels.id_of(kind);
    let mut layout = DockLayout::default();

    let scene_tree = layout.add_leaf(vec![id(SceneTree)]);

    let main_view = layout.add_leaf(vec![id(Viewport(0))]);
    let side_view_top = layout.add_leaf(vec![id(Viewport(1))]);
    let side_view_bottom = layout.add_leaf(vec![id(Viewport(2))]);
    let side_views = layout.add_split(
        Axis::Vertical,
        vec![(side_view_top, 284.5), (side_view_bottom, 284.5)],
    );
    let views = layout.add_split(
        Axis::Horizontal,
        vec![(main_view, 713.0), (side_views, 351.0)],
    );
    // The bottom area opens on the asset browser.
    let assets = layout.add_leaf(vec![id(Console), id(Assets)]);
    layout.activate(assets, 1);
    let middle = layout.add_split(Axis::Vertical, vec![(views, 573.0), (assets, 245.0)]);

    let inspector = layout.add_leaf(vec![id(Inspector), id(Resources), id(Systems)]);

    let root = layout.add_split(
        Axis::Horizontal,
        vec![(scene_tree, 266.0), (middle, 1068.0), (inspector, 310.0)],
    );
    layout.set_root(root);
    layout
}
