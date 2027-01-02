# Changelog

Changes that matter to people who make games or extensions with the editor. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). [docs/releases.md](docs/releases.md) explains the
version numbers.

## [Unreleased]

The first release. It needs Bevy 0.20 from the editor's fork.

### Added

- A start screen that creates projects from templates, and `bevy_editor add` for existing games.
- Editing of 3D, 2D and UI scenes, with undo, linked scenes and overrides.
- Scenes and models show in the viewport while you drag them there from the Assets panel.
- Assets: import, materials, asset files for your own types, clips and animators.
- An Assets panel with one or two columns, search by name and type, favorites, and tiles of any size.
  Deleted files go to the trash of the system.
- An Inspector with a lock, a Debug mode, and a preview of assets that can be turned and resized.
  Extensions can add previews for their own assets and components.
- Play, pause, step and inspect the game in its own process.
- Export of games for Linux, Windows and macOS.
- Changed files from Git, and merging of scenes.
- Scenes are `.bsn` files that `bsn!` can include.
- A store for each asset folder: exported games have its assets as files, in a pack or in the program.
- Bevy's asset processors run in the editor, in the game and in exports. This is on by default.
  Textures can be compressed for graphics cards.
- An API for extensions, with an example for Avian and bevy_enhanced_input.
- Use without a mouse, and names for screen readers.
