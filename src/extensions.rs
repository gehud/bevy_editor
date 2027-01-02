//! The API for extending the editor. It follows the versioning rules in `docs/extensions.md`.
//!
//! An extension is a Bevy plugin. The project adds it to its editor plugin, which it passes to
//! [`bevy_editor::run`](crate::run). Extensions register what they add while the plugin builds:
//!
//! ```no_run,standalone_crate
//! use bevy::prelude::*;
//! use bevy_editor::extensions::*;
//!
//! struct MyExtension;
//!
//! impl Plugin for MyExtension {
//!     fn build(&self, app: &mut App) {
//!         app.register_menu_command("my-game.add-lamp", "Entity", "Add Lamp", |world| {
//!             let lamp = (Name::new("Lamp"), PointLight::default(), Transform::default());
//!             if let Err(error) = spawn_scene_entity(world, None, lamp) {
//!                 warn!("{error}");
//!             }
//!         })
//!         .place_editor_command("my-game.add-lamp", CommandPlace::SceneMenu);
//!     }
//! }
//! ```
//!
//! If a command, a control or an importer of an extension panics, the editor reports it in the
//! Console and goes on. A panic in a system closes the editor, after it has stored unsaved scenes.
#![warn(missing_docs)]

pub(crate) mod guard;
mod scene;

use std::{any::TypeId, collections::HashMap, error::Error, path::Path, sync::Arc};

use bevy::{asset::AssetPath, prelude::*};
use serde::{Serialize, de::DeserializeOwned};

pub use crate::{
    editor_camera::viewport_ray,
    ui::{InspectorPreview, PreviewTarget, ValueEditorContext, ViewportSlot, refresh_preview},
};
pub use scene::{
    delete_scene_entities, edit_scene_field, move_scene_entities, one_undo_step,
    remove_scene_component, set_scene_component, spawn_scene_entity,
};

use crate::{
    commands::{Chord, EditorCommand, title_from_id},
    project::ProjectSettings,
    scene_edit::SceneField,
};
use guard::scene_or_message;

type PanelScene = Arc<dyn Fn(&Extensions) -> Box<dyn Scene> + Send + Sync>;
type ToolScene = Arc<dyn Fn(u8) -> Vec<Box<dyn Scene>> + Send + Sync>;
type FieldScene =
    Arc<dyn Fn(FieldEditorContext, &dyn PartialReflect) -> Box<dyn Scene> + Send + Sync>;
type ValueScene =
    Arc<dyn Fn(&ValueEditorContext, &dyn PartialReflect) -> Box<dyn Scene> + Send + Sync>;
type SettingsScene = Arc<dyn Fn(&World) -> Box<dyn Scene> + Send + Sync>;
type ImportFile = Arc<dyn Fn(&Path, &Path) -> Result<(), ImportError> + Send + Sync>;
type Previews = HashMap<TypeId, Vec<Arc<dyn InspectorPreview>>>;

/// Why an importer failed.
pub type ImportError = Box<dyn Error + Send + Sync>;

/// Where a command is shown, in addition to its menu and the command palette.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum CommandPlace {
    /// The right-click menu of the selected entities. See [`Selection`](crate::editing::Selection).
    EntityMenu,
    /// The right-click menu of the scene when no entity is selected.
    SceneMenu,
    /// The right-click menu of a file in the Assets panel. See [`selected_asset`].
    AssetMenu,
    /// The tool bar of every viewport.
    ViewportToolbar {
        /// The asset path of an SVG file, such as `embedded://my_extension/lamp.svg`. Its shape
        /// is drawn in the color of the other icons. Without an icon, the button shows the title.
        icon: Option<&'static str>,
    },
}

/// Turns a file into files of the project.
#[derive(Clone)]
pub(crate) struct Importer {
    /// Without the dot, in lower case.
    pub extensions: &'static [&'static str],
    run: ImportFile,
}

impl Importer {
    pub fn accepts(&self, file: &Path) -> bool {
        file.extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| {
                (self.extensions.iter()).any(|other| other.eq_ignore_ascii_case(extension))
            })
    }

    pub fn import(&self, file: &Path, output: &Path) -> Result<(), ImportError> {
        let run = std::panic::AssertUnwindSafe(|| (self.run)(file, output));
        std::panic::catch_unwind(run).unwrap_or_else(|panic| {
            let reason = guard::message(&*panic);
            Err(format!("The importer stopped with an error: {reason}").into())
        })
    }
}

