//! The size of the editor's interface.
//!
//! The whole window is scaled, rather than only the layout with `UiScale`: pointer positions then
//! have the same units as the UI nodes.

use bevy::{prelude::*, window::PrimaryWindow};

use crate::workspace::Workspace;

/// The sizes that the commands step through.
const STEPS: [f32; 10] = [0.5, 0.67, 0.75, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0];

/// The next size in a direction, or the same one at the end.
fn step(scale: f32, larger: bool) -> f32 {
    let next = if larger {
        STEPS.into_iter().find(|step| *step > scale + 0.01)
    } else {
        STEPS.into_iter().rev().find(|step| *step < scale - 0.01)
    };
    next.unwrap_or(scale)
}

/// A size that keeps the editor usable, whatever the workspace file says.
pub(crate) fn valid(scale: f32) -> f32 {
    if scale.is_finite() {
        scale.clamp(STEPS[0], STEPS[STEPS.len() - 1])
    } else {
        1.0
    }
}

pub(crate) fn larger(world: &mut World) {
    let mut workspace = world.resource_mut::<Workspace>();
    workspace.ui_scale = step(workspace.ui_scale, true);
}

pub(crate) fn smaller(world: &mut World) {
    let mut workspace = world.resource_mut::<Workspace>();
    workspace.ui_scale = step(workspace.ui_scale, false);
}

pub(crate) fn reset(world: &mut World) {
    world.resource_mut::<Workspace>().ui_scale = 1.0;
}

/// Applies the size on top of the display's own scale, which changes when the window moves to
/// another display.
pub(super) fn apply(
    workspace: Res<Workspace>,
    mut window: Single<&mut Window, With<PrimaryWindow>>,
) {
    let resolution = &window.resolution;
    let wanted =
        (workspace.ui_scale != 1.0).then(|| resolution.base_scale_factor() * workspace.ui_scale);
    if resolution.scale_factor_override() != wanted {
        window.resolution.set_scale_factor_override(wanted);
    }
}

#[cfg(test)]
mod tests {
    use bevy::ecs::system::RunSystemOnce;

    use super::*;

    #[test]
    fn the_interface_scales_in_steps_on_top_of_the_display() {
        let mut world = World::new();
        world.insert_resource(Workspace::for_tests());
        let mut window = Window::default();
        window.resolution.set_scale_factor(2.0);
        let size = window.resolution.physical_size();
        let window = world.spawn((window, PrimaryWindow)).id();
        let scale = |world: &mut World| {
            world.run_system_once(apply).unwrap();
            let resolution = &world.get::<Window>(window).unwrap().resolution;
            assert_eq!(resolution.physical_size(), size);
            resolution.scale_factor()
        };
        assert_eq!(scale(&mut world), 2.0);
        larger(&mut world);
        larger(&mut world);
        assert_eq!(scale(&mut world), 2.5);
        for _ in 0..20 {
            larger(&mut world);
        }
        assert_eq!(scale(&mut world), 4.0);
        for _ in 0..20 {
            smaller(&mut world);
        }
        assert_eq!(scale(&mut world), 1.0);
        reset(&mut world);
        assert_eq!(scale(&mut world), 2.0);
        assert_eq!([valid(f32::NAN), valid(0.0), valid(1.3)], [1.0, 0.5, 1.3]);
    }
}
