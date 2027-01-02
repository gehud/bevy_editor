//! The editor's commands. Menus, shortcuts, right-click menus and the command palette all come
//! from this one list.

use bevy::{
    input_focus::InputFocus,
    prelude::*,
    reflect::enums::{DynamicEnum, DynamicVariant, Enum, VariantInfo},
    reflect::{FromReflect, Typed},
    text::EditableText,
};

use crate::{
    extensions::{Extensions, guard::attempt},
    scene_edit::{SceneClipboard, step_history},
    scene_file::{self, FileAction},
    ui::{self, Tool},
    workspace::Workspace,
};

/// A key with modifiers. `command` is Ctrl, or Cmd on macOS.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Chord {
    pub command: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: KeyCode,
}

const COMMAND_KEY: &str = if cfg!(target_os = "macos") {
    "Cmd"
} else {
    "Ctrl"
};

impl Chord {
    pub const fn key(key: KeyCode) -> Self {
        Self {
            command: false,
            shift: false,
            alt: false,
            key,
        }
    }

    pub const fn command(key: KeyCode) -> Self {
        Self {
            command: true,
            ..Self::key(key)
        }
    }

    pub const fn shift(self) -> Self {
        Self {
            shift: true,
            ..self
        }
    }

    pub const fn alt(self) -> Self {
        Self { alt: true, ..self }
    }

    /// The modifiers held now, with a key that was just pressed.
    pub fn pressed(keys: &ButtonInput<KeyCode>) -> Option<Self> {
        let key = *keys.get_just_pressed().find(|key| !is_modifier(**key))?;
        Some(Self::with_held(keys, key))
    }

    /// A key with the modifiers held now.
    pub fn with_held(keys: &ButtonInput<KeyCode>, key: KeyCode) -> Self {
        let command = if cfg!(target_os = "macos") {
            [KeyCode::SuperLeft, KeyCode::SuperRight]
        } else {
            [KeyCode::ControlLeft, KeyCode::ControlRight]
        };
        Self {
            command: keys.any_pressed(command),
            shift: keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]),
            alt: keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]),
            key,
        }
    }

    /// The form stored in the workspace file, such as `Command+Shift+KeyS`.
    pub fn store(&self) -> String {
        self.join("Command", self.key.variant_name())
    }

    pub fn parse(text: &str) -> Option<Self> {
        let mut parts: Vec<_> = text.split('+').collect();
        let name = parts.pop()?;
        let info = KeyCode::type_info().as_enum().ok()?;
        if !matches!(info.variant(name), Some(VariantInfo::Unit(_))) {
            return None;
        }
        let key = KeyCode::from_reflect(&DynamicEnum::new(name.to_owned(), DynamicVariant::Unit))?;
        let mut chord = Self::key(key);
        for part in parts {
            match part {
                "Command" => chord.command = true,
                "Shift" => chord.shift = true,
                "Alt" => chord.alt = true,
                _ => return None,
            }
        }
        Some(chord)
    }

    fn join(&self, command: &str, key: &str) -> String {
        [
            (self.command, command),
            (self.shift, "Shift"),
            (self.alt, "Alt"),
            (true, key),
        ]
        .into_iter()
        .filter_map(|(used, name)| used.then_some(name))
        .collect::<Vec<_>>()
        .join("+")
    }
}

impl std::fmt::Display for Chord {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = self.key.variant_name();
        let name = name
            .strip_prefix("Key")
            .or_else(|| name.strip_prefix("Digit"))
            .unwrap_or(name);
        let name = match name {
            "Equal" => "=",
            "Minus" => "-",
            "BracketLeft" => "[",
            "BracketRight" => "]",
            name => name,
        };
        formatter.write_str(&self.join(COMMAND_KEY, name))
    }
}

fn is_modifier(key: KeyCode) -> bool {
    use KeyCode::*;
    matches!(
        key,
        ControlLeft
            | ControlRight
            | ShiftLeft
            | ShiftRight
            | AltLeft
            | AltRight
            | SuperLeft
            | SuperRight
    )
}