#[derive(Clone)]
pub(crate) struct SettingsPage {
    pub id: &'static str,
    pub title: &'static str,
    pub scene: SettingsScene,
}

#[derive(Clone)]
pub(crate) struct PanelRegistration {
    pub(crate) id: &'static str,
    /// Distinguishes panels that share an ID, such as the three viewports.
    pub(crate) instance: u32,
    pub(crate) title: String,
    pub(crate) scene: PanelScene,
}

#[derive(Resource, Default)]
pub(crate) struct Extensions {
    pub(crate) panels: Vec<PanelRegistration>,
    pub(crate) commands: Vec<EditorCommand>,
    fields: HashMap<TypeId, FieldScene>,
    previews: Previews,
    built_in_previews: Previews,
    tools: Vec<(&'static str, ToolScene)>,
    values: HashMap<TypeId, ValueScene>,
    pub(crate) places: Vec<(CommandPlace, &'static str)>,
    pub(crate) importers: Vec<Importer>,
    pub(crate) settings: Vec<SettingsPage>,
}

impl Extensions {
    pub(crate) fn register_panel(&mut self, panel: PanelRegistration) {
        if self
            .panels
            .iter()
            .any(|existing| existing.id == panel.id && existing.instance == panel.instance)
        {
            warn!(
                "Duplicate editor panel {}{}",
                panel.id,
                if panel.instance == 0 {
                    String::new()
                } else {
                    format!("#{}", panel.instance)
                }
            );
        } else {
            self.panels.push(panel);
        }
    }

    pub(crate) fn add_command(&mut self, command: EditorCommand) {
        let duplicate = self.commands.iter().any(|other| {
            other.id == command.id
                || (command.default.is_some() && other.default == command.default)
        });
        if duplicate {
            warn!("Duplicate editor command or shortcut for {}", command.id);
        } else {
            self.commands.push(command);
        }
    }

    pub(crate) fn field(&self, id: TypeId) -> Option<&FieldScene> {
        self.fields.get(&id)
    }

    pub(crate) fn value(&self, id: TypeId) -> Option<&ValueScene> {
        self.values.get(&id)
    }

    /// The commands that extensions put in a place.
    pub(crate) fn placed(
        &self,
        matches: impl Fn(CommandPlace) -> bool,
    ) -> impl Iterator<Item = (CommandPlace, &EditorCommand)> {
        self.places
            .iter()
            .filter(move |(place, _)| matches(*place))
            .filter_map(|(place, id)| {
                let command = self.commands.iter().find(|command| command.id == *id)?;
                Some((*place, command))
            })
    }

    /// The previews for a type of assets or components. Those of extensions come first.
    pub(crate) fn previews(&self, id: TypeId) -> Vec<Arc<dyn InspectorPreview>> {
        [&self.previews, &self.built_in_previews]
            .into_iter()
            .filter_map(|previews| previews.get(&id))
            .flatten()
            .cloned()
            .collect()
    }

    pub(crate) fn add_built_in_preview<T: 'static>(&mut self, preview: impl InspectorPreview) {
        let previews = self.built_in_previews.entry(TypeId::of::<T>()).or_default();
        previews.push(Arc::new(preview));
    }

    pub(crate) fn overlays(&self, viewport: u8) -> Vec<Box<dyn Scene>> {
        self.tools
            .iter()
            .flat_map(|(id, draw)| {
                let draw = std::panic::AssertUnwindSafe(|| draw(viewport));
                std::panic::catch_unwind(draw).unwrap_or_else(|panic| {
                    let reason = guard::message(&*panic);
                    error!("The viewport tool {id} stopped with an error: {reason}");
                    Vec::new()
                })
            })
            .collect()
    }
}

/// A reflected component and its edit permissions in the Inspector.
#[derive(Clone, Copy)]
pub struct FieldEditorContext {
    /// The selected entity.
    pub entity: Entity,
    pub(crate) component: TypeId,
    /// Whether the component can change. It cannot in linked scenes.
    pub editable: bool,
}

impl FieldEditorContext {
    /// Queues a single undoable edit. Paths use Bevy reflection syntax, such as `.speed`.
    pub fn edit(self, commands: &mut Commands, path: impl Into<String>, value: impl Reflect) {
        if !self.editable {
            return;
        }
        let path = path.into();
        commands.queue(move |world: &mut World| {
            edit_field(world, self.entity, self.component, path, value);
        });
    }
}

fn edit_field(
    world: &mut World,
    entity: Entity,
    component: TypeId,
    path: String,
    value: impl Reflect,
) {
    let mutable = world
        .components()
        .get_id(component)
        .and_then(|id| world.components().get_info(id))
        .is_some_and(|info| info.mutable());
    if !mutable
        || world
            .get::<crate::scene_instance::InstanceMember>(entity)
            .is_some()
    {
        return;
    }
    SceneField {
        entity,
        component,
        path,
        map_keys: Vec::new(),
    }
    .edit(world, entity, true, |target| {
        if let Some(target) = target.try_as_reflect_mut() {
            let _ = target.set(Box::new(value));
        }
    });
}

/// Registers extensions. Call these methods while a plugin builds, before the editor starts.
///
/// The first registration wins if two have the same ID or type, except for previews. IDs stay the same between versions
/// of an extension, because the editor stores them, and start with the name of the extension.
pub trait EditorAppExt {
    /// Adds a dock panel. The user opens it with the **+** of a dock, and the editor remembers
    /// where it was. Its scene is made once.
    fn register_editor_panel<S: Scene + 'static>(
        &mut self,
        id: &'static str,
        title: &'static str,
        scene: impl Fn() -> S + Send + Sync + 'static,
    ) -> &mut Self;

