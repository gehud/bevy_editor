//! A preview for the Inspector as other people write it. It has to compile without changes until the
//! next version that may break extensions, see `docs/extensions.md`.

use bevy::prelude::*;
use bevy_editor::extensions::{EditorAppExt, InspectorPreview, PreviewTarget, refresh_preview};

#[derive(Asset, TypePath)]
struct Level;

#[derive(Component)]
struct Spawner;

/// Only the content is required.
struct Small;

impl InspectorPreview for Small {
    fn content(&self, _: &World, _: &PreviewTarget) -> Box<dyn Scene> {
        Box::new(bsn! { Node {} Text::new("small") })
    }
}

struct Full;

impl InspectorPreview for Full {
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        let text = match target {
            PreviewTarget::Asset(path) => path.to_string(),
            PreviewTarget::Entity(entity) => world.entity(*entity).id().to_string(),
            _ => String::new(),
        };
        Box::new(bsn! { Node {} Text::new(text) })
    }

    fn controls(&self, _: &World, _: &PreviewTarget) -> Vec<Box<dyn Scene>> {
        vec![Box::new(bsn! { Node {} Text::new("control") })]
    }

    fn title(&self, _: &World, _: &PreviewTarget) -> String {
        "Level".into()
    }

    fn info(&self, _: &World, _: &PreviewTarget) -> String {
        "3 rooms".into()
    }

    fn is_available(&self, _: &World, target: &PreviewTarget) -> bool {
        matches!(target, PreviewTarget::Asset(_))
    }
}

#[test]
fn previews_are_registered_for_assets_and_components() {
    let mut app = App::new();
    app.register_preview::<Level>(Small)
        .register_preview::<Level>(Full)
        .register_preview::<Spawner>(Full);
    let target = PreviewTarget::Asset("maps/a.level".into());
    assert_eq!(Small.title(app.world(), &target), "a.level");
    assert!(Small.is_available(app.world(), &target));
    assert!(Small.info(app.world(), &target).is_empty());
    assert!(Small.controls(app.world(), &target).is_empty());
    let entity = app.world_mut().spawn((Spawner, Name::new("Cave"))).id();
    let target = PreviewTarget::Entity(entity);
    assert_eq!(Small.title(app.world(), &target), "Cave");
    // Without the editor's panels, this does nothing.
    refresh_preview(app.world_mut());
}
