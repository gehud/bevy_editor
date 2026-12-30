//! Console output: game logs, build output and editor errors.

use std::{
    collections::VecDeque,
    fmt::Write,
    sync::{Arc, Mutex, PoisonError},
    time::{Duration, Instant},
};

use bevy::{
    log::{
        BoxedLayer, Level as LogLevel,
        tracing::{
            Event, Subscriber,
            field::{Field, Visit},
        },
        tracing_subscriber::{Layer, layer::Context},
    },
    prelude::*,
};

/// Lines kept. Older ones are dropped.
const LINES: usize = 10_000;
/// Longer lines are cut.
const LINE_LENGTH: usize = 4_000;

/// The lines shown in the Console panel.
#[derive(Resource, Default)]
pub(crate) struct ConsoleLog {
    lines: VecDeque<Line>,
    errors: usize,
    warnings: usize,
}

pub(crate) struct Line {
    pub text: String,
    pub level: Level,
    /// Belongs to the line before it, such as a frame of a backtrace.
    continues: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Level {
    Error,
    Warning,
    Info,
}

impl ConsoleLog {
    pub(crate) fn lines(&self) -> &VecDeque<Line> {
        &self.lines
    }

    /// The number of errors and warnings in the kept output.
    pub(crate) fn problems(&self) -> (usize, usize) {
        (self.errors, self.warnings)
    }

    pub(crate) fn clear(&mut self) {
        *self = default();
    }

    #[cfg(test)]
    pub(crate) fn text(&self) -> String {
        self.lines
            .iter()
            .map(|line| format!("{}\n", line.text))
            .collect()
    }

    /// `prefix` tells where the line comes from.
    fn push(&mut self, prefix: &str, text: &str) {
        let (level, continues) = match (level(text), self.lines.back()) {
            (Some(level), _) => (level, false),
            (None, Some(last)) if continues(&last.text, text) => (last.level, true),
            (None, _) => (Level::Info, false),
        };
        let mut text = format!("{prefix}{text}");
        if text.len() > LINE_LENGTH {
            text.truncate(text.floor_char_boundary(LINE_LENGTH));
            text.push('…');
        }
        let line = Line {
            text,
            level,
            continues,
        };
        if let Some(count) = self.count(&line) {
            *count += 1;
        }
        self.lines.push_back(line);
        if self.lines.len() > LINES
            && let Some(first) = self.lines.pop_front()
            && let Some(count) = self.count(&first)
        {
            *count -= 1;
        }
    }

    fn count(&mut self, line: &Line) -> Option<&mut usize> {
        match line.level {
            _ if line.continues => None,
            Level::Error => Some(&mut self.errors),
            Level::Warning => Some(&mut self.warnings),
            Level::Info => None,
        }
    }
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
        "INFO" | "DEBUG" | "TRACE" => Some(Level::Info),
        _ => None,
    })
}

/// Whether a line without a level belongs to the line before it.
fn continues(previous: &str, line: &str) -> bool {
    line.starts_with([' ', '\t'])
        || line.starts_with("stack backtrace:")
        || line.starts_with("note: ")
        // The message of a panic is on the next line.
        || (previous.contains("thread '") && previous.contains("panicked at"))
}

/// Warnings and errors that the editor's own process logs, on their way to the Console. They come
/// from any thread, such as the one that compiles shaders.
#[derive(Resource, Clone, Default)]
pub(crate) struct EditorLog(Arc<Mutex<Captured>>);

#[derive(Default)]
struct Captured {
    lines: Vec<String>,
    last: Option<(String, Instant)>,
}

/// Something that fails in every frame is shown once in this time.
const REPEAT: Duration = Duration::from_secs(10);
/// Lines kept until the next frame.
const CAPTURED: usize = 1_000;

/// For [`LogPlugin::custom_layer`](bevy::log::LogPlugin::custom_layer).
pub(crate) fn log_layer(app: &mut App) -> Option<BoxedLayer> {
    let log = EditorLog::default();
    app.insert_resource(log.clone());
    Some(log.boxed())
}

