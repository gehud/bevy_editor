# Releases and supported versions

## What a version number means

The editor follows [semantic versioning](https://semver.org).

- **Files:** scenes, asset files and `bevy-editor.ron` of any 1.x version open in every later 1.x version.
  An older version may not open files of a newer one, and says so. Before 1.0, a release that cannot read
  older files says so in the [changelog](../CHANGELOG.md).
- **Extensions:** see [Versions](extensions.md#versions).
- **The start screen, menus and shortcuts** can change in any version.

## Bevy versions

One version of the editor supports one version of Bevy, because a game and the editor share the same Bevy.
The editor uses a fork with fixes that Bevy does not have yet. It stays compatible with plugins for that
version of Bevy.

| Editor | Bevy | Supported |
| --- | --- | --- |
| Not released yet | 0.20 | Yes |

- After a new version of Bevy, the next minor version of the editor moves to it. Before 1.0, that is the
  only supported version.
- From 1.0 on, the previous version of the editor gets fixes for lost data and crashes for three more
  months, so that games can wait for their plugins.
- Rust: the stable version at the time of the release.

## Make a release

1. Check that CI passes on `dev`, and that the benchmark limits were not raised without a reason.
2. Try the release by hand on Linux, Windows and macOS: follow [Your first game](first-game.md) to the end.
3. Set the version in `Cargo.toml` of the editor and of the runtime, and run `cargo check` to update
   `Cargo.lock`.
4. In `CHANGELOG.md`, rename **Unreleased** to the version and the date. Update the table above.
5. If a file format changed, add a folder with files of the new version to
   `crates/bevy_editor_runtime/tests/files`. If the API for extensions grew, add a test like
   `tests/extension_api_0_1.rs`.
6. Commit, and push a tag such as `v0.8.0`. The workflow **Release** checks that the tag, the version and the
   changelog match, builds the editor for each platform, signs the files and publishes them.

## Check a download

Each file is signed with [Sigstore](https://www.sigstore.dev) by GitHub. The signature proves that this
repository's workflow built the file from a public commit:

```sh
gh attestation verify bevy-editor-linux-x86_64.tar.gz --repo gehud/bevy_editor
```

The programs do not have a certificate of Microsoft or Apple yet, so Windows and macOS warn at the first
start. On macOS, allow it in **System Settings → Privacy & Security**.
