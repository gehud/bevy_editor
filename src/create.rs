//! Creates game projects, and adds the editor to games that exist.

use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

use toml_edit::{DocumentMut, InlineTable, Item, Table, TableLike, Value, value};

use crate::project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings};

/// The version of Bevy that the editor is made for.
const BEVY: &str = "0.20.1";
const REPOSITORY: &str = "https://github.com/gehud/bevy_editor";
const SCENE: &str = "assets/scenes/main.scn.ron";
const EMPTY_SCENE: &str = "(\n  resources: {},\n  entities: {},\n)\n";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum Template {
    #[default]
    Game3d,
    Game2d,
    Empty,
}

type Files = &'static [(&'static str, &'static str)];

macro_rules! files {
    ($($path:literal => $file:literal,)*) => {
        &[$(($path, include_str!(concat!("../templates/", $file)))),*]
    };
}

const COMMON: Files = files! {
    "Cargo.toml" => "common/Cargo.toml",
    ".cargo/config.toml" => "common/config.toml",
    ".gitignore" => "common/gitignore",
    "README.md" => "common/README.md",
    "bevy-editor.ron" => "common/bevy-editor.ron",
    "src/main.rs" => "common/main.rs",
    "src/editor.rs" => "common/editor.rs",
};

impl Template {
    pub const ALL: [Self; 3] = [Self::Game3d, Self::Game2d, Self::Empty];

    pub fn title(self) -> &'static str {
        match self {
            Self::Game3d => "3D Game",
            Self::Game2d => "2D Game",
            Self::Empty => "Empty",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::Game3d => "A player to move with the keyboard, on a lit ground.",
            Self::Game2d => "A sprite to move with the keyboard.",
            Self::Empty => "A camera and a light, without game code.",
        }
    }

    /// The name on the command line.
    fn id(self) -> &'static str {
        match self {
            Self::Game3d => "3d",
            Self::Game2d => "2d",
            Self::Empty => "empty",
        }
    }

    pub fn find(id: &str) -> ProjectResult<Self> {
        Self::ALL
            .into_iter()
            .find(|template| template.id() == id)
            .ok_or_else(|| {
                let ids = Self::ALL.map(Self::id).join(", ");
                format!("There is no template {id}. Choose one of: {ids}").into()
            })
    }

    fn files(self) -> Files {
        match self {
            Self::Game3d => files! {
                "src/game.rs" => "3d/game.rs",
                "assets/scenes/main.scn.ron" => "3d/main.scn.ron",
                "assets/materials/ground.mat.ron" => "3d/ground.mat.ron",
                "assets/materials/player.mat.ron" => "3d/player.mat.ron",
            },
            Self::Game2d => files! {
                "src/game.rs" => "2d/game.rs",
                "assets/scenes/main.scn.ron" => "2d/main.scn.ron",
            },
            Self::Empty => files! {
                "src/game.rs" => "empty/game.rs",
                "assets/scenes/main.scn.ron" => "empty/main.scn.ron",
            },
        }
    }
}

/// Where a project gets the editor and Bevy from.
pub(crate) enum Source {
    /// A checkout of this repository.
    Folder(PathBuf),
    /// A commit of this repository.
    Commit(String),
}

impl Source {
    /// The source this program was built from.
    pub fn current() -> ProjectResult<Self> {
        if let Some(commit) = option_env!("BEVY_EDITOR_COMMIT") {
            return Ok(Self::Commit(commit.to_owned()));
        }
        let folder = Path::new(env!("CARGO_MANIFEST_DIR"));
        // `cargo install --git` builds in a folder that Cargo deletes at some point.
        let temporary = folder
            .components()
            .collect::<Vec<_>>()
            .windows(2)
            .any(|parts| parts[0].as_os_str() == "git" && parts[1].as_os_str() == "checkouts");
        if temporary {
            return crate::git::commit(folder)
                .map(Self::Commit)
                .ok_or_else(|| "The commit of this editor is unknown".into());
        }
        if !folder.join("bevy/Cargo.toml").is_file() {
            return Err(format!(
                "The editor was built from {}, which does not exist any more. Install the editor \
                 again.",
                folder.display()
            )
            .into());
        }
        Ok(Self::Folder(folder.to_owned()))
    }

