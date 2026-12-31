# Physics example

A game that uses [Avian](https://github.com/avianphysics/avian) for physics and
[bevy_enhanced_input](https://github.com/simgine/bevy_enhanced_input) for input, with an editor
extension for both. Run these commands in this folder:

```sh
cargo run -- --editor
cargo run
```

W, A, S and D push the ball, and Space makes it jump.

- [src/game.rs](src/game.rs) registers the components of Avian for the editor, and starts the physics
  only in the game. Objects in the editor stay where you put them.
- [src/physics_editor.rs](src/physics_editor.rs) extends the editor: a command that makes objects solid,
  outlines of the colliders in the viewports, a slider for `Force` values, a settings page for the
  gravity, and an importer for levels in text files. Try it with
  [levels/first.level](levels/first.level): **Import…** in the Assets panel.
