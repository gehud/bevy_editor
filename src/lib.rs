//! Bevy Editor: a scene editor, asset inspector and plugin host for Bevy.
//!
//! The editor is a library so that the binary (`src/main.rs`) and the examples (`examples/`)
//! can share it: add [`EditorPlugin`] to an empty `App` to turn it into the editor, then spawn
//! whatever scene should be edited.

mod dev;
pub mod editing;
mod editor_camera;
pub mod extensions;
mod game_package;
pub mod game_runtime;
mod game_session;
mod grid;
mod project;
mod project_assets;
mod project_host;
mod scene_animation;
mod scene_edit;
mod scene_file;
mod scene_instance;
mod scene_selection;
mod ui;
mod workspace;

use std::path::PathBuf;

use bevy::{prelude::*, window::WindowResolution};

pub use project::ProjectRoot;
pub use project_host::{run_editor, run_project_editor};
pub use scene_animation::{TransformClip, TransformKeyframe};

/// Everything the editor needs, including Bevy's `DefaultPlugins` and the editor window.
pub struct EditorPlugin {
    /// Spawn the built-in demo scene (a light and a stylized dragon).
    pub demo_scene: bool,
    /// The project folder to open. The Assets pane browses its `assets/` directory.
    pub project: Option<PathBuf>,
}

impl Default for EditorPlugin {
    fn default() -> Self {
        Self {
            demo_scene: true,
            project: None,
        }
    }
}

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        if let Some(root) = &self.project {
            let root = root.canonicalize().unwrap_or_else(|_| root.clone());
            app.insert_resource(ProjectRoot(root));
        }
        app.init_resource::<project_host::BuildStatus>()
            .init_resource::<game_session::GameSession>()
            .init_resource::<game_package::PackageBuild>();
        let root = app.world().get_resource::<ProjectRoot>().cloned();
        if let Some(ProjectRoot(root)) = &root {
            match project::ProjectSettings::load(root) {
                Ok(settings) => {
                    project::register_asset_sources(app, root, &settings);
                    app.insert_resource(settings);
                }
                Err(err) => project_host::report(
                    app.world_mut(),
                    format!("Could not load project settings: {err}"),
                ),
            }
        }
        app.insert_resource(workspace::Workspace::load(root.as_ref()));
        ui::register_asset_inspection_source(app);
        app.add_plugins(
            DefaultPlugins
                .set(AssetPlugin {
                    file_path: concat!(env!("CARGO_MANIFEST_DIR"), "/assets").into(),
                    ..default()
                })
                .set(WindowPlugin {
                    primary_window: Some(Window {
                        title: "Bevy Editor".into(),
                        // Sized like the design's window; the editor draws its own title bar.
                        resolution: WindowResolution::new(1660, 880),
                        decorations: false,
                        ..default()
                    }),
                    close_when_requested: false,
                    ..default()
                }),
        )
        .add_plugins((
            ui::EditorUiPlugin,
            editing::EditingPlugin,
            scene_file::SceneFilePlugin,
            scene_selection::SceneSelectionPlugin,
            editor_camera::EditorCameraPlugin,
            grid::InfiniteGridPlugin,
            dev::DevPlugin,
        ));
        app.add_systems(Startup, ui::register_demo_assets)
            .add_systems(PostStartup, workspace::restore)
            .add_systems(
                Last,
                (
                    workspace::tick,
                    project_host::poll,
                    game_session::poll,
                    game_package::poll,
                )
                    .chain(),
            );
        if self.demo_scene {
            app.add_systems(Startup, ui::spawn_demo_scene);
        }
    }
}