    /// What to write into a manifest for a crate in a folder of this repository.
    fn dependency(&self, folder: &str) -> InlineTable {
        let mut table = InlineTable::new();
        match self {
            Self::Folder(root) => {
                let path = root.join(folder);
                // Slashes work on all platforms.
                let path = path.to_string_lossy().replace('\\', "/");
                table.insert("path", path.trim_end_matches('/').into());
            }
            Self::Commit(commit) => {
                table.insert("git", REPOSITORY.into());
                table.insert("rev", commit.as_str().into());
            }
        }
        table
    }
}

/// Makes a name that Cargo accepts. Returns `None` if nothing is left of it.
fn package_name(name: &str) -> Option<String> {
    let mut result = String::new();
    for ch in name.trim().chars() {
        if ch.is_ascii_alphanumeric() || ch == '_' {
            result.push(ch.to_ascii_lowercase());
        } else if !result.is_empty() && !result.ends_with('-') {
            result.push('-');
        }
    }
    let result = result.trim_matches('-').to_owned();
    // Cargo does not accept these, and `core` or `std` would hide the real ones.
    let reserved = [
        "",
        "bevy",
        "test",
        "core",
        "std",
        "alloc",
        "proc_macro",
        "proc-macro",
        "deps",
        "build",
        "examples",
        "incremental",
        "self",
        "super",
        "crate",
        "bevy_editor",
        "bevy_editor_runtime",
    ];
    if reserved.contains(&result.as_str()) || result.starts_with(|ch: char| ch.is_ascii_digit()) {
        let longer = format!("game-{result}");
        return (!result.is_empty()).then_some(longer);
    }
    Some(result)
}

/// Creates a project in a folder that does not exist yet or is empty.
pub(crate) fn create(folder: &Path, template: Template, source: &Source) -> ProjectResult<()> {
    let name = folder
        .file_name()
        .and_then(|name| package_name(&name.to_string_lossy()))
        .ok_or("The folder needs a name with letters from A to Z in it")?;
    let used = match fs::read_dir(folder) {
        Ok(mut entries) => entries.next().is_some(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => false,
        Err(error) => return Err(error.into()),
    };
    if used {
        return Err(format!("{} is not empty", folder.display()).into());
    }
    let inner = |folder: &str| {
        let text = source.dependency(folder).to_string();
        text.trim().trim_matches(['{', '}']).trim().to_owned()
    };
    let replacements = [
        ("{{name}}", name.clone()),
        ("{{crate}}", name.replace('-', "_")),
        ("{{bevy}}", inner("bevy")),
        ("{{editor}}", inner("")),
        ("{{runtime}}", inner("crates/bevy_editor_runtime")),
    ];
    for (path, text) in COMMON.iter().chain(template.files()) {
        let mut text = (*text).to_owned();
        for (from, to) in &replacements {
            text = text.replace(from, to);
        }
        write_new(&folder.join(path), &text)?;
    }
    Ok(())
}

fn write_new(path: &Path, text: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, text)
}

