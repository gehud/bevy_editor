# Bevy Editor

A scene editor for games made with [Bevy](https://bevy.org), built with Bevy's own UI.

![The editor with the sample project open](examples/sample_project/tests/editor.png)

It is an independent project, not the official editor planned by the Bevy team, and it is at an
early stage. Keep your scenes under version control.

## What it does

- Edits 3D scenes in `.bsn` files that `bsn!` can include, with undo, crash recovery and several scenes open.
- Shows and edits any reflected component, including the ones from your game.
- Imports files and folders, and updates references when you move or rename assets.
- Shows where an asset is used, and which assets are unused or missing.
- Creates and edits materials with a live preview, and files for your game's own asset types.
- Animates any field with clips on a timeline, and characters with a graph of states and blends.
- Reuses scenes inside other scenes, with overrides for each instance.
- Runs the game in its own process with **Play**.
- Creates projects from templates, and exports them for players, with assets as files, in a pack or in the
  program.
- Shows changed files from Git, and merges scenes that two branches changed.
- Can be extended with your own panels, commands, component editors and viewport tools.

[ROADMAP.md](ROADMAP.md) lists what is finished and what is missing.

## Make a game

You need the current stable Rust toolchain. On Linux you also need
[Bevy's system packages](https://github.com/bevyengine/bevy/blob/main/docs/linux_dependencies.md).
On Windows, run `rustup component add llvm-tools` first. The first build of the editor, of a project
and of an exported game compile Bevy, which takes several minutes each.

1. Get the editor and start it:

   ```sh
   git clone --recurse-submodules https://github.com/gehud/bevy_editor.git
   cd bevy_editor
   cargo run
   ```

   If you cloned without submodules, run `git submodule update --init`.

2. Choose a template, a name and a location, and click **Create Project**. The editor builds the
   project and opens it.
3. Press **F5** to play. In the 3D template, W, A, S and D move the player. The code is in
   `src/game.rs`. After changing it, press **Ctrl+B** to build it and to continue in the editor.
4. Click **Project → Export Game…**. The zip file for your platform goes into the project's `export`
   folder.

[Your first game](docs/first-game.md) is a tutorial, and [Use the editor](docs/manual.md) is the manual.
To use the editor with a game that you already have, read
[Integrate a game project](docs/project-integration.md).

To look at a larger project, open the sample:

```sh
cargo run -p sample_project -- --editor
```

The editor can be extended with Bevy plugins, see [Extend the editor](docs/extensions.md).

## Platforms

| Platform | State |
| --- | --- |
| Linux | Developed and tested here, on Wayland |
| Windows, macOS | Tests pass in CI, not yet tried by hand |

## Develop

```sh
cargo test --workspace
cargo clippy --workspace --all-targets
cargo fmt -p bevy_editor -p bevy_editor_runtime -p bevy_ui_svg -p sample_project
```

A further test compares the editor window with the picture above. It needs a display:

```sh
cargo test -p sample_project --test editor_screenshot -- --ignored
```

## License

Licensed under either the [Apache License 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT),
at your option. [CREDITS.md](CREDITS.md) lists work by others.

Unless you state otherwise, any contribution you submit for inclusion is licensed under both, without
additional terms.
