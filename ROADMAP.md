# Roadmap

This file tracks what Bevy Editor can do today and what is left before it is a full editor.

Last reviewed on 2026-12-31 at commit `532f599`, with Bevy 0.20.1 from the fork in `bevy/`.

## What "full editor" means here

Version 1.0 is reached when someone who knows Rust and Bevy can do all of this, leaving the
editor only to write Rust code:

1. Create a project, or open an existing Bevy game.
2. Build 3D, 2D and UI scenes, and reuse parts of them.
3. Import assets, and create materials and animations.
4. Run the game, pause it, inspect it and find what is wrong.
5. Change Rust code without losing scenes or editor state.
6. Export a game that contains no editor code.

All of this has to stay responsive with 10,000 entities in a scene.

## Status at a glance

Sixteen milestones are complete and eight are pending. Milestone numbers never change, so
they can be used in issues and commits.

### Completed

| Milestone | Automated tests |
| --- | ---: |
| [M1 Editor shell and docking](#m1-editor-shell-and-docking) | 12 |
| [M2 Scene documents](#m2-scene-documents) | 17 |
| [M3 Editing and undo](#m3-editing-and-undo) | 23 |
| [M4 Scene Tree](#m4-scene-tree) | 2 |
| [M5 3D viewport](#m5-3d-viewport) | 10 |
| [M6 Inspector](#m6-inspector) | 3 |
| [M7 Assets](#m7-assets) | 8 |
| [M8 Linked scenes and overrides](#m8-linked-scenes-and-overrides) | 3 |
| [M9 Project setup and Play](#m9-project-setup-and-play) | 5 |
| [M10 Extension API](#m10-extension-api) | 1 |
| [M11 Transform clips](#m11-transform-clips) | 1 |
| [M12 Stabilize the baseline](#m12-stabilize-the-baseline) | In the others |
| [M13 Split the runtime from the editor](#m13-split-the-runtime-from-the-editor) | 0 |
| [M14 Large scenes](#m14-large-scenes) | 1 |
| [M15 Rust iteration and scene compatibility](#m15-rust-iteration-and-scene-compatibility) | 5 |
| [M20 2D and UI](#m20-2d-and-ui) | 0 |
| [M21 Animation](#m21-animation) | 20 |

"Complete" means the listed features exist from the UI down to saved files. Missing parts are
listed as tasks in the pending milestones.

### Pending

| Milestone | Size | Needs | Suggested version |
| --- | --- | --- | --- |
| [M16 Everyday scene editing](#m16-everyday-scene-editing) (in progress) | L | | 0.3 |
| [M17 Play, inspect and debug](#m17-play-inspect-and-debug) (in progress) | L | M13 | 0.3 |
| [M18 Assets and materials](#m18-assets-and-materials) (in progress) | XL | M16 | 0.4 |
| [M19 Reusable scenes](#m19-reusable-scenes) (in progress) | L | M15, D1 | 0.5 |
| [M22 Projects, builds and export](#m22-projects-builds-and-export) (in progress) | L | M13 | 0.8 |
| [M23 Extension ecosystem](#m23-extension-ecosystem) (in progress) | M | M13, M16 | 0.9 |
| [M24 1.0 readiness](#m24-10-readiness) (in progress) | L | All | 1.0 |
| [Bevy alignment](#ongoing-bevy-alignment) | L | | Every version |

D1 is a [decision](#decisions). Sizes compare scope, not calendar time:

- **M** touches several modules.
- **L** adds a new subsystem.
- **XL** adds several subsystems, or depends on changes in Bevy itself.

There are no dates because the repository has a single commit, so there is no past pace to base
them on.

### Why this order

- **M18 to M21 are the largest block and can be reordered.** Decision D4 settles which comes
  first.

## Baseline

Measured on 2026-12-29 on Linux (Wayland, RTX 3050 laptop GPU, 144 Hz display).

| Check | Result |
| --- | --- |
| Code size | 53,563 lines of Rust in `src`, `crates` and `examples` |
| `cargo test --workspace` | 224 passed, 0 failed on 2026-12-31 |
| `cargo clippy --workspace --all-targets` | No warnings |
| `cargo fmt --check` on the workspace crates | Clean |
| Editor on the sample project | Starts and renders |
| Sample game | Ran for 12 seconds without errors |
| Windows and macOS | Tests pass in CI. Not tried by hand |

The completed list comes from reading the code and running the tests. Not every feature was tried
by hand.

Frame times with 9,921 entities and the default layout, from the benchmark described in
[M14](#m14-large-scenes). It ran on 2026-12-30 in the default development profile, before and after
the Scene Tree stopped creating every row:

| Use | Before, median | After, median | After, worst |
| --- | ---: | ---: | ---: |
| Idle | 150 ms | 4 ms | 6 ms |
| Scrolling the Scene Tree | 185 ms | 5 ms | 18 ms |
| Selecting entities | 166 ms, worst 1,555 ms | 7 ms | 52 ms |
| Dragging an entity | 180 ms | 5 ms | 13 ms |

An idle editor uses about 0.1 CPU cores, down from 1.4.

CI runs the same benchmark without a GPU (`BEVY_EDITOR_BENCHMARK=headless`), and fails if a median exceeds
50 ms or the memory 1,000 MB. Here, the medians were 4 to 8 ms and the memory 320 MB on 2026-12-31.

## Completed milestones

### M1. Editor shell and docking

- [x] Frameless window with its own title bar, window buttons, edge resizing and double-click to
  maximize.
- [x] File, Edit, Debug, Project and Help menus, and a scrollable tab for each open scene with an unsaved marker.
- [x] Docking: split, stack, resize, move, add and close panels.
- [x] Dock layout, cameras, open scenes and shortcuts saved separately for each project checkout.

Code: [title_bar.rs](src/ui/title_bar.rs), [window_frame.rs](src/ui/window_frame.rs),
[dock](src/ui/dock), [workspace.rs](src/workspace.rs)

### M2. Scene documents

- [x] Several scenes open at once, in Bevy's world format.
- [x] Saving goes through a temporary file, so a failed save cannot damage the original.
- [x] Saving checks whether the file changed on disk in the meantime.
- [x] Hierarchy and component data are validated before a scene opens.
- [x] Entities keep stable IDs from one save to the next.
- [x] Prompts for unsaved changes on close and before Play.
- [x] Crash recovery: a snapshot every 15 seconds, offered at the next start and under
  **File → Recover Scene…**.

Code: [scene_file.rs](src/scene_file.rs), [scene_file](src/scene_file)

### M3. Editing and undo

- [x] Undo and redo per scene, covering values, hierarchy, components, creation, deletion and
  overrides.
- [x] Drags preview live and become a single undo step.
- [x] Reorder and reparent entities while keeping their world position.
- [x] Copy, paste and duplicate, with references between entities updated.
- [x] Add, remove and reset components, including required components.

Code: [scene_edit.rs](src/scene_edit.rs), [scene_edit](src/scene_edit)

### M4. Scene Tree

- [x] Filter by name, keeping the parents of each match visible.
- [x] Multi-selection, range selection, rename in place and visibility toggles.
- [x] Drag and drop to reorder and reparent.
- [x] Linked scenes shown with a badge and their contents.

Code: [hierarchy.rs](src/ui/hierarchy.rs)

### M5. 3D viewport

- [x] Three dockable viewports with their own cameras. Hidden viewports do not render.
- [x] Fly, pan, zoom and frame the selection.
- [x] Axis gizmo with orthographic views, and an infinite grid.
- [x] Click to select meshes, with outlines around the selection.
- [x] Move, rotate and scale along single axes, with world or local axes, a choice of pivot, and
  snapping.

Code: [editor_camera.rs](src/editor_camera.rs), [scene_selection.rs](src/scene_selection.rs),
[grid.rs](src/grid.rs), [transform_gizmo.rs](src/ui/transform_gizmo.rs),
[axis_gizmo.rs](src/ui/axis_gizmo.rs)

### M6. Inspector

- [x] Edits any reflected component: numbers, booleans, text, vectors, rotations in degrees,
  enums, asset references, lists, maps and sets.
- [x] Edits numbers, booleans and text on several entities at once, and shows mixed values.
- [x] Component filter, collapsible sections, and add, reset and remove.
- [x] A header with the name, a visibility checkbox and a lock, and a Debug mode with the components
  that the engine computes.
- [x] A preview pane for assets and components. Extensions can fill it.

Code: [inspector.rs](src/ui/inspector.rs), [field.rs](src/scene_edit/field.rs)

### M7. Assets

- [x] Browser for project, named and embedded asset sources, with search and image thumbnails.
- [x] Import images and glTF files, and edit import settings stored in `.meta` files.
- [x] Moving or renaming an asset updates references in scenes and glTF files. Failed changes roll
  back.
- [x] An asset cannot be deleted while a scene or glTF file still refers to it.
- [x] Assets reload when they change on disk.
- [x] Previews for glTF scenes, standard materials and audio.

Code: [project_assets.rs](src/project_assets.rs), [gltf.rs](src/project_assets/gltf.rs),
[asset_browser.rs](src/ui/asset_browser.rs), [import.rs](src/ui/inspector/import.rs)

### M8. Linked scenes and overrides

- [x] Drag a saved scene or glTF scene into another scene. Scenes that would contain themselves
  are rejected.
- [x] A scene or model file shows at the pointer while it is dragged over a viewport, and lands on the
  surface below. A model file stands for its default scene.
- [x] References, selection and undo history survive when the source reloads.
- [x] Override simple values on one instance, then apply them to the source or revert them.
- [x] Overrides whose field no longer exists are reported.

Code: [scene_instance.rs](src/scene_instance.rs), [overrides.rs](crates/bevy_editor_runtime/src/overrides.rs),
[instances.rs](src/ui/inspector/instances.rs)

### M9. Project setup and Play

- [x] One binary per project: `--editor` opens the editor, otherwise the game runs.
- [x] Shared settings in `bevy-editor.ron` for asset folders and the startup scene.
- [x] Play runs the game in its own process, so a game crash does not close the editor.
- [x] Game output and exit status in the Console, and the names of the game's resources and
  systems in their panels.
- [x] Integration guide and a sample project.

Code: [lib.rs](src/lib.rs), [project.rs](src/project.rs), [game_session.rs](src/game_session.rs),
[game.rs](crates/bevy_editor_runtime/src/game.rs). Guide:
[project-integration.md](docs/project-integration.md)

### M10. Extension API

- [x] Projects can add panels, commands with shortcuts, component editors, asset previews and
  viewport tools.
- [x] The editor's own transform gizmo, Timeline panel and asset previews use the same API.

Code: [extensions.rs](src/extensions.rs). Example:
[editor.rs](examples/sample_project/src/editor.rs)

### M11. Transform clips

- [x] A component that stores position, rotation and scale keys for one entity.
- [x] Capture keys from the current pose, preview them on a copy, and play them in the game.

Code: [animation.rs](crates/bevy_editor_runtime/src/animation.rs), replaced in the editor by the clips of
[M21](#m21-animation)

### M13. Split the runtime from the editor

- [x] A runtime crate with everything a game needs: scene loading, linked scenes, overrides,
  `GameUpdate`, transform clips and project settings.
- [x] The editor is an optional dependency of game projects. Without it, a game contains no editor
  code.
- [x] The editor's icons and shaders are part of its binary, so it runs from any folder.
- [x] The project's asset folder is the default source in the editor, as in the game.
- [x] Guide for a game outside this repository, tried with a small project.

Code: [bevy_editor_runtime](crates/bevy_editor_runtime/src/lib.rs), [assets.rs](src/assets.rs),
[main.rs](examples/sample_project/src/main.rs)

### M14. Large scenes

- [x] The Scene Tree creates only the rows in view, and replaces only rows that changed.
- [x] An idle editor draws two frames a second instead of redrawing constantly.
- [x] Messages, questions and file pickers do not freeze the window.
- [x] Checking linked scenes reads each unchanged file once.
- [x] Undo keeps 1,000 steps for each scene.
- [x] The Assets panel shows 200 entries of a folder at a time.
- [x] A benchmark: `BEVY_EDITOR_BENCHMARK=1 LARGE_SCENE_ROOTS=320 cargo run --example large_scene`.

Code: [hierarchy.rs](src/ui/hierarchy.rs), [redraw.rs](src/redraw.rs), [dialog.rs](src/dialog.rs),
[benchmark.rs](src/benchmark.rs)

### M15. Rust iteration and scene compatibility

- [x] Components that cannot be read are kept in the scene file unchanged, and listed in the
  Inspector.
- [x] Projects can register former names of components and fields.
- [x] Scene files have one version number. Files from a newer editor are refused.
- [x] A check of every scene in a project, from the menu or with `--check-scenes` in CI.
- [x] Build and Restart: compiler output in the Console, then the same scenes, unsaved edits and
  selection in the new program. Not yet on Windows, where a running program cannot be replaced.

Code: [compat.rs](crates/bevy_editor_runtime/src/compat.rs),
[check.rs](crates/bevy_editor_runtime/src/check.rs), [rebuild.rs](src/rebuild.rs)

## Phase 1: Foundation

### M12. Stabilize the baseline

**Goal:** every visible control works, known defects are fixed, and every change is checked
automatically.

Placeholders that looked finished:

- [x] Status bar: shows the real Git branch, and counts errors and warnings in the Console.
- [x] Edit, Debug and Help menus have commands.
- [x] The **Scene View** dropdown and the **…** next to the filters are removed. They had no
  function.

Defects:

- [x] Grid and axis lines vanished in patches on a floor at height 0.
- [x] The editor and the game both logged a warning about a duplicate scene loader at startup.
- [x] Ctrl+S did nothing. It now saves, and Ctrl+Shift+S is Save As.
- [x] Clicking part of a model or linked scene selected a generated child that the gizmo could not
  move. The first click now selects the whole instance, and a second one selects the part.
- [x] With several entities selected, asset fields and Add, Remove and Reset Component changed only
  the last one selected.
- [x] Importing a `.gltf` file left out the buffer and texture files it refers to.
- [x] One unreadable scene blocked moving and deleting every asset in the project. It now blocks
  only assets that it may refer to.
- [x] Crash recovery ignored `BEVY_EDITOR_STATE_DIR`.

Protecting work:

- [x] After a crash, the next start offers to recover unsaved scenes.
- [x] A notice when another program changes an open scene, with the choice to reload it.

Project hygiene:

- [x] MIT or Apache-2.0 license, and a list of credits.
- [x] License notice for the interface icons, which are from Lucide.
- [x] README with a screenshot, setup steps and supported platforms.
- [x] [CI](.github/workflows/ci.yml) for formatting, clippy, tests and builds on Linux, Windows and
  macOS. It passed on all three on 2026-12-30.
- [x] `Cargo.lock` is committed, so that builds are repeatable.
- [x] Tests for the Scene Tree, Inspector, Play and project settings.
- [x] A [screenshot test](examples/sample_project/tests/editor_screenshot.rs) of the whole window.
  It needs a display, so CI does not run it.

Complete since 2026-12-30.

## Phase 2: Daily tool

### M16. Everyday scene editing

**Goal:** common actions take one click or key, and everything in a scene can be selected in the
viewport.

Commands:

- [x] Shortcuts for new, open, close, cut, select all, play and the gizmo modes. All of them can be
  changed by pressing the new keys.
- [x] One list of commands that feeds the menus, the shortcuts and a searchable command palette.
- [x] Right-click menus in the Scene Tree, viewport and Assets.
- [x] Undo history panel.

Viewport:

- [x] Icons for lights, cameras and empty entities, and outlines of what selected lights and cameras
  reach.
- [ ] Icons for sprites. They need the 2D view from M20.
- [x] Area selection, and repeated clicks that go on to the object behind.
- [x] Orbit around the selection with Alt and the left mouse button.
- [x] Two-axis and uniform-scale handles.
- [ ] Snapping to surfaces and vertices.
- [x] Up to eight viewports, each with its own extra light, grid and icon settings. Wireframe applies
  to all of them.
- [x] A small preview of the selected camera, and viewports that look through a scene camera.

Scene Tree:

- [x] Add lights, cameras, shapes, sprites, text and UI from a searchable list.
- [x] Search by component with `has:`, for example `has:light`.
- [ ] Lock entities against selection.

Inspector:

- [x] Color picker and entity picker.
- [ ] Curve editor.
- [ ] Ranges, units and tooltips taken from the component's Rust code.
- [x] Search in Add Component, with the project's own components first.
- [x] Edit enums, colors, assets, entity references and whole components on several entities at once.
- [ ] Edit lists and maps on several entities at once.
- [x] Copy and paste component values.
- [x] Drag assets and entities onto fields.

Window:

- [ ] Floating panels, named layouts and an interface scale setting.

**Done when** a small lit level with a camera and props can be built with the mouse and standard
shortcuts, and every object in it can be selected in the viewport.

### M17. Play, inspect and debug

**Goal:** find the cause of a bug in a running game without leaving the editor.

- [ ] Try Bevy's own inspector before building one. The `bevy_inspector` crate shows entities,
  components, resources and diagnostics, and can connect to a separate running game. It is on
  Bevy's main branch and planned for 0.21, but is not part of 0.20.
- [x] Console with one row per line, filters by level, search, clear and copy.
- [ ] Try Bevy's `hotpatching` feature for changing game systems without a restart. It needs the
  Dioxus command line tool.
- [x] Build and Restart on Windows. A test covers replacing the running program file, but the whole
  command has not been tried there.
- [x] Pause, single step and time scale.
- [x] Play the open scene, not only the startup scene.
- [x] Game panel: a live entity tree, resources and components of the running game, with editable
  values.
- [ ] Color, asset, entity and list editing in the Game panel. It has text fields only.
- [x] Copy values changed during Play back into the scene as an undoable edit.
- [ ] The same for entities inside linked scenes.
- [x] Panics shown with their backtrace and a link to the source file.
- [x] Ask the game to exit before killing it.
- [x] Frame time and entity counts.
- [ ] System timings. Bevy measures them only with its `trace` feature.
- [x] Launch arguments, and several game instances at once for multiplayer.
- [ ] Show the game inside a panel. See decision D5.

**Done when** a bug planted in the sample game can be found by pausing, inspecting an entity and
changing a value.

## Phase 3: Content

### M18. Assets and materials

**Goal:** go from imported files to a finished-looking scene without other tools or code.

- [x] Create, edit, preview and save materials, and assign them by dragging. Bevy 0.20 has no file
  format for standard materials, so they are saved as
  [`.mat`](docs/project-integration.md#materials) files.
- [x] Create and edit assets of the game's own types, in
  [files](docs/project-integration.md#asset-files) with one line of registration.
- [x] Import several files or folders at once, including by dropping them on the window. Wayland
  windows do not receive dropped files yet, because the window library lacks it.
- [x] Import audio, fonts and environment maps.
- [x] Texture sampling settings, and mipmaps as a project setting.
- [x] Replace materials on glTF models, and keep the changes when the model is exported again.
- [x] Replace materials on objects inside a linked scene, and on models in it.
- [x] Create, rename and move folders, and move several assets at once.
- [x] An [Assets panel](docs/project-integration.md#the-assets-panel) that works like Unity's Project
  window: one or two columns, search by type in all asset folders, favorites, tiles of any size, and
  its own keys. New assets are named in place, and deleted files go to the system's trash.
- [ ] Try the trash and the panel's keys on Windows and macOS. Only Linux is tested.
- [x] Thumbnails for scenes, models and materials.
- [x] Show where an asset is used, and report unused assets and broken references.
- [x] Update references in everything that has them: scenes, asset files, glTF models, the startup
  scene, imports of WESL shaders, and full asset paths in Rust code. The editor lists the lines and
  shaders that it cannot change.
- [x] Shader errors shown in the Console, with reload on save.
- [x] Sky, environment lighting, fog and post-processing for a scene.

**Done when** a glTF model can be imported with all its files, given a new textured material and
placed in a lit scene, using only the editor. Tests and screenshots cover each step, but nobody has
gone through all of them by hand with mouse and file dialogs yet.

Texture compression moved to [M22](#m22-projects-builds-and-export), which processes assets anyway.

### M19. Reusable scenes

**Goal:** linked scenes work as full prefabs.

- [x] Turn the selection into a scene and replace it with a link.
- [x] Turn a link back into ordinary entities. This also works for glTF models.
- [x] Override any field type, also lists, maps, enums and assets. References to entities cannot be
  overridden yet.
- [x] Add and remove components on an instance, delete objects in it, and add objects to the link.
- [ ] Add objects to parts inside an instance, such as a sword to a hand. Bevy despawns them when
  the source reloads, so the link has to store and restore them.
- [x] Override parts of glTF models and of scenes nested inside other scenes.
- [x] Variants: a scene based on another scene.
- [x] A list of all overrides on an instance, to apply or revert individually.
- [x] Open or edit the source directly from an instance.

**Done when** an enemy scene with a nested weapon, one variant and per-instance changes survives
edits to its source, a reload and a save.

This works, and a test covers it.

### M20. 2D and UI

**Goal:** 2D games and game interfaces can be built visually.

- [x] 2D viewport with sprite selection, pixel grid, depth ordering and snapping.
- [x] Sprite sheets, nine-slice sprites and frame animation.
- [x] Tilemap painting with Bevy's `TilemapChunk`.
- [x] Draw game UI on a canvas at chosen screen sizes.
- [x] Select, move and resize UI nodes, with help for flex and grid layouts.
- [x] Edit text in place, and preview hover and disabled states.

**Done when** a main menu and a small 2D level can be built in the editor and look the same during
Play.

### M21. Animation

**Goal:** author animations for objects, and set up animations for imported characters.

- [x] Timeline with tracks, scrubbing, and moving and copying keys.
- [x] Curve editor with easing.
- [x] Animate any reflected field of a component, and several entities in one clip.
- [x] Save clips as asset files.
- [x] List, preview and trim clips from glTF files, and add events to them.
- [x] Animation graph editor for blending, masks and transitions.
- [x] Convert existing transform clips.

Values inside other assets, such as the color of a shared material, cannot be animated yet. While a
character is animated in the editor, its selection outline is hidden, because outlines do not bend.

**Done when** an imported character blends between idle, walk and run with footstep events, and a
door opens with a clip made in the editor.

Code: [clip.rs](crates/bevy_editor_runtime/src/clip.rs),
[animator.rs](crates/bevy_editor_runtime/src/animator.rs), [clip_preview.rs](src/clip_preview.rs),
[timeline.rs](src/ui/timeline.rs), [animator.rs](src/ui/animator.rs)

## Phase 4: Shipping

### M22. Projects, builds and export

**Goal:** go from an empty folder to a playable build.

- [x] Start screen with recent projects, templates and open.
- [x] Add the editor to an existing Bevy game with `bevy_editor add`.
- [x] Project settings as a proper form. Shortcuts are recorded by pressing keys in their own window.
- [x] Export for Linux, Windows and macOS. Only the Linux export has been run so far.
- [ ] Export for the web and mobile.
- [x] Include only the assets the game uses, with the textures of materials and models compressed
  (BC7).
- [x] A store for each asset folder: files, a pack or the program of the exported game.
- [x] Asset processors of the project run in the editor, in the game and in the export.
- [x] Export from the command line for CI.
- [ ] Installable editor releases. The workflow `release.yml` builds them, but has not run yet.
- [x] Show changed files from Git, and merge scenes field by field.

**Done when** a new user gets from an empty folder to a zipped game for their platform by following
the README.

### M23. Extension ecosystem

**Goal:** other people can extend the editor without private code, and their work survives updates.

- [x] Register menu items, toolbar buttons, right-click entries, settings pages, importers and
  viewport overlays.
- [x] Editors for a field type, not only for a whole component, including several entities at once.
- [x] Public undoable operations for creating, deleting and moving entities, for components, and for
  several changes as one step.
- [x] API documentation and [versioning rules](docs/extensions.md#versions). A test compiles an
  extension that uses the whole API and stays unchanged.
- [x] An example that integrates Avian and bevy_enhanced_input:
  [physics_project](examples/physics_project).
- [x] Protect unsaved work when an extension panics.
- [ ] Show with the first minor release that the extension of the last one still compiles.

**Done when** an outside crate adds a component editor, a viewport tool and an importer through the
public API, and still builds after a minor release.

### M24. 1.0 readiness

**Goal:** the editor can be relied on for real projects.

- [x] Files from any 1.x version open in later 1.x versions. A test reads
  [files of each version](crates/bevy_editor_runtime/tests/files), which never change.
- [x] [User manual](docs/manual.md) with a [first-game tutorial](docs/first-game.md).
- [x] Keyboard-only use, names for screen readers, and interface scale. A test checks the contrast of
  texts.
- [ ] Try the editor with screen readers on Windows and macOS.
- [x] Limits for frame times and memory in CI.
- [x] [Release process](docs/releases.md) with a changelog and signed builds, and stated support for Bevy
  versions.
- [ ] Certificates of Microsoft and Apple, so that the systems do not warn about downloads.
- [ ] One complete game made with the editor by someone outside the project.

**Done when** all six goals at the top of this file hold on Linux, Windows and macOS.

## Ongoing: Bevy alignment

Bevy is changing in ways that affect this project directly. As of 2026-12-29:

- **Scene format.** Bevy's future scene format is BSN. Bevy 0.20 supports it only in Rust code, and
  its documentation says `.bsn` files will come in a later release.
- **Official editor.** None has been released. The Bevy team
  [plans to start its editor working group](https://bevy.org/news/bevys-sixth-birthday/) once `.bsn`
  files and a new asset model, "assets as entities", have landed. The
  [prototype repository](https://github.com/bevyengine/bevy_editor_prototypes) is archived and points
  to Jackdaw.
- **Editor building blocks.** Bevy itself is gaining an
  [inspector](https://github.com/bevyengine/bevy/issues/23013) planned for 0.21,
  [dockable panels](https://github.com/bevyengine/bevy/issues/25958), and
  [shared panels, menus and commands](https://github.com/bevyengine/bevy/issues/26783).
- **Jackdaw.** The [community editor](https://github.com/jbuehler23/jackdaw) closest to this one. Its
  README says that it saves `.bsn` files, has brush geometry and terrain tools, and follows the
  official editor's Figma design. This editor's colors and layout come from a "Bevy Editor" Figma
  design too.

Leave the Bevy fork. Game projects have to use the same fork as the editor, which keeps ordinary
Bevy projects out:

- [ ] Move the two extra font weights and the text field placeholder from the fork into the editor.
- [ ] Drop the 33 icons added to the fork. The editor uses its own SVG icons.
- [ ] Propose the two remaining changes to Bevy: the entity mapping of scene instances, and stable
  keys for glTF entities.
- [ ] Report that `UiTargetCamera` does not update its entity reference when a scene loads. The
  workaround is in [scene.rs](crates/bevy_editor_runtime/src/scene.rs).

Prepare for BSN:

- [ ] Keep all scene reading and writing behind one module, so a new format does not touch editing
  code.
- [ ] Read and write `.bsn` once Bevy supports it, and convert existing scenes.

Every Bevy release:

- [ ] Upgrade, and note what broke.
- [ ] Replace editor code when Bevy ships an equivalent. Candidates today are `PanOrbitCamera`, the
  infinite grid in `bevy_dev_tools`, and `bevy_settings`.

## Decisions

| | Question | Recommendation | Needed before |
| --- | --- | --- | --- |
| D1 | Which scene format? | Files are named `.bsn`, and `bsn!` can include them. They keep the RON of `DynamicWorld` for now, behind one module, and move to the BSN syntax when Bevy can both read and write it. | M19 |
| D2 | Stay independent, or join Jackdaw or the official effort? | Decided on 2026-12-30: stay independent. Bevy's own inspector may still be used for the running game, see M17. | M16, M17 |
| D3 | How does the editor learn about game types? | Keep compiling the game into the editor for editing, and talk to the running game over its standard input and output. Bevy's remote protocol would need a network port and an extra dependency in the game. | M17 |
| D4 | Which kind of game comes first? | 3D, because every viewport tool so far is 3D. | M18 |
| D5 | Where does the running game appear? | Keep its separate window until the rest of M17 is done. | M17 |
| D6 | Which license? | Decided: MIT or Apache-2.0, the terms Bevy uses. | M12 |
| D7 | Which name and logo? | Choose a distinct name before the first public release. The app is called Bevy Editor and shows Bevy's logo, while the Bevy team plans its own editor. | First release |

## Not planned for 1.0

Visual scripting, terrain and level-geometry modelling, particle editing, navigation baking,
multi-user editing, console platforms and an extension store. Extensions could cover some of these
after M23.

## Keeping this file current

- Tick a task in the change that completes it.
- When every task in a milestone is done and its "Done when" holds, move it to the completed list
  with links to its code and its test count.
- Move unfinished ideas to a later milestone instead of leaving them in a finished one.
- Repeat the baseline for each release, and update the review date and commit at the top.
