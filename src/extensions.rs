//! Registration API for the project's editor plugin.

use std::{any::TypeId, collections::HashMap, sync::Arc};

use bevy::{asset::AssetPath, prelude::*};

pub use crate::{editor_camera::viewport_ray, ui::ViewportSlot};

use crate::{
    commands::{Chord, EditorCommand, title_from_id},
    scene_edit::SceneField,
};

type PanelScene = Arc<dyn Fn(&Extensions) -> Box<dyn Scene> + Send + Sync>;
type ToolScene = Arc<dyn Fn(u8) -> Vec<Box<dyn Scene>> + Send + Sync>;
type FieldScene =
    Arc<dyn Fn(FieldEditorContext, &dyn PartialReflect) -> Box<dyn Scene> + Send + Sync>;
type PreviewScene = Arc<dyn Fn(&AssetServer, AssetPath<'static>) -> Box<dyn Scene> + Send + Sync>;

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
    previews: HashMap<TypeId, PreviewScene>,
    tools: Vec<(&'static str, ToolScene)>,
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

    pub(crate) fn preview(&self, id: TypeId) -> Option<&PreviewScene> {
        self.previews.get(&id)
    }

    pub(crate) fn overlays(&self, viewport: u8) -> Vec<Box<dyn Scene>> {
        self.tools
            .iter()
            .flat_map(|(_, draw)| draw(viewport))
            .collect()
    }
}

/// A reflected component and its edit permissions in the Inspector.
#[derive(Clone, Copy)]
pub struct FieldEditorContext {
    pub entity: Entity,
    pub(crate) component: TypeId,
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
            if world.resource::<crate::editing::Selection>().entities() == [self.entity] {
                edit_field(world, self.entity, self.component, path, value);
            }
        });
    }
}

/// Commit a reflected value from a command or viewport tool as a single undo step.
/// Pass a value of the field's concrete type. An empty path addresses the entire component.
pub fn edit_scene_field<C: Component + Reflect>(
    world: &mut World,
    entity: Entity,
    path: impl Into<String>,
    value: impl Reflect,
) {
    edit_field(world, entity, TypeId::of::<C>(), path.into(), value);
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

/// Install registrations during plugin build, before the editor's Startup schedule.
pub trait EditorAppExt {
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

    /// Override the reflected component's field controls for a single selected entity.
    fn register_field_editor<C: Component + Reflect, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(FieldEditorContext, &C) -> S + Send + Sync + 'static,
    ) -> &mut Self;

    fn register_asset_preview<A: Asset, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(&AssetServer, AssetPath<'static>) -> S + Send + Sync + 'static,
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
            scene: Arc::new(move |_| Box::new(scene())),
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
                Box::new(draw(
                    ctx,
                    value
                        .try_downcast_ref::<C>()
                        .expect("registered component type"),
                ))
            },
        );
        extensions.fields.entry(TypeId::of::<C>()).or_insert(draw);
        self
    }

    fn register_asset_preview<A: Asset, S: Scene + 'static>(
        &mut self,
        draw: impl Fn(&AssetServer, AssetPath<'static>) -> S + Send + Sync + 'static,
    ) -> &mut Self {
        registrations(self)
            .previews
            .entry(TypeId::of::<A>())
            .or_insert_with(|| Arc::new(move |server, path| Box::new(draw(server, path))));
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

/// Invokes a registered command by its stable ID. Returns whether the ID was found.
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
    run(world);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::step_history;
    use crate::scene_file::SceneDocuments;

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
