//! Shows where assets are used, and reports unused assets and broken references.

use bevy::{
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
};

use super::{asset_files::code_line, inspector::selected_file, project_menu::show_console};
use crate::project_assets::AssetUses;

type Then = Box<dyn FnOnce(&mut World, AssetUses) + Send + Sync>;

#[derive(Resource)]
struct Scan(Task<Result<AssetUses, String>>, Then);

fn scan(world: &mut World, then: impl FnOnce(&mut World, AssetUses) + Send + Sync + 'static) {
    if world.contains_resource::<Scan>() {
        return;
    }
    match AssetUses::scan(world) {
        Ok(read) => {
            let task = IoTaskPool::get().spawn(async move { read() });
            world.insert_resource(Scan(task, Box::new(then)));
        }
        Err(error) => crate::dialog::message(world, "Assets", error.to_string()),
    }
}

pub(super) fn update(world: &mut World) {
    let Some(result) = world
        .get_resource_mut::<Scan>()
        .and_then(|mut scan| check_ready(&mut scan.0))
    else {
        return;
    };
    let Some(Scan(_, then)) = world.remove_resource::<Scan>() else {
        return;
    };
    match result {
        Ok(uses) => then(world, uses),
        Err(error) => crate::dialog::message(world, "Could not read the project's assets", error),
    }
}

/// How many names a dialog lists. The Console has room for all of them.
const LISTED: usize = 15;

fn list(names: &[String]) -> String {
    let mut text = names[..names.len().min(LISTED)].join("\n");
    if names.len() > LISTED {
        text.push_str(&format!("\nand {} more", names.len() - LISTED));
    }
    text
}

fn unreadable_note(uses: &AssetUses) -> String {
    match uses.unreadable.len() {
        0 => String::new(),
        count => format!(
            "\n\n{count} files could not be read, so they may use more. \
             Check All Scenes shows why."
        ),
    }
}

pub(crate) fn find_uses(world: &mut World) {
    let Some(asset) = selected_file(world) else {
        let text = "Select a file of the project in the Assets panel first.";
        return crate::dialog::message(world, "Find Uses", text);
    };
    scan(world, move |world, uses| {
        let root = project_folder(world);
        let users = uses.of(&asset).into_iter().chain(uses.importers(&asset));
        let names: Vec<_> = users
            .map(|user| {
                user.strip_prefix(&root)
                    .unwrap_or(user)
                    .display()
                    .to_string()
            })
            .collect();
        let name = &asset;
        let mut text = if names.is_empty() {
            format!("No scene, material, model or shader uses {name}.")
        } else {
            format!("{name} is used by:\n\n{}", list(&names))
        };
        let code = uses.in_code(&asset);
        let code: Vec<_> = code.iter().map(|line| code_line(line, &root)).collect();
        text.push_str(&match code.is_empty() {
            true => {
                "\n\nNo line of code has its path. Code can still put the path together.".into()
            }
            false => format!("\n\nLines of code that may refer to it:\n{}", list(&code)),
        });
        text.push_str(&unreadable_note(&uses));
        crate::dialog::message(world, "Find Uses", text);
    });
}

pub(crate) fn report_assets(world: &mut World) {
    scan(world, |world, uses| {
        let root = project_folder(world);
        let missing: Vec<_> = uses
            .missing()
            .flat_map(|(asset, users)| {
                let root = &root;
                users.iter().map(move |user| {
                    format!(
                        "{} refers to {}, which does not exist",
                        user.strip_prefix(root).unwrap_or(user).display(),
                        asset.strip_prefix(root).unwrap_or(asset).display()
                    )
                })
            })
            .collect();
        let unused: Vec<_> = uses.unused().iter().map(ToString::to_string).collect();
        for problem in &missing {
            crate::console::append_log(world, &format!("ERROR {problem}"));
        }
        for path in &unused {
            crate::console::append_log(world, &format!("INFO Unused asset: {path}"));
        }
        if !missing.is_empty() || !unused.is_empty() {
            show_console(world);
        }
        let mut text = match missing.len() {
            0 => "All references in scenes, materials and models work.".to_owned(),
            count => format!("Broken references ({count}):\n{}", list(&missing)),
        };
        text.push_str(&match unused.len() {
            0 => "\n\nEvery asset is used.".to_owned(),
            count => format!(
                "\n\nAssets that no scene, material or model uses ({count}):\n{}\n\n\
                 Code can still load them by their path, so check before you delete them.",
                list(&unused)
            ),
        });
        text.push_str(&unreadable_note(&uses));
        crate::dialog::message(world, "Asset Report", text);
    });
}

fn project_folder(world: &World) -> std::path::PathBuf {
    world
        .get_resource::<crate::ProjectRoot>()
        .map(|root| root.0.canonicalize().unwrap_or_else(|_| root.0.clone()))
        .unwrap_or_default()
}
