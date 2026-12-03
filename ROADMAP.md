# Bevy Editor roadmap

The editor can already open a scene, place a linked model, edit a reflected game component and save
the result. The first release target is to complete that loop for a real Bevy project. A developer
should be able to recover a mistaken edit, run the scene with the game's systems, diagnose a
failure and build a standalone game from the same project.

## Implemented

| Area | What works today | Where to look |
| --- | --- | --- |
| Project modes | One binary per game starts the editor with `--editor` or the game without it. The project supplies shared, editor and runtime plugins; editor UI and asset registrations are compiled in. Play launches the same binary in runtime mode and streams its output to Console. | [Project integration](docs/project-integration.md) · [Sample entry point](examples/sample_project/src/main.rs) |
| Workspace | The Feathers UI has a borderless window, draggable and resizable dock splits, tab reordering, close/reopen menus and three viewport panels. Moving a panel preserves its contents and widget state. The per-user workspace restores the dock, viewport cameras, saved scene tabs and shortcuts. | [Dock model](src/ui/dock/layout.rs) · [Dock view](src/ui/dock/view.rs) · [Panel registry](src/ui/panels.rs) |
| Scene Tree | Browse and filter the live hierarchy, select multiple entities, toggle visibility, create, batch rename, delete, reorder and reparent. Reparenting preserves world transforms. The tree and viewports share an ordered selection. The document owns root order, which survives tab switches and scene round trips. | [Hierarchy](src/ui/hierarchy.rs) · [Selection](src/editing.rs) |
| Viewports | Each viewport has its own camera with fly, pan, dolly and orthographic axis views. Press F over a viewport to frame the selection. Hidden viewports suspend rendering. Visible meshes support picking and selection outlines. The primary selection has move, rotate and scale handles with optional fixed-step snapping. | [Camera](src/editor_camera.rs) · [Picking and outlines](src/scene_selection.rs) · [Transform tools](src/ui/transform_gizmo.rs) |
| Inspector | The Inspector shows reflected components for entity selections and Bevy loader settings for asset selections. For project images and glTF files, Apply saves settings to a `.meta` sidecar and requests an asset reload. Embedded assets are read-only. Numbers, booleans, strings, vectors, quaternion rotations and nested struct fields have editors. The enum picker supports unit variants and variants whose fields have registered defaults. Existing enum payload fields and list and array elements use the same editors and undo history. Add Component uses reflected defaults, and the card menu offers undoable Reset and Remove where supported. | [Component editor](src/ui/inspector.rs) · [Import settings](src/ui/inspector/import.rs) · [Field examples](examples/inspector_fields.rs) |
| Scene documents | File → New, Open, Save and Save As operate on scene tabs. Switching tabs suspends inactive entities and restores selection and root order. Each tab has undo/redo and a saved revision. Tabs mark unsaved edits, and close or quit offers Save, Discard and Cancel. Scene files use Bevy RON. Opening validates hierarchy links. Saving rejects ephemeral handles, detects external file changes and replaces the destination through a temporary file. File → Recover Scene opens autosave snapshots in an unsaved tab. | [Scene files and tabs](src/scene_file.rs) · [File menu](src/ui/title_bar.rs) |
| Assets and linked scenes | The Assets pane indexes the project's assets and read-only embedded assets in the background. It shows texture thumbnails, loader-produced labels and a glTF scene preview. Import source files, create reusable scenes, and move, rename or delete project assets after reviewing references. Drop a scene file or glTF scene label to create a linked instance. Edit linked scene sources in their own tabs or override supported fields on one instance. | [Asset catalog](src/ui/asset_browser/catalog.rs) · [Project assets](src/project_assets.rs) · [Scene overrides](src/scene_instance/overrides.rs) |

The title bar runs and stops a separate game process. Console displays game output and exit
status. Resources and Systems show the editor world or the connected game session.
[Game session](src/game_session.rs) · [Sample game entry point](examples/sample_project/src/main.rs)

## Milestones

> The project-host and in-editor build workflow from milestones 4–5 was replaced by the
> single-binary editor/runtime workflow above. Those entries are kept as history; Play now runs
> the saved startup scene, and there is no in-editor build, packaging, pause or single-step.

Milestones 1–4 cover editor authoring, project integration and workspace restoration.

### 1. Make scene edits reversible and recoverable

