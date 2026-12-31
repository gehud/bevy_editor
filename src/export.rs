//! Makes a version of the game for players: the program without the editor, the assets it uses, and
//! a zip file of both. The editor runs this in a program of its own, and so can a build server:
//!
//! ```sh
//! cargo run -- --export
//! ```

mod assets;
mod package;

use std::{
    collections::BTreeSet,
    env, fs,
    io::{BufRead, BufReader},
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use bevy::prelude::*;
use bevy_editor_runtime::{
    check::{check_files, export_app},
    files::{GameFiles, PACK_FILE, write_pack},
    project::{AssetStore, PROJECT_ASSET_SOURCE},
};

use crate::{
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    project_assets::sidecar,
};
use package::Platform;

pub(crate) const EXPORT_ARGUMENT: &str = "--export";
/// Where exported games go, in the project's folder.
pub(crate) const FOLDER: &str = "export";

const HELP: &str = "\
usage: --export [folder] [--target <triple>] [--no-zip]

folder    where the exported game goes, `export` in the project by default
--target  build for another platform, such as x86_64-pc-windows-msvc
--no-zip  make only the folder";

#[derive(Debug, PartialEq)]
struct Options {
    folder: PathBuf,
    target: Option<String>,
    zip: bool,
}

impl Options {
    /// Reads what follows `--export`.
    fn parse(root: &Path, mut arguments: impl Iterator<Item = String>) -> ProjectResult<Self> {
        let mut options = Self {
            folder: root.join(FOLDER),
            target: None,
            zip: true,
        };
        let mut has_folder = false;
        while let Some(argument) = arguments.next() {
            match argument.as_str() {
                "--no-zip" => options.zip = false,
                "--target" => {
                    options.target = Some(arguments.next().ok_or(HELP)?);
                }
                folder if !folder.starts_with('-') && !has_folder => {
                    options.folder = std::path::absolute(folder)?;
                    has_folder = true;
                }
                _ => return Err(HELP.into()),
            }
        }
        Ok(options)
    }
}

/// Exports the game if the program was started with `--export`.
pub(crate) fn from_command_line(root: &Path, shared: impl Plugin) -> Result<AppExit, impl Plugin> {
    let mut arguments = env::args().skip(1);
    if !arguments.any(|argument| argument == EXPORT_ARGUMENT) {
        return Err(shared);
    }
    let result = root
        .canonicalize()
        .map_err(Into::into)
        .and_then(|root| Ok((Options::parse(&root, arguments)?, root)))
        .and_then(|(options, root)| run(&root, &options, shared));
    Ok(match result {
        Ok(path) => {
            println!("Exported {}", path.display());
            AppExit::Success
        }
        Err(error) => {
            println!("ERROR Could not export the game: {error}");
            AppExit::error()
        }
    })
}

fn run(root: &Path, options: &Options, shared: impl Plugin) -> ProjectResult<PathBuf> {
    let settings = ProjectSettings::load(root)?;
    // Problems with the assets show up before the long build.
    let (mut app, processing) = export_app(root, shared)?;
    let assets = assets::collect(app.world(), root, &settings)?;
    let known = scene_problems(app.world(), &GameFiles::folder(root))?;
    println!("Exporting {} asset files", assets.files.len());
    if !assets.left_out.is_empty() {
        println!(
            "Leaving out {} that no exported file and no code refers to:",
            assets.left_out.len()
        );
        for path in &assets.left_out {
            println!("  {}", path.display());
        }
    }
    for problem in &assets.problems {
        println!("WARN {problem}");
    }

    let game = Package::find(root)?;
    let platform = Platform::new(options.target.as_deref());
    let name = settings.export.name.as_deref().unwrap_or(&game.name);

    // The old version stays until the new one is complete.
    fs::create_dir_all(&options.folder)?;
    let work = tempfile::Builder::new()
        .prefix(".exporting-")
        .tempdir_in(&options.folder)?;
    let staged = work.path().join("assets");
    let files = work.path().join("game");
    for path in &assets.files {
        copy(&root.join(path), &staged.join(path))?;
    }
    if let Some(processing) = &processing {
        println!("Processing assets");
        processing.compress(assets.textures);
        processing.run(app.world_mut())?;
        let mut failed = Vec::new();
        for path in &assets.files {
            match processing.result(path) {
                Some(Ok(result)) => {
                    copy(&result, &staged.join(path))?;
                    copy(&sidecar(&result), &sidecar(&staged.join(path)))?;
                }
                Some(Err(problem)) => failed.push(problem),
                None => {}
            }
        }
        if !failed.is_empty() {
            return Err(failed.join("\n").into());
        }
    }
    let cache = game.build_folder.join("bevy-editor");
    let mut placed = Placed::new(&settings, &GameFiles::folder(&staged).list()?);
    placed.add_settings(settings.asset_roots[PROJECT_ASSET_SOURCE].store);
    save_settings(
        &staged.join(PROJECT_FILE),
        &ProjectSettings {
            asset_roots: settings.asset_roots.clone(),
            startup_scene: settings.startup_scene.clone(),
            mipmaps: settings.mipmaps,
            extensions: settings.extensions.clone(),
            // The files are results already.
            process_assets: false,
            ..default()
        },
    )?;

    let layout = platform.layout(name, &game.program);
    let data = files.join(&layout.data);
    fs::create_dir_all(&data)?;
    if !placed.packed.is_empty() {
        println!("Packing {} files into {PACK_FILE}", placed.packed.len());
        write_pack(&data.join(PACK_FILE), &staged, paths(&placed.packed))?;
    }
    let embedded = if placed.embedded.is_empty() {
        None
    } else {
        println!("Embedding {} files in the program", placed.embedded.len());
        fs::create_dir_all(&cache)?;
        let pack = cache.join("embedded.pak");
        write_pack(&pack, &staged, paths(&placed.embedded))?;
        if pack.metadata()?.len() > EMBEDDED_LIMIT {
            return Err(
                "More than 1 GB of assets cannot be embedded in the program. \
                        Store them in a pack or as files."
                    .into(),
            );
        }
        Some(pack)
    };
    for path in &placed.files {
        copy(&staged.join(path), &data.join(path))?;
    }

    // Check what the game will read, not what it was made from.
    let exported = GameFiles::exported_with(&data, embedded.as_deref())?;
    if exported.list()? != GameFiles::folder(&staged).list()? {
        return Err("The exported files are not complete.".into());
    }
    if let Some(problem) = scene_problems(app.world(), &exported)?
        .difference(&known)
        .next()
    {
        return Err(format!("The packed game would not work. {problem}").into());
    }

    let program = game.build(root, options.target.as_deref(), embedded.as_deref())?;
    copy(&program, &files.join(&layout.program))?;
    for (path, text) in &layout.files {
        write(&files.join(path), text.as_bytes())?;
    }
    let folder = options.folder.join(format!("{name}-{}", platform.name));
    package::replace_folder(&files, &folder, &layout.program)?;
    if !options.zip {
        return Ok(folder);
    }
    let archive = options.folder.join(format!("{name}-{}.zip", platform.name));
    println!("Packing {}", archive.display());
    package::zip(&folder, &archive, &layout.program)?;
    Ok(archive)
}

/// Programs on Windows cannot be larger than 2 GB.
const EMBEDDED_LIMIT: u64 = 1 << 30;

/// Where the files of the game go. Paths are relative to the project.
#[derive(Default)]
struct Placed {
    files: BTreeSet<PathBuf>,
    packed: BTreeSet<PathBuf>,
    embedded: BTreeSet<PathBuf>,
}

impl Placed {
    fn new(settings: &ProjectSettings, files: &BTreeSet<PathBuf>) -> Self {
        let mut placed = Self::default();
        for path in files {
            // Import settings stay with their file.
            let asset = path.extension().filter(|extension| *extension == "meta");
            let asset = asset.map_or_else(|| path.clone(), |_| path.with_extension(""));
            placed.get(settings.store(&asset)).insert(path.clone());
        }
        placed
    }

    /// Settings in a file mark the folder as a game of its own, so that the editor does not take its
    /// assets for those of the project.
    fn add_settings(&mut self, store: AssetStore) {
        let store = if self.files.is_empty() {
            store
        } else {
            AssetStore::Files
        };
        self.get(store).insert(PROJECT_FILE.into());
    }

    fn get(&mut self, store: AssetStore) -> &mut BTreeSet<PathBuf> {
        match store {
            AssetStore::Files => &mut self.files,
            AssetStore::Packed => &mut self.packed,
            AssetStore::Embedded => &mut self.embedded,
        }
    }
}

fn paths(files: &BTreeSet<PathBuf>) -> impl Iterator<Item = &Path> {
    files.iter().map(PathBuf::as_path)
}

/// The problems of all scenes and asset files.
fn scene_problems(world: &World, files: &GameFiles) -> ProjectResult<BTreeSet<String>> {
    let (_, scenes) = check_files(world, files)?;
    Ok(scenes
        .iter()
        .flat_map(|scene| {
            let path = scene.path.display();
            (scene.problems.iter()).map(move |problem| format!("{path}: {problem}"))
        })
        .collect())
}

fn copy(from: &Path, to: &Path) -> ProjectResult<()> {
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::copy(from, to).map_err(|error| format!("{}: {error}", from.display()))?;
    Ok(())
}

fn write(path: &Path, bytes: &[u8]) -> ProjectResult<()> {
    if let Some(folder) = path.parent() {
        fs::create_dir_all(folder)?;
    }
    fs::write(path, bytes)?;
    Ok(())
}

/// The Cargo package of the game.
struct Package {
    name: String,
    /// The binary to build.
    program: String,
    /// The default features, without those for development.
    features: Vec<String>,
    /// Whether the project defines how to build exported games.
    has_profile: bool,
    /// The folder `target`.
    build_folder: PathBuf,
}

fn defines_profile(manifest: &str) -> bool {
    manifest
        .parse::<toml_edit::DocumentMut>()
        .is_ok_and(|manifest| {
            (manifest.get("profile"))
                .and_then(|profiles| profiles.get("export"))
                .is_some()
        })
}

const EMBEDDED_ENV: &str = "BEVY_EDITOR_EMBEDDED_PACK";

/// Features that exported games do not have.
const DEVELOPMENT: [&str; 2] = ["dev", "editor"];

impl Package {
    fn find(root: &Path) -> ProjectResult<Self> {
        let output = Command::new("cargo")
            .args(["metadata", "--no-deps", "--format-version", "1"])
            .current_dir(root)
            .stderr(Stdio::inherit())
            .output()
            .map_err(|error| format!("Could not start Cargo: {error}"))?;
        if !output.status.success() {
            return Err("Cargo could not read the project.".into());
        }
        let running = crate::rebuild::program()?;
        let running = running.file_stem().and_then(|name| name.to_str());
        Self::read(
            &serde_json::from_slice(&output.stdout)?,
            &root.join("Cargo.toml"),
            running,
        )
    }

    fn read(
        metadata: &serde_json::Value,
        manifest: &Path,
        running: Option<&str>,
    ) -> ProjectResult<Self> {
        let list = |value: &serde_json::Value| value.as_array().cloned().unwrap_or_default();
        let same = |path: &str| {
            let path = Path::new(path);
            path == manifest || path.canonicalize().is_ok_and(|path| path == manifest)
        };
        let package = list(&metadata["packages"])
            .into_iter()
            .find(|package| package["manifest_path"].as_str().is_some_and(same))
            .ok_or("Cargo does not list the project's package.")?;
        let programs: Vec<String> = list(&package["targets"])
            .iter()
            .filter(|target| list(&target["kind"]).iter().any(|kind| kind == "bin"))
            .filter_map(|target| target["name"].as_str().map(str::to_owned))
            .collect();
        let program = running
            .filter(|name| programs.iter().any(|program| program == name))
            .or_else(|| package["default_run"].as_str())
            .or_else(|| programs.first().map(String::as_str))
            .ok_or("The project has no program.")?
            .to_owned();
        let features = list(&package["features"]["default"])
            .iter()
            .filter_map(|feature| feature.as_str())
            .filter(|feature| !DEVELOPMENT.contains(feature))
            .map(str::to_owned)
            .collect();
        Ok(Self {
            name: package["name"].as_str().unwrap_or(&program).to_owned(),
            program,
            features,
            build_folder: metadata["target_directory"]
                .as_str()
                .map_or_else(|| manifest.with_file_name("target"), PathBuf::from),
            has_profile: metadata["workspace_root"]
                .as_str()
                .and_then(|root| fs::read_to_string(Path::new(root).join("Cargo.toml")).ok())
                .is_some_and(|manifest| defines_profile(&manifest)),
        })
    }

    /// The profile is `release`, unless the project defines one named `export`. It has a folder of
    /// its own, so the program of a running editor is not replaced.
    fn arguments(&self, target: Option<&str>) -> Vec<String> {
        let mut arguments = vec!["build".to_owned()];
        if !self.has_profile {
            for setting in ["inherits=\"release\"", "strip=\"symbols\""] {
                arguments.extend(["--config".into(), format!("profile.export.{setting}")]);
            }
        }
        arguments.extend(
            [
                "--profile",
                "export",
                "--no-default-features",
                "--message-format",
                "json-render-diagnostics",
                "--package",
                &self.name,
                "--bin",
                &self.program,
            ]
            .map(str::to_owned),
        );
        if !self.features.is_empty() {
            arguments.extend(["--features".into(), self.features.join(",")]);
        }
        if let Some(target) = target {
            arguments.extend(["--target".into(), target.into()]);
        }
        arguments
    }

    /// Returns the path of the program.
    fn build(
        &self,
        root: &Path,
        target: Option<&str>,
        embedded: Option<&Path>,
    ) -> ProjectResult<PathBuf> {
        println!("Building {} without the editor", self.program);
        let mut command = Command::new("cargo");
        // The build script of the runtime reads this.
        match embedded {
            Some(pack) => command.env(EMBEDDED_ENV, pack),
            None => command.env_remove(EMBEDDED_ENV),
        };
        let mut child = command
            .args(self.arguments(target))
            .current_dir(root)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .spawn()?;
        let mut program = None;
        let output = child.stdout.take().ok_or("Cargo has no output")?;
        for line in BufReader::new(output).lines() {
            if let Ok(message) = serde_json::from_str::<serde_json::Value>(&line?)
                && message["reason"] == "compiler-artifact"
                && message["target"]["name"] == self.program.as_str()
                && let Some(path) = message["executable"].as_str()
            {
                program = Some(PathBuf::from(path));
            }
        }
        if !child.wait()?.success() {
            return Err("The game does not compile without the editor.".into());
        }
        program.ok_or_else(|| "Cargo did not report the program.".into())
    }
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::project::AssetRoot;

    use super::*;

    #[test]
    fn options_come_from_the_command_line() {
        let parse = |line: &str| {
            let arguments = line.split_whitespace().map(str::to_owned);
            Options::parse(Path::new("/game"), arguments)
        };
        let options = parse("").unwrap();
        assert_eq!(options.folder, Path::new("/game/export"));
        assert!(options.zip && options.target.is_none());
        let options = parse("--target wasm out --no-zip").unwrap();
        assert!(options.folder.is_absolute() && options.folder.ends_with("out"));
        assert_eq!(
            (options.target.as_deref(), options.zip),
            (Some("wasm"), false)
        );
        assert!(parse("a b").is_err());
        assert!(parse("--target").is_err());
        assert!(parse("--unknown").is_err());
    }

    #[test]
    fn files_go_where_the_settings_say() {
        let mut settings = ProjectSettings::default();
        for (name, path, store) in [
            (PROJECT_ASSET_SOURCE, "assets", AssetStore::Packed),
            ("ui", "assets/ui", AssetStore::Embedded),
            ("music", "assets/ui/music", AssetStore::Files),
        ] {
            let path = path.into();
            settings
                .asset_roots
                .insert(name.into(), AssetRoot { path, store });
        }
        let files = [
            "assets/a.png",
            "assets/ui/b.png",
            "assets/ui/b.png.meta",
            "assets/ui/music/a.ogg",
            "assets/ui/music/a.ogg.meta",
            "assets/uis.png",
            "levels/a.txt",
        ];
        let mut placed = Placed::new(&settings, &files.map(PathBuf::from).into());
        let names = |files: &BTreeSet<PathBuf>| -> Vec<String> {
            let files = files.iter().map(|path| path.to_string_lossy().into_owned());
            files.collect()
        };
        assert_eq!(names(&placed.packed), ["assets/a.png", "assets/uis.png"]);
        assert_eq!(
            names(&placed.embedded),
            ["assets/ui/b.png", "assets/ui/b.png.meta"]
        );
        assert_eq!(
            names(&placed.files),
            [
                "assets/ui/music/a.ogg",
                "assets/ui/music/a.ogg.meta",
                "levels/a.txt"
            ]
        );
        placed.add_settings(AssetStore::Packed);
        assert!(placed.files.contains(Path::new(PROJECT_FILE)));
        placed.files.clear();
        placed.add_settings(AssetStore::Packed);
        assert!(placed.packed.contains(Path::new(PROJECT_FILE)));
    }

    #[test]
    fn the_package_is_built_without_development_features() {
        let metadata = serde_json::json!({"packages": [
            {"name": "other", "manifest_path": "/other/Cargo.toml"},
            {
                "name": "game",
                "manifest_path": "/game/Cargo.toml",
                "default_run": "main",
                "features": {"default": ["dev", "sound", "editor"]},
                "targets": [
                    {"name": "game", "kind": ["lib"]},
                    {"name": "tool", "kind": ["bin"]},
                    {"name": "main", "kind": ["bin"]},
                ],
            },
        ]});
        let manifest = Path::new("/game/Cargo.toml");
        let program = |running| Package::read(&metadata, manifest, running).unwrap().program;
        assert_eq!(program(None), "main");
        assert_eq!(program(Some("tool")), "tool");
        assert_eq!(program(Some("unknown")), "main");
        let package = Package::read(&metadata, manifest, None).unwrap();
        let arguments = package.arguments(Some("wasm")).join(" ");
        assert!(arguments.contains("--no-default-features"));
        assert!(arguments.ends_with("--package game --bin main --features sound --target wasm"));
        assert!(arguments.contains("profile.export.inherits"));
        let own = Package {
            has_profile: true,
            ..package
        };
        assert!(!own.arguments(None).join(" ").contains("--config"));
        assert!(defines_profile("[profile.export]\ninherits = \"release\""));
        assert!(!defines_profile("[profile.dev]\nopt-level = 1"));
        assert!(Package::read(&metadata, Path::new("/none/Cargo.toml"), None).is_err());
    }
}
