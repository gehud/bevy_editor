//! `bevy_editor upgrade`: gives the files of older projects the names that the editor uses now.
//!
//! It works on the text of files, because an older project may not compile with this editor.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use crate::{
    project::{PROJECT_FILE, ProjectResult, ProjectSettings},
    project_assets::{collect_files, sidecar},
};

const REGISTER: &str = "register_asset_file";
/// The old extensions of the editor's own files, and the new ones.
const RENAMED: [(&str, &str); 5] = [
    ("scn.ron", "bsn"),
    ("scn", "bsn"),
    ("mat.ron", "mat"),
    ("clip.ron", "clip"),
    ("animator.ron", "animator"),
];

/// The new name of a file, if it has an old one.
fn new_name(path: &Path, extensions: &[(String, String)]) -> Option<PathBuf> {
    let name = path.file_name()?.to_str()?;
    extensions.iter().find_map(|(old, new)| {
        let stem = name.strip_suffix(old.as_str())?.strip_suffix('.')?;
        (!stem.is_empty()).then(|| path.with_file_name(format!("{stem}.{new}")))
    })
}

fn own_extensions() -> Vec<(String, String)> {
    RENAMED.map(|(old, new)| (old.into(), new.into())).into()
}

/// Whether the project has scenes or materials that this version does not find.
pub(crate) fn has_old_files(root: &Path, settings: &ProjectSettings) -> bool {
    let extensions = own_extensions();
    settings.asset_roots.values().any(|folder| {
        let mut files = BTreeSet::new();
        let old = |path: &Path| new_name(path, &extensions).is_some();
        collect_files(&root.join(&folder.path), &mut files, &old).is_ok() && !files.is_empty()
    })
}

/// The position of the text in the first pair of quotes after each call of `register_asset_file`.
fn registered(code: &str) -> Vec<std::ops::Range<usize>> {
    code.match_indices(REGISTER)
        .filter_map(|(start, _)| {
            let call = start + code[start..].find('(')? + 1;
            let argument = code[call..].trim_start();
            let start = code.len() - argument.strip_prefix('"')?.len();
            Some(start..start + code[start..].find('"')?)
        })
        .collect()
}

/// Changes the paths of renamed files, where a quote, `#` or `\` follows them.
fn change_paths(text: &str, renamed: &BTreeMap<String, String>) -> String {
    let mut text = text.to_owned();
    for (old, new) in renamed {
        let mut from = 0;
        while let Some(found) = text[from..].find(old.as_str()) {
            let start = from + found;
            let end = start + old.len();
            let before = text[..start].chars().next_back();
            let after = text[end..].chars().next();
            from = end;
            if matches!(before, Some('"' | '\'' | '/'))
                && matches!(after, Some('"' | '\'' | '#' | '\\'))
            {
                text.replace_range(start..end, new);
                from = start + new.len();
            }
        }
    }
    text
}