- [x] Record batch rename, inspector edits, hierarchy moves, visibility changes, creation,
  deletion, linked scene drops and transform drags in per-tab history. Transform drags and numeric
  scrubs preview live, commit one entry on release and restore the starting value on Escape.
- [x] Validate batch edits before applying them. Undoing deletion restores the subtree, sibling
  order and selection. Deleted subtrees are retained while the tab is open, preserving their
  original Bevy entity IDs and references.
- [x] Track a saved revision, clear the dirty marker on undo back to it, and offer Save, Discard
  and Cancel on tab close or quit. Write recovery snapshots for dirty tabs and check for external
  changes before overwriting an open scene file.
- [x] Preserve authored entity keys when reopening and resaving a Bevy RON document. Remap
  reflected references between authored entities to those keys when saving.
- [x] Match regenerated entities by linked root, asset and source keys, and remap live reflected
  component references and selection when the source keys survive a reload.
- [x] Rebind scene history targets and component snapshots after linked reloads. Reflected
  field snapshots remap entity values and field types registered with entity mapping metadata.
- [x] Preserve reflected references to generated children across editor save, reopen and recovery.
  The editor records the linked root, asset paths and source keys in a versioned RON comment and
  resolves references as the linked assets finish spawning. The glTF loader uses scene, node,
  primitive and light indices so changes to source-world allocation preserve identity.

A custom loader must preserve its source entity IDs to participate in reload remapping. glTF
identity follows the indices in the file. An export that renumbers those indices may change which
entity a locator names. The stock Bevy loader can read the RON and skips the editor comment.
Resolving those locators in a standalone game or inside a scene loaded as a linked asset is
project integration work.

[Scene history](src/scene_edit.rs) · [Deletion](src/scene_edit/deletion.rs) ·
[Scene recovery](src/scene_file/recovery.rs)

**Verified.** Headless tests cover reparent → transform drag → delete and the reverse sequence,
tab history isolation, recovery of an inactive dirty tab and external save conflicts. A desktop
smoke test confirmed that deletion removes the rendered meshes and undo restores them. A forced
editor shutdown left a recovery snapshot on disk, and a separate reopen test verified that the
original scene file was preserved. Headless reload and reopen tests verify references and history
across fresh entity allocations and distinguish separate instances of the same linked asset.

### 2. Finish inspector and viewport authoring

- [x] Replace the Components and Import panels with one Inspector. Show component editors for
  entity selections and import settings for asset selections. Write Bevy metadata for project
  images and glTF files and keep embedded assets read-only.

- [x] Offer Add Component for registered reflected components with a default constructor.
  Allow Reset and Remove where reflection and component requirements permit. Record each action
  in scene history.
- [x] Switch enum variants through reflection. Unit variants are available, and tuple or struct
  variants are available when their fields have registered defaults. Undo restores the previous
  variant and payload.
- [x] Add orthographic axis views and frame selection. Scroll zooms in an orthographic view,
  and starting fly navigation returns that viewport to perspective.
- [x] Edit the active enum payload and existing list and array elements through reflection.
- [x] Explain why computed, immutable and unsupported fields are read-only.
- [x] Append an item to a reflected list when its type has a registered default, and remove
  individual items. Both actions record undo history.
- [x] Remove reflected map entries and set members by key, with undo and redo.
- [x] Insert a default map entry or set member when the types supply registered defaults.
  Insertion is undoable and preserves existing keys and members.
- [x] Edit existing reflected map values with the inspector’s field editors and undo history.
  Edits address entries by key and support nested maps.
- [x] Pick type-compatible assets for reflected handles from the Assets catalog, including
  loader-produced labels. Assignment supports undo and redo.
- [x] Insert custom reflected map keys and set members. Enter strings directly and use RON for
  other registered key types. New map values use the registered value default.
- [x] Duplicate and copy/paste authored subtrees with internal reference remapping. Duplication
  keeps the original parent, and pasting creates roots in the active tab. Undo removes the copies.
- [x] Show components shared by the selection, mark mixed values, and edit shared names,
  numbers, booleans, strings, vectors and rotations as one undo step. Structural and handle
  editing continue to use the single-entity inspector. Inspector edits, tree shortcuts and
  viewport drags use the scene document history.
- [x] Use local or world axes, the primary entity or selection center as pivot, and editable
  move, rotate and scale snap increments. Group transforms are undoable. A selected child inherits
  its selected parent’s delta once.
