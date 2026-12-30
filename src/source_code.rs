//! Finds source locations in log lines and opens them in a code editor.

use std::{
    env,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Location {
    pub file: PathBuf,
    pub line: u32,
    pub column: u32,
}

/// Finds `path/file.rs:line:column` in a line of text. The file must exist: relative paths start at
/// `root` or, as Cargo prints them, at one of its parent folders.
pub(crate) fn find(text: &str, root: &Path) -> Option<Location> {
    let end = text.find(".rs:")? + 3;
    let start = text[..end]
        .rfind(|ch: char| ch.is_whitespace() || matches!(ch, '(' | '\'' | '"'))
        .map_or(0, |index| {
            index + text[index..].chars().next().map_or(1, char::len_utf8)
        });
    let mut numbers = text[end + 1..]
        .split(|ch: char| !ch.is_ascii_digit())
        .map(str::parse);
    let line = numbers.next()?.ok()?;
    let column = numbers.next().and_then(Result::ok).unwrap_or(1);
    let path = Path::new(&text[start..end]);
    let file = root
        .ancestors()
        .map(|folder| folder.join(path))
        .find(|file| file.is_file())?;
    Some(Location { file, line, column })
}

/// Code editors that can open a file at a line, in the order they are tried.
const EDITORS: [(&str, &[&str]); 9] = [
    ("code", &["--goto", "{file}:{line}:{column}"]),
    ("codium", &["--goto", "{file}:{line}:{column}"]),
    ("cursor", &["--goto", "{file}:{line}:{column}"]),
    ("zed", &["{file}:{line}:{column}"]),
    ("zeditor", &["{file}:{line}:{column}"]),
    ("rustrover", &["--line", "{line}", "{file}"]),
    ("idea", &["--line", "{line}", "{file}"]),
    ("subl", &["{file}:{line}:{column}"]),
    ("kate", &["--line", "{line}", "{file}"]),
];

/// Chooses the program: a command with `{file}`, `{line}` and `{column}`, separated by spaces.
const EDITOR_ENV: &str = "BEVY_EDITOR_CODE_EDITOR";

pub(crate) fn open(location: &Location) -> Result<(), String> {
    let command = match env::var(EDITOR_ENV) {
        Ok(command) => command.split_whitespace().map(str::to_owned).collect(),
        Err(_) => installed_editor().ok_or_else(|| {
            format!(
                "No known code editor was found. Set the environment variable {EDITOR_ENV}, for \
                 example to: code --goto {{file}}:{{line}}:{{column}}"
            )
        })?,
    };
    let command = fill(&command, location);
    let (program, arguments) = command.split_first().ok_or("The command is empty")?;
    let mut child = Command::new(program)
        .args(arguments)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|error| format!("Could not start {program}: {error}"))?;
    thread::spawn(move || child.wait());
    Ok(())
}

fn fill(command: &[String], location: &Location) -> Vec<String> {
    command
        .iter()
        .map(|part| {
            part.replace("{line}", &location.line.to_string())
                .replace("{column}", &location.column.to_string())
                .replace("{file}", &location.file.to_string_lossy())
        })
        .collect()
}

fn installed_editor() -> Option<Vec<String>> {
    let folders: Vec<_> = env::split_paths(&env::var_os("PATH")?).collect();
    let endings: &[&str] = if cfg!(windows) {
        &[".exe", ".cmd"]
    } else {
        &[""]
    };
    EDITORS.iter().find_map(|(name, arguments)| {
        let program = folders
            .iter()
            .flat_map(|folder| {
                endings
                    .iter()
                    .map(move |ending| folder.join(format!("{name}{ending}")))
            })
            .find(|path| path.is_file())?;
        let mut command = vec![program.to_string_lossy().into_owned()];
        command.extend(arguments.iter().map(|&part| part.into()));
        Some(command)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_locations_in_compiler_and_panic_output() {
        let folder = tempfile::tempdir().unwrap();
        let project = folder.path().join("examples/game");
        std::fs::create_dir_all(project.join("src")).unwrap();
        let file = project.join("src/main.rs");
        std::fs::write(&file, "").unwrap();
        let at = |line, column| {
            Some(Location {
                file: file.clone(),
                line,
                column,
            })
        };
        // Cargo names files from the workspace folder.
        assert_eq!(
            find("  --> examples/game/src/main.rs:12:5", &project),
            at(12, 5)
        );
        assert_eq!(
            find("thread 'main' panicked at src/main.rs:3:9:", &project),
            at(3, 9)
        );
        let absolute = format!("             at {}:7", file.display());
        assert_eq!(find(&absolute, &project), at(7, 1));
        assert_eq!(find("at /rustc/abc/library/core.rs:1:2", &project), None);
        assert_eq!(find("src/main.rs has no line", &project), None);

        let command = ["--goto", "{file}:{line}:{column}"].map(String::from);
        let filled = fill(&command, &at(7, 2).unwrap());
        assert_eq!(filled[1], format!("{}:7:2", file.display()));
    }
}
