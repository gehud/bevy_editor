//! Registration API for the project's editor plugin.

use std::{any::TypeId, collections::HashMap, sync::Arc};

use bevy::{asset::AssetPath, input_focus::InputFocus, prelude::*};

pub use crate::{editor_camera::viewport_ray, ui::ViewportSlot};

use crate::{scene_edit::SceneField, scene_file::FileAction};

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

struct EditorCommand {
    id: &'static str,
    shortcut: Option<KeyCode>,
    run: fn(&mut World),
}

#[derive(Resource, Default)]
pub(crate) struct Extensions {
    pub(crate) panels: Vec<PanelRegistration>,
    commands: Vec<EditorCommand>,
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

    /// The optional shortcut is Ctrl/Cmd+Alt+key. An ID and chord can each be registered once.
    fn register_editor_command(
        &mut self,
        id: &'static str,
        shortcut: Option<KeyCode>,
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
        let mut extensions = registrations(self);
        if extensions
            .commands
            .iter()
            .any(|command| command.id == id || (shortcut.is_some() && command.shortcut == shortcut))
        {
            warn!("Duplicate editor command or shortcut for {id}");
        } else {
            extensions
                .commands
                .push(EditorCommand { id, shortcut, run });
        }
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

pub(crate) fn shortcuts(
    keys: Res<ButtonInput<KeyCode>>,
    mut focus: ResMut<InputFocus>,
    editable: Query<(), With<bevy::text::EditableText>>,
    extensions: Res<Extensions>,
    mut pending_save: Local<Option<FileAction>>,
    mut commands: Commands,
) {
    match pending_save.take() {
        Some(FileAction::Save) => commands.queue(|world: &mut World| {
            run_editor_command(world, "bevy.save-scene");
        }),
        Some(action) => commands.queue(move |world: &mut World| action.run(world)),
        None => {}
    }
    let command = if cfg!(target_os = "macos") {
        keys.any_pressed([KeyCode::SuperLeft, KeyCode::SuperRight])
    } else {
        keys.any_pressed([KeyCode::ControlLeft, KeyCode::ControlRight])
    };
    let alt = keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight]);
    let shift = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let typing = focus.get().is_some_and(|entity| editable.contains(entity));
    if command && !alt && keys.just_pressed(KeyCode::KeyS) {
        // Leaving a text field applies its text at the end of this frame, so save in the next one.
        if typing {
            focus.clear();
        }
        *pending_save = Some(if shift {
            FileAction::SaveAs
        } else {
            FileAction::Save
        });
        return;
    }
    if typing || !command || !alt || shift {
        return;
    }
    for command in &extensions.commands {
        if command.shortcut.is_some_and(|key| keys.just_pressed(key)) {
            let run = command.run;
            commands.queue(move |world: &mut World| run(world));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene_edit::step_history;
    use crate::scene_file::SceneDocuments;

    #[test]
    fn ctrl_s_applies_the_focused_text_field_before_saving() {
        #[derive(Resource, Default)]
        struct Saves(usize);
        let mut app = App::new();
        app.init_resource::<ButtonInput<KeyCode>>()
            .init_resource::<InputFocus>()
            .init_resource::<Saves>()
            .register_editor_command("bevy.save-scene", None, |world| {
                assert!(world.resource::<InputFocus>().get().is_none());
                world.resource_mut::<Saves>().0 += 1;
            })
            .add_systems(Update, shortcuts);
        let field = app
            .world_mut()
            .spawn(bevy::text::EditableText::default())
            .id();
        app.world_mut()
            .resource_mut::<InputFocus>()
            .set(field, bevy::input_focus::FocusCause::Navigated);
        let modifier = if cfg!(target_os = "macos") {
            KeyCode::SuperLeft
        } else {
            KeyCode::ControlLeft
        };
        let mut keys = app.world_mut().resource_mut::<ButtonInput<KeyCode>>();
        keys.press(modifier);
        keys.press(KeyCode::KeyS);
        app.update();
        assert_eq!(app.world().resource::<Saves>().0, 0);
        app.world_mut()
            .resource_mut::<ButtonInput<KeyCode>>()
            .clear();
        app.update();
        app.update();
        assert_eq!(app.world().resource::<Saves>().0, 1);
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
