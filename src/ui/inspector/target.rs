//! What the Inspector shows: the selection, or what it was locked to.

use bevy::{
    asset::AssetPath,
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    ui_widgets::{Activate, Button},
};
use serde::{Deserialize, Serialize};

use super::import::AssetSelection;
use crate::{
    editing::{SceneFilter, Selection},
    ui::{
        icons,
        style::{HoverBackground, colors, icon_sq, ink},
    },
};

/// The objects, or the asset, in the Inspector.
#[derive(Resource, Clone, PartialEq, Default, Debug)]
pub(in crate::ui) struct Target {
    pub entities: Vec<Entity>,
    /// Shown in place of the objects.
    pub asset: Option<AssetPath<'static>>,
    /// Selecting something else changes nothing.
    pub locked: bool,
}

impl Target {
    pub fn primary(&self) -> Option<Entity> {
        self.entities.last().copied()
    }

    fn is_empty(&self) -> bool {
        self.entities.is_empty() && self.asset.is_none()
    }
}

/// The choices that are kept in the workspace file.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct InspectorView {
    /// Shows all components, also those that the engine computes.
    pub(in crate::ui) debug: bool,
    pub(in crate::ui) filter: bool,
    pub(in crate::ui) preview_height: f32,
    pub(in crate::ui) preview_closed: bool,
}

impl Default for InspectorView {
    fn default() -> Self {
        Self {
            debug: false,
            filter: false,
            preview_height: 220.0,
            preview_closed: false,
        }
    }
}

/// Follows the selection. Selecting an object ends the selection of an asset.
pub(in crate::ui) fn follow(
    selection: Res<Selection>,
    mut assets: ResMut<AssetSelection>,
    scene: Query<(), SceneFilter>,
    mut target: ResMut<Target>,
) {
    if assets.is_over(selection.last_changed()) {
        assets.clear();
    }
    if target.locked {
        if target
            .entities
            .iter()
            .any(|entity| !scene.contains(*entity))
        {
            target.entities.retain(|entity| scene.contains(*entity));
        }
        if !target.is_empty() {
            return;
        }
    }
    let next = Target {
        entities: selection.entities().to_vec(),
        asset: assets.path().cloned(),
        locked: false,
    };
    // Selecting a file again reads its settings again.
    if *target != next || assets.is_changed() && next.asset.is_some() {
        *target = next;
    }
}

pub(in crate::ui) fn toggle_lock(world: &mut World) {
    let mut target = world.resource_mut::<Target>();
    if !target.is_empty() {
        target.locked ^= true;
    }
}

/// The lock at the right of the header.
pub(super) fn lock_button(locked: bool) -> impl Scene {
    let (icon, color) = if locked {
        (icons::LOCK, ink::E6)
    } else {
        (icons::LOCK_OPEN, ink::A8A8)
    };
    bsn! {
        Button
        TabIndex(0)
        Node {
            width: px(22), height: px(22), flex_shrink: 0.0, align_items: AlignItems::Center,
            justify_content: JustifyContent::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(Color::NONE)
        HoverBackground { normal: Color::NONE, hover: colors::ITEM_BG_ACTIVE }
        on(|_: On<Activate>, mut commands: Commands| { commands.queue(toggle_lock); })
        Children [ @icon_sq(icon, 13.0, color) Pickable::IGNORE ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_locked_inspector_keeps_its_target_until_it_is_gone() {
        let mut app = App::new();
        app.init_resource::<Selection>()
            .init_resource::<AssetSelection>()
            .init_resource::<Target>()
            .add_systems(Update, follow);
        let [first, second] = [0; 2].map(|_| app.world_mut().spawn(Transform::IDENTITY).id());
        let select = |app: &mut App, entity| {
            app.world_mut().resource_mut::<Selection>().select(entity);
            app.update();
            app.world().resource::<Target>().clone()
        };
        assert_eq!(select(&mut app, first).entities, [first]);
        toggle_lock(app.world_mut());
        assert_eq!(select(&mut app, second).entities, [first]);
        app.world_mut().despawn(first);
        app.update();
        let target = app.world().resource::<Target>();
        assert_eq!(target.entities, [second]);
        assert!(!target.locked);
    }
}