/// Renames the files and changes what refers to them. Returns what it did, and what is left to do.
pub(crate) fn upgrade(root: &Path) -> ProjectResult<Vec<String>> {
    if !root.join(PROJECT_FILE).is_file() {
        return Err(format!("{} has no {PROJECT_FILE}", root.display()).into());
    }
    let root = root.canonicalize()?;
    let settings = ProjectSettings::load(&root)?;
    let mut code = BTreeSet::new();
    collect_files(&root, &mut code, &|path| {
        path.extension().is_some_and(|extension| extension == "rs")
    })?;

    let mut extensions = own_extensions();
    for file in &code {
        let text = fs::read_to_string(file)?;
        for range in registered(&text) {
            if let Some(new) = text[range.clone()].strip_suffix(".ron") {
                extensions.push((text[range].to_owned(), new.to_owned()));
            }
        }
    }

    let mut moves = BTreeMap::new();
    let mut renamed = BTreeMap::new();
    let mut files = code.clone();
    files.insert(root.join(PROJECT_FILE));
    let text = |path: &Path| path.to_string_lossy().replace('\\', "/");
    for folder in settings.asset_roots.values() {
        let folder = root.join(&folder.path).canonicalize()?;
        let mut found = BTreeSet::new();
        collect_files(&folder, &mut found, &|_| true)?;
        for file in found {
            if let Some(new) = new_name(&file, &extensions) {
                if new.exists() {
                    return Err(format!("{} exists already", new.display()).into());
                }
                let (old_path, new_path) =
                    (file.strip_prefix(&folder)?, new.strip_prefix(&folder)?);
                renamed.insert(text(old_path), text(new_path));
                if sidecar(&file).is_file() {
                    moves.insert(sidecar(&file), sidecar(&new));
                }
                moves.insert(file.clone(), new);
            }
            files.insert(file);
        }
    }

    let shown = |path: &Path| text(path.strip_prefix(&root).unwrap_or(path));
    let mut report = Vec::new();
    let mut by_hand = Vec::new();
    let mut changes = Vec::new();
    for file in &files {
        // Images and other binary files name no paths that can be changed here.
        let Ok(old) = String::from_utf8(fs::read(file)?) else {
            continue;
        };
        let mut new = change_paths(&old, &renamed);
        if code.contains(file) {
            for range in registered(&new).into_iter().rev() {
                if new[range.clone()].ends_with(".ron") {
                    new.replace_range(range.end - ".ron".len()..range.end, "");
                }
            }
            for (number, line) in new.lines().enumerate() {
                let is_old = |(old, _): &&(String, String)| line.contains(&format!(".{old}\""));
                if extensions.iter().any(|extension| is_old(&extension)) {
                    by_hand.push(format!("  {}:{}: {}", shown(file), number + 1, line.trim()));
                }
            }
        }
        if new != old {
            if !moves.contains_key(file) {
                report.push(format!("Changed {}", shown(file)));
            }
            changes.push((file, new));
        }
    }
    for (file, text) in changes {
        fs::write(file, text)?;
    }
    for (old, new) in &moves {
        fs::rename(old, new)?;
        report.push(format!("Renamed {} to {}", shown(old), shown(new)));
    }
    if report.is_empty() {
        report.push("All files have their current names.".into());
    }
    if !by_hand.is_empty() {
        report.push("Change these lines yourself:".into());
        report.extend(by_hand);
    }
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_projects_get_new_file_names() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let write = |path: &str, text: &str| {
            let path = root.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        };
        let read = |path: &str| fs::read_to_string(root.join(path)).unwrap();
        write(
            PROJECT_FILE,
            r#"(startup_scene: Some("assets/scenes/main.scn.ron"))"#,
        );
        write(
            "assets/scenes/main.scn.ron",
            r#"[Path("project://a.mat.ron"), Path("project://axe.weapon.ron#X"), "b.level.ron"]"#,
        );
        write("assets/old.scn", "()");
        write("assets/a.mat.ron", "()");
        write("assets/a.mat.ron.meta", "()");
        write("assets/axe.weapon.ron", "()");
        // The game's own format, which the editor does not know.
        write("assets/b.level.ron", "()");
        fs::write(root.join("assets/c.png"), [0xff, 0xfe]).unwrap();
        write(
            "src/main.rs",
            "app.register_asset_file::<Weapon>(\n    \"weapon.ron\",\n);\n\
             load(\"old.scn\");\nload(\"b.level.ron\");\nformat!(\"{name}.mat.ron\");\n",
        );
        assert!(has_old_files(root, &ProjectSettings::default()));
        let report = upgrade(root).unwrap().join("\n");
        assert!(!has_old_files(root, &ProjectSettings::default()));
        assert!(read(PROJECT_FILE).contains("\"assets/scenes/main.bsn\""));
        assert_eq!(
            read("assets/scenes/main.bsn"),
            r#"[Path("project://a.mat"), Path("project://axe.weapon#X"), "b.level.ron"]"#
        );
        for path in [
            "old.bsn",
            "a.mat",
            "a.mat.meta",
            "axe.weapon",
            "b.level.ron",
        ] {
            assert!(root.join("assets").join(path).is_file(), "{path}");
        }
        assert_eq!(
            read("src/main.rs"),
            "app.register_asset_file::<Weapon>(\n    \"weapon\",\n);\n\
             load(\"old.bsn\");\nload(\"b.level.ron\");\nformat!(\"{name}.mat.ron\");\n"
        );
        assert!(report.contains("src/main.rs:6: format!"), "{report}");
        assert_eq!(
            upgrade(root).unwrap()[0],
            "All files have their current names."
        );

        write("assets/a.mat.ron", "()");
        assert!(upgrade(root).is_err());
        assert!(root.join("assets/a.mat.ron").is_file());
    }
}
