# Sample project

A small Bevy game for testing the editor against a real project: its own reflected components
(`Spinner`, `Health`, `Unit` with a nested `Stats` struct and a `Team` enum), a hierarchy, and a
system that animates it.

The project is one binary with three plugins. The editor is an optional feature, so
`cargo build --release -p sample_project --no-default-features` builds only the game.

- `SampleShared` registers reflected types and the `.weapon` format for both modes
  (`src/scene.rs`).
- `SampleEditor` adds the **Sample Tools** panel and a custom `Health` editor (`src/editor.rs`).
- `SampleRuntime` hosts the simulation and the game camera (`src/lib.rs`).

- `cargo run -p sample_project` runs the game and loads `assets/scenes/main.bsn`.
- `cargo run -p sample_project -- --editor` opens the editor on this project.
- The editor's **Play** button runs the same binary without `--editor`.

In the editor, open the **Assets** pane to browse:

| Source | Files |
| --- | --- |
| **project**, the folder `assets` | `models/low-poly-dragon.gltf`, `models/fox.glb`, `animations/`, `textures/stone-checker.png` |
| **sample_project**, the folder `embedded` | `materials/`, `meshes/`, `textures/team-banner.png`, `audio/notification.ogg` |

`scenes/animation.bsn` shows animations: a door that opens with a clip, and a fox that stands, walks and
runs with an animator, with footsteps that raise dust. Credits for the fox are in
[CREDITS.md](../../CREDITS.md).

The materials and the simple meshes (`.shape` files) are made in the editor. They are in the program of an
exported game, like everything in `embedded`.

The dragon and both textures are used in the scene. The notification sound is included as an
audio sample and does not play automatically.