#[derive(Clone)]
pub(crate) struct EditorCommand {
    pub id: &'static str,
    pub title: String,
    /// The title bar menu that lists the command.
    pub menu: Option<&'static str>,
    pub default: Option<Chord>,
    /// Works while a text field has focus. The text is applied first.
    pub while_typing: bool,
    pub run: fn(&mut World),
}

impl EditorCommand {
    pub fn chord(&self, workspace: &Workspace) -> Option<Chord> {
        match workspace.bindings.get(self.id) {
            Some(binding) => Chord::parse(binding),
            None => self.default,
        }
    }
}

/// Makes a title from the last part of an ID: `my-game.reset-level` becomes `Reset level`.
pub(crate) fn title_from_id(id: &str) -> String {
    let name = id.rsplit('.').next().unwrap_or(id).replace('-', " ");
    let mut chars = name.chars();
    chars.next().map_or_else(String::new, |first| {
        first.to_uppercase().chain(chars).collect()
    })
}

pub(crate) fn register(extensions: &mut Extensions) {
    use KeyCode::*;
    type Run = fn(&mut World);
    let command = Chord::command;
    let key = Chord::key;
    let list: [(&str, &'static str, &str, Option<Chord>, Run); 84] = [
        (
            "File",
            "bevy.new-scene",
            "New Scene",
            Some(command(KeyN)),
            |world| FileAction::New.run(world),
        ),
        (
            "File",
            "bevy.open-scene",
            "Open Scene…",
            Some(command(KeyO)),
            |world| FileAction::Open.run(world),
        ),
        (
            "File",
            "bevy.save-scene",
            "Save Scene",
            Some(command(KeyS)),
            |world| FileAction::Save.run(world),
        ),
        (
            "File",
            "bevy.save-scene-as",
            "Save Scene As…",
            Some(command(KeyS).shift()),
            |world| FileAction::SaveAs.run(world),
        ),
        (
            "File",
            "bevy.close-scene",
            "Close Scene",
            Some(command(KeyW)),
            scene_file::close_active_tab,
        ),
        (
            "File",
            "bevy.next-scene",
            "Next Scene",
            Some(command(Tab)),
            scene_file::select_next_tab,
        ),
        (
            "File",
            "bevy.recover-scene",
            "Recover Scene…",
            None,
            |world| FileAction::Recover.run(world),
        ),
        (
            "File",
            "bevy.projects",
            "Projects…",
            None,
            crate::start::show_projects,
        ),
        ("Edit", "bevy.undo", "Undo", Some(command(KeyZ)), |world| {
            step_history(world, false)
        }),
        (
            "Edit",
            "bevy.redo",
            "Redo",
            Some(command(KeyZ).shift()),
            |world| step_history(world, true),
        ),
        ("Edit", "bevy.cut", "Cut", Some(command(KeyX)), |world| {
            if ui::copy_keys(world) {
                ui::delete_keys(world);
            } else {
                SceneClipboard::copy(world);
                ui::delete_selection(world);
            }
        }),
        ("Edit", "bevy.copy", "Copy", Some(command(KeyC)), |world| {
            if !ui::copy_keys(world) {
                SceneClipboard::copy(world);
            }
        }),
        (
            "Edit",
            "bevy.paste",
            "Paste",
            Some(command(KeyV)),
            |world| {
                if !ui::paste_keys(world) {
                    SceneClipboard::paste(world);
                }
            },
        ),
        (
            "Edit",
            "bevy.duplicate",
            "Duplicate",
            Some(command(KeyD)),
            SceneClipboard::duplicate,
        ),
        (
            "Edit",
            "bevy.rename",
            "Rename",
            Some(key(F2)),
            ui::rename_selection,
        ),
        (
            "Edit",
            "bevy.delete",
            "Delete",
            Some(key(Delete)),
            |world| {
                if !ui::delete_keys(world) && !ui::delete_animator_part(world) {
                    ui::delete_selection(world);
                }
            },
        ),
        (
            "Edit",
            "bevy.select-all",
            "Select All",
            Some(command(KeyA)),
            ui::select_all,
        ),
        (
            "Edit",
            "bevy.deselect",
            "Deselect",
            Some(command(KeyA).shift()),
            |world| {
                world.resource_mut::<crate::editing::Selection>().clear();
            },
        ),
        (
            "View",
            "bevy.frame",
            "Frame Selection",
            Some(key(KeyF)),
            crate::editor_camera::request_frame,
        ),
        (
            "View",
            "bevy.tool-select",
            "Select Tool",
            Some(key(KeyQ)),
            |world| ui::set_tool(world, Tool::Select),
        ),
        (
            "View",
            "bevy.tool-move",
            "Move Tool",
            Some(key(KeyW)),
            |world| ui::set_tool(world, Tool::Move),
        ),
        (
            "View",
            "bevy.tool-rotate",
            "Rotate Tool",
            Some(key(KeyE)),
            |world| ui::set_tool(world, Tool::Rotate),
        ),
        (
            "View",
            "bevy.tool-scale",
            "Scale Tool",
            Some(key(KeyR)),
            |world| ui::set_tool(world, Tool::Scale),
        ),
        ("View", "bevy.show-ui", "UI Canvas", None, |world| {
            ui::show_panel(world, "bevy.ui")
        }),
        ("View", "bevy.show-timeline", "Timeline", None, |world| {
            ui::show_panel(world, "bevy.animation")
        }),
        ("View", "bevy.show-animator", "Animator", None, |world| {
            ui::show_panel(world, "bevy.animator")
        }),
        (
            "View",
            "bevy.play-animation",
            "Play or Pause Animation",
            None,
            ui::play_animation,
        ),
        (
            "View",
            "bevy.tool-paint",
            "Paint Tiles",
            Some(key(KeyB)),
            ui::paint_tiles,
        ),
        (
            "View",
            "bevy.preview-animations",
            "Play Sprite Animations",
            None,
            ui::toggle_animation_preview,
        ),
        (
            "View",
            "bevy.toggle-snap",
            "Toggle Snapping",
            Some(key(KeyG)),
            ui::toggle_snapping,
        ),
        (
            "View",
            "bevy.toggle-axes",
            "Toggle Local Axes",
            Some(key(KeyL)),
            ui::toggle_local_axes,
        ),
        (
            "View",
            "bevy.toggle-2d",
            "Switch Between 2D and 3D",
            Some(key(Digit2)),
            crate::editor_camera::toggle_flat,
        ),
        (
            "View",
            "bevy.reset-dock",
            "Reset Dock Layout",
            None,
            ui::reset_dock,
        ),
        (
            "Entity",
            "bevy.add-entity",
            "Add Entity…",
            Some(command(KeyE)),
            ui::pick_new_entity,
        ),
        (
            "Entity",
            "bevy.add-component",
            "Add Component…",
            Some(command(KeyE).shift()),
            ui::pick_component,
        ),
        (
            "Entity",
            "bevy.extract-scene",
            "Make Linked Scene…",
            None,
            ui::extract_scene,
        ),
        (
            "Entity",
            "bevy.unpack-link",
            "Unpack Linked Scene",
            None,
            ui::unpack_link,
        ),
        (
            "Entity",
            "bevy.move-in-front",
            "Move in Front (2D)",
            Some(key(BracketRight)),
            |world| crate::flat_view::change_order(world, true),
        ),
        (
            "Entity",
            "bevy.move-behind",
            "Move Behind (2D)",
            Some(key(BracketLeft)),
            |world| crate::flat_view::change_order(world, false),
        ),
        (
            "Entity",
            "bevy.toggle-visibility",
            "Toggle Visibility",
            Some(key(KeyH)),
            ui::toggle_selected_visibility,
        ),
        (
            "Project",
            "bevy.project-settings",
            "Project Settings…",
            None,
            ui::open_project_settings,
        ),
        (
            "Project",
            "bevy.build-and-restart",
            "Build and Restart",
            Some(command(KeyB)),
            crate::rebuild::start,
        ),
        (
            "Project",
            "bevy.export",
            "Export Game…",
            None,
            ui::open_export,
        ),
        (
            "Project",
            "bevy.import-files",
            "Import Files…",
            None,
            ui::import_files,
        ),
        (
            "Project",
            "bevy.import-folder",
            "Import Folder…",
            None,
            ui::import_folder,
        ),
        (
            "Project",
            "bevy.new-asset",
            "New Asset…",
            None,
            ui::new_asset,
        ),
        (
            "Project",
            "bevy.new-variant",
            "New Scene Variant…",
            None,
            ui::new_variant,
        ),
        (
            "Project",
            "bevy.find-asset-uses",
            "Find Uses of Asset",
            None,
            ui::find_uses,
        ),
        (
            "Project",
            "bevy.report-assets",
            "Report Unused and Missing Assets",
            None,
            ui::report_assets,
        ),
        (
            "Project",
            "bevy.process-assets",
            "Process Assets Again",
            None,
            ui::process_assets,
        ),
        (
            "Project",
            "bevy.check-scenes",
            "Check All Scenes",
            None,
            ui::check_scenes,
        ),
        (
            "Debug",
            "bevy.play",
            "Play",
            Some(key(F5)),
            crate::game_session::play,
        ),
        (
            "Debug",
            "bevy.play-scene",
            "Play This Scene",
            Some(command(F5)),
            crate::game_session::play_open_scene,
        ),
        (
            "Debug",
            "bevy.pause",
            "Pause or Resume",
            Some(key(F6)),
            crate::game_session::toggle_pause,
        ),
        (
            "Debug",
            "bevy.step",
            "Step One Frame",
            Some(key(F10)),
            crate::game_session::step,
        ),
        (
            "Debug",
            "bevy.stop",
            "Stop",
            Some(key(F5).shift()),
            crate::game_session::stop,
        ),
        (
            "Debug",
            "bevy.next-game",
            "Inspect the Next Game",
            None,
            crate::game_session::inspect_next,
        ),
        ("Debug", "bevy.show-game", "Show Game", None, |world| {
            ui::show_panel(world, "game")
        }),
        (
            "Debug",
            "bevy.show-console",
            "Show Console",
            None,
            |world| ui::show_panel(world, "console"),
        ),
        (
            "Debug",
            "bevy.show-resources",
            "Show Resources",
            None,
            |world| ui::show_panel(world, "resources"),
        ),
        (
            "Debug",
            "bevy.show-systems",
            "Show Systems",
            None,
            |world| ui::show_panel(world, "systems"),
        ),
        ("View", "bevy.show-assets", "Show Assets", None, |world| {
            ui::show_panel(world, "assets")
        }),
        (
            "View",
            "bevy.show-scene-tree",
            "Show Scene Tree",
            None,
            |world| ui::show_panel(world, "scene-tree"),
        ),
        (
            "View",
            "bevy.show-inspector",
            "Show Inspector",
            None,
            |world| ui::show_panel(world, "inspector"),
        ),
        (
            "View",
            "bevy.new-viewport",
            "New Viewport",
            None,
            ui::add_viewport,
        ),
        (
            "View",
            "bevy.larger-interface",
            "Larger Interface",
            Some(command(Equal)),
            ui::larger_interface,
        ),
        (
            "View",
            "bevy.smaller-interface",
            "Smaller Interface",
            Some(command(Minus)),
            ui::smaller_interface,
        ),
        (
            "View",
            "bevy.reset-interface",
            "Reset Interface Size",
            Some(command(Digit0)),
            ui::reset_interface,
        ),
        (
            "View",
            "bevy.toggle-wireframe",
            "Toggle Wireframe",
            Some(key(KeyZ)),
            ui::toggle_wireframe,
        ),
        (
            "View",
            "bevy.focus-next-panel",
            "Go to Next Panel",
            Some(command(F6)),
            |world| ui::focus_next_panel(world, 1),
        ),
        (
            "View",
            "bevy.focus-previous-panel",
            "Go to Previous Panel",
            Some(command(F6).shift()),
            |world| ui::focus_next_panel(world, -1),
        ),
        (
            "View",
            "bevy.focus-menu-bar",
            "Go to Menu Bar",
            Some(command(F10)),
            ui::focus_menu_bar,
        ),
        (
            "View",
            "bevy.show-changes",
            "Show Changed Files",
            None,
            |world| ui::show_panel(world, "bevy.changes"),
        ),
        (
            "View",
            "bevy.show-history",
            "Show Undo History",
            None,
            |world| ui::show_panel(world, "bevy.history"),
        ),
        (
            "Project",
            "bevy.new-asset-folder",
            "New Folder",
            None,
            ui::new_folder,
        ),
        (
            "Project",
            "bevy.rename-asset",
            "Rename Selected Asset",
            None,
            ui::rename_asset,
        ),
        (
            "Project",
            "bevy.duplicate-asset",
            "Duplicate Selected Assets",
            None,
            ui::duplicate_assets,
        ),
        (
            "Project",
            "bevy.show-asset-folder",
            "Show Asset in Its Folder",
            None,
            ui::show_asset_folder,
        ),
        (
            "Project",
            "bevy.add-favorite",
            "Add Folder to Favorites",
            None,
            ui::add_favorite,
        ),
        (
            "Project",
            "bevy.move-asset",
            "Move Selected Assets…",
            None,
            ui::move_assets,
        ),
        (
            "Project",
            "bevy.delete-asset",
            "Delete Selected Assets…",
            None,
            ui::delete_assets,
        ),
        (
            "Help",
            "bevy.command-palette",
            "Command Palette…",
            Some(command(KeyP).shift()),
            open_palette,
        ),
        (
            "Help",
            "bevy.keyboard-shortcuts",
            "Keyboard Shortcuts…",
            None,
            ui::open_shortcuts,
        ),
        ("Help", "bevy.about", "About…", None, ui::show_about),
    ];
    for (menu, id, title, default, run) in list {
        extensions.add_command(EditorCommand {
            id,
            title: title.into(),
            menu: Some(menu),
            default,
            while_typing: matches!(
                id,
                "bevy.save-scene"
                    | "bevy.save-scene-as"
                    | "bevy.command-palette"
                    | "bevy.play"
                    | "bevy.focus-next-panel"
                    | "bevy.focus-previous-panel"
                    | "bevy.focus-menu-bar"
                    | "bevy.larger-interface"
                    | "bevy.smaller-interface"
                    | "bevy.reset-interface"
            ),
            run,
        });
    }
    for preset in ui::PRESETS {
        extensions.add_command(EditorCommand {
            id: preset.id,
            title: format!("Add {}", preset.name),
            menu: None,
            default: None,
            while_typing: false,
            run: preset.run,
        });
    }
}

/// Runs a command. A project's command may panic, which does not close the editor.
pub(crate) fn run(world: &mut World, command: fn(&mut World)) {
    attempt(world, "The command", command);
}

/// Runs the command whose shortcut was pressed.
pub(crate) fn dispatch(world: &mut World, mut pending: Local<Option<fn(&mut World)>>) {
    if let Some(command) = pending.take() {
        run(world, command);
    }
    let Some(chord) = Chord::pressed(world.resource::<ButtonInput<KeyCode>>()) else {
        return;
    };
    // These keys steer the camera while a viewport is being navigated.
    let navigating = world
        .resource::<ButtonInput<MouseButton>>()
        .any_pressed([MouseButton::Right, MouseButton::Middle]);
    if navigating && !chord.command {
        return;
    }
    let workspace = world.resource::<Workspace>();
    let command = world
        .resource::<Extensions>()
        .commands
        .iter()
        .find(|command| command.chord(workspace) == Some(chord))
        .cloned();
    let typing = world
        .resource::<InputFocus>()
        .get()
        .is_some_and(|entity| world.get::<EditableText>(entity).is_some());
    // The selected files and folders are meant then, and not the selected objects.
    let id = command.as_ref().map(|command| command.id);
    if !typing && ui::press_assets_key(world, chord, id) {
        return;
    }
    let Some(command) = command else {
        return;
    };
    if !typing {
        run(world, command.run);
    } else if command.while_typing {
        // Leaving a text field applies its text at the end of this frame, so run in the next one.
        world.resource_mut::<InputFocus>().clear();
        *pending = Some(command.run);
    }
}

fn open_palette(world: &mut World) {
    let workspace = world.resource::<Workspace>();
    let commands: Vec<_> = world
        .resource::<Extensions>()
        .commands
        .iter()
        .filter(|command| command.id != "bevy.command-palette")
        .map(|command| {
            let chord = command
                .chord(workspace)
                .map_or_else(String::new, |chord| chord.to_string());
            (command.run, command.title.clone(), chord)
        })
        .collect();
    let items = commands
        .iter()
        .map(|(_, title, chord)| ui::picker::Item::new(title, chord))
        .collect();
    ui::picker::open(world, "Run a command", items, move |world, index| {
        run(world, commands[index].0);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_shortcuts_are_unique_and_can_be_stored() {
        let mut extensions = Extensions::default();
        register(&mut extensions);
        let mut chords = Vec::new();
        for command in &extensions.commands {
            if let Some(chord) = command.default {
                assert!(!chords.contains(&chord), "{chord} is used twice");
                assert_eq!(Chord::parse(&chord.store()), Some(chord));
                chords.push(chord);
            }
        }
        assert_eq!(
            Chord::command(KeyCode::KeyS).shift().store(),
            "Command+Shift+KeyS"
        );
        assert_eq!(Chord::parse("Command+Nonsense"), None);
        assert_eq!(title_from_id("my-game.reset-level"), "Reset level");
    }

    #[test]
    fn dispatch_respects_bindings_text_fields_and_camera_keys() {
        #[derive(Resource, Default)]
        struct Runs(Vec<&'static str>);
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<ButtonInput<MouseButton>>()
            .init_resource::<InputFocus>()
            .init_resource::<Runs>()
            .insert_resource(Workspace::for_tests())
            .add_systems(Update, dispatch);
        let mut extensions = Extensions::default();
        for (id, default, while_typing, run) in [
            (
                "save",
                Chord::command(KeyCode::KeyS),
                true,
                (|world| world.resource_mut::<Runs>().0.push("save")) as fn(&mut World),
            ),
            ("move", Chord::key(KeyCode::KeyW), false, |world| {
                world.resource_mut::<Runs>().0.push("move");
            }),
            (
                "bevy.duplicate",
                Chord::command(KeyCode::KeyD),
                false,
                |world| {
                    world.resource_mut::<Runs>().0.push("duplicate");
                },
            ),
        ] {
            extensions.add_command(EditorCommand {
                id,
                title: id.into(),
                menu: None,
                default: Some(default),
                while_typing,
                run,
            });
        }
        app.insert_resource(extensions);
        let press = |app: &mut App, keys: &[KeyCode]| {
            let mut input = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
            input.reset_all();
            for &key in keys {
                input.press(key);
            }
            app.update();
            app.world_mut()
                .resource_mut::<ButtonInput<KeyCode>>()
                .reset_all();
            app.update();
            std::mem::take(&mut app.world_mut().resource_mut::<Runs>().0)
        };
        let control = if cfg!(target_os = "macos") {
            KeyCode::SuperLeft
        } else {
            KeyCode::ControlLeft
        };
        assert_eq!(press(&mut app, &[KeyCode::KeyW]), ["move"]);
        assert_eq!(press(&mut app, &[control, KeyCode::KeyS]), ["save"]);
        assert!(press(&mut app, &[control, KeyCode::KeyW]).is_empty());

        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .press(MouseButton::Right);
        assert!(press(&mut app, &[KeyCode::KeyW]).is_empty());
        app.world_mut()
            .resource_mut::<ButtonInput<MouseButton>>()
            .reset_all();

        let field = app.world_mut().spawn(EditableText::default()).id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(field, bevy::input_focus::FocusCause::Navigated);
        assert!(press(&mut app, &[KeyCode::KeyW]).is_empty());
        assert_eq!(press(&mut app, &[control, KeyCode::KeyS]), ["save"]);
        assert!(app.world().resource::<InputFocus>().get().is_none());

        // The Assets panel has its own meaning for some keys.
        assert_eq!(press(&mut app, &[control, KeyCode::KeyD]), ["duplicate"]);
        let panel = ui::spawn_focused_assets_panel(app.world_mut());
        assert!(press(&mut app, &[control, KeyCode::KeyD]).is_empty());
        assert_eq!(press(&mut app, &[KeyCode::KeyW]), ["move"]);
        app.world_mut().despawn(panel);
        app.world_mut().resource_mut::<InputFocus>().clear();

        let mut workspace = app.world_mut().resource_mut::<Workspace>();
        workspace.bindings.insert("move".into(), "KeyT".into());
        assert!(press(&mut app, &[KeyCode::KeyW]).is_empty());
        assert_eq!(press(&mut app, &[KeyCode::KeyT]), ["move"]);
    }
}
