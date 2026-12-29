//! Console output for game logs and editor errors.

use bevy::prelude::*;

/// Text shown in the Console panel.
#[derive(Resource, Default)]
pub(crate) struct ConsoleLog {
    pub(crate) text: String,
}

/// Record an error in the console and the log.
pub(crate) fn report(world: &mut World, message: String) {
    warn!("{message}");
    append_log(world, &message);
}

/// Append a line to the Console panel.
pub(crate) fn append_log(world: &mut World, message: &str) {
    if message.is_empty() {
        return;
    }
    const LIMIT: usize = 64 * 1024;
    let mut log = world.resource_mut::<ConsoleLog>();
    log.text.push_str(message);
    log.text.push('\n');
    if log.text.len() > LIMIT {
        let start = log.text.ceil_char_boundary(log.text.len() - LIMIT);
        log.text.drain(..start);
    }
}
