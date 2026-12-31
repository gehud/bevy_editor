//! The editor without a project: the start screen, or `new` and `add` on the command line. Run it
//! with `--help` for all of them.

fn main() -> bevy::app::AppExit {
    bevy_editor::run_standalone()
}
