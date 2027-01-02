//! The imports of WESL shaders.
//!
//! `super::` starts at the folder of the shader, and `package::` at the project's assets folder, as in
//! Bevy. Other first names are packages, which are no files of the project.

use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
    path::{Path, PathBuf},
};

use super::{RootPath, Roots};
use crate::project::PROJECT_ASSET_SOURCE;

const EXTENSION: &str = "wesl";

pub(super) fn is_shader(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension == EXTENSION)
}

/// What a move means for the imports of a shader.
#[derive(Debug, Default, PartialEq)]
pub(super) struct ShaderChange {
    /// The new text, if it changes.
    pub text: Option<String>,
    /// Whether the shader imports one of the files.
    pub uses: bool,
    /// Whether some imports cannot be changed here.
    pub by_hand: bool,
}

/// Moves of files, and the shaders before them.
pub(super) struct Shaders<'a> {
    pub roots: &'a Roots,
    pub moves: &'a BTreeMap<PathBuf, Option<PathBuf>>,
    /// All shaders of the project, by their full paths.
    pub files: &'a BTreeSet<PathBuf>,
}

impl Shaders<'_> {
    /// Finds the imports of a shader that the moves break, and changes them.
    pub fn change(&self, file: &Path, text: &str) -> ShaderChange {
        let mut result = ShaderChange::default();
        let Some(place) = self.roots.find(file) else {
            return result;
        };
        let new_place = match self.moves.get(file) {
            Some(Some(new)) => self.roots.find(new),
            Some(None) => return result,
            None => Some(place.clone()),
        };
        let mut edits: Vec<(Range<usize>, String)> = Vec::new();
        for import in imports(text) {
            let new: Vec<_> = import
                .items
                .iter()
                .map(|item| self.target(&place, new_place.as_ref(), item))
                .collect();
            result.uses |= new.iter().any(|new| *new != Target::Same);
            if new
                .iter()
                .all(|new| matches!(new, Target::Same | Target::Deleted))
            {
                continue;
            }
            if new.contains(&Target::Unknown) {
                result.by_hand = true;
                continue;
            }
            match import.change(text, &new) {
                Some(edit) => edits.push(edit),
                None => result.by_hand = true,
            }
        }
        if !edits.is_empty() {
            let mut new = text.to_owned();
            for (range, text) in edits.into_iter().rev() {
                new.replace_range(range, &text);
            }
            result.text = Some(new);
        }
        result
    }

    /// The new path of the module that an item is from.
    fn target(&self, place: &RootPath, new_place: Option<&RootPath>, item: &Item) -> Target {
        let names: Vec<_> = item.names.iter().map(|(name, _)| *name).collect();
        let known = |length: usize| {
            let module = resolve(place, &names[..length])?;
            let file = self.file(&module)?;
            self.files.contains(&file).then_some((length, file))
        };
        // The last name is an item of a module, or a module itself.
        let found = known(names.len() - 1).or_else(|| known(names.len()));
        let Some((length, file)) = found else {
            // It can be the name of a folder, whose modules the code names.
            let folder = resolve(place, &names)
                .and_then(|module| Some(self.roots.folder(&module.root).ok()?.join(module.path)));
            let inside = |file: &PathBuf| {
                is_shader(file) && folder.as_ref().is_some_and(|f| file.starts_with(f))
            };
            return match self.moves.keys().any(inside) {
                true => Target::Unknown,
                false => Target::Same,
            };
        };
        let new_file = match self.moves.get(&file) {
            Some(None) => return Target::Deleted,
            Some(Some(new)) => new,
            None => &file,
        };
        let (Some(new_place), Some(mut module)) = (new_place, self.roots.find(new_file)) else {
            return Target::Unknown;
        };
        module.path.set_extension("");
        if resolve(new_place, &names[..length]).as_ref() == Some(&module) {
            return Target::Same;
        }
        match spell(new_place, &module, names[0] == "super") {
            Some(path) => Target::New { length, path },
            None => Target::Unknown,
        }
    }

    fn file(&self, module: &RootPath) -> Option<PathBuf> {
        let mut path = self.roots.folder(&module.root).ok()?.join(&module.path);
        let name = path.file_name()?.to_str()?.to_owned();
        path.set_file_name(format!("{name}.{EXTENSION}"));
        Some(path)
    }
}