    /// Adds a command to the command palette. The optional shortcut is Ctrl/Cmd+Alt+key, and the
    /// user can change it. An ID and a shortcut can each be registered once.
    fn register_editor_command(
        &mut self,
        id: &'static str,
        shortcut: Option<KeyCode>,
        run: fn(&mut World),
    ) -> &mut Self;

    /// Adds a command to a title bar menu, such as `Edit` or one of your own, and to the command
    /// palette. The user can give it a shortcut.
    fn register_menu_command(
        &mut self,
        id: &'static str,
        menu: &'static str,
        title: &'static str,
        run: fn(&mut World),
    ) -> &mut Self;

    /// Shows a registered command in another place too.
    fn place_editor_command(&mut self, id: &'static str, place: CommandPlace) -> &mut Self;

    /// Replaces the fields of a component in the Inspector, for a single selected entity. To
    /// change how a type looks wherever it is used, see [`register_value_editor`].
    ///
    /// A function that returns `impl Scene` needs `+ use<>` there, because it gets a reference.
    ///
    /// [`register_value_editor`]: EditorAppExt::register_value_editor
    fn register_field_editor<C: Component + Reflect, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(FieldEditorContext, &C) -> S + Send + Sync + 'static,
    ) -> &mut Self;

    /// Replaces the controls of all values of a type: in components, in asset files, and in lists
    /// and maps. It also works for several selected entities.
    ///
    /// The scene is made from the value, and made again when the value changes. While the user
    /// drags in it or types in it, it stays.
    fn register_value_editor<T: Reflect + Clone, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(ValueEditorContext, T) -> S + Send + Sync + 'static,
    ) -> &mut Self;

    /// Shows assets of a type in the preview pane of the Inspector. The path includes the label, if
    /// there is one. For more than a scene, see [`register_preview`].
    ///
    /// [`register_preview`]: EditorAppExt::register_preview
    fn register_asset_preview<A: Asset, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(&AssetServer, AssetPath<'static>) -> S + Send + Sync + 'static,
    ) -> &mut Self;

    /// Adds a preview for a type of assets, or for entities with a component, to the pane at the
    /// bottom of the Inspector. If there are several for the same object, the user chooses one.
    fn register_preview<T: 'static>(&mut self, preview: impl InspectorPreview) -> &mut Self;

    /// Imports files that Bevy cannot load. `extensions` are file extensions without the dot.
    ///
    /// `import` gets the file and an empty folder. The files it writes there are added to the
    /// project in place of the file, unless the project has other files with the same names. It runs
    /// in the background.
    fn register_importer(
        &mut self,
        extensions: &'static [&'static str],
        import: impl Fn(&Path, &Path) -> Result<(), ImportError> + Send + Sync + 'static,
    ) -> &mut Self;

    /// Adds a section to **Project → Project Settings**. The section uses [`extension_settings`] and
    /// [`set_extension_settings`] with the same ID.
    fn register_settings_page<S: Scene + 'static>(
        &mut self,
        id: &'static str,
        title: &'static str,
        scene: impl Fn(&World) -> S + Send + Sync + 'static,
    ) -> &mut Self;

    /// Overlay nodes are children of the viewport slot and are created once per viewport.
    fn register_viewport_tool(
        &mut self,
        id: &'static str,
        overlay: impl Fn(u8) -> Vec<Box<dyn Scene>> + Send + Sync + 'static,
    ) -> &mut Self;
}

