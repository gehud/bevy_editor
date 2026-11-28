# Bevy Editor roadmap

The editor can already open a scene, place a linked model, edit a reflected game component and save
the result. The first release target is to complete that loop for a real Bevy project. A developer
should be able to recover a mistaken edit, run the scene with the game's systems, diagnose a
failure and build a standalone game from the same project.

## Implemented at `db4e330`

| Area | What works today | Where to look |
| --- | --- | --- |
| Editor host | A thin binary accepts a project directory. The reusable `EditorPlugin` sets up Bevy, the window and editor plugins. The sample editor host compiles in the game's reflected types and asset registrations. Opening a directory in the stock binary gives access to its files. | [Editor entry point](src/lib.rs) · [Sample host](examples/open_sample_project.rs) |
| Workspace | The Feathers UI has a borderless window, draggable and resizable dock splits, tab reordering, close/reopen menus and three viewport panels. Moving a panel preserves its contents and widget state. Layout persistence is still open. | [Dock model](src/ui/dock/layout.rs) · [Dock view](src/ui/dock/view.rs) · [Panel registry](src/ui/panels.rs) |
| Scene Tree | Browse and filter the live hierarchy, select multiple entities, toggle visibility, create, batch rename, delete, reorder and reparent. Reparenting preserves world transforms. The tree and viewports share an ordered selection with a primary entity. | [Hierarchy](src/ui/hierarchy.rs) · [Selection](src/editing.rs) |
| Viewports | Each viewport has its own camera with fly, pan, dolly and axis alignment, and hidden viewports suspend rendering. Visible meshes support picking and selection outlines. The primary selection has move, rotate and scale handles with optional fixed-step snapping. | [Camera](src/editor_camera.rs) · [Picking and outlines](src/scene_selection.rs) · [Transform tools](src/ui/transform_gizmo.rs) |
| Components | The inspector reads the primary selection through reflection. Numbers, booleans, strings, vectors, quaternion rotations and nested struct fields have editors. Enums, collections and handles still need editing controls. Add Component and the card menu are unfinished. | [Inspector](src/ui/inspector.rs) · [Field examples](examples/inspector_fields.rs) |
| Scene documents | File → New, Open, Save and Save As operate on scene tabs. Switching tabs suspends inactive entities and restores selection and root order. Scene I/O uses Bevy's reflected world format in RON, validates hierarchy links, rejects ephemeral asset handles and replaces the destination through a temporary file. Close confirmation exists. Dirty tracking and undo are still open. | [Scene files and tabs](src/scene_file.rs) · [File menu](src/ui/title_bar.rs) |
| Assets and linked scenes | The Assets pane indexes the project's `assets/` directory and read-only embedded assets in the background. It supports folder navigation, search and inspection of loader-produced labels. Drop a scene file or a glTF scene label into a viewport or the tree to create a linked instance. Saving records the instance root and omits its generated contents. Cycle checks cover file operations and spawning. | [Asset catalog](src/ui/asset_browser/catalog.rs) · [Asset browser](src/ui/asset_browser.rs) · [Scene instances](src/scene_instance.rs) |

The Import, Console, Resources and Systems panes are placeholders. The title bar has Play and
Pause controls, but the sample editor host registers only the game's types, assets and initial
scene. The standalone sample runs the gameplay systems. [Panel definitions](src/ui/panels.rs) ·
[Sample game entry point](examples/sample_project/src/main.rs)

## Proposed milestones

Start with milestone 1. Component editing and asset operations both need a way to reverse a
change. Project integration can begin alongside those tools. Play mode then has a document to run
and a game target that understands its types. Each milestone ends with an observable check.

### 1. Make scene edits reversible and recoverable

- Route rename, field edits, hierarchy moves, visibility, deletion, scene drops and transform
  drags through one document-edit interface. Let a drag preview on every pointer move and commit
  one history entry on release. Escape should restore the starting value.