/// Adds the editor to the manifest of a game, and the files that the editor needs. Returns what is
/// left to do.
pub(crate) fn add(folder: &Path, source: &Source) -> ProjectResult<String> {
    let path = folder.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let mut manifest: DocumentMut = text.parse()?;
    let lock = folder
        .ancestors()
        .find_map(|parent| fs::read_to_string(parent.join("Cargo.lock")).ok());
    // Cargo only reads patches and profiles of the outermost manifest.
    let workspace = folder.ancestors().skip(1).find(|parent| {
        fs::read_to_string(parent.join("Cargo.toml")).is_ok_and(|text| text.contains("[workspace"))
    });
    let mut left = String::new();
    let patches = change_manifest(&mut manifest, source, lock.as_deref(), workspace.is_none())?;
    if let Some(workspace) = workspace
        && !patches.is_empty()
    {
        left.push_str(&format!(
            "Add this to {}:\n\n{patches}\n",
            workspace.join("Cargo.toml").display()
        ));
    }
    // Nothing is written until all of the above has worked.
    let mut settings = ProjectSettings::load(folder)?;
    let scene = settings
        .startup_scene
        .get_or_insert_with(|| SCENE.into())
        .clone();
    if !folder.join(PROJECT_FILE).exists() {
        save_settings(&folder.join(PROJECT_FILE), &settings)?;
    }
    if !folder.join(&scene).exists() {
        write_new(&folder.join(&scene), EMPTY_SCENE)?;
    }
    fs::write(&path, manifest.to_string())?;
    left.push_str(
        "Start the game with the editor's runtime in src/main.rs. Put your plugins and systems \
         into two plugins: SharedPlugin registers components, and GamePlugin runs the game. Leave \
         out DefaultPlugins, which the runtime adds.\n\n",
    );
    left.push_str(MAIN);
    left.push_str("\nThen open the editor:\n\n    cargo run --features editor -- --editor\n");
    Ok(left)
}

const MAIN: &str = r#"    const PROJECT: &str = env!("CARGO_MANIFEST_DIR");

    #[cfg(feature = "editor")]
    fn main() -> AppExit {
        // The third argument is a plugin that extends the editor.
        bevy_editor::run(PROJECT, SharedPlugin, |_: &mut App| {}, GamePlugin)
    }

    #[cfg(not(feature = "editor"))]
    fn main() -> AppExit {
        bevy_editor_runtime::run(PROJECT, SharedPlugin, GamePlugin)
    }
"#;

/// Changes a manifest, and returns the patches it needs. They are added as well if `outermost`.
fn change_manifest(
    manifest: &mut DocumentMut,
    source: &Source,
    lock: Option<&str>,
    outermost: bool,
) -> ProjectResult<String> {
    if !manifest.contains_key("package") {
        return Err("This Cargo.toml has no package. Choose the folder of the game.".into());
    }
    let dependencies = manifest["dependencies"]
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("The dependencies cannot be read")?;
    change_bevy(dependencies, source)?;
    let mut editor = source.dependency("");
    editor.insert("default-features", false.into());
    editor.insert("optional", true.into());
    dependencies.insert("bevy_editor", value(editor));
    let runtime = source.dependency("crates/bevy_editor_runtime");
    dependencies.insert("bevy_editor_runtime", value(runtime));

    let features = manifest["features"]
        .or_insert(Item::Table(Table::new()))
        .as_table_like_mut()
        .ok_or("The features cannot be read")?;
    if !features.contains_key("editor") {
        let list: toml_edit::Array = ["dep:bevy_editor"].into_iter().collect();
        features.insert("editor", value(list));
    }

    let mut patches = Table::new();
    for name in patched_crates(lock) {
        let path = if name == "bevy" {
            "bevy".into()
        } else {
            format!("bevy/crates/{name}")
        };
        patches.insert(&name, value(source.dependency(&path)));
    }
    if patches.is_empty() {
        return Ok(String::new());
    }
    let mut separate = DocumentMut::new();
    let mut parent = Table::new();
    parent.set_implicit(true);
    parent.insert("crates-io", Item::Table(patches.clone()));
    separate.insert("patch", Item::Table(parent));
    if outermost {
        let all = manifest["patch"]
            .or_insert({
                let mut table = Table::new();
                table.set_implicit(true);
                Item::Table(table)
            })
            .as_table_like_mut()
            .ok_or("The patches cannot be read")?;
        let crates = all
            .entry("crates-io")
            .or_insert(Item::Table(Table::new()))
            .as_table_like_mut()
            .ok_or("The patches cannot be read")?;
        for (name, patch) in patches.iter() {
            crates.insert(name, patch.clone());
        }
    }
    Ok(separate.to_string())
}

