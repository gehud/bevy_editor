# Open a game project in Bevy Editor

Run `cargo run -- examples/sample_project` from the Bevy Editor checkout. The launcher builds
the sample's `sample_editor` binary with Cargo and opens `assets/scenes/main.scn.ron`. Select Red
Knight or Blue Archer in the Scene Tree to edit its `Health` component. The editor also opens
project folders through **Project → Open Project** and lists recent folders in the same menu.
Starting the stock editor without a folder resumes the most recent available project.

Use **Project → New Project** to scaffold a game in an empty folder. The scaffold includes an
empty startup scene, a game library with registration and gameplay plugins, a game binary, and
an editor binary. Its Cargo manifest uses path dependencies on this editor checkout and its
pinned Bevy fork. Keep these paths accessible, or change both to your team's pinned sources.
Use the same Bevy revision in both binaries and throughout the project's dependency graph.

## Shared settings

Check `bevy-editor.ron` into the game project alongside its Cargo manifest. The sample's
[settings](../examples/sample_project/bevy-editor.ron) show the format. The editor reads:

| Setting | Purpose |
| --- | --- |
| `version` | Settings format version, currently `1`. |
| `package` | Cargo package that owns the configured binaries. |
| `game_target` | The project's game binary target. |
| `game_features` | Extra Cargo features for Play and standalone builds. |
| `editor_target` | The Cargo binary the editor builds and launches. Leave empty to browse a folder using the stock editor. |
| `editor_features` | Cargo features required to build the editor target. |
| `asset_roots` | A map from asset source name to project-relative directory. `project` is the writable source for import and asset management. Additional named sources can be browsed and referenced from scenes. |
| `startup_scene` | Optional project-relative scene path for a new workspace. Existing workspaces restore their open tabs. |

Change these fields in **Project → Project Settings**. Save and choose **Project → Reopen
Project** to apply the shared settings. Call `bevy_editor::game_runtime::configure_game`
at the beginning of the game binary, before adding its registration and gameplay plugins.
It installs Bevy's default plugins, registers the configured asset sources and loads the
selected scene after Startup. Give the standalone binary an ordinary dependency on
`bevy_editor` with `default-features = false`. See the
[sample game](../examples/sample_project/src/main.rs).

## Registration and gameplay plugins

Expose reflected components, custom asset loaders, embedded assets and stable procedural handles
as normal Bevy plugins from the game library. Keep simulation systems, game cameras and input
in the standalone game's setup or a separate gameplay plugin. A component saved in a scene needs
`Reflect` and `#[reflect(Component)]`. Keep its reflected type path stable when splitting modules
or moving types between crates.

Use a thin binary like the [sample editor host](../examples/sample_project/src/bin/editor.rs).
`run_project_editor` installs the editor's plugins, then calls the supplied function with the app
and the chosen project root. Add the shared registration plugins there. The editor loads the
configured scene after startup systems have registered any procedural assets it uses.

While an integrated editor is open, changes to Rust sources and Cargo manifests under the
project folder trigger a background build. Use **Project → Build and Restart Host** to build
manually, including after changing a dependency outside the project folder. **Project → Build
Diagnostics** opens compiler output in Console. After an automatic build succeeds, choose
**Project → Restart with Built Host** when ready. The editor asks about unsaved changes before
restarting and reopens the saved scene tabs. If the build fails, the current host keeps running
with its documents, selection, and undo history. Restore or fix the source and build again.

## Play and inspect

**Play** builds and runs the configured game in a separate window using a snapshot of the
active scene, including committed edits that are still unsaved. **Pause** and **Resume** wait
for the game to acknowledge the control change. **Step** advances the paused simulation one
frame using the game's fixed timestep. **Stop** closes the game process. Build diagnostics,
game output and exit status appear in Console. Resources and Systems show the live editor world
until a game connects, then show the game's resource inventory and systems grouped by schedule.

Register variable-rate simulation in `bevy_editor::game_runtime::GameUpdate`. You can also use
Bevy's `FixedUpdate` for fixed-rate simulation. The game still runs rendering, window events,
asset loading and regular Bevy schedules while paused. Keep systems that should freeze out of
the regular `Update` schedule.

## Package a standalone game

Save the scene you want to ship, make it the active tab, and choose **Project → Build Game**.
Select the Cargo binary, optionally enter a target triple, and choose the Dev or Release profile.
The build uses the last saved version of the active scene. Cargo runs with default features
disabled and the configured `game_features` enabled. The game must link Bevy statically.
Install the appropriate Rust target and platform toolchain before a cross-build.

The output folder contains the executable, the startup scene, project settings, and a copy of
each configured asset root including metadata and linked files. The runtime resolves its
configuration and named asset sources from beside the executable. Move or distribute the
whole folder and run the executable from any working directory.

## Local workspace

The editor stores recent projects and each checkout's dock layout, viewport cameras, saved scene
tabs, active tab and shortcuts under the OS user-state directory. On Linux the default is
`$XDG_STATE_HOME/bevy-editor` or `~/.local/state/bevy-editor`. On Windows it uses
`%LOCALAPPDATA%/bevy-editor`, and on macOS it uses `~/Library/Application Support/bevy-editor`.
Set `BEVY_EDITOR_STATE_DIR` to use a different directory.

The **Project Settings** screen also edits the local shortcuts. Use Bevy physical key names such
as `KeyF` or `F2`. Undo, copy, paste and duplicate use Ctrl (Command on macOS). Redo also uses
Shift. **Project → Reset Dock Layout** restores the default panel arrangement.