- Give each scene tab its own undo/redo history and saved revision. Identify edited entities
  within the document so undoing a deletion can restore a subtree, sibling order, entity references
  and selection even when Bevy allocates new entity IDs. Validate a multi-entity operation before
  applying it.
- Indicate unsaved changes on the tab. Offer Save, Discard and Cancel on close or exit. Undoing
  back to the saved revision should clear the indicator. Add recoverable autosave snapshots and
  detect external changes before overwriting the project file.

**Acceptance check.** Reparent a child, drag it, then delete its parent. Undo each action in turn
and compare the hierarchy and transforms with the saved scene. Switch tabs mid-sequence to verify
independent histories. Interrupt the editor with unsaved changes and reopen the recovery snapshot.

### 2. Finish component and viewport authoring

- Build Add Component from registered reflected components with a known construction path. Give
  the card menu remove and reset actions. Use the type registry for enum variants and collection
  elements, and the asset catalog for type-compatible handle pickers. Explain read-only values
  where a type is immutable or lacks the metadata needed for editing.
- Add duplicate and copy/paste for subtrees, remapping internal references. Support editing common
  components across a selection, including mixed values. Use the same edit operations for an
  inspector field, a shortcut and a viewport handle.
- Extend the current gizmo with local/world axes, a choice of pivot, group transforms and editable
  snap increments. Add frame-selection and orthographic axis views. Test parented selections,
  including the case where moving both a parent and its child would apply the same delta twice.
  Address the single stretched frame when a viewport render target resizes.

**Acceptance check.** Add a sample game component, change its enum, assign a compatible asset and
duplicate its entity. Transform the copies as a group in two viewports. Undo the operation, then
save and reopen to verify the values and references.

### 3. Manage assets and reusable scenes

- Turn the Import pane into a workflow for choosing source files, setting loader options,
  previewing the result and reporting import errors. Start with the sample project's textures
  and glTF model. Keep the catalog's background scanning as a fallback when adding incremental
  file updates and cached thumbnails.
- Add project asset creation, move, rename and delete. Index references by Bevy asset source, path
  and label so that moving a model can also update references to its scene or mesh labels. Show
  affected documents before a destructive operation. Stage file and reference changes together
  and recover cleanly if a write fails. Keep embedded sources read-only.
- Build on linked scene roots with an explicit workflow for editing the source and overriding an
  instance. Give overridable source entities stable identities across reloads. Store the changed
  fields on the instance, expose revert/apply actions, and surface overrides whose source field
  disappeared. Reuse the existing cycle checks.

**Acceptance check.** Place two instances of one scene, override a field on one, then edit the
source and move it to another folder. After reopening the containing scene, both links resolve,
both instances receive the source edit and only the intended instance retains the override.

### 4. Open a game project and restore its workspace

- Add project creation, open/recent projects and a project settings screen. Record the Cargo
  package and game target, asset roots and startup scene. Keep shared game settings in the
  project and per-user layout, viewport cameras, open tabs and shortcuts in local settings.
- Generalize the sample host into a documented project integration. Have the game expose normal
  Bevy plugins for types and asset loaders, with a separate registration point for gameplay
  systems. Build a project-specific editor host with Cargo when Rust registrations change.
  Report compiler diagnostics and preserve the user's documents across the rebuild.
- Persist the dock tree with stable panel keys and instance IDs. The current `PanelId` indexes a
  vector and can change when panels are added. Restore known panels, tolerate missing extensions,
  and provide a reset to the default layout.

**Acceptance check.** Open the sample through the project workflow, edit its custom `Health`
component, rearrange the dock and restart. The same project, scene tabs and layout return. A
compile error in game code yields a diagnostic and leaves the last saved scene usable.

### 5. Play, debug and build the game

- Launch a project game process with a snapshot of the active document, the project's loaders
  and gameplay plugins. Give the game ownership of its camera, input and simulation clock. A
  separate process lets the developer stop or recover a crashed game while the editor retains
  its scene, selection and history.
