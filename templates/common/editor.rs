//! Extends the editor. Exported games do not contain this file.

use bevy::prelude::*;

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, _app: &mut App) {
        // Add panels, commands and viewport tools here, see
        // https://github.com/gehud/bevy_editor/blob/dev/docs/extensions.md
    }
}