- [x] Update the viewport camera and projection in the same frame as its render target resizes.

**Verified.** The sample editor picker added `Health` and changed `Team` from Red to Blue. Tests
cover component requirements, undoing payload and collection item edits, restoring enum variants
and framing wide selections in narrow viewports. A desktop check showed an orthographic top view alongside perspective viewports.
The desktop Inspector showed components for an entity and persisted the sample texture’s sRGB
setting in a temporary project. Tests cover switching contexts, glTF labels sharing their source’s
settings, and detecting external sidecar edits.

**Acceptance checks.** The desktop sample texture picker assigns a source-qualified image handle.
The headless authoring test assigns a handle, duplicates a subtree, applies and undoes a group
move, and reopens the scene with the handle and both internal references intact. Desktop checks
cover mixed-value labels and same-frame viewport resizing. A desktop smoke test sent synthetic
press and drag events to the rendered move handles in two viewports. Both selected entities
moved in each viewport and one undo restored both transforms.

### 3. Manage assets and reusable scenes

- [x] Choose a texture or glTF source file, preview the result in the Inspector and report loader
  errors. Cache texture thumbnails in the Assets grid and Inspector. Refresh changed files and
  folders in the background with periodic full scans.
- [x] Create reusable project scenes, move or rename assets with their metadata, and delete
  unreferenced files. Index typed scene handles by source, path and label, along with external glTF
  buffers and images. Show affected documents before committing staged changes. Embedded assets
  are read-only.
- [x] Open a linked scene source in a scene tab. Use the Inspector to override names, scalar fields
  and transform axes on direct project-scene entities. Apply or undo an override, revert to the
  current source, and surface missing fields. Saved source keys survive reloads and the editor
  keeps override data in RON comments. Stock Bevy can load the scene body.

Moving an asset requires saved scene tabs. Affected open tabs reload after confirmation and start
with a fresh undo history. When importing a glTF source with external files, place those files at
the paths its URIs expect in the project.

**Verified.** The headless acceptance test places two instances, overrides one, edits and moves
the source, and reopens the containing scene. Both instances retain the source edit and one keeps
the override. The test also covers apply, revert, nested links and missing source entities.
Asset tests check labeled handle moves, relative glTF dependencies, metadata, and rollback after
an external file edit during staging. Desktop captures show the sample dragon preview, the
texture thumbnail in both asset views, and the Inspector error for a missing source.

### 4. Open a game project and restore its workspace

- [x] Add project creation, open/recent projects and a project settings screen. Record the Cargo
  package and game target, asset roots and startup scene. Keep shared game settings in the
  project and per-user layout, viewport cameras, open tabs and shortcuts in local settings.
- [x] Generalize the sample host into a documented project integration. Have the game expose normal
  Bevy plugins for types and asset loaders, with a separate registration point for gameplay
  systems. Build a project-specific editor host with Cargo when Rust registrations change.
  Report compiler diagnostics and preserve the user's documents across the rebuild.
- [x] Persist the dock tree with stable panel keys and instance IDs. The current `PanelId` indexes a
  vector and can change when panels are added. Restore known panels, tolerate missing extensions,
  and provide a reset to the default layout.

**Verified.** A desktop smoke test launched the sample through Cargo, saved a reflected
`Health` edit, moved Console to another dock stack and opened a second scene tab. Starting
the launcher again reopened the recent project with the same tabs, active scene, edit and dock.
A deliberate compiler error appeared in Console while the same scene stayed open and its saved
file remained byte-for-byte intact. Headless checks cover stable dock keys across registry
reordering, missing panels, viewport camera state and restored shortcuts.

[Project integration guide](docs/project-integration.md)

### 5. Play, debug and build the game

- [x] Launch a project game process with a snapshot of the active document, the project's loaders
  and gameplay plugins. Give the game ownership of its camera, input and simulation clock. A
  separate process lets the developer stop or recover a crashed game while the editor retains
  its scene, selection and history.
- [x] Wire Play and Stop first. Add Pause and single-step through a small session protocol once the
  runner can acknowledge state changes. Feed build errors, logs and exit status into Console.
  Give Resources and Systems a read-only view first, with a visible distinction between the
  editor world and a connected game session.
- [x] Add a build profile and target selector around Cargo. Package the selected scene and required
  assets with the game executable, including any project asset-source mapping used in saved
  references. Exercise the packaged game from outside the checkout.

