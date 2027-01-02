//! Asset paths in the strings of Rust code.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    ops::Range,
    path::{Path, PathBuf},
};

use bevy::asset::AssetPath;

use super::{AssetPathChange, Error, Roots, collect_files};
use crate::project::PROJECT_ASSET_SOURCE;

/// A line of code with an asset path.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Mention {
    pub file: PathBuf,
    pub line: usize,
    pub text: String,
}

/// What a string has to do with an asset.
#[derive(Debug, PartialEq)]
enum Meaning {
    /// It is the whole path of the asset, with the name of its asset folder.
    Path,
    /// It may lead to the asset, such as a path without an asset folder or one with placeholders.
    Maybe,
}

/// The Rust files of a project, with the places of their strings.
#[derive(Default)]
pub(super) struct Code {
    project: PathBuf,
    files: Vec<(PathBuf, String, Vec<Range<usize>>)>,
}

/// The changes that a move makes in code.
#[derive(Default)]
pub(super) struct CodeChange {
    /// The new text of files.
    pub files: Vec<(PathBuf, String, String)>,
    pub changed: Vec<Mention>,
    /// Lines that the user has to look at.
    pub by_hand: Vec<Mention>,
}

impl Code {
    /// `project` must be canonical.
    pub fn read(project: &Path) -> Result<Self, Error> {
        let mut paths = BTreeSet::new();
        collect_files(project, &mut paths, &|path| {
            path.extension().is_some_and(|extension| extension == "rs")
        })?;
        let mut files = Vec::new();
        for path in paths {
            // Rust code is always UTF-8.
            if let Ok(text) = String::from_utf8(fs::read(&path)?) {
                let strings = strings(&text);
                files.push((path, text, strings));
            }
        }
        Ok(Self {
            project: project.to_owned(),
            files,
        })
    }

    /// The lines that may refer to files and folders.
    pub fn mentions(&self, roots: &Roots, files: &[&Path], folders: &[PathBuf]) -> Vec<Mention> {
        let targets = Targets::new(&self.project, roots, files, folders);
        let mut found = Vec::new();
        for (path, text, strings) in &self.files {
            for string in strings {
                if targets.meaning(path, &text[string.clone()]).is_some() {
                    add(&mut found, mention(path, text, string.start));
                }
            }
        }
        found
    }

    /// Puts the new paths into the code. With `update` off, all lines are for the user.
    pub fn change(
        &self,
        mapper: &mut AssetPathChange,
        moves: &BTreeMap<PathBuf, Option<PathBuf>>,
        folders: &[PathBuf],
        update: bool,
    ) -> CodeChange {
        let files: Vec<_> = moves.keys().map(PathBuf::as_path).collect();
        let roots = mapper.roots.clone();
        let targets = Targets::new(&self.project, &roots, &files, folders);
        let mut change = CodeChange::default();
        for (path, text, strings) in &self.files {
            // A moved file is not the place to change.
            let fixed = moves.contains_key(path);
            let mut new = text.clone();
            for string in strings.iter().rev() {
                let value = &text[string.clone()];
                let Some(meaning) = targets.meaning(path, value) else {
                    continue;
                };
                let line = mention(path, text, string.start);
                let replacement = (meaning == Meaning::Path && update && !fixed)
                    .then(|| AssetPath::try_parse(value).ok())
                    .flatten()
                    .and_then(|old| mapper.rewrite(&old.into_owned()))
                    .map(|new| new.to_string())
                    // These would mean something else in a string.
                    .filter(|new| !new.contains(['"', '\\', '{', '}']));
                match replacement {
                    Some(replacement) => {
                        new.replace_range(string.clone(), &replacement);
                        add(&mut change.changed, line);
                    }
                    None => add(&mut change.by_hand, line),
                }
            }
            if new != *text {
                change.files.push((path.clone(), text.clone(), new));
            }
        }
        for lines in [&mut change.changed, &mut change.by_hand] {
            lines.sort_by(|a, b| (&a.file, a.line).cmp(&(&b.file, b.line)));
        }
        change
    }
}