impl EditorAppExt for App {
    fn register_editor_panel<S: Scene + 'static>(
        &mut self,
        id: &'static str,
        title: &'static str,
        scene: impl Fn() -> S + Send + Sync + 'static,
    ) -> &mut Self {
        registrations(self).register_panel(PanelRegistration {
            id,
            instance: 0,
            title: title.into(),
            scene: Arc::new(move |_| scene_or_message(|| Box::new(scene()))),
        });
        self
    }

    fn register_editor_command(
        &mut self,
        id: &'static str,
        shortcut: Option<KeyCode>,
        run: fn(&mut World),
    ) -> &mut Self {
        registrations(self).add_command(EditorCommand {
            id,
            title: title_from_id(id),
            menu: None,
            default: shortcut.map(|key| Chord::command(key).alt()),
            while_typing: false,
            run,
        });
        self
    }

    fn register_menu_command(
        &mut self,
        id: &'static str,
        menu: &'static str,
        title: &'static str,
        run: fn(&mut World),
    ) -> &mut Self {
        registrations(self).add_command(EditorCommand {
            id,
            title: title.into(),
            menu: Some(menu),
            default: None,
            while_typing: false,
            run,
        });
        self
    }

    fn register_field_editor<C: Component + Reflect, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(FieldEditorContext, &C) -> S + Send + Sync + 'static,
    ) -> &mut Self {
        let mut extensions = registrations(self);
        let draw = Arc::new(
            move |ctx: FieldEditorContext, value: &dyn PartialReflect| -> Box<dyn Scene> {
                scene_or_message(|| {
                    Box::new(draw(
                        ctx,
                        value
                            .try_downcast_ref::<C>()
                            .expect("registered component type"),
                    ))
                })
            },
        );
        extensions.fields.entry(TypeId::of::<C>()).or_insert(draw);
        self
    }

    fn place_editor_command(&mut self, id: &'static str, place: CommandPlace) -> &mut Self {
        let mut extensions = registrations(self);
        if !extensions.places.contains(&(place, id)) {
            extensions.places.push((place, id));
        }
        self
    }

    fn register_value_editor<T: Reflect + Clone, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(ValueEditorContext, T) -> S + Send + Sync + 'static,
    ) -> &mut Self {
        registrations(self)
            .values
            .entry(TypeId::of::<T>())
            .or_insert_with(|| {
                Arc::new(move |context, value| {
                    scene_or_message(|| {
                        let value = value.try_downcast_ref::<T>().expect("registered type");
                        Box::new(draw(context.clone(), value.clone()))
                    })
                })
            });
        self
    }

    fn register_importer(
        &mut self,
        extensions: &'static [&'static str],
        import: impl Fn(&Path, &Path) -> Result<(), ImportError> + Send + Sync + 'static,
    ) -> &mut Self {
        registrations(self).importers.push(Importer {
            extensions,
            run: Arc::new(import),
        });
        self
    }

    fn register_settings_page<S: Scene + 'static>(
        &mut self,
        id: &'static str,
        title: &'static str,
        scene: impl Fn(&World) -> S + Send + Sync + 'static,
    ) -> &mut Self {
        let mut extensions = registrations(self);
        if extensions.settings.iter().any(|page| page.id == id) {
            warn!("Duplicate settings page {id}");
        } else {
            extensions.settings.push(SettingsPage {
                id,
                title,
                scene: Arc::new(move |world| scene_or_message(|| Box::new(scene(world)))),
            });
        }
        self
    }

    fn register_asset_preview<A: Asset, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(&AssetServer, AssetPath<'static>) -> S + Send + Sync + 'static,
    ) -> &mut Self {
        let draw = move |server: &AssetServer, path| -> Box<dyn Scene> {
            scene_or_message(|| Box::new(draw(server, path)))
        };
        self.register_preview::<A>(crate::ui::SimplePreview(draw))
    }

    fn register_preview<T: 'static>(&mut self, preview: impl InspectorPreview) -> &mut Self {
        let mut extensions = registrations(self);
        let previews = extensions.previews.entry(TypeId::of::<T>()).or_default();
        previews.push(Arc::new(preview));
        self
    }

    fn register_viewport_tool(
        &mut self,
        id: &'static str,
        overlay: impl Fn(u8) -> Vec<Box<dyn Scene>> + Send + Sync + 'static,
    ) -> &mut Self {
        let mut extensions = registrations(self);
        if extensions.tools.iter().any(|(key, _)| *key == id) {
            warn!("Duplicate viewport tool {id}");
        } else {
            extensions.tools.push((id, Arc::new(overlay)));
        }
        self
    }
}

