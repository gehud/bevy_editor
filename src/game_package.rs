//! Builds standalone distributions and preserves named asset source mappings.

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
};

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};

use crate::{
    ProjectRoot,
    project::{PROJECT_FILE, ProjectResult, ProjectSettings, save_settings},
    project_host,
    scene_file::SceneDocuments,
};

#[derive(Clone, Copy, Component)]
pub(crate) enum Profile {
    Dev,
    Release,
}

impl Profile {
    fn name(self) -> &'static str {
        match self {
            Self::Dev => "dev",
            Self::Release => "release",
        }
    }
}

type PackageResult = (ProjectResult<PathBuf>, String);

#[derive(Resource, Default)]
pub(crate) struct PackageBuild(Option<Task<PackageResult>>);

impl PackageBuild {
    pub(crate) fn busy(&self) -> bool {
        self.0.is_some()
    }
}

pub(crate) fn request(
    world: &mut World,
    binary: String,
    target: String,
    profile: Profile,
    output: PathBuf,
) -> ProjectResult<()> {
    if world.resource::<PackageBuild>().busy() {
        return Err("A game package is already building".into());
    }
    if binary.is_empty()
        || !binary
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_-".contains(&ch))
        || !target
            .bytes()
            .all(|ch| ch.is_ascii_alphanumeric() || b"_.-".contains(&ch))
    {
        return Err("Enter a Cargo binary name and an optional target triple".into());
    }
    let project = world
        .get_resource::<ProjectRoot>()
        .ok_or("Open a game project first")?
        .0
        .clone();
    let settings = ProjectSettings::load(&project)?;
    if settings.package.is_empty() {
        return Err("Set a Cargo package in Project Settings".into());
    }
    let scene = world
        .resource::<SceneDocuments>()
        .current_path()
        .ok_or("Save the active scene before building")?
        .to_owned();
    project_host::append_log(
        world,
        &format!(
            "Building {binary} ({}) with saved scene {}…",
            profile.name(),
            scene.display()
        ),
    );
    world.resource_mut::<PackageBuild>().0 = Some(IoTaskPool::get().spawn(async move {
        build(
            &project, settings, &scene, &output, &binary, &target, profile,
        )
    }));
    Ok(())
}

fn build(
    root: &Path,
    settings: ProjectSettings,
    scene: &Path,
    output: &Path,
    binary: &str,
    target: &str,
    profile: Profile,
) -> PackageResult {
    let mut log = String::new();
    let result = (|| {
        let output = output.canonicalize()?;
        let scene = fs::read(scene)?;
        let sources = settings
            .asset_roots
            .iter()
            .map(|(name, path)| {
                let directory = root.join(path).canonicalize()?;
                if output.starts_with(&directory) {
                    return Err("Choose an output folder outside the project asset roots".into());
                }
                Ok((name.clone(), directory))
            })
            .collect::<ProjectResult<Vec<_>>>()?;

        let mut options = vec!["--no-default-features", "--profile", profile.name()];
        if !target.is_empty() {
            options.extend(["--target", target]);
        }
        let (artifact, diagnostics) = project_host::build_binary(
            root,
            &settings.package,
            binary,
            &settings.game_features,
            &options,
        );
        log = diagnostics;
        let artifact = artifact?;
        if artifact.dynamic_bevy {
            return Err("Game packaging requires static Bevy linking. Remove the dynamic-linking feature from the game build.".into());
        }
        let stage = tempfile::Builder::new()
            .prefix(&format!("{binary}-{}-", profile.name()))
            .tempdir_in(output)?;
        let executable = artifact
            .executable
            .file_name()
            .ok_or("Cargo executable has no name")?;
        fs::copy(&artifact.executable, stage.path().join(executable))?;
        let mut package = settings;
        package.game_target = binary.into();
        package.editor_target.clear();
        package.editor_features.clear();
        let startup = PathBuf::from("startup.scn.ron");
        fs::write(stage.path().join(&startup), scene)?;
        package.startup_scene = Some(startup);
        package.asset_roots.clear();
        let mut copied = BTreeMap::<PathBuf, PathBuf>::new();
        for (name, from) in sources {
            let relative = if let Some(existing) = copied.get(&from) {
                existing.clone()
            } else {
                let relative = PathBuf::from(format!("assets/{name}"));
                copy_assets(&from, &stage.path().join(&relative))?;
                copied.insert(from, relative.clone());
                relative
            };
            package.asset_roots.insert(name, relative);
        }
        save_settings(&stage.path().join(PROJECT_FILE), &package)?;
        Ok(stage.keep())
    })();
    (result, log)
}

