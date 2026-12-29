//! The Help menu's dialogs.

use bevy::prelude::*;

use crate::workspace::Workspace;

pub(super) fn show_shortcuts(world: &mut World) {
    let keys = &world.resource::<Workspace>().shortcuts;
    let modifier = if cfg!(target_os = "macos") {
        "Cmd"
    } else {
        "Ctrl"
    };
    // Bevy key names such as `KeyZ`, without the prefix.
    let name = |key: &str| key.strip_prefix("Key").unwrap_or(key).to_owned();
    let lines = [
        ("Save scene", format!("{modifier}+S")),
        ("Save scene as", format!("{modifier}+Shift+S")),
        ("Undo", format!("{modifier}+{}", name(&keys.undo))),
        ("Redo", format!("{modifier}+Shift+{}", name(&keys.undo))),
        ("Copy", format!("{modifier}+{}", name(&keys.copy))),
        ("Paste", format!("{modifier}+{}", name(&keys.paste))),
        ("Duplicate", format!("{modifier}+{}", name(&keys.duplicate))),
        ("Delete", name(&keys.delete)),
        ("Rename", name(&keys.rename)),
        ("Frame selection", name(&keys.frame)),
        ("Capture keyframe", format!("{modifier}+Alt+K")),
        ("Fly", "Right mouse button + W, A, S, D, Q, E".into()),
        ("Pan", "Middle mouse button".into()),
        ("Zoom", "Mouse wheel".into()),
    ];
    let text = lines.map(|(action, keys)| format!("{action}: {keys}"));
    show(
        "Keyboard Shortcuts",
        &format!(
            "{}\n\nChange the editing keys in Project → Project Settings.",
            text.join("\n")
        ),
    );
}

pub(super) fn show_about(_: &mut World) {
    show(
        "About Bevy Editor",
        concat!(
            "Bevy Editor ",
            env!("CARGO_PKG_VERSION"),
            "\nA scene editor for games made with Bevy."
        ),
    );
}

fn show(title: &str, text: &str) {
    rfd::MessageDialog::new()
        .set_title(title)
        .set_description(text)
        .show();
}