fn registrations(app: &mut App) -> Mut<'_, Extensions> {
    app.init_resource::<Extensions>().world_mut().resource_mut()
}

/// Runs a registered command. Returns whether there is one with this ID.
pub fn run_editor_command(world: &mut World, id: &str) -> bool {
    let Some(run) = world.get_resource::<Extensions>().and_then(|extensions| {
        extensions
            .commands
            .iter()
            .find(|command| command.id == id)
            .map(|command| command.run)
    }) else {
        return false;
    };
    crate::commands::run(world, run);
    true
}

/// The file of the project that is selected in the Assets panel, such as `project://a.png`.
pub fn selected_asset(world: &World) -> Option<AssetPath<'static>> {
    Some(crate::ui::selected_file(world)?.asset())
}

/// The settings of an extension in this project. The default if there are none, or if they cannot
/// be read. The game reads the same settings with `ProjectSettings::extension`.
pub fn extension_settings<T: DeserializeOwned + Default>(world: &World, id: &str) -> T {
    crate::ui::settings_draft(world)
        .or_else(|| {
            let settings = world.get_resource::<ProjectSettings>()?;
            Some(&settings.extensions)
        })
        .and_then(|settings| settings.get(id)?.into_rust().ok())
        .unwrap_or_default()
}

/// Stores the settings of an extension in the project's `bevy-editor.ron`. While Project Settings
/// is open, they are stored with the other settings when the user saves them.
pub fn set_extension_settings<T: Serialize>(
    world: &mut World,
    id: &str,
    settings: &T,
) -> Result<(), Box<dyn Error + Send + Sync>> {
    let value = ron::value::RawValue::from_rust(settings)?;
    crate::ui::store_extension_settings(world, id, value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::step_history;
    use crate::scene_file::SceneDocuments;

    #[test]
    fn a_command_that_panics_does_not_close_the_editor() {
        let mut app = App::new();
        app.init_resource::<crate::console::ConsoleLog>()
            .init_resource::<SceneDocuments>()
            .register_editor_command("test.broken", None, |_| panic!("broken"));
        assert!(run_editor_command(app.world_mut(), "test.broken"));
    }

    #[test]
    fn importers_accept_files_by_extension_and_report_panics() {
        let mut app = App::new();
        app.register_importer(&["map"], |_, _| panic!("bad file"));
        let importer = &app.world().resource::<Extensions>().importers[0];
        assert!(importer.accepts(Path::new("a/B.MAP")));
        assert!(!importer.accepts(Path::new("map")));
        let error = importer
            .import(Path::new("a.map"), Path::new(""))
            .unwrap_err();
        assert!(error.to_string().contains("bad file"));
    }

    #[test]
    fn registered_command_edits_a_field_with_undo() {
        const ID: &str = "test.translate";
        let mut app = App::new();
        app.register_type::<Transform>()
            .init_resource::<SceneDocuments>()
            .init_resource::<crate::editing::Selection>()
            .register_editor_command(ID, Some(KeyCode::KeyT), |world| {
                let entity = world
                    .resource::<crate::editing::Selection>()
                    .primary()
                    .unwrap();
                edit_scene_field::<Transform>(world, entity, ".translation", Vec3::X);
            })
            .register_editor_command(ID, None, |_| panic!("duplicate command ran"))
            .register_editor_command("test.conflict", Some(KeyCode::KeyT), |_| {
                panic!("conflicting chord ran")
            });
        let world = app.world_mut();
        let entity = world.spawn(Transform::IDENTITY).id();
        world
            .resource_mut::<crate::editing::Selection>()
            .select(entity);
        assert!(run_editor_command(world, ID));
        assert!(!run_editor_command(world, "test.conflict"));
        assert_eq!(world.get::<Transform>(entity).unwrap().translation, Vec3::X);
        step_history(world, false);
        assert_eq!(world.get::<Transform>(entity), Some(&Transform::IDENTITY));
    }
}
