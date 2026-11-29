//! Runs the sample's project editor directly for development.
//!
//! To exercise Cargo host discovery, run `cargo run -- examples/sample_project`.

fn main() {
    bevy_editor::run_project_editor(
        concat!(env!("CARGO_MANIFEST_DIR"), "/examples/sample_project"),
        |app, _root| {
            app.add_plugins(sample_project::SampleRegistrations);
        },
    );
}