#[derive(Clone, Debug, PartialEq)]
enum Target {
    Same,
    Deleted,
    New {
        /// How many of the old names are the path of the module.
        length: usize,
        path: String,
    },
    /// The import cannot be written for the new place.
    Unknown,
}

/// The place of a module, without the extension.
fn resolve(shader: &RootPath, names: &[&str]) -> Option<RootPath> {
    let (first, rest) = names.split_first()?;
    if *first == "package" {
        return (!rest.is_empty()).then(|| RootPath::new(PROJECT_ASSET_SOURCE, path(rest)));
    }
    let parents = names.iter().take_while(|name| **name == "super").count();
    let folder = shader.path.ancestors().nth(parents)?;
    let rest = &names[parents..];
    (parents > 0 && !rest.is_empty())
        .then(|| RootPath::new(shader.root.clone(), folder.join(path(rest))))
}

fn path(names: &[&str]) -> PathBuf {
    names.iter().collect()
}

/// Writes the path of a module for an import in a shader.
fn spell(shader: &RootPath, module: &RootPath, relative: bool) -> Option<String> {
    let names = |path: &Path| -> Option<Vec<String>> {
        path.iter()
            .map(|name| Some(name.to_str()?.to_owned()))
            .collect()
    };
    let target = names(&module.path)?;
    if !target.iter().all(|name| is_name(name)) {
        return None;
    }
    if relative && shader.root == module.root {
        let folder = names(shader.path.parent()?)?;
        let common = folder
            .iter()
            .zip(&target)
            .take_while(|(a, b)| a == b)
            .count();
        // A module cannot be a folder too.
        let common = common.min(target.len() - 1);
        let parents = folder.len() - common + 1;
        let parts = std::iter::repeat_n("super", parents);
        let parts: Vec<_> = parts
            .chain(target[common..].iter().map(String::as_str))
            .collect();
        return Some(parts.join("::"));
    }
    (module.root == PROJECT_ASSET_SOURCE).then(|| format!("package::{}", target.join("::")))
}

fn is_name(name: &str) -> bool {
    let mut letters = name.chars();
    letters
        .next()
        .is_some_and(|ch| ch.is_alphabetic() || ch == '_')
        && letters.all(|ch| ch.is_alphanumeric() || ch == '_')
        && !["import", "as", "self", "super", "package", "else"].contains(&name)
}

/// One name that an import brings in, or a path in the code itself.
struct Item<'a> {
    /// The names of its path, with their places.
    names: Vec<(&'a str, Range<usize>)>,
    renamed: Option<&'a str>,
}

struct Import<'a> {
    items: Vec<Item<'a>>,
    /// The text from `import` to `;`.
    range: Range<usize>,
    /// How many names are before the first `{`, if there is one.
    shared: Option<usize>,
    /// Whether it has an attribute such as `@if`, or a comment in it.
    decorated: bool,
    /// Not an import, but a path such as `super::noise::fbm(x)`.
    inline: bool,
}