fn add(list: &mut Vec<Mention>, mention: Mention) {
    if !list.contains(&mention) {
        list.push(mention);
    }
}

fn mention(file: &Path, text: &str, at: usize) -> Mention {
    let start = text[..at].rfind('\n').map_or(0, |end| end + 1);
    let end = text[at..].find('\n').map_or(text.len(), |end| at + end);
    Mention {
        file: file.to_owned(),
        line: text[..at].matches('\n').count() + 1,
        text: text[start..end].trim().to_owned(),
    }
}

/// The files and folders to look for.
struct Targets<'a> {
    project: &'a Path,
    roots: &'a Roots,
    files: BTreeSet<&'a Path>,
    folders: &'a [PathBuf],
    /// The asset paths of the files, for strings with placeholders.
    paths: Vec<String>,
}

impl<'a> Targets<'a> {
    fn new(
        project: &'a Path,
        roots: &'a Roots,
        files: &[&'a Path],
        folders: &'a [PathBuf],
    ) -> Self {
        let mut paths = Vec::new();
        for place in files.iter().filter_map(|file| roots.find(file)) {
            let path = place.asset().path().to_string_lossy().replace('\\', "/");
            paths.push(format!("{}://{path}", place.root));
            if place.root == PROJECT_ASSET_SOURCE {
                paths.push(path);
            }
        }
        Self {
            project,
            roots,
            files: files.iter().copied().collect(),
            folders,
            paths,
        }
    }

    fn contains(&self, path: &Path) -> bool {
        self.files.contains(path) || self.folders.iter().any(|folder| folder == path)
    }

    fn meaning(&self, code: &Path, text: &str) -> Option<Meaning> {
        // Long texts and sentences are not paths, and some are not valid as one.
        if text.is_empty() || text.len() > 400 || text.contains(['\n', '\\']) {
            return None;
        }
        if text.contains('{') {
            let pattern = literal_parts(text)?;
            return self
                .paths
                .iter()
                .any(|path| matches(path, &pattern))
                .then_some(Meaning::Maybe);
        }
        let asset = AssetPath::try_parse(text.trim_end_matches('/')).ok()?;
        let named = asset.source().as_str().is_some();
        if let Some(file) = self.roots.file(&asset) {
            if named && self.files.contains(file.as_path()) {
                return Some(Meaning::Path);
            }
            if self.contains(&file) {
                return Some(Meaning::Maybe);
            }
        }
        if named || !text.contains(['/', '.']) {
            return None;
        }
        // `include_bytes!` and programs use paths of files.
        [code.parent()?, self.project]
            .iter()
            .filter_map(|folder| folder.join(text).canonicalize().ok())
            .any(|file| self.contains(&file))
            .then_some(Meaning::Maybe)
    }
}

/// The parts of a format string around its placeholders. `None` if they say too little about a path.
fn literal_parts(text: &str) -> Option<Vec<&str>> {
    let mut parts = Vec::new();
    // The label of an asset does not matter.
    let mut rest = text.split('#').next()?;
    while let Some((before, after)) = rest.split_once('{') {
        parts.push(before);
        rest = after.split_once('}')?.1;
    }
    parts.push(rest);
    let without_root = parts[0]
        .split_once("://")
        .map_or(parts[0], |(_, path)| path);
    let letters = parts[1..]
        .iter()
        .chain([&without_root])
        .flat_map(|part| part.chars())
        .filter(|ch| ch.is_alphanumeric());
    (letters.count() >= 3).then_some(parts)
}

/// Whether the text has the parts in this order, with anything between them.
fn matches(text: &str, parts: &[&str]) -> bool {
    let [first, middle @ .., last] = parts else {
        return false;
    };
    let Some(mut rest) = text.strip_prefix(first) else {
        return false;
    };
    for part in middle {
        let Some(found) = rest.find(part) else {
            return false;
        };
        rest = &rest[found + part.len()..];
    }
    rest.ends_with(last)
}

/// The contents of all string literals, without those in comments.
fn strings(code: &str) -> Vec<Range<usize>> {
    let bytes = code.as_bytes();
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(&byte) = bytes.get(at) {
        let rest = &code.as_bytes()[at..];
        match byte {
            b'/' if rest.starts_with(b"//") => {
                at += rest
                    .iter()
                    .position(|byte| *byte == b'\n')
                    .unwrap_or(rest.len());
            }
            b'/' if rest.starts_with(b"/*") => {
                let mut depth = 0;
                loop {
                    let rest = &bytes[at..];
                    if rest.starts_with(b"/*") {
                        depth += 1;
                        at += 2;
                    } else if rest.starts_with(b"*/") {
                        depth -= 1;
                        at += 2;
                    } else {
                        at += 1;
                    }
                    if depth == 0 || at >= bytes.len() {
                        break;
                    }
                }
            }
            b'"' => {
                let start = at + 1;
                at = start;
                while at < bytes.len() && bytes[at] != b'"' {
                    at += if bytes[at] == b'\\' { 2 } else { 1 };
                }
                if at < bytes.len() {
                    found.push(start..at);
                }
                at += 1;
            }
            b'\'' => {
                let after = code[at + 1..].chars().next();
                let width = after.map_or(0, char::len_utf8);
                if after == Some('\\') {
                    // The character after the backslash can be a quote itself.
                    at = (at + 3..bytes.len())
                        .find(|&end| bytes[end] == b'\'')
                        .map_or(bytes.len(), |end| end + 1);
                } else if bytes.get(at + 1 + width) == Some(&b'\'') {
                    at += width + 2;
                } else {
                    // A lifetime.
                    at += 1;
                }
            }
            _ if byte.is_ascii_alphabetic() || byte == b'_' || byte >= 128 => {
                let word = rest
                    .iter()
                    .position(|byte| !byte.is_ascii_alphanumeric() && *byte != b'_' && *byte < 128)
                    .unwrap_or(rest.len());
                let hashes = rest[word..]
                    .iter()
                    .take_while(|byte| **byte == b'#')
                    .count();
                let is_raw = matches!(&rest[..word], b"r" | b"br" | b"cr")
                    && rest.get(word + hashes) == Some(&b'"');
                at += word;
                if is_raw {
                    let start = at + hashes + 1;
                    let end = format!("\"{}", "#".repeat(hashes));
                    let Some(length) = code[start..].find(&end) else {
                        break;
                    };
                    found.push(start..start + length);
                    at = start + length + end.len();
                }
            }
            _ => at += 1,
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strings_are_found_outside_of_comments() {
        let code = r####"
            // "no"
            /* "no" /* "no" */ "no" */
            let a = "one"; let b = '"'; let c = '\''; let d = 'ü';
            fn f<'a>(x: &'a str) { g("t\"wo", r#"thr"ee"#, br"four", r"") }
            let r#type = "five"; // "no
            let e = b'"'; let f = "six ü";
        "####;
        let found: Vec<_> = strings(code).into_iter().map(|at| &code[at]).collect();
        assert_eq!(
            found,
            ["one", "t\\\"wo", "thr\"ee", "four", "", "five", "six ü"]
        );
        // Code that does not compile ends nothing early.
        for broken in ["\"open", "r#\"open", "/* open", "'", "'\\", "\"\\"] {
            assert!(strings(broken).is_empty(), "{broken}");
        }
    }

    #[test]
    fn placeholders_stand_for_any_text() {
        let matches =
            |text: &str, path: &str| literal_parts(text).is_some_and(|parts| matches(path, &parts));
        assert!(matches("art://meshes/{name}.shape", "art://meshes/a.shape"));
        assert!(matches("meshes/{}/{}.shape#{}", "meshes/x/a.shape"));
        assert!(matches("{name}.shape", "meshes/a.shape"));
        assert!(!matches("meshes/{}.shape", "meshes/a.mat"));
        assert!(!matches("{}: {}", "meshes/a.mat"));
        assert!(!matches("art://{}", "art://a.mat"));
        assert!(!matches("meshes/{", "meshes/a.mat"));
    }
}
