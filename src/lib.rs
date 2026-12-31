//! Bevy Editor: a scene editor, asset inspector and plugin host for Bevy.
//!
//! Game projects depend on this crate, declare their shared, editor and runtime plugins, and
//! call [`run`] from their binary. With `--editor` the process starts the editor; without it, the
//! game. The editor's Play button launches the same binary without that argument.

mod asset_file;
mod assets;
mod benchmark;
mod clip_preview;
mod commands;
mod console;
mod create;
mod dev;
mod dialog;
pub mod editing;
mod editor_camera;
mod export;
pub mod extensions;
mod flat_view;
mod game_session;
mod git;
mod grid;
mod material;
mod process;
mod project;
mod project_assets;
mod rebuild;
mod redraw;
mod scene_edit;
mod scene_file;
mod scene_instance;
mod scene_merge;
mod scene_selection;
mod source_code;
mod start;
mod ui;
mod upgrade;
mod workspace;

use std::path::{Path, PathBuf};

use bevy::{
    app::{PluginGroup, ScheduleRunnerPlugin},
    prelude::*,
    render::{
        RenderPlugin,
        settings::{RenderCreation, WgpuSettings},
    },
    window::WindowResolution,
    winit::WinitPlugin,
};

pub use start::run_standalone;

pub use bevy_editor_runtime::{
    self as game_runtime, GameUpdate, ProjectRoot, SceneCompatibilityExt, TransformClip,
    TransformKeyframe,
};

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
        // Remember the path while the file is certainly there.
        let _ = rebuild::program();
        if let Some(root) = &self.project {
            let root = root.canonicalize().unwrap_or_else(|_| root.clone());
            app.insert_resource(ProjectRoot(root));
        }
        app.init_resource::<console::ConsoleLog>()
            .init_resource::<game_session::GameSession>();
        ui::panels::register_builtin_panels(app);
        let root = app.world().get_resource::<ProjectRoot>().cloned();
        if let Some(ProjectRoot(root)) = &root {
            match project::ProjectSettings::load(root) {
                Ok(settings) => {
                    project::register_asset_sources(app, root, &settings);
                    if upgrade::has_old_files(root, &settings) {
                        console::report(
                            app.world_mut(),
                            format!(
                                "Some scenes or assets have file names of an older version, such as \
                                 .scn.ron, and are not found. Close the editor and run: \
                                 bevy_editor upgrade {:?}",
                                root.display()
                            ),
                        );
                    }
                    app.insert_resource(settings);
                }
                Err(err) => console::report(
                    app.world_mut(),
                    format!("Could not load project settings: {err}"),
                ),
            }
        }
        // The same default source as in the game, so asset paths in shared code work in both.
        let asset_folder = root.as_ref().map_or_else(
            || AssetPlugin::default().file_path,
            |root| {
                let settings = app.world().get_resource::<project::ProjectSettings>();
                root.assets(settings).to_string_lossy().into_owned()
            },
        );
        app.insert_resource(workspace::Workspace::load(root.as_ref()));
        ui::register_asset_inspection_source(app);
        let headless = benchmark::is_headless();
        let mut plugins = DefaultPlugins
            .build()
            .set(AssetPlugin {
                file_path: asset_folder,
                ..default()
            })
            .set(bevy::log::LogPlugin {
                custom_layer: console::log_layer,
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
            });
        if headless {
            plugins = plugins
                .set(RenderPlugin {
                    render_creation: RenderCreation::Automatic(Box::new(WgpuSettings {
                        backends: None,
                        ..default()
                    })),
                    ..default()
                })
                .disable::<WinitPlugin>();
            app.add_plugins(ScheduleRunnerPlugin::default());
        }
        app.add_plugins(plugins);
        if app
            .world()
            .get_resource::<project::ProjectSettings>()
            .is_some_and(|settings| settings.mipmaps)
        {
            bevy_editor_runtime::mipmaps::add_systems(app);
        }
        assets::embed(app);
        extensions::guard::install(app);
        app.add_plugins((
            ui::EditorUiPlugin,
            editing::EditingPlugin,
            clip_preview::ClipPreviewPlugin,
            scene_file::SceneFilePlugin,
            scene_selection::SceneSelectionPlugin,
            editor_camera::EditorCameraPlugin,
            (grid::InfiniteGridPlugin, flat_view::FlatViewPlugin),
            dev::DevPlugin,
            benchmark::BenchmarkPlugin,
            redraw::RedrawPlugin,
        ));
        app.add_systems(
            Startup,
            (
                ui::register_demo_assets,
                bevy_editor_runtime::primitives::register,
            ),
        )
        .add_systems(
            PostStartup,
            (workspace::restore, scene_file::offer_recovery).chain(),
        )
        .add_systems(
            Last,
            (
                scene_file::watch_open_scenes,
                workspace::tick,
                game_session::poll,
                rebuild::poll,
                console::collect_editor_log,
            )
                .chain(),
        );
        if self.demo_scene {
            app.add_systems(Startup, ui::spawn_demo_scene);
        }
    }
}

/// Whether this process was launched in editor mode (`--editor`).
pub fn editor_mode() -> bool {
    std::env::args_os().any(|arg| arg.to_str() == Some("--editor"))
}

/// Runs a game project in editor mode (`--editor`) or in runtime mode.
///
/// In editor mode the app gets [`EditorPlugin`], then the project's `shared` and `editor`
/// plugins. Otherwise [`game_runtime::configure_game`] installs the game runtime, then the
/// project's `shared` and `runtime` plugins. The editor framework is added first so project
/// plugins can register into the default schedules.
pub fn run(
    root: impl AsRef<Path>,
    shared: impl Plugin,
    editor: impl Plugin,
    runtime: impl Plugin,
) -> AppExit {
    let root = root.as_ref();
    if std::env::args_os().any(|arg| arg.to_str() == Some(start::PROJECTS_ARGUMENT)) {
        return start::start_screen(None);
    }
    let shared = match export::from_command_line(root, shared) {
        Ok(exit) => return exit,
        Err(shared) => shared,
    };
    if editor_mode() {
        if let Err(error) = std::path::absolute(root)
            .map_err(Into::into)
            .and_then(|root| start::Recent::add(&root))
        {
            eprintln!("Could not list the project as recent: {error}");
        }
        let mut app = App::new();
        app.add_plugins(EditorPlugin {
            demo_scene: false,
            project: Some(root.to_owned()),
        });
        app.add_plugins((shared, editor)).run()
    } else {
        game_runtime::run(root, shared, runtime)
    }
}
