//! Console output for game logs and editor errors.

use bevy::prelude::*;

/// Text shown in the Console panel.
#[derive(Resource, Default)]
pub(crate) struct ConsoleLog {
    pub(crate) text: String,
}

impl ConsoleLog {
    /// The number of errors and warnings in the retained output.
    pub(crate) fn problems(&self) -> (usize, usize) {
        self.text
            .lines()
            .fold((0, 0), |(errors, warnings), line| match level(line) {
                Some(Level::Error) => (errors + 1, warnings),
                Some(Level::Warning) => (errors, warnings + 1),
                None => (errors, warnings),
            })
    }
}

enum Level {
    Error,
    Warning,
}

/// Bevy's log lines start with an optional timestamp and then the level.
fn level(line: &str) -> Option<Level> {
    if line.starts_with("thread '") && line.contains("panicked at") {
        return Some(Level::Error);
    }
    // The Rust compiler starts lines with `error[E0308]:`, `error:` or `warning:`.
    if line.starts_with("error[") || line.starts_with("error: ") {
        return Some(Level::Error);
    }
    if line.starts_with("warning: ") {
        return Some(Level::Warning);
    }
    line.split_whitespace().take(2).find_map(|word| match word {
        "ERROR" => Some(Level::Error),
        "WARN" => Some(Level::Warning),
        _ => None,
    })
}

/// Record an error in the console and the log.
pub(crate) fn report(world: &mut World, message: String) {
    warn!("{message}");
    append_log(world, &format!("ERROR {message}"));
}

/// Append a line to the Console panel.
pub(crate) fn append_log(world: &mut World, message: &str) {
    if message.is_empty() {
        return;
    }
    const LIMIT: usize = 64 * 1024;
    let Some(mut log) = world.get_resource_mut::<ConsoleLog>() else {
        return;
    };
    log.text.push_str(&strip_colors(message));
    log.text.push('\n');
    if log.text.len() > LIMIT {
        let start = log.text.ceil_char_boundary(log.text.len() - LIMIT);
        log.text.drain(..start);
    }
}

/// Removes terminal color sequences (`ESC [ … letter`), which the panel cannot show.
fn strip_colors(message: &str) -> String {
    let mut parts = message.split("\u{1b}[");
    let mut text = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|ch: char| matches!(ch, '@'..='~'))
            .map_or(part.len(), |end| end + 1);
        text.push_str(&part[end..]);
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_problems_in_colored_game_output() {
        let mut world = World::new();
        world.init_resource::<ConsoleLog>();
        for line in [
            "\u{1b}[2m2026-01-01T00:00:00Z\u{1b}[0m \u{1b}[33m WARN\u{1b}[0m \u{1b}[2mgame\u{1b}[0m: low",
            "\u{1b}[2m2026-01-01T00:00:00Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m game: no ERROR here",
            "thread 'main' panicked at src/main.rs:1:1:",
        ] {
            append_log(&mut world, line);
        }
        report(&mut world, "Could not play".into());
        let log = world.resource::<ConsoleLog>();
        assert_eq!(log.problems(), (2, 1));
        assert!(
            log.text
                .starts_with("2026-01-01T00:00:00Z  WARN game: low\n")
        );
    }
}