impl Import<'_> {
    fn change(&self, text: &str, new: &[Target]) -> Option<(Range<usize>, String)> {
        let first = &self.items[0];
        // A change of the names before the list is enough, if all items are from one module.
        if let Target::New { length, path } = &new[0]
            && self.shared.is_none_or(|shared| *length <= shared)
            && new.iter().all(|other| *other == new[0])
        {
            let range = first.names[0].1.start..first.names[length - 1].1.end;
            let is_module = self.shared.is_none() && *length == first.names.len();
            let mut path = path.clone();
            if is_module && first.renamed.is_none() && !self.inline {
                path.push_str(&keep_name(&path, first.names[length - 1].0));
            }
            return Some((range, path));
        }
        if self.decorated {
            return None;
        }
        // Otherwise each module gets its own import.
        let mut modules: Vec<(String, Vec<String>)> = Vec::new();
        for (item, new) in self.items.iter().zip(new) {
            let names: Vec<_> = item.names.iter().map(|(name, _)| *name).collect();
            let (length, path) = match new {
                Target::New { length, path } => (*length, path.clone()),
                _ => (names.len() - 1, names[..names.len() - 1].join("::")),
            };
            let rename = item.renamed.map(|name| format!(" as {name}"));
            if length == names.len() {
                let rename = rename.unwrap_or_else(|| keep_name(&path, names[length - 1]));
                modules.push((path + &rename, Vec::new()));
                continue;
            }
            let name = names[length..].join("::") + &rename.unwrap_or_default();
            match modules
                .iter_mut()
                .find(|(module, names)| *module == path && !names.is_empty())
            {
                Some((_, names)) => names.push(name),
                None => modules.push((path, vec![name])),
            }
        }
        let line = text[..self.range.start]
            .rfind('\n')
            .map_or(0, |end| end + 1);
        let indent: String = text[line..self.range.start]
            .chars()
            .take_while(|ch| ch.is_whitespace())
            .collect();
        let imports: Vec<_> = modules
            .into_iter()
            .map(|(module, names)| match names.as_slice() {
                [] => format!("import {module};"),
                [name] => format!("import {module}::{name};"),
                names => format!("import {module}::{{{}}};", names.join(", ")),
            })
            .collect();
        Some((self.range.clone(), imports.join(&format!("\n{indent}"))))
    }
}

/// Code that uses an imported module by its old name still works with this.
fn keep_name(path: &str, old: &str) -> String {
    match path.rsplit("::").next() == Some(old) {
        true => String::new(),
        false => format!(" as {old}"),
    }
}

/// Finds all imports, and the paths in the code that start with `super::` or `package::`.
fn imports(text: &str) -> Vec<Import<'_>> {
    let tokens = tokens(text);
    let word = |at: usize| tokens.get(at).map(|range| &text[range.clone()]);
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(token) = word(at) {
        let start = at;
        at += 1;
        if token == "import" {
            let Some(length) = tokens[start..]
                .iter()
                .position(|range| &text[range.clone()] == ";")
            else {
                break;
            };
            at = start + length + 1;
            let range = tokens[start].start..tokens[at - 1].end;
            let inner = &tokens[start + 1..at - 1];
            let mut items = Vec::new();
            if read_items(text, inner, &mut 0, &[], &mut items).is_none() || items.is_empty() {
                continue;
            }
            let brace = inner.iter().position(|range| &text[range.clone()] == "{");
            let names = |tokens: &[Range<usize>]| {
                tokens
                    .iter()
                    .filter(|range| &text[(*range).clone()] != "::")
                    .count()
            };
            let before = start.checked_sub(1).and_then(word);
            let statement = &text[range.clone()];
            found.push(Import {
                items,
                shared: brace.map(|brace| names(&inner[..brace])),
                decorated: before.is_some_and(|before| before != ";")
                    || statement.contains("//")
                    || statement.contains("/*"),
                range,
                inline: false,
            });
        } else if matches!(token, "super" | "package") && word(at) == Some("::") {
            let mut names = vec![(token, tokens[start].clone())];
            while word(at) == Some("::")
                && let Some(name) = word(at + 1)
                && name.starts_with(|ch: char| ch.is_alphabetic() || ch == '_')
            {
                names.push((name, tokens[at + 1].clone()));
                at += 2;
            }
            if names.len() > 1 {
                found.push(Import {
                    range: names[0].1.start..tokens[at - 1].end,
                    items: vec![Item {
                        names,
                        renamed: None,
                    }],
                    shared: None,
                    decorated: false,
                    inline: true,
                });
            }
        }
    }
    found
}

