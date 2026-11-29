fn main() {
    bevy_editor::run_project_editor(env!("CARGO_MANIFEST_DIR"), |app, _root| {
        app.add_plugins(sample_project::SampleRegistrations);
    });
}
