//! Keeps unsaved work when code panics, also that of the project and of extensions.

use std::{
    any::Any,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

use bevy::{
    app::Main,
    ecs::schedule::{ScheduleLabel, SingleThreadedExecutor},
    prelude::*,
};

#[derive(ScheduleLabel, Clone, Debug, PartialEq, Eq, Hash)]
struct GuardedMain;

/// Stores the unsaved scenes before a panic in any system closes the editor. The next start offers
/// to recover them.
pub(crate) fn install(app: &mut App) {
    let mut schedule = Schedule::new(GuardedMain);
    schedule.set_executor(SingleThreadedExecutor::new());
    schedule.add_systems(run_main);
    app.add_schedule(schedule);
    app.main_mut().update_schedule = Some(GuardedMain.intern());
}

fn run_main(world: &mut World) {
    if let Err(panic) = catch_unwind(AssertUnwindSafe(|| world.run_schedule(Main))) {
        store_scenes(world);
        resume_unwind(panic);
    }
}

fn store_scenes(world: &mut World) {
    // The panic may have left anything behind.
    let stored = catch_unwind(AssertUnwindSafe(|| {
        crate::scene_file::store_unsaved(world);
    }));
    if stored.is_err() {
        eprintln!("The latest changes could not be stored. Older ones may be recovered.");
    }
}

/// Runs code that is not needed for the editor to go on. A panic is reported in the Console.
pub(crate) fn attempt<T>(
    world: &mut World,
    subject: &str,
    run: impl FnOnce(&mut World) -> T,
) -> Option<T> {
    match catch_unwind(AssertUnwindSafe(|| run(world))) {
        Ok(result) => Some(result),
        Err(panic) => {
            store_scenes(world);
            let reason = message(&*panic);
            crate::console::report(
                world,
                format!(
                    "{subject} stopped with an error: {reason}. Save your work and restart the editor if something behaves oddly."
                ),
            );
            None
        }
    }
}

pub(crate) fn message(panic: &(dyn Any + Send)) -> &str {
    panic
        .downcast_ref::<&str>()
        .copied()
        .or_else(|| panic.downcast_ref::<String>().map(String::as_str))
        .unwrap_or("unknown reason")
}

/// The scene, or a message in its place if making it panics.
pub(super) fn scene_or_message(make: impl FnOnce() -> Box<dyn Scene>) -> Box<dyn Scene> {
    catch_unwind(AssertUnwindSafe(make)).unwrap_or_else(|panic| {
        let text = format!("This extension stopped with an error: {}", message(&*panic));
        error!("{text}");
        Box::new(bsn! {
            @crate::ui::dialog_text(text)
        })
    })
}
