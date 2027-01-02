# Integrate a game project with Bevy Editor

A project is one binary that can start either the editor or the game. From the sample project:

```sh
cargo run -p sample_project -- --editor   # editor on the sample project
cargo run -p sample_project               # the game alone
```

The editor's **Play** button starts the same executable without `--editor`.

## Create a project

`cargo run` in this repository opens the start screen, which creates projects from templates and
lists the ones you opened before. The same works without a window:

```sh
bevy_editor new my-game --template 3d   # or 2d, or empty
bevy_editor open my-game
```

From a clone of this repository, write `cargo run --` instead of `bevy_editor`. In an open project,
**File → Projects…** opens the start screen.

A new project gets the editor and Bevy from the place where your editor was built from: a clone, or a
commit on GitHub if you downloaded it. Everybody on a team needs the same, so change `path` to `git`
and `rev` in `Cargo.toml` before you share a project that was made with a clone:

```toml
bevy = { git = "https://github.com/gehud/bevy_editor", rev = "<commit>" }
```

## Add the editor to an existing game

The game has to use Bevy 0.20. Commit your work, then run:

```sh
bevy_editor add path/to/game
```

This changes `Cargo.toml`, and creates `bevy-editor.ron` ([shared settings](#shared-settings)) and an
empty startup scene if they are missing. It then prints the code for `src/main.rs`, which the next
section explains. In detail, the manifest gets:

- `bevy_editor_runtime`, which loads scenes and runs the game. The game always needs it.
- `bevy_editor`, the editor. It is optional, so an exported game does not contain it.
- `bevy` from the editor's fork, with the features you had.
- `[patch.crates-io]` entries, if plugins from crates.io use Bevy. Everything has to use the same Bevy.
  If the game is part of a workspace, the command prints them, because they belong into the manifest
  of the workspace.

These settings are optional, and make development faster:

```toml
[features]
dev = ["bevy/dynamic_linking"]

# Without this, scenes are slow in development builds.
[profile.dev.package."*"]
opt-level = 3
```

## Entry point and the three plugins

Split the project's registrations into three plugins. Plain functions that take `&mut App` work too.

| Plugin | Role |
| --- | --- |
| **Shared** | Reflected components, custom asset loaders and asset file types used in both modes. |
| **Editor** | Editor extensions: dock panels, field editors, commands and viewport tools. Only added in editor mode. |
| **Runtime** | Simulation, input and the game camera. Only added in runtime mode. |

```rust
use bevy::prelude::*;
use sample_project::{SampleRuntime, SampleShared};

const PROJECT: &str = env!("CARGO_MANIFEST_DIR");

#[cfg(feature = "editor")]
fn main() -> AppExit {
    // Starts the editor with `--editor`, and the game without it.
    bevy_editor::run(PROJECT, SampleShared, sample_project::SampleEditor, SampleRuntime)
}

#[cfg(not(feature = "editor"))]
fn main() -> AppExit {
    bevy_editor_runtime::run(PROJECT, SampleShared, SampleRuntime)
}
```

See the [sample binary](../examples/sample_project/src/main.rs),
[shared registrations](../examples/sample_project/src/scene.rs),
[editor plugin](../examples/sample_project/src/editor.rs) and
[runtime plugin](../examples/sample_project/src/lib.rs).

`run` discovers the modes in this order:

- **Editor:** `EditorPlugin` (Bevy's default plugins, window and editor UI), then shared, then
  editor. The editor framework must come first so project plugins can register into the default
  schedules.
- **Runtime:** `bevy_editor_runtime::configure_game` (default plugins, asset sources and startup scene),
  then shared, then runtime.

Call `bevy_editor::editor_mode()` if the project needs the branch for anything else.

A component saved in a scene needs `Reflect` and `#[reflect(Component)]`. Keep its reflected type
path stable when splitting modules or moving types between crates.

## Shared settings

Check `bevy-editor.ron` into the game project alongside its Cargo manifest. The sample's
[settings](../examples/sample_project/bevy-editor.ron) show the format. The editor and the game
read:

| Setting | Purpose |
| --- | --- |
| `version` | Settings format version, currently `1`. |
| `asset_roots` | The asset folders, by the name that asset paths start with. `project` is required, and is also where paths without a name lead. Each can have a [store](#how-the-game-stores-its-assets). |
| `startup_scene` | Project-relative scene that the game loads in runtime mode. It is also the scene **Play** runs. |
| `launch_arguments` | Optional list of arguments that the editor starts the game with. |
| `game_instances` | How many games **Play** starts at once, 1 to 8. |
| `build_command` | The program and arguments of **Build and Restart**, see [below](#change-rust-code). |
| `export` | What an [exported game](#export-the-game) contains: `name`, `all_assets` and `include`. |
| `mipmaps` | `true` makes smaller versions of 8-bit textures when they load, so that distant surfaces do not flicker. Off by default. Files that contain mipmaps, such as KTX2, keep their own. |
| `process_assets` | `false` turns off [asset processing](#process-assets). On by default. |
| `update_references` | What changes when you move or rename assets in the editor: `assets`, `shaders` and `code`. All are `true` by default. |

Change them in **Project → Project Settings**. Asset roots, the startup scene, mipmaps and
asset processing take effect when the project reopens. The other settings apply to the next Play.

The `project` folder is also Bevy's default asset source, in the editor and in the game. Code can
load `"textures/a.png"` or `"project://textures/a.png"`. The editor saves the second form.

## Change Rust code

**Project → Build and Restart** compiles the project, with Cargo's output in the Console. If that
succeeds, the editor restarts with the same scenes, unsaved edits and selection. It runs
`cargo build` for the running program. If your project needs another command, for example for
certain features, set the **Build command** in **Project Settings**, such as
`cargo build --bin my_game --features editor`.

On Windows, a running program cannot be overwritten. The editor renames its own program file for the
build and deletes the old file at the next one.

A component that the program cannot read, because it was renamed, removed or changed, stays in the
scene file unchanged. The Inspector lists it under **MissingComponents**. After renaming a component
or one of its fields, register the former names in the shared plugin:

```rust
use bevy_editor_runtime::SceneCompatibilityExt;

app.register_former_name::<Vitality>("my_game::Health")
    .register_former_field::<Vitality>("hp", "current");
```

Scenes switch to the new names when they are saved.

**Project → Check All Scenes** lists every component that cannot be read and every asset that does
not exist. The same check runs without a window, and fails if it finds problems:

```sh
cargo run -- --check-scenes
```

## Export the game

**Project → Export Game…** builds the game without the editor and packs it, with the assets it uses,
into a zip file in the project's `export` folder. A build server does the same with:

```sh
cargo run -- --export            # into the folder `export`
cargo run -- --export dist       # into another folder
cargo run -- --export --no-zip   # only the folder, without a zip file
```

The export contains the startup scene and everything it refers to, directly or through other scenes,
materials, models and asset files. It also contains the assets whose path, or whose folder, is in the
Rust code. It lists the files that it leaves out. If your code puts paths together, such as
`format!("levels/{number}.bsn")`, add the folder to the list under **Project Settings → Export**,
or turn on **Export all assets**.

The export contains the results of [processed assets](#process-assets) in place of the original files, and
stops if one cannot be processed. It also stores the textures of materials and models in the BC7 format,
which loads faster and takes a quarter of the memory. Their paths stay the same, and the project keeps the
original images. The game needs Bevy's `ktx2` feature, which is on by default. Textures stay as they are if
anything else uses them, or if their size is not a multiple of 4. **Compress for graphics cards** in the
import settings of a texture chooses **Always** or **Never** instead.

### How the game stores its assets

Each [asset folder](#shared-settings) has its own store, under **Project Settings → Assets**. The paths in
scenes and code stay the same.

| Store | What players get | Good for |
| --- | --- | --- |
| Files | The folder, next to the program | Looking into the result, and assets that players may change |
| Pack | `assets.pak` next to the program, with the assets of all such folders | Most games: quick to copy |
| Embedded | Nothing but the program | A loading screen, small games and tools. Every change needs a new export. |

In `bevy-editor.ron`, a folder with files is only a path:

```ron
asset_roots: {
    "project": (path: "assets", store: Packed),
    "intro": (path: "intro", store: Embedded),
    "music": "music",
},
```

If one asset folder is inside another, the store of the inner one counts for its files. If all folders are
embedded, players get one file: the program. The stores only matter for **Export Game**. The editor, and
a game that you start with Cargo, read all assets from the folders of the project.

The game reads every file with the extension `.pak` next to the program (on macOS, in the app's
`Resources` folder). If two packs have a file with the same path, the pack with the last name in the
alphabet wins. So you can publish a patch or an extension as a second pack, such as `patch.pak`. Packs come
before embedded assets, and those before files.

- A pack is not encrypted and not compressed. The zip file of the export is compressed.
- Up to 1 GB can be embedded.
- Code that opens files with `std::fs` finds neither packed nor embedded assets. Use the `AssetServer`,
  or put those files into a folder with the store **Files**.
- Assets that your own code embeds with `embedded_asset!` work as in every Bevy app. They have paths that
  start with `embedded://`. The Assets panel shows them, but they cannot be changed there.

### Build settings

The build uses the `release` profile. For other settings, define a profile named `export`:

```toml
[profile.export]
inherits = "release"
lto = "thin"
```

Without this profile, the program also contains no symbols, which makes it smaller. At the end, the
export checks that the packed game has every asset that its scenes refer to.

- **Linux:** the game needs a C library that is at least as new as the one of the system that built it.
- **macOS:** the result is an app that is not signed. Players have to allow it in the system settings.
- **Other platforms:** `--target x86_64-pc-windows-msvc` passes a target to Cargo. It has to be
  installed, with a linker for it. Building on the platform itself, such as with GitHub Actions, is
  easier. Web and mobile are not supported yet.

## Work with Git

**View → Show Changed Files** lists what changed since the last commit. Click a scene to open it.

If two branches changed a scene, Git cannot combine them reliably, and the scene is listed as a
conflict. Click it to let the editor merge it. The editor compares objects, components and fields, so
only a field that both branches changed needs a decision, which you make once for all of them. New
objects of the other branch get new IDs if both branches used the same ones. Overrides of such objects
in other scenes then have to be made again.

## Play and inspect

**Play** (F5) launches `std::env::current_exe()` without `--editor`, so the game uses the runtime
branch of the same binary. It loads `startup_scene` from `bevy-editor.ron`. **Debug → Play This
Scene** (Ctrl+F5) loads the scene in the active tab instead. If the scene has unsaved changes, the
editor asks **Save**, **Play Without Saving** or **Cancel** first. The game runs in a separate
window, so a crash leaves the editor's documents, selection and undo history intact.

**Stop** (Shift+F5) asks the game to exit, and ends it after three seconds if it does not. A second
Stop ends it at once.

The **Game** panel (**Debug → Show Game**) shows the running game:

- **Pause** (F6) stops the game's time, `FixedUpdate` and `GameUpdate`. Systems in Bevy's `Update`
  still run, but see no time passing. **Step** (F10) runs one frame of 1/60 second. **Speed** changes
  how fast time passes.
- The list shows the game's entities, or its resources. Selecting an entity in the Scene Tree also
  selects it here.
- The components next to it are live. Type a new value and press Enter to change it in the game.
  Values are written in RON, so text needs quotes. Types need `Reflect` and
  `#[reflect(Component)]`.
- **Copy to Scene** gives the component in the open scene the values from the game, as one undo
  step. It works for entities saved in the scene itself, not for the contents of linked scenes. The
  last values stay after the game ends.

The **Console** shows the output of the game and of builds. Lines that name a source file, such as
panics, backtraces and compiler errors, open it in the first code editor found on the `PATH`. To
choose another one, set `BEVY_EDITOR_CODE_EDITOR` to a command such as
`code --goto {file}:{line}:{column}`.

With several games, each gets its number, counted from 0, in the environment variable
`BEVY_EDITOR_GAME_INSTANCE`. Pause, Step, Speed and Stop apply to all of them.

Resources and Systems list the names in the editor's own world until a game connects, then those of
the game.

Register variable-rate simulation in `bevy_editor_runtime::GameUpdate` from the runtime
plugin. You can also use Bevy's `FixedUpdate` for fixed-rate simulation. Gameplay systems should
live in the runtime plugin: shared systems added to `GameUpdate` are only executed when
`configure_game` installed the runtime schedule.

## Local workspace

The editor stores each checkout's dock layout, viewport cameras, saved scene tabs, active tab,
interface size and shortcuts under the OS user-state directory. On Linux the default is
`$XDG_STATE_HOME/bevy-editor` or `~/.local/state/bevy-editor`. On Windows it uses
`%LOCALAPPDATA%/bevy-editor`, and on macOS it uses `~/Library/Application Support/bevy-editor`.
Set `BEVY_EDITOR_STATE_DIR` to use a different directory.

**Help → Keyboard Shortcuts** shows the keys of every command and changes them. **View → Reset Dock
Layout** restores the default panel arrangement. **View → Larger Interface** and **Smaller Interface**
(Ctrl+= and Ctrl+-, or Cmd on macOS) scale the whole interface from 50% to 200%, on top of the
display's own scale. Ctrl+0 resets it.

## Editor extensions

Extensions add commands, panels, controls for your types, importers, settings and viewport tools. They
are Rust plugins in the project's editor plugin. [Extend the editor](extensions.md) explains them.

## Organize assets

These are the ways an asset can get into a game:

| Asset | Where it is | How to use it |
| --- | --- | --- |
| Imported | A file in the assets folder, with import settings in a `.meta` file next to it. | **+ → Import Files…** in the Assets panel |
| Processed | A file in the assets folder. The game loads what an [asset processor](#process-assets) makes from it. | A processor in the `.meta` file or for the file extension |
| Made in the editor | A `.bsn`, `.mat`, `.clip` or `.animator` file, or a file of your own type | **+** in the Assets panel, **File → Save** |
| Bundled, packed or embedded | Next to the exported program, in a pack, or in the program | The [store](#how-the-game-stores-its-assets) of the asset folder |
| Embedded by code | In every build of the program | `embedded_asset!` and `embedded://` paths |

### The Assets panel

The left column has the favorites, and a tree of the asset folders with their files. The folders have their
names from the project settings. The right column shows what is in the folder that you select. Drag the line
between the columns to make one of them wider. The menu of the panel's tab switches to **One Column**, which
is only the tree.

- **Select and open:** One click selects, and a double click opens. Ctrl+click and Shift+click select
  several files and folders. The round button on a model shows the assets in it.
- **Create:** **+** creates a folder, a scene or another asset in the open folder, or imports files. Type
  the name right away.
- **Move:** Drag files and folders onto a folder, also in another asset folder.
- **Make a scene:** Drag an object from the Scene Tree onto a folder. It becomes a linked scene there.
- **Delete:** Deleted files go to the trash of the system. If there is none for the drive, the editor asks
  before it deletes them permanently.
- **Size:** The slider at the bottom sets the size of the tiles. At its left end, the folder is a list.

The search looks in all asset folders. While you search, choose above the results where to look. `t:` and a
type finds assets of that type, such as `crate t:Material`. With several types, it finds assets of any of
them. The button next to the field lists the types, and the star saves the search as a favorite. To keep a
folder as a favorite, drag it onto **Favorites**.

`embedded` has the assets that code embeds, and is read-only. The eye button hides it.

These keys work while the panel has the focus:

| Action | Windows and Linux | macOS |
| --- | --- | --- |
| Open | Enter | Cmd+Down |
| Rename | F2 | Enter |
| Go to the parent folder | Backspace | Cmd+Up |
| Delete | Delete | Cmd+Delete |
| Delete without a question | Shift+Delete | |
| Duplicate | Ctrl+D | Cmd+D |
| Select all | Ctrl+A | Cmd+A |
| Search | Ctrl+F | Cmd+F |
| Show the selected asset in its folder | F | F |
| Switch the column | Tab | Tab |
| Move | Arrows, Home, End | Arrows, Home, End |
| Show or hide the assets in a file | Alt+Right, Alt+Left | Option+Right, Option+Left |

### Moved and renamed files

When you move or rename files, the editor also changes what refers to them: scenes, asset files,
glTF models, the startup scene, the imports of WESL shaders, and Rust code. It asks first if other files
change, and lists them. Files that scenes, assets or models still use cannot be deleted.

In Rust code, the editor changes strings that are the whole path of an asset with its asset folder,
such as `"project://textures/a.png"`. Build the game again afterwards. Some references are yours to
change, and the editor lists the lines and shaders:

- Paths without an asset folder (`"textures/a.png"`), paths of files (`include_bytes!`), names of moved
  folders, and strings with placeholders (`format!("project://levels/{name}.bsn")`).
- Imports that WESL cannot write for the new place. `super::` and `package::` do not lead from one asset
  folder to another, except to `project`.

To keep the references of one kind as they are, turn off the switch for it in **Project → Project
Settings**. Moves outside of the editor change no references.

**Find Uses** shows what refers to a file, also in shaders and code. **Project → Report Unused and Missing Assets** lists the
files nothing refers to, and the references to files that do not exist.

Changed files are loaded again when you save them, also from other programs. Shader errors appear in
the Console, with the editor's other warnings and errors.

## Process assets

Bevy's asset processors convert files before the game loads them, for example into a format that loads
faster. Register them in the shared plugin, with Bevy's own functions:

```rust
app.register_asset_processor(LoadTransformAndSave::<TextLoader, Shorten, TextSaver>::new(Shorten, TextSaver))
    .set_default_asset_processor::<LoadTransformAndSave<TextLoader, Shorten, TextSaver>>("story");
```

A default processor handles all files with an extension. For single files, name the processor in the
`.meta` file next to them:

```ron
(
    meta_format_version: "1.0",
    asset: Process(
        processor: "MyProcessor",
        settings: (),
    ),
)
```

The editor processes files when they change, and shows the results. **Play** waits until all are ready. A
game that you start without the editor processes them itself. Asset paths stay the same. If a file cannot be
processed, the Console shows why.

The results are in the folder `imported_assets` of the project. It ignores itself in Git, and you can delete
it while the editor is closed. All other files are read from the assets folder, without a copy.

- After changing the code of a processor, use **Project → Process Assets Again**. Bevy only notices changed
  files.
- The editor has its own processor for textures. **Compression → Always** in the import
  settings uses it, so you also see the compressed texture in the editor.
- The Inspector does not show the settings of other processors. Edit them in the `.meta` file.
- Only one program can process the assets of a project. If the game already runs when you open the editor,
  the editor says so in the Console, and shows the results that exist.
- A file whose result contains files that are not processed themselves is processed again at every start.
- The startup scene is always read directly. Do not process it.

`process_assets: false` in the settings turns all this off, also the compression in exports.

## Asset files

**+** in the Assets panel lists the asset types that have a file format: your own, Bevy's
`StandardMaterial` as **Material**, and `Shape`. Select a file to edit it in the Inspector. Every change is saved at once, and
undo works while the asset is shown.

To add a type of your own, register it in the shared plugin with a file extension:

```rust
use bevy::prelude::*;
use bevy_editor_runtime::AssetFileExt;

#[derive(Asset, Reflect, Default)]
pub struct WeaponStats {
    pub damage: f32,
    pub icon: Option<Handle<Image>>,
    pub upgrade: Option<Handle<WeaponStats>>,
}

app.register_asset_file::<WeaponStats>("weapon");
```

This replaces `init_asset`, `register_asset_reflect` and a loader. The extension cannot end with `.ron`.
The editor and the game can then load `sword.weapon` as `WeaponStats`, and components with a
`Handle<WeaponStats>` can choose it in the Inspector. Moving assets, **Find Uses** and `--check-scenes` know these files too. A type that is
only registered for reflection is listed without a file format, because reflection cannot load files.

A file holds the fields that differ from the type's `Default`. So a field that is not in the file
follows the default when you change it in the code. If you rename a field, use
`register_former_field`. A file with a field that the type does not have is not loaded, and the
Console shows why.

Textures are loaded as colors. For a texture that holds numbers, turn off **sRGB** in its import
settings.

## Materials

Materials are asset files with the extension `.mat`. Changes show in the viewports at once. To
start from a material of a model, select that material and use **New Asset from This…**.

Drag a material onto an object in a viewport or the Scene Tree to assign it. On a part of a model,
the model gets a `ModelMaterials` component, which replaces materials by the name they have in the
model file. The replacements stay when you export the model again, as long as the names do.

In a linked scene, an object's new material is saved as an override of the link. For a model in it,
the link gets the `ModelMaterials` component, which then applies to every model in that scene with a
material of that name.

A file looks like this:

```ron
// bevy_editor_material_version 1
(
    base_color_texture: Some(Path("project://textures/brick.png")),
    normal_map_texture: Some(Path("project://textures/brick-normal.png")),
    perceptual_roughness: 0.9,
)
```

Textures that hold numbers, such as normal maps, are loaded without sRGB conversion. If the same
image was loaded for a color first, Bevy keeps that version until the program restarts.

## Shapes

A `.shape` file is a basic shape with its sizes in meters: a cuboid, sphere, plane, cylinder, capsule,
cone or torus. It loads as a normal `Mesh`, so every `Mesh3d` can use it, and changes show in the
viewports at once.

```ron
// bevy_editor_asset_version 1
(
    form: Cylinder(radius:0.6,height:0.8),
)
```

Code loads it by its path, like any other asset:

```rust
let turret: Handle<Mesh> = server.load("project://meshes/turret.shape");
```

So simple meshes and materials need no fixed asset IDs in the code. For meshes that your code
computes, write an asset loader that makes the mesh from a small file, and register it in the shared
plugin. Scenes can also refer to an asset with a fixed ID (`uuid_handle!`) that the shared plugin adds
at startup, but the editor cannot edit it.

## Scene files

Scenes are `.bsn` files. `bsn!` can include them, with changes on top:

```rust
commands.queue_spawn_scene(bsn! {
    :"scenes/enemy.bsn"
    Name("Boss")
    Transform { scale: Vec3::splat(2.0) }
});
```

The entity becomes an instance of the file, like a linked scene in the editor. Everything in the file spawns
as its children, so changes in `bsn!` apply to the entity around them. Use `queue_spawn_scene`, which waits
until the file is loaded.

Bevy 0.20 has no text format for `.bsn` files yet. Until it has one, the editor writes the format of Bevy's
`DynamicWorld`, which is RON, and not the syntax of `bsn!`. Other programs that write `.bsn` files use
other formats, and the editor cannot open those.

### Projects with older file names

Earlier versions used names such as `main.scn.ron` and `gold.mat.ron`. Commit your project, then run:

```sh
bevy_editor upgrade path/to/the/project
```

This renames the files, and changes the paths in scenes, assets, `bevy-editor.ron` and Rust code. It lists
the lines of code that you have to change yourself.

## Linked scenes

Drag a scene or a model file into a viewport to place a link to it. It shows at the pointer, on the surface
or the ground below, and becomes part of the scene when you release the button. A model file stands for
its default scene. To use another one, open the file in the Assets panel and drag that scene. A link shows the contents of the file, and
follows its changes. Values that you edit inside a link belong to that link only. This works for glTF
models and for links inside links too, where the outermost scene wins. Lists, maps and enums are
overridden as a whole. Fields that refer to entities cannot be overridden.

The Scene Tree shows links and their contents in blue. A bar at the left edge marks everything that
differs from the file, and a green plus marks objects that you added. The arrow of a link opens its
scene. The Inspector marks changed components with the same bar, prints the names of changed fields in
bold, and gives added components a green plus. Its **Overrides** menu lists all differences of the link,
to apply them to the file or to revert them, one by one or all at once. Objects that you added stay in
your scene when you apply all, and are deleted when you revert all. Undo brings them back.

You can also add components to objects inside a link, remove components, and delete objects. The file
keeps them. Objects that you add to the link itself belong to your scene. Bevy fills a link again when
its file changes, so objects cannot be added to the parts inside it.

A variant is a scene that only has a link to another scene. Its overrides are the differences, and
everything else follows the base. Select a scene file in the Assets panel and use **Project → New Scene
Variant…**, or select a link that you have changed and use **Make Linked Scene…**. Variants can be based
on other variants.

**Entity → Make Linked Scene…** saves the selected objects as a scene file and puts a link in their
place. A single object is moved to the origin of the new scene. References between the objects and
the rest of the scene cannot reach across the file, except references to a single selected object,
which then refer to the link. The Console tells how many are affected.

**Entity → Unpack Linked Scene** replaces a link or a glTF model with ordinary objects that keep the
values it shows, including overrides. They no longer follow the file. Links inside it stay links.

## 2D scenes

Press **2** over a viewport, or choose **2D** in its view menu, to see the scene from the front as a
`Camera2d` does. Each viewport remembers its 3D and its 2D view. The right or middle mouse button moves
a 2D view, and scrolling zooms at the pointer. The frames show what the 2D cameras of the scene cover in
a window of 1280 by 720 pixels.

Drag an image from the Assets panel into a 2D view to make a sprite. Sprites, texts, 2D meshes and tiles
can be clicked and dragged directly. Transparent pixels of a sprite do not count. With snapping on,
objects move to multiples of the step in the toolbar, which the grid shows too. **]** and **[** move the
selected objects in front of or behind the next one, by changing their Z position.

### Sprite sheets and frame animation

Add a `SpriteSheet` component to a sprite or a UI image to show one frame of an image with several. Its
grid has columns, rows, a margin and a spacing. The **Tiles** panel shows the image. **Slice into pixels**
fills in the grid for frames of a common size, and a click chooses the frame. `SpriteAnimation` plays a
range of frames. Click the first one and Shift+click the last one. **View → Play Sprite Animations**
plays them in the editor. In a game they stand still while the editor pauses it, and game code can change
`frame`, `first`, `last` and `playing`.

### Tilemaps

**Add Entity → 2D → Tilemap** makes a `Tilemap`. Choose its image in the Inspector and slice it in the
Tiles panel. Then press **B**, pick a tile and paint in a 2D view. There are brushes to paint, erase, draw
rectangles, fill areas and pick a tile from the map. Each stroke is one step of undo, and Escape cancels
one. A scene file stores one line of text for each row, so changes to a map can be compared and merged.
Use one tilemap for each layer, with different Z positions. In game code, `Tilemap::cell_at`, `tile` and
`set_tile` answer what is at a place and change it.

## Sky, fog and post-processing

**Add Entity → Environment** adds an entity with a `SceneEnvironment` component. It gives every 3D
camera of the scene its sky, light from the sky, fog, exposure, tone mapping and bloom. The
viewports show the same. A camera keeps what it has itself, such as its own `Bloom`.

The sky is a color, an image or the air of the earth, which the directional lights color. An image
can be a panorama twice as wide as high, such as an `.hdr` file, a cube map, or six square images
below each other. A scene uses one environment. If it has several, only one of them applies.

## Game UI

**View → UI Canvas** opens the **UI** panel. It shows the UI of the scene as the game does on a screen of a
chosen size, with what the scene's camera sees behind it. The right or middle mouse button moves the view,
and scrolling zooms. **Add Entity → UI** adds screens, nodes, texts, images and buttons. An image can also be
dragged in from the Assets panel.

- Click a node to select it. Another click at the same place selects what is behind it.
- Drag a node to another place in its container or in another one. The line shows where it will go.
- **Free Position** takes a node out of the layout. It can then be dragged anywhere and snaps to its
  neighbors. Ctrl turns that off.
- Drag the handles to change the size. Sizes and positions keep their unit, such as percent.
- The buttons above the canvas arrange the children of a node in a row, a column or a grid.
- Double-click a text to type. Enter applies it, Shift+Enter starts a new line and Escape cancels.

An `ImageNode` or `Sprite` with the image mode **Sliced** keeps the corners of its image at any size. The
border says how wide they are.

`StateColors` makes a node a button with other colors while it is hovered, pressed or disabled. **Buttons**
above the canvas shows each state: of the selected buttons, or else of all. In game code, observe
`Activate` for clicks, and insert `InteractionDisabled` to disable a button. UI needs a camera. If a game
has several, Bevy uses the one with the highest order.

When spawning game UI directly into an editor app, attach `bevy_editor::editing::SceneContent` to each
authored entity. Use `EditorOnly` on extension-owned entities with transforms, such as preview meshes and
cameras.

## Animation

### Clips

A clip changes fields of components over time. It is a `.clip` file in the project's assets.
`ClipPlayer` plays it on an entity and on the entities inside it, which the clip finds by their names.

1. Select an object and open **View → Timeline**.
2. Click **Choose Animation…** for a new clip, a clip of the project or an animation of the model.
3. Turn on **Record** and move the playhead. Every change of the object, or of an object inside it, becomes
   a key. The scene itself stays as it is. **Add Key** (K) adds one without a change, and **Add Track…**
   lists every field that can be animated.

| In the Timeline | Does |
| --- | --- |
| Drag a key | Moves the selected keys. Ctrl turns off snapping, and Alt copies them. |
| Click, Shift+click, drag a box | Selects keys |
| Ctrl+C, Ctrl+V, Delete | Copies, pastes at the playhead or deletes keys, or deletes the chosen track |
| **Easing…** | Chooses how a value gets to the next key |
| **Curves** | Shows the chosen track as curves with keys and handles to drag |
| Wheel, Shift+wheel, middle button | Zooms, scrolls the tracks, moves the view |

An animation that comes with a model cannot be changed. **Edit as Clip…** makes a clip that plays it, and
that can have events and further tracks. **Cut Before** and **Cut After** remove the rest of it.
**Convert Transform Clip…** turns a `TransformClip` of earlier versions into a clip. Such components still
play in the game.

**Add Event…** marks a moment. The game observes it:

```rust,ignore
fn play_footsteps(event: On<ClipEvent>) {
    if event.name == "footstep" && event.weight > 0.5 {
        // `event.entity` plays the clip, and `event.value` is any further text.
    }
}
```

`weight` is below 1 while the clip blends with others.

### Animators

An animator chooses and blends the animations of a character. It is an `.animator` file, which
`AnimatorPlayer` plays. Select the character and open **View → Animator**.

- **States** show nothing, a clip, or a **blend** of several clips by a number, such as standing, walking and
  running by speed. The clips of a blend stay in step. The state with the green border is active first.
- **Transitions** start at the dot of a state. Drag it to another state, or drag the one of **Any State**.
  A transition happens when all its conditions are true and, if it waits for the end, when the
  animation has ended.
- **Parameters** are the numbers, flags and triggers that conditions and blends use. The game sets them.
- **Layers** cover the ones above them in the list. Give one **Animated Parts**, such as the bone of the
  chest, to wave while walking. A state without a motion shows the layers it covers.

Click a value to type it, or drag a number to the side. **Play** runs the animator in the viewports. Then the
values of the parameters are only for this preview, and the green line in each state shows how much of
it is visible.

```rust,ignore
fn animate(mut players: Query<(&mut AnimatorPlayer, &Velocity)>, keys: Res<ButtonInput<KeyCode>>) {
    for (mut player, velocity) in &mut players {
        player.set_number("speed", velocity.0.length());
        if keys.just_pressed(KeyCode::Space) {
            player.trigger("jump");
        }
    }
}
```

`AnimatorPlayback` on the same entity tells which state is active. The sample project's
`scenes/animation.bsn` has a door with a clip, and a fox with an animator and footsteps.

## Asset previews

The pane at the bottom of the Inspector shows images, models, meshes, scenes and materials, and plays
audio files that the project's Bevy loaders support. Materials can be shown on a sphere, a cube or a
plane. Your editor plugin can add previews for your own assets and components, see
[Previews](extensions.md#previews).