/// Reads `a::b as c` or `a::{b, c::d}`. Returns `None` for text that is no import.
fn read_items<'a>(
    text: &'a str,
    tokens: &[Range<usize>],
    at: &mut usize,
    before: &[(&'a str, Range<usize>)],
    items: &mut Vec<Item<'a>>,
) -> Option<()> {
    let word = |at: usize| tokens.get(at).map(|range| &text[range.clone()]);
    let mut names = before.to_vec();
    loop {
        match word(*at)? {
            "{" => {
                *at += 1;
                while word(*at)? != "}" {
                    read_items(text, tokens, at, &names, items)?;
                    if word(*at)? == "," {
                        *at += 1;
                    }
                }
                *at += 1;
                return Some(());
            }
            name if name.starts_with(|ch: char| ch.is_alphabetic() || ch == '_') => {
                names.push((name, tokens[*at].clone()));
                *at += 1;
            }
            _ => return None,
        }
        if word(*at) == Some("::") {
            *at += 1;
            continue;
        }
        let renamed = (word(*at) == Some("as")).then(|| word(*at + 1)).flatten();
        if renamed.is_some() {
            *at += 2;
        }
        items.push(Item { names, renamed });
        return Some(());
    }
}

/// Names, `::` and single other characters, without comments.
fn tokens(text: &str) -> Vec<Range<usize>> {
    let is_word = |ch: char| ch.is_alphanumeric() || ch == '_';
    let mut found = Vec::new();
    let mut at = 0;
    while let Some(ch) = text[at..].chars().next() {
        let rest = &text[at..];
        let length = if rest.starts_with("//") {
            at += rest.find('\n').unwrap_or(rest.len());
            continue;
        } else if rest.starts_with("/*") {
            let mut depth = 0;
            let mut length = 0;
            loop {
                let rest = &rest[length..];
                if rest.starts_with("/*") {
                    depth += 1;
                    length += 2;
                } else if rest.starts_with("*/") {
                    depth -= 1;
                    length += 2;
                } else {
                    length += rest.chars().next().map_or(0, char::len_utf8);
                }
                if depth == 0 || length >= text.len() - at {
                    break;
                }
            }
            at += length;
            continue;
        } else if ch.is_whitespace() {
            at += ch.len_utf8();
            continue;
        } else if is_word(ch) {
            rest.find(|ch| !is_word(ch)).unwrap_or(rest.len())
        } else if rest.starts_with("::") {
            2
        } else {
            ch.len_utf8()
        };
        found.push(at..at + length);
        at += length;
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Moves files in folders `/p` (the project's assets) and `/art`.
    fn change(moves: &[(&str, Option<&str>)], file: &str, text: &str) -> ShaderChange {
        let root = |path: &str| PathBuf::from("/").join(path);
        let roots = [("project", "p"), ("art", "art")];
        let roots = Roots(roots.map(|(name, path)| (name.into(), root(path))).into());
        let files = [
            "p/shaders/main.wesl",
            "p/shaders/noise.wesl",
            "p/shaders/lib/light.wesl",
            "art/water.wesl",
            "art/wave.wesl",
        ]
        .map(root)
        .into();
        let moves = moves
            .iter()
            .map(|(from, to)| (root(from), to.map(root)))
            .collect();
        let shaders = Shaders {
            roots: &roots,
            moves: &moves,
            files: &files,
        };
        shaders.change(&root(file), text)
    }

    fn changed(moves: &[(&str, Option<&str>)], file: &str, text: &str) -> String {
        let change = change(moves, file, text);
        assert!(change.uses && !change.by_hand, "{change:?}");
        change.text.unwrap()
    }

    const MAIN: &str = "p/shaders/main.wesl";
    const NOISE: (&str, Option<&str>) = ("p/shaders/noise.wesl", Some("p/shaders/lib/fbm.wesl"));

    #[test]
    fn imports_follow_a_moved_module() {
        for (old, new) in [
            ("import super::noise::fbm;", "import super::lib::fbm::fbm;"),
            (
                "import package::shaders::noise::{fbm, value as v};",
                "import package::shaders::lib::fbm::{fbm, value as v};",
            ),
            // The name that the code uses stays.
            ("import super::noise;", "import super::lib::fbm as noise;"),
            ("import super::noise as n;", "import super::lib::fbm as n;"),
            (
                "@if(A) import super /* x */ ::noise::fbm;\nfn f() {}",
                "@if(A) import super::lib::fbm::fbm;\nfn f() {}",
            ),
            (
                "fn f() { return super::noise::fbm(1.0); }",
                "fn f() { return super::lib::fbm::fbm(1.0); }",
            ),
            (
                "  import super::{noise::{fbm, value}, lib::light::sun as s, noise};",
                "  import super::lib::fbm::{fbm, value};\n  import super::lib::light::sun as s;\n  \
                 import super::lib::fbm as noise;",
            ),
        ] {
            assert_eq!(changed(&[NOISE], MAIN, old), new);
        }
    }

    #[test]
    fn a_moved_shader_keeps_its_imports() {
        let to = |path| [(MAIN, Some(path))];
        let text = "import super::noise::fbm;\nimport package::shaders::noise::value;";
        assert_eq!(
            changed(&to("p/shaders/lib/main.wesl"), MAIN, text),
            "import super::super::noise::fbm;\nimport package::shaders::noise::value;"
        );
        assert_eq!(
            changed(&to("art/main.wesl"), MAIN, "import super::noise::fbm;"),
            "import package::shaders::noise::fbm;"
        );
        // A new name, or a move of the whole folder, changes nothing.
        let same = ShaderChange::default();
        assert_eq!(change(&to("p/shaders/other.wesl"), MAIN, text), same);
        let folder = [
            (MAIN, Some("p/fx/main.wesl")),
            ("p/shaders/noise.wesl", Some("p/fx/noise.wesl")),
        ];
        assert_eq!(change(&folder, MAIN, "import super::noise::fbm;"), same);
    }

    #[test]
    fn other_text_stays() {
        for text in [
            "import bevy_pbr::noise::fbm;",
            "// import super::noise::fbm;\n/* import super::noise; */",
            "import super::lib::light::noise;",
            "import super::noise",
            "fn noise() {}",
        ] {
            assert_eq!(change(&[NOISE], MAIN, text), ShaderChange::default());
        }
    }

    #[test]
    fn some_imports_are_for_the_user() {
        let by_hand = |moves: &[_], file, text| {
            let change = change(moves, file, text);
            change.uses && change.by_hand && change.text.is_none()
        };
        // Imports cannot lead to other asset folders, or to files whose names are no names in WESL.
        for target in ["art/noise.wesl", "p/shaders/my-noise.wesl"] {
            let moves = [(NOISE.0, Some(target))];
            assert!(by_hand(&moves, MAIN, "import super::noise::fbm;"));
        }
        let split = "@if(A) import super::{noise::fbm, lib::light::sun};";
        assert!(by_hand(&[NOISE], MAIN, split));
        let light = [("p/shaders/lib/light.wesl", Some("p/light.wesl"))];
        assert!(by_hand(&light, MAIN, "import super::lib;"));
        // In another folder, `super` stays in it.
        let wave = [("art/wave.wesl", Some("art/sea/wave.wesl"))];
        assert_eq!(
            changed(&wave, "art/water.wesl", "import super::wave::rise;"),
            "import super::sea::wave::rise;"
        );

        let deleted = change(&[(NOISE.0, None)], MAIN, "import super::noise::fbm;");
        assert!(deleted.uses && !deleted.by_hand && deleted.text.is_none());
    }
}