fn copy_assets(from: &Path, to: &Path) -> ProjectResult<()> {
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let destination = to.join(entry.file_name());
        if kind.is_dir() {
            copy_assets(&entry.path(), &destination)?;
        } else if kind.is_file() {
            fs::copy(entry.path(), destination)?;
        } else {
            return Err(format!(
                "Cannot package special asset path {}",
                entry.path().display()
            )
            .into());
        }
    }
    Ok(())
}

pub(crate) fn poll(world: &mut World) {
    let mut build = world.resource_mut::<PackageBuild>();
    if let Some((result, log)) = build.0.as_mut().and_then(check_ready) {
        build.0 = None;
        project_host::append_log(world, &log);
        match result {
            Ok(folder) => project_host::append_log(
                world,
                &format!("Game package ready at {}", folder.display()),
            ),
            Err(error) => {
                project_host::report(world, format!("Game build failed: {error}"));
                crate::ui::project_menu::show_console(world);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::process::Command;

    use super::*;

    #[test]
    fn package_preserves_saved_scene_and_named_sources_outside_the_project() {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path().join("project");
        let output = temp.path().join("output");
        let clean = temp.path().join("clean");
        for folder in [
            "project/src",
            "project/data",
            "project/extras",
            "output",
            "clean",
        ] {
            fs::create_dir_all(temp.path().join(folder)).unwrap();
        }
        fs::write(
            project.join("Cargo.toml"),
            "[package]\nname = \"game\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n",
        )
        .unwrap();
        fs::write(
            project.join("src/main.rs"),
            r#"fn main() {
    let executable = std::env::current_exe().unwrap();
    let folder = executable.parent().unwrap();
    assert_ne!(std::env::current_dir().unwrap(), folder);
    assert_eq!(std::fs::read_to_string(folder.join("startup.scn.ron")).unwrap(), "saved scene");
    assert_eq!(std::fs::read_to_string(folder.join("assets/project/image.png.meta")).unwrap(), "metadata");
    assert_eq!(std::fs::read_to_string(folder.join("assets/extras/linked.gltf")).unwrap(), "model");
}"#,
        )
        .unwrap();
        let scene = project.join("saved.scn.ron");
        fs::write(&scene, "saved scene").unwrap();
        fs::write(project.join("data/image.png.meta"), "metadata").unwrap();
        fs::write(project.join("extras/linked.gltf"), "model").unwrap();
        let settings = ProjectSettings {
            package: "game".into(),
            asset_roots: [
                ("project".into(), "data".into()),
                ("extras".into(), "extras".into()),
            ]
            .into(),
            ..default()
        };
        let (result, log) = build(
            &project,
            settings,
            &scene,
            &output,
            "game",
            "",
            Profile::Dev,
        );
        let folder = result.unwrap_or_else(|error| panic!("{error}\n{log}"));
        let settings = ProjectSettings::load(&folder).unwrap();
        assert_eq!(settings.asset_roots["extras"], Path::new("assets/extras"));
        assert_eq!(settings.asset_roots["project"], Path::new("assets/project"));
        assert!(
            Command::new(folder.join(format!("game{}", std::env::consts::EXE_SUFFIX)))
                .current_dir(clean)
                .status()
                .unwrap()
                .success()
        );
    }
}