/// Points the dependency on Bevy to the source, and keeps its features.
fn change_bevy(dependencies: &mut dyn TableLike, source: &Source) -> ProjectResult<()> {
    let bevy = dependencies
        .get("bevy")
        .ok_or("This package does not depend on bevy.")?;
    if bevy.get("workspace").is_some() {
        return Err(
            "The version of Bevy is set in the workspace. Replace `bevy = { workspace = true }` \
             with the version, and try again."
                .into(),
        );
    }
    let version = bevy
        .as_str()
        .or_else(|| bevy.get("version").and_then(Item::as_str));
    if let Some(version) = version {
        let number = version.trim_start_matches(['^', '=', '~', '>', ' ']);
        let same = |count: usize| {
            let part = |text: &str| {
                text.split('.')
                    .take(count)
                    .map(str::to_owned)
                    .collect::<Vec<_>>()
            };
            part(number) == part(BEVY)
        };
        if !same(2) {
            return Err(format!(
                "The game uses Bevy {version}, and the editor needs Bevy {BEVY}. Change the game \
                 to that version first: https://bevy.org/learn/migration-guides"
            )
            .into());
        }
    }
    let mut table = source.dependency("bevy");
    if let Some(old) = bevy.as_table_like() {
        for (key, item) in old.iter() {
            if !["version", "path", "git", "branch", "rev", "tag"].contains(&key)
                && let Some(kept) = item.as_value()
            {
                let mut kept: Value = kept.clone();
                kept.decor_mut().clear();
                table.insert(key, kept);
            }
        }
    }
    dependencies.insert("bevy", value(table));
    Ok(())
}