- [x] **Acceptance check.** Change the sample turret's spin speed, play the unsaved scene, pause and
  step it, then stop. The authored transform and undo history survive. Build the saved scene and
  launch the result from a clean directory with its textures and linked models present.

**Verified.** The sample game ran with the unsaved turret speed. Pause and Step were
acknowledged, and Stop preserved the editor selection and authored transform. Undo restored
the original speed. The Linux Dev package rendered the saved scene, checker texture and linked
dragon from a clean working directory.

[Project integration and game builds](docs/project-integration.md)

### 6. Support extensions and more kinds of games

- [x] Expose registrations for panels, commands, field editors, asset previews and viewport tools
  through Rust plugins compiled into the project host. Exercise each registration with a built-in
  tool before exposing it as public API. Document registration order, stable IDs, shortcut
  conflicts and the supported editor/Bevy version pairing.
- [x] Extend scene ownership to cover authored entities without a `Transform` and game UI containing
  `Node`. Distinguish game content from editor UI in selection, serialization, picking and
  play snapshots. Edit game UI and sprites through the Scene Tree and reflected Inspector. This
  establishes scene ownership for dedicated 2D sprite, tilemap and UI layout tools.
- [x] Use the extension points for specialized editors. Start with material preview and audio
  audition in Assets, then add transform clip playback and keyframe editing. Physics plugins
  can contribute collider overlays and diagnostics using viewport tools and dock panels.

- [x] **Acceptance check.** A project plugin adds a dockable panel and a custom inspector for a
  game component through registration alone. A scene containing game UI and sprites round-trips,
  runs in the game and opens again with its custom panel restored.

**Verified.** The sample host restored Sample Tools and used its custom Health editor to change
50 HP to 100 HP. A desktop probe saved the edit, undid it, and saved 50 HP again. The game rendered
the saved HUD and sprite with its authored 2D camera. The reopened editor showed the scene in the
Scene Tree and restored the Sample Tools tab. Headless tests exercise the same scene round trip,
generated sprite render data, UI camera references, command undo, dock restoration and clip sampling.

[Editor extensions and game UI](docs/project-integration.md#editor-extensions)

## Architectural decisions that span milestones

| Decision | Implementation direction and reason |
| --- | --- |
| Keep ECS as the editable model | Panels read the active Bevy world. Keep widget focus, expansion and hover in UI state. The document layer owns root order, so a headless save or undo can use it without a hierarchy panel. |
| Give scene mutations one owner | UI observers translate input into edit requests. The document layer validates and applies them, records inverses and advances the revision. Refresh the inspector, tree and outlines after edits commit. Camera navigation, panel docking and game simulation have separate lifetimes from scene history. |
| Preserve the scene format and its boundaries | Keep Bevy RON scenes readable by the game. Use the type registry for reflected data and source-qualified handles for assets. Specify migration and round-trip behavior before persisting new identities or overrides. Preserve existing files and report unsupported data before a save can discard it. |
| Register tools behind the existing shell | Keep the dock model independent of Bevy UI nodes and retain the existing panel-content lifetime. Convert fixed `PanelKind` cases to registrations as callers appear. Keep editor behavior in the editor crate, generic Feathers or engine improvements in the pinned Bevy fork, and reusable SVG rendering in its existing crate. |
| Keep long-running work off the UI thread | Follow the asset catalog's background-task pattern for imports and scene dependency reads. Return results to the main world with the originating project, document and revision so a late result cannot overwrite a newer edit. |

## Release checks

- Exercise document and command semantics headlessly. Extend the existing scene round-trip, tab
  isolation, recursion, camera and dock tests with edit/undo/redo, failed-save recovery and old
  scene fixtures. Run `cargo test` and `cargo clippy --workspace --all-targets`.
- Use `cargo run -p sample_project -- --editor` for project data, `inspector_fields` for field
  coverage and `large_scene` for hierarchy and selection responsiveness. Record frame times and
  asset scan latency on a repeatable fixture before setting performance targets.
- Check focus, keyboard-only editing, display scaling and panel movement in the running editor.
  Capture representative layouts with `BEVY_EDITOR_SCREENSHOT`. Smoke-test the editor's
  `cargo build --release --no-default-features` build and the sample game's runtime mode on each
  supported desktop platform.