impl<S: Subscriber> Layer<S> for EditorLog {
    fn on_event(&self, event: &Event, _: Context<S>) {
        let data = event.metadata();
        // The target of messages from libraries that use the `log` crate. Their warnings are about
        // the system, such as the clipboard.
        let library = data.target() == "log";
        let least = if library {
            LogLevel::ERROR
        } else {
            LogLevel::WARN
        };
        // The Console has reported lines already.
        if *data.level() > least || data.target() == module_path!() {
            return;
        }
        let mut message = Message(format!("{} {}: ", data.level(), data.target()));
        event.record(&mut message);
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        let repeated = log
            .last
            .as_ref()
            .is_some_and(|(last, time)| *last == message.0 && now - *time < REPEAT);
        if !repeated && log.lines.len() < CAPTURED {
            log.last = Some((message.0.clone(), now));
            log.lines.push(message.0);
        }
    }
}

struct Message(String);

impl Visit for Message {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        let _ = match field.name() {
            "message" => write!(self.0, "{value:?}"),
            name if name.starts_with("log.") => Ok(()),
            name => write!(self.0, " {name}={value:?}"),
        };
    }
}

/// Moves what the editor logged to the Console.
pub(crate) fn collect_editor_log(world: &mut World) {
    let Some(log) = world.get_resource::<EditorLog>() else {
        return;
    };
    let mut captured = log.0.lock().unwrap_or_else(PoisonError::into_inner);
    let lines = std::mem::take(&mut captured.lines);
    drop(captured);
    for message in lines {
        let mut lines = message.lines();
        append_log(world, lines.next().unwrap_or_default());
        // Indented lines belong to the one before them.
        for line in lines {
            append_log(world, &format!("    {line}"));
        }
    }
}

/// Record an error in the console and the log.
pub(crate) fn report(world: &mut World, message: String) {
    warn!("{message}");
    append_log(world, &format!("ERROR {message}"));
}

/// Append lines to the Console panel.
pub(crate) fn append_log(world: &mut World, message: &str) {
    append_log_from(world, "", message);
}

pub(crate) fn append_log_from(world: &mut World, prefix: &str, message: &str) {
    let Some(mut log) = world.get_resource_mut::<ConsoleLog>() else {
        return;
    };
    for line in strip_colors(message)
        .lines()
        .filter(|line| !line.is_empty())
    {
        log.push(prefix, line);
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
            "the message",
            "stack backtrace:",
            "   0: game::update",
            "back to normal",
        ] {
            append_log(&mut world, line);
        }
        report(&mut world, "Could not play".into());
        let log = world.resource::<ConsoleLog>();
        assert_eq!(log.problems(), (2, 1));
        let levels: Vec<_> = log.lines().iter().map(|line| line.level).collect();
        use Level::*;
        assert_eq!(
            levels,
            [Warning, Info, Error, Error, Error, Error, Info, Error]
        );
        assert!(
            log.text()
                .starts_with("2026-01-01T00:00:00Z  WARN game: low\n")
        );
    }

    #[test]
    fn errors_of_the_editor_appear_as_one_problem() {
        use bevy::log::{
            tracing::subscriber::with_default,
            tracing_subscriber::{Registry, layer::SubscriberExt},
        };
        let mut world = World::new();
        world.init_resource::<ConsoleLog>();
        let log = EditorLog::default();
        world.insert_resource(log.clone());
        with_default(Registry::default().with(log), || {
            for _ in 0..3 {
                error!(target: "render", "failed to compile:\nerror: unknown name\n  at line 2");
            }
            info!(target: "render", "quiet");
            warn!(target: "render", "odd");
            report(&mut world, "Could not play".into());
        });
        collect_editor_log(&mut world);
        let log = world.resource::<ConsoleLog>();
        assert_eq!(
            log.text(),
            "ERROR Could not play\nERROR render: failed to compile:\n    error: unknown name\n      \
             at line 2\nWARN render: odd\n"
        );
        assert_eq!(log.problems(), (2, 1));
    }

    #[test]
    fn old_lines_and_their_counts_are_dropped() {
        let mut log = ConsoleLog::default();
        log.push("[2] ", "ERROR first");
        assert_eq!(log.problems(), (1, 0));
        for _ in 0..LINES {
            log.push("", "INFO more");
        }
        assert_eq!(log.lines().len(), LINES);
        assert_eq!(log.problems(), (0, 0));
        log.push("", &"é".repeat(LINE_LENGTH));
        assert!(log.lines().back().unwrap().text.len() <= LINE_LENGTH + 3);
    }
}