- Wire Play and Stop first. Add Pause and single-step through a small session protocol once the
  runner can acknowledge state changes. Feed build errors, logs and exit status into Console.
  Give Resources and Systems a read-only view first, with a visible distinction between the
  editor world and a connected game session.
- Add a build profile and target selector around Cargo. Package the selected scene and required
  assets with the game executable, including any project asset-source mapping used in saved
  references. Exercise the packaged game from outside the checkout.

**Acceptance check.** Change the sample turret's spin speed, play the unsaved scene, pause and
step it, then stop. The authored transform and undo history survive. Build the saved scene and
launch the result from a clean directory with its textures and linked models present.

### 6. Support extensions and more kinds of games

- Expose registrations for panels, commands, field editors, asset previews and viewport tools
  through Rust plugins compiled into the project host. Exercise each registration with a built-in
  tool before exposing it as public API. Document registration order, stable IDs, shortcut
  conflicts and the supported editor/Bevy version pairing.
- Extend scene ownership to cover authored entities without a `Transform` and game UI containing
  `Node`. Today those shapes fall outside `SceneFilter`. Distinguish game content from editor UI
  explicitly in selection, serialization, picking and play snapshots before adding 2D sprite,
  tilemap and UI layout tools.
- Use the extension points for specialized editors. Start with material preview and audio
  audition in Assets, then add animation clip playback and keyframe editing. Physics plugins
  should be able to contribute collider handles and diagnostics through the same tool API.

**Acceptance check.** A project plugin adds a dockable panel and a custom inspector for a game
component through registration alone. A scene containing game UI and sprites round-trips, runs
in the game and opens again with its custom panel restored.

## Architectural decisions that span milestones

| Decision | Implementation direction and reason |
| --- | --- |
| Keep ECS as the editable model | Panels read the active Bevy world. Keep widget focus, expansion and hover in UI state. Move document-owned data such as root order out of `SceneTreeState` as history is introduced, so a headless save or undo can use it without a hierarchy panel. |
| Give scene mutations one owner | UI observers translate input into edit requests. The document layer validates and applies them, records inverses and advances the revision. Refresh the inspector, tree and outlines after edits commit. Camera navigation, panel docking and game simulation have separate lifetimes from scene history. |
| Preserve the scene format and its boundaries | Keep Bevy RON scenes readable by the game. Use the type registry for reflected data and source-qualified handles for assets. Specify migration and round-trip behavior before persisting new identities or overrides. Preserve existing files and report unsupported data before a save can discard it. |
| Register tools behind the existing shell | Keep the dock model independent of Bevy UI nodes and retain the existing panel-content lifetime. Convert fixed `PanelKind` cases to registrations as callers appear. Keep editor behavior in the editor crate, generic Feathers or engine improvements in the pinned Bevy fork, and reusable SVG rendering in its existing crate. |
| Keep long-running work off the UI thread | Follow the asset catalog's background-task pattern for imports, project builds and scene dependency reads. Return results to the main world with the originating project, document and revision so a late result cannot overwrite a newer edit. |

## Release checks

- Exercise document and command semantics headlessly. Extend the existing scene round-trip, tab
  isolation, recursion, camera and dock tests with edit/undo/redo, failed-save recovery and old
  scene fixtures. Run `cargo test` and `cargo clippy --workspace --all-targets`.
- Use `cargo run --example open_sample_project` for project data, `inspector_fields` for field
  coverage and `large_scene` for hierarchy and selection responsiveness. Record frame times and
  asset scan latency on a repeatable fixture before setting performance targets.
- Check focus, keyboard-only editing, display scaling and panel movement in the running editor.
  Capture representative layouts with `BEVY_EDITOR_SCREENSHOT`. Smoke-test the editor's
  `cargo build --release --no-default-features` build and the separately packaged sample game on
  each supported desktop platform.
