//! The About dialog.

use bevy::prelude::*;

pub(crate) fn show_about(world: &mut World) {
    let text = concat!(
        "Bevy Editor ",
        env!("CARGO_PKG_VERSION"),
        "\nA scene editor for games made with Bevy."
    );
    crate::dialog::message(world, "About Bevy Editor", text);
}
