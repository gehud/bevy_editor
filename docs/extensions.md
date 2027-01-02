# Extend the editor

An extension is a Bevy plugin that uses `bevy_editor::extensions`. It can be part of a game, or a crate
that several games use. This page explains what extensions can add. The API documentation has the
details: `cargo doc -p bevy_editor --no-deps --open`.

[examples/physics_project](../examples/physics_project) is a complete example. It extends the editor for
[Avian](https://github.com/avianphysics/avian), and its game also uses
[bevy_enhanced_input](https://github.com/simgine/bevy_enhanced_input).

## Start

Add the plugin to the editor plugin of the project, which is the third argument of `bevy_editor::run`:

```rust
use bevy::prelude::*;
use bevy_editor::extensions::*;

pub struct EditorPlugin;

impl Plugin for EditorPlugin {
    fn build(&self, app: &mut App) {
        app.register_menu_command("my-game.add-lamp", "Entity", "Add Lamp", |world| {
            let lamp = (Name::new("Lamp"), PointLight::default(), Transform::default());
            if let Err(error) = spawn_scene_entity(world, None, lamp) {
                warn!("{error}");
            }
        })
        .place_editor_command("my-game.add-lamp", CommandPlace::SceneMenu);
    }
}
```

Register everything while the plugin builds. IDs start with the name of the extension and stay the
same between its versions, because the editor stores them for shortcuts and dock positions. If two
registrations have the same ID or type, the first one wins. Only previews can have several for a type.

## What an extension can add

| Method | Adds |
| --- | --- |
| `register_menu_command` | A command in a title bar menu, which can be a new one. It is also in the command palette, and the user can give it a shortcut. |
| `register_editor_command` | A command that is only in the command palette. Its default shortcut is Ctrl+Alt (Cmd+Alt on macOS) and a key. |
| `place_editor_command` | A command in a right-click menu or in the tool bar of the viewports. |
| `register_editor_panel` | A dock panel, opened with the **+** of a dock. |
| `register_value_editor` | The controls of a type, wherever a value of it is shown: in components, asset files, lists and maps, also for several selected entities. |
| `register_field_editor` | The whole content of a component in the Inspector, for a single selected entity. |
| `register_preview` | A preview at the bottom of the Inspector, for an asset type or for objects with a component. |
| `register_asset_preview` | The same for an asset type, if a function that returns a scene is enough. |
| `register_importer` | An importer for files that Bevy cannot load. It turns them into files of the project. |
| `register_settings_page` | A section in **Project Settings**. |
| `register_viewport_tool` | UI over the viewports. Use `viewport_ray` to find what is under the pointer. |

To draw in the viewports, use Bevy's `Gizmos` in an ordinary system.

## Previews

The pane at the bottom of the Inspector shows the selected asset or object. Implement `InspectorPreview`
to fill it. Only `content` is required:

```rust
struct WeaponPreview;

impl InspectorPreview for WeaponPreview {
    fn content(&self, world: &World, target: &PreviewTarget) -> Box<dyn Scene> {
        let text = match target {
            PreviewTarget::Asset(path) => format!("The file {path}"),
            PreviewTarget::Entity(entity) => format!("The object {entity}"),
            _ => String::new(),
        };
        Box::new(bsn! { Node {} Text::new(text) })
    }
}

app.register_preview::<WeaponStats>(WeaponPreview) // an asset type
    .register_preview::<Weapon>(WeaponPreview); // a component
```

| Method | Does |
| --- | --- |
| `content` | Makes the preview. It is centered, and can fill the pane. |
| `controls` | Makes buttons for the title bar. |
| `title` | The text in the title bar. The default is the name of the asset or the object. |
| `info` | A line of text over the bottom of the preview. |
| `is_available` | Whether there is something to show. |

The content stays until another object is selected or the file is imported again, so systems and
observers can animate it. Call `refresh_preview` to make it again. If a type has several previews, the
user chooses one in the title bar. Those of extensions come before the editor's own.
`examples/sample_project/src/editor.rs` has a preview that draws a chart.

## Change the scene

Changes to components with ordinary systems are shown, but are not saved reliably and cannot be undone.
Use these functions instead. Each call is one undo step.

| Function | Does |
| --- | --- |
| `edit_scene_field` | Sets a field or a whole component. |
| `set_scene_component`, `remove_scene_component` | Add, replace or remove a component. |
| `spawn_scene_entity`, `delete_scene_entities`, `move_scene_entities` | Change the tree of objects. |
| `one_undo_step` | Makes several of these calls one step, and takes them back if there is an error. |

`Selection` in `bevy_editor::editing` is a resource with the selected entities. Mark entities that belong
to your tool and have a `Transform` with `EditorOnly`, so that they are not part of the scene.

## Settings

`extension_settings` and `set_extension_settings` read and write a value for an ID. It is stored in the
project's `bevy-editor.ron`, so the whole team shares it, and an exported game contains it. The game reads
it from the `ProjectSettings` resource:

```rust
let settings = app.world().resource::<ProjectSettings>();
let physics: Option<PhysicsSettings> = settings.extension("physics-example")?;
```

## Use plugins from crates.io

Plugins have to use the editor's version of Bevy. Add a `[patch.crates-io]` entry for `bevy`, and for each
part of Bevy that a plugin depends on. `cargo tree -d` lists the parts that are still there twice.
`bevy_editor add` writes these entries for the plugins a game already has.

Register the components of a plugin in the shared plugin, so that the editor can show and save them. Add
the plugin itself only to the runtime plugin if it changes the scene, as physics does. Otherwise the
editor would save those changes.

## Errors

If a command, a control, an importer or the content of a panel panics, the editor reports it in the
Console and goes on. A panic in a system or an observer closes the editor. It stores the unsaved scenes
first, and offers to recover them at the next start. This needs `panic = "unwind"`, which is the default.

## Versions

The editor follows [semantic versioning](https://doc.rust-lang.org/cargo/reference/semver.html). This is what
it means for extensions:

- The stable API is `bevy_editor::extensions`, `bevy_editor::editing`, `bevy_editor::run`, and the
  `ProjectSettings::extension` method of the runtime. Anything else can change in any version.
- Before 1.0, an extension for 0.8 works with every 0.8.x, and may need changes for 0.9. From 1.0 on, an
  extension for 1.0 works with every 1.x that uses the same version of Bevy.
- A new version of Bevy with breaking changes is also a breaking change of the editor.
- What is replaced is deprecated first, for at least one version, except if Bevy forces the change.

Tests compile extensions that use the whole API: `tests/extension_api_0_1.rs` and
`tests/extension_previews.rs`. They stay as they are until the next version that may break extensions.
