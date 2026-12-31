# Changelog

Changes that matter to people who make games or extensions with the editor. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/). [docs/releases.md](docs/releases.md) explains the
version numbers.

## [Unreleased]

The first release. It needs Bevy 0.20 from the editor's fork.

### Added

- A start screen that creates projects from templates, and `bevy_editor add` for existing games.
- Editing of 3D, 2D and UI scenes, with undo, linked scenes and overrides.
- Assets: import, materials, asset files for your own types, clips and animators.
- Play, pause, step and inspect the game in its own process.
- Export of games for Linux, Windows and macOS.
- Changed files from Git, and merging of scenes.
- Scenes are `.bsn` files that `bsn!` can include.
- A store for each asset folder: exported games have its assets as files, in a pack or in the program.
- An API for extensions, with an example for Avian and bevy_enhanced_input.
- `bevy_editor upgrade` for projects with file names from before the first release, such as `.scn.ron`.
- Use without a mouse, and names for screen readers.
