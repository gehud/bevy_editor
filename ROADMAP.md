# Roadmap

This file tracks what Bevy Editor can do today and what is left before it is a full editor.

Last reviewed on 2026-12-29 at commit `d2eef7a`, with Bevy 0.20.1 from the fork in `bevy/`.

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

Eleven milestones are complete and thirteen are pending. Milestone numbers never change, so
they can be used in issues and commits.

### Completed

| Milestone | Automated tests |
| --- | ---: |
| [M1 Editor shell and docking](#m1-editor-shell-and-docking) | 12 |
| [M2 Scene documents](#m2-scene-documents) | 15 |
| [M3 Editing and undo](#m3-editing-and-undo) | 22 |
| [M4 Scene Tree](#m4-scene-tree) | 1 |
| [M5 3D viewport](#m5-3d-viewport) | 8 |
| [M6 Inspector](#m6-inspector) | 2 |
| [M7 Assets](#m7-assets) | 7 |
| [M8 Linked scenes and overrides](#m8-linked-scenes-and-overrides) | 3 |
| [M9 Project setup and Play](#m9-project-setup-and-play) | 5 |
| [M10 Extension API](#m10-extension-api) | 2 |
| [M11 Transform clips](#m11-transform-clips) | 1 |

"Complete" means the listed features exist from the UI down to saved files. Missing parts are
listed as tasks in the pending milestones.

### Pending

| Milestone | Size | Needs | Suggested version |
| --- | --- | --- | --- |
| [M12 Stabilize the baseline](#m12-stabilize-the-baseline) (in progress) | M | | 0.2 |
| [M13 Split the runtime from the editor](#m13-split-the-runtime-from-the-editor) | L | M12 | 0.2 |
| [M14 Large scenes](#m14-large-scenes) | L | M12 | 0.2 |
| [M15 Rust iteration and scene compatibility](#m15-rust-iteration-and-scene-compatibility) | L | M13 | 0.2 |
| [M16 Everyday scene editing](#m16-everyday-scene-editing) | L | M12, D2 | 0.3 |
| [M17 Play, inspect and debug](#m17-play-inspect-and-debug) | L | M13, D2 | 0.3 |
| [M18 Assets and materials](#m18-assets-and-materials) | XL | M16 | 0.4 |
| [M19 Reusable scenes](#m19-reusable-scenes) | L | M15, D1 | 0.5 |
| [M20 2D and UI](#m20-2d-and-ui) | XL | M16 | 0.6 |
| [M21 Animation](#m21-animation) | XL | M16 | 0.7 |
| [M22 Projects, builds and export](#m22-projects-builds-and-export) | L | M13 | 0.8 |
| [M23 Extension ecosystem](#m23-extension-ecosystem) | M | M13, M16 | 0.9 |
| [M24 1.0 readiness](#m24-10-readiness) | L | All | 1.0 |
| [Bevy alignment](#ongoing-bevy-alignment) | L | | Every version |

D1 and D2 are [decisions](#decisions). Sizes compare scope, not calendar time:

- **M** touches several modules.
- **L** adds a new subsystem.
- **XL** adds several subsystems, or depends on changes in Bevy itself.

There are no dates because the repository has a single commit, so there is no past pace to base
them on.

### Why this order

- **M12 first.** Known defects make everything else hard to judge.
- **M13 early.** Every feature added to the game side makes the split harder.
- **M14 is a measured problem.** The editor drops to 13 frames per second at about 10,000
  entities.
- **M15 protects users' work.** Today, renaming a component stops every scene that uses it from
  opening.
- **D2 before Phase 2.** Bevy is already building an inspector, docking and shared commands, which
  overlap with M16 and M17.
- **M18 to M21 are the largest block and can be reordered.** Decision D4 settles which comes
  first.

## Baseline

Measured on 2026-12-29 on Linux (Wayland, RTX 3050 laptop GPU, 144 Hz display).

| Check | Result |
| --- | --- |
| Code size | 22,828 lines of Rust in `src`, `crates` and `examples` |
| `cargo test --workspace` | 78 passed, 0 failed |
| `cargo clippy --workspace --all-targets` | No warnings |
| `cargo fmt --check` on the three workspace crates | Clean |
| Editor on the sample project | Starts and renders |
| Sample game | Ran for 12 seconds without errors |
| Windows and macOS | Not tested, although the code has branches for both |

The completed list comes from reading the code and running the tests. Not every feature was tried
by hand.

Frame time of an idle editor, from one five-second sample per row in the default development
profile:

| Scene | Layout | Frame time |
| --- | --- | --- |
| 621 entities | Default, with the Scene Tree and three viewports | At the 144 Hz refresh rate |
| 9,921 entities | Default | 76 ms (13 fps) |
| 9,921 entities | One viewport instead of three | 75 ms (13 fps) |
| 9,921 entities | Scene Tree closed | 27 ms (37 fps) |

The Scene Tree takes about two thirds of the frame. The number of viewports makes no visible
difference. To repeat the large case, run `LARGE_SCENE_ROOTS=320 cargo run --example large_scene`.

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

- [x] Several scenes open at once, in Bevy's `.scn.ron` world format.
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
- [x] Component filter, collapsible cards, and add, reset and remove.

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
- [x] References, selection and undo history survive when the source reloads.
- [x] Override simple values on one instance, then apply them to the source or revert them.
- [x] Overrides whose field no longer exists are reported.

Code: [scene_instance.rs](src/scene_instance.rs), [overrides.rs](src/scene_instance/overrides.rs),
[instances.rs](src/ui/inspector/instances.rs)

### M9. Project setup and Play

- [x] One binary per project: `--editor` opens the editor, otherwise the game runs.
- [x] Shared settings in `bevy-editor.ron` for asset folders and the startup scene.
- [x] Play runs the game in its own process, so a game crash does not close the editor.
- [x] Game output and exit status in the Console, and the names of the game's resources and
  systems in their panels.
- [x] Integration guide and a sample project.

Code: [lib.rs](src/lib.rs), [project.rs](src/project.rs), [game_session.rs](src/game_session.rs),
[game_runtime.rs](src/game_runtime.rs). Guide:
[project-integration.md](docs/project-integration.md)

### M10. Extension API

- [x] Projects can add panels, commands with shortcuts, component editors, asset previews and
  viewport tools.
- [x] The editor's own transform gizmo, Animation panel and asset previews use the same API.

Code: [extensions.rs](src/extensions.rs). Example:
[editor.rs](examples/sample_project/src/editor.rs)

### M11. Transform clips

- [x] A component that stores position, rotation and scale keys for one entity.
- [x] Capture keys from the current pose, preview them on a copy, and play them in the game.

Code: [scene_animation.rs](src/scene_animation.rs), [animation.rs](src/ui/animation.rs)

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
- [ ] Confirm where the interface icons come from and under which license. They come from the Figma
  design, and their names match the Lucide set.
- [x] README with a screenshot, setup steps and supported platforms.
- [ ] CI for formatting, clippy, tests and builds on Linux, Windows and macOS. The
  [workflow](.github/workflows/ci.yml) is written but has not run yet.
- [x] `Cargo.lock` is committed, so that builds are repeatable.
- [x] Tests for the Scene Tree, Inspector, Play and project settings.
- [x] A [screenshot test](examples/sample_project/tests/editor_screenshot.rs) of the whole window.
  It needs a display, so CI does not run it.

**Done when** this list is empty and CI passes on all three platforms.

### M13. Split the runtime from the editor

**Goal:** a shipped game contains no editor code, and the editor runs from any folder.

- [ ] Move what games need into a runtime crate: scene loading, linked scenes, overrides,
  `GameUpdate`, transform clips and project settings.
- [ ] Make the editor an optional dependency of game projects.
- [ ] Embed the editor's icons and shaders in its binary. Their folder is fixed at compile time
  today.
- [ ] Use the project's asset folder as the default source in the editor, as the game already does.
  Today `load("textures/a.png")` works in the game, but the editor looks in its own folder.
- [ ] Document and test a game project that lives outside this repository.

**Done when** `cargo tree` shows no editor crate in a release build of the sample game, and a copied
editor binary starts from another folder.

### M14. Large scenes

**Goal:** 10,000 entities at 60 frames per second. See the [baseline](#baseline).

- [ ] Create only the Scene Tree rows that are visible. The list view in Bevy 0.20 creates every
  row, so this needs its own code.
- [ ] Update changed rows instead of rebuilding the tree.
- [ ] Find what uses the other 27 ms. First suspects: the rows of a closed tree still exist while
  hidden, and linked scenes and overrides are checked every frame.
- [ ] Redraw only when something changes. The idle editor redraws constantly and used about two CPU
  cores with 621 entities.
- [ ] Move linked-scene checks off the main thread, and stop file dialogs from blocking the window.
- [ ] Limit the memory used by undo history.
- [ ] Check the asset browser and Console with large projects.
- [ ] Add a repeatable benchmark based on [large_scene.rs](examples/large_scene.rs).

**Done when** the 9,921-entity scene holds 60 fps on the baseline machine while scrolling,
selecting and dragging, and an idle editor uses almost no CPU.

### M15. Rust iteration and scene compatibility

**Goal:** changing Rust code never costs the user a scene or their place in the editor.

- [ ] Open scenes that contain unknown components. Keep their data, show them as missing, and write
  them back unchanged.
- [ ] Support renamed components and fields through aliases and migrations.
- [ ] Give the scene format one version number, and upgrade old files when they open.
- [ ] A command that checks every scene in the project, for use in the editor and in CI.
- [ ] Build from the editor, with compiler errors in the Console.
- [ ] Rebuild and reopen with the same scenes, selection and unsaved changes. Saved workspaces and
  recovery snapshots already cover part of this.
- [ ] Try Bevy's `hotpatching` feature for changing game systems without a restart.

**Done when** a component in the sample project can be renamed and rebuilt from the editor without
losing scene data or open tabs.

## Phase 2: Daily tool

### M16. Everyday scene editing

**Goal:** common actions take one click or key, and everything in a scene can be selected in the
viewport.

Bevy is working on context menus, named commands and dockable panels too. Decision D2 settles what
to build here and what to reuse.

Commands:

- [ ] Standard shortcuts for new, open, close, cut, select all and the gizmo modes.
- [ ] One list of commands that feeds the menus, the shortcuts and a searchable command palette.
- [ ] Right-click menus in the Scene Tree, viewport, Assets and Inspector.
- [ ] Undo history panel.

Viewport:

- [ ] Icons and outlines for lights, cameras, empty entities and sprites, so they can be selected.
  Only meshes can be clicked today.
- [ ] Box selection, and cycling through overlapping objects.
- [ ] Orbit around the selection. Bevy ships `PanOrbitCamera`, which may be usable here.
- [ ] Two-axis and uniform-scale handles, and snapping to surfaces and vertices.
- [ ] Any number of viewports, each with camera settings and view modes such as wireframe.
- [ ] Preview through the selected camera.

Scene Tree:

- [ ] Add lights, cameras, meshes, sprites and UI from a menu. Only empty entities can be added
  today.
- [ ] Search by component, and lock entities against selection.

Inspector:

- [ ] Color picker, entity picker and curve editor. Bevy's Feathers widgets include color inputs.
- [ ] Ranges, units and tooltips taken from the component's Rust code.
- [ ] Search and grouping in Add Component.
- [ ] Edit enums, lists, assets and whole components on several entities at once.
- [ ] Copy and paste component values.
- [ ] Drag assets and entities onto fields.

Window:

- [ ] Floating panels, named layouts and an interface scale setting.

**Done when** a small lit level with a camera and props can be built with the mouse and standard
shortcuts, and every object in it can be selected in the viewport.

### M17. Play, inspect and debug

**Goal:** find the cause of a bug in a running game without leaving the editor.

- [ ] Try Bevy's own inspector before building one. The `bevy_inspector` crate shows entities,
  components, resources and diagnostics, and can connect to a separate running game. It is on
  Bevy's main branch and planned for 0.21, but is not part of 0.20.
- [ ] Console with separate entries, levels, filters, search, clear and copy. It is one block of
  text today.
- [ ] Pause, single step and time scale. Bevy's inspector has controls for all three.
- [ ] Play the open scene, not only the startup scene.
- [ ] Live entity tree and Inspector for the running game. If Bevy's inspector does not fit, the
  remote protocol has methods to query, watch and change components and resources.
- [ ] Copy values changed during Play back into the scene as an undoable edit.
- [ ] Panics shown with their backtrace and a link to the source file.
- [ ] Ask the game to exit before killing it. Stop kills it at once today.
- [ ] Frame time, entity counts and system timings.
- [ ] Launch arguments, and several game instances at once for multiplayer.
- [ ] Show the game inside a panel. See decision D5.

**Done when** a bug planted in the sample game can be found by pausing, inspecting an entity and
changing a value.

## Phase 3: Content

### M18. Assets and materials

**Goal:** go from imported files to a finished-looking scene without other tools or code.

- [ ] Create, edit, preview and save materials, and assign them by dragging. Bevy 0.20 has no file
  format for standard materials, so one has to be chosen first.
- [ ] Import several files or folders at once, including by dropping them on the window.
- [ ] Import audio, fonts and environment maps. The dialog offers images and glTF only.
- [ ] Texture sampling, mipmap and compression settings.
- [ ] Replace materials on glTF models, and keep the changes when the model is exported again.
- [ ] Create, rename and move folders, and move several assets at once.
- [ ] Thumbnails for scenes, models and materials.
- [ ] Show where an asset is used, and report unused assets and broken references.
- [ ] Update references in every asset type, not only scenes and glTF.
- [ ] Shader errors shown in the Console, with reload on save.
- [ ] Sky, environment lighting, fog and post-processing for a scene.

**Done when** a glTF model can be imported with all its files, given a new textured material and
placed in a lit scene, using only the editor.

### M19. Reusable scenes

**Goal:** linked scenes work as full prefabs.

- [ ] Turn the selection into a scene and replace it with a link.
- [ ] Turn a link back into ordinary entities.
- [ ] Override any field type. Only simple values are supported today.
- [ ] Add and remove components and entities on an instance.
- [ ] Override parts of glTF models and of scenes nested inside other scenes.
- [ ] Variants: a scene based on another scene.
- [ ] A list of all overrides on an instance, to apply or revert individually.
- [ ] Open or edit the source directly from an instance.

**Done when** an enemy scene with a nested weapon, one variant and per-instance changes survives
edits to its source, a reload and a save.

### M20. 2D and UI

**Goal:** 2D games and game interfaces can be built visually.

- [ ] 2D viewport with sprite selection, pixel grid, depth ordering and snapping.
- [ ] Sprite sheets, nine-slice sprites and frame animation.
- [ ] Tilemap painting. Bevy's `TilemapChunk` can draw the result.
- [ ] Draw game UI on a canvas at chosen screen sizes. It is saved and editable today, but visible
  only during Play.
- [ ] Select, move and resize UI nodes, with help for flex and grid layouts.
- [ ] Edit text in place, and preview hover and disabled states.

**Done when** a main menu and a small 2D level can be built in the editor and look the same during
Play.

### M21. Animation

**Goal:** author animations for objects, and set up animations for imported characters.

- [ ] Timeline with tracks, scrubbing, and moving and copying keys.
- [ ] Curve editor with easing.
- [ ] Animate any reflected field, and several entities in one clip.
- [ ] Save clips as asset files. Bevy can load animation graphs from files, but clips come only from
  glTF.
- [ ] List, preview and trim clips from glTF files, and add events to them.
- [ ] Animation graph editor for blending, masks and transitions.
- [ ] Convert existing transform clips.

**Done when** an imported character blends between idle, walk and run with footstep events, and a
door opens with a clip made in the editor.

## Phase 4: Shipping

### M22. Projects, builds and export

**Goal:** go from an empty folder to a playable build.

- [ ] Start screen with recent projects, templates and open.
- [ ] Add the editor to an existing Bevy game, with documented steps or a command.
- [ ] Project settings as a proper form, with shortcuts recorded by pressing keys.
- [ ] Export for Linux, Windows and macOS, then web and mobile. The runtime already accepts settings
  placed next to the game's executable.
- [ ] Include only the assets the game uses, processed for release.
- [ ] Export from the command line for CI.
- [ ] Installable editor releases.
- [ ] Show changed files from Git, and help with merging scenes.

**Done when** a new user gets from an empty folder to a zipped game for their platform by following
the README.

### M23. Extension ecosystem

**Goal:** other people can extend the editor without private code, and their work survives updates.

- [ ] Register menu items, toolbar buttons, right-click entries, settings pages, importers and
  viewport overlays.
- [ ] Editors for a field type, not only for a whole component, including several entities at once.
- [ ] Public undoable operations for creating, deleting and moving entities. Only single-field edits
  are public today.
- [ ] API documentation, versioning rules and automatic compatibility checks.
- [ ] Examples that integrate a physics crate and one other popular Bevy crate.
- [ ] Protect unsaved work when an extension panics.

**Done when** an outside crate adds a component editor, a viewport tool and an importer through the
public API, and still builds after a minor release.

### M24. 1.0 readiness

**Goal:** the editor can be relied on for real projects.

- [ ] Files from any 1.x version open in later 1.x versions, checked by tests.
- [ ] User manual with a first-game tutorial.
- [ ] Keyboard-only use, screen-reader labels, contrast and interface scale.
- [ ] Performance and memory limits checked in CI.
- [ ] Release process with changelog, signed packages and stated support for Bevy versions.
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
  workaround is in [scene_file.rs](src/scene_file.rs).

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
| D1 | Which scene format? | Keep `.scn.ron` for now behind one module, and move to `.bsn` when Bevy can both read and write it. | M19 |
| D2 | Stay independent, or join Jackdaw or the official effort? | Talk to both before starting Phase 2. Bevy's inspector, time controls, docking and planned command palette already overlap with M16 and M17. | M16, M17 |
| D3 | How does the editor learn about game types? | Keep compiling the game into the editor for editing, and use the remote protocol for the running game. | M17 |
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