/// The crates of Bevy that other packages in the lock file depend on. All of them have to come from
/// the same source as the game's Bevy.
fn patched_crates(lock: Option<&str>) -> BTreeSet<String> {
    let Some(lock) = lock.and_then(|text| text.parse::<DocumentMut>().ok()) else {
        return BTreeSet::new();
    };
    let Some(packages) = lock.get("package").and_then(Item::as_array_of_tables) else {
        return BTreeSet::new();
    };
    let text = |table: &Table, key: &str| table.get(key).and_then(Item::as_str).map(str::to_owned);
    let bevy_version = packages
        .iter()
        .find(|package| text(package, "name").as_deref() == Some("bevy"))
        .and_then(|package| text(package, "version"));
    let family: BTreeSet<String> = packages
        .iter()
        .filter(|package| text(package, "version") == bevy_version)
        .filter_map(|package| text(package, "name"))
        .filter(|name| name == "bevy" || name.starts_with("bevy_"))
        .collect();
    packages
        .iter()
        // Packages without a source belong to the game.
        .filter(|package| package.contains_key("source"))
        .filter(|package| text(package, "name").is_some_and(|name| !family.contains(&name)))
        .filter_map(|package| package.get("dependencies")?.as_array())
        .flatten()
        .filter_map(|dependency| dependency.as_str()?.split(' ').next())
        .filter(|name| family.contains(*name))
        .map(str::to_owned)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn source() -> Source {
        Source::Folder("/editor".into())
    }

    #[test]
    fn folder_names_become_package_names() {
        for (folder, name) in [
            ("My Game", Some("my-game")),
            ("  Über   Spiel! ", Some("ber-spiel")),
            ("2048", Some("game-2048")),
            ("test", Some("game-test")),
            ("under_score", Some("under_score")),
            ("---", None),
            ("игра", None),
        ] {
            assert_eq!(package_name(folder).as_deref(), name, "{folder}");
        }
    }

    #[test]
    fn templates_leave_no_placeholders_and_keep_existing_files() {
        let files = tempfile::tempdir().unwrap();
        for template in Template::ALL {
            let folder = files.path().join(format!("My {}", template.title()));
            create(&folder, template, &source()).unwrap();
            let manifest = fs::read_to_string(folder.join("Cargo.toml")).unwrap();
            let manifest: DocumentMut = manifest.parse().unwrap();
            assert_eq!(
                manifest["dependencies"]["bevy_editor_runtime"]["path"].as_str(),
                Some("/editor/crates/bevy_editor_runtime")
            );
            let settings = ProjectSettings::load(&folder).unwrap();
            assert!(folder.join(settings.startup_scene.unwrap()).is_file());
            for (path, _) in COMMON.iter().chain(template.files()) {
                let text = fs::read_to_string(folder.join(path)).unwrap();
                assert!(!text.contains("{{") && !text.contains("}}"), "{path}");
            }
            assert!(create(&folder, template, &source()).is_err());
        }
        let commit = Source::Commit("abc".into());
        let folder = files.path().join("game");
        create(&folder, Template::Empty, &commit).unwrap();
        let manifest = fs::read_to_string(folder.join("Cargo.toml")).unwrap();
        assert!(manifest.contains(&format!(
            "bevy = {{ git = \"{REPOSITORY}\", rev = \"abc\" }}"
        )));
    }

    #[test]
    fn a_manifest_keeps_its_contents_when_the_editor_is_added() {
        let text = "# My game\n[package]\nname = \"game\"\n\n[dependencies]\n\
                    bevy = { version = \"0.20\", features = [\"wav\"] } # sound\nrand = \"0.9\"\n";
        let lock = r#"
[[package]]
name = "bevy"
version = "0.20.1"
source = "r"
dependencies = ["bevy_app"]

[[package]]
name = "bevy_app"
version = "0.20.1"
source = "r"

[[package]]
name = "bevy_physics"
version = "0.8.0"
source = "r"
dependencies = ["bevy", "bevy_app", "rand 0.9.0"]

[[package]]
name = "game"
version = "0.1.0"
dependencies = ["bevy", "bevy_physics"]
"#;
        let mut manifest: DocumentMut = text.parse().unwrap();
        change_manifest(&mut manifest, &source(), Some(lock), true).unwrap();
        let first = manifest.to_string();
        assert!(first.starts_with("# My game\n[package]"));
        assert!(first.contains("rand = \"0.9\""));
        assert!(first.contains(r#"bevy = { path = "/editor/bevy", features = ["wav"] }"#));
        assert!(first.contains("[patch.crates-io]\n"));
        let patch = &manifest["patch"]["crates-io"];
        assert_eq!(
            patch["bevy_app"]["path"].as_str(),
            Some("/editor/bevy/crates/bevy_app")
        );
        assert!(patch.get("bevy_physics").is_none());
        // Doing it twice changes nothing.
        change_manifest(&mut manifest, &source(), Some(lock), true).unwrap();
        assert_eq!(manifest.to_string(), first);
    }

    #[test]
    fn other_versions_of_bevy_are_refused() {
        let change = |bevy: &str| {
            let text = format!("[package]\nname = \"game\"\n[dependencies]\n{bevy}");
            let mut manifest: DocumentMut = text.parse().unwrap();
            change_manifest(&mut manifest, &source(), None, true)
        };
        assert!(change("bevy = \"0.18\"").is_err());
        assert!(change("bevy = { workspace = true }").is_err());
        assert!(change("").is_err());
        assert!(change("bevy = \"=0.20.1\"").is_ok());
        assert!(change("bevy = { git = \"https://example.com\" }").is_ok());
    }

    #[test]
    fn adding_the_editor_creates_missing_files_only() {
        let files = tempfile::tempdir().unwrap();
        let folder = files.path();
        assert!(add(folder, &source()).is_err());
        fs::write(
            folder.join("Cargo.toml"),
            "[package]\nname = \"game\"\n[dependencies]\nbevy = \"0.20\"\n",
        )
        .unwrap();
        write_new(&folder.join(SCENE), "mine").unwrap();
        let left = add(folder, &source()).unwrap();
        assert!(left.contains("bevy_editor::run"));
        assert_eq!(fs::read_to_string(folder.join(SCENE)).unwrap(), "mine");
        assert_eq!(
            ProjectSettings::load(folder)
                .unwrap()
                .startup_scene
                .as_deref(),
            Some(Path::new(SCENE))
        );
    }
}
