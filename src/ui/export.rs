//! **Project → Export Game**: runs the export in a program of its own and shows how it goes.

use std::{
    path::{Path, PathBuf},
    process::Command,
};

use bevy::prelude::*;

use crate::{
    ProjectRoot, console,
    export::{EXPORT_ARGUMENT, FOLDER},
    process::Process,
    project::ProjectResult,
    scene_file,
};

/// An export that is running.
#[derive(Resource)]
pub(crate) struct Export {
    process: Process,
    /// What the export reported at its end.
    archive: Option<PathBuf>,
}

const TITLE: &str = "Export Game";

pub(crate) fn open(world: &mut World) {
    if world.contains_resource::<Export>() {
        return crate::dialog::ask(
            world,
            TITLE,
            "The game is being exported. The Console shows the progress.",
            &["Continue", "Cancel Export"],
            |world, choice| {
                if choice == Some(1) && world.remove_resource::<Export>().is_some() {
                    console::append_log(world, "Export canceled.");
                }
            },
        );
    }
    let Some(root) = world
        .get_resource::<ProjectRoot>()
        .map(|root| root.0.clone())
    else {
        return crate::dialog::message(world, TITLE, "Open a project first.");
    };
    let mut text = format!(
        "Builds the game for this platform without the editor, and packs it with the assets it \
         uses into a zip file in\n\n{}\n\nThe first export compiles Bevy again, which takes \
         several minutes. You can keep working.",
        root.join(FOLDER).display()
    );
    let unsaved = scene_file::unsaved_scenes(world);
    if !unsaved.is_empty() {
        text.push_str(&format!(
            "\n\nUnsaved changes are not exported: {}",
            unsaved.join(", ")
        ));
    }
    crate::dialog::ask(world, TITLE, text, &["Export", "Settings…", "Cancel"], {
        move |world, choice| match choice {
            Some(0) => start(world, &root),
            Some(1) => super::open_project_settings(world),
            _ => {}
        }
    });
}

fn start(world: &mut World, root: &Path) {
    super::show_console(world);
    let process = crate::rebuild::program().and_then(|program| {
        Ok(Process::start(
            Command::new(program).arg(EXPORT_ARGUMENT).current_dir(root),
        )?)
    });
    match process {
        Ok(process) => {
            console::append_log(world, "Exporting the game…");
            world.insert_resource(Export {
                process,
                archive: None,
            });
        }
        Err(error) => console::report(world, format!("Could not start the export: {error}")),
    }
}

pub(super) fn update(world: &mut World) {
    let Some(mut export) = world.remove_resource::<Export>() else {
        return;
    };
    let (lines, result) = export.process.read();
    for line in lines {
        if let Some(path) = line.strip_prefix("Exported ") {
            export.archive = Some(path.into());
        }
        console::append_log(world, &line);
    }
    let Some(result) = result else {
        world.insert_resource(export);
        return;
    };
    let archive = export
        .archive
        .filter(|_| result.is_ok_and(|status| status.success()));
    match archive {
        Some(archive) => {
            let text = format!("The game is ready:\n\n{}", archive.display());
            crate::dialog::ask(
                world,
                TITLE,
                text,
                &["OK", "Show in Folder"],
                move |world, choice| {
                    if choice == Some(1)
                        && let Err(error) = show_folder(archive.parent().unwrap_or(&archive))
                    {
                        crate::dialog::message(world, TITLE, error.to_string());
                    }
                },
            );
        }
        None => crate::dialog::message(
            world,
            TITLE,
            "The game could not be exported. The Console shows why.",
        ),
    }
}

/// Opens a folder in the file manager of the system.
fn show_folder(folder: &Path) -> ProjectResult<()> {
    open_file(folder)
}

/// Opens a file in the program that the system has for it.
pub(super) fn open_file(file: &Path) -> ProjectResult<()> {
    let program = if cfg!(windows) {
        "explorer"
    } else if cfg!(target_os = "macos") {
        "open"
    } else {
        "xdg-open"
    };
    let mut child = Command::new(program).arg(file).spawn()?;
    std::thread::spawn(move || child.wait());
    Ok(())
}
