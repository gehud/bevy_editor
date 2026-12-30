//! Source and field-override actions for the Inspector.

use bevy::{
    asset::AssetPath, input_focus::tab_navigation::TabIndex, prelude::*, ui::InteractionDisabled,
    ui_widgets::Activate,
};

use crate::{
    project::PROJECT_ASSET_SOURCE,
    scene_edit::{self, cancel_previews, change_overrides},
    scene_file::{SceneDocuments, apply_override_to_source, try_open_tab},
    scene_instance::{
        InstanceMember, InstanceOverrides, OverrideProblems, OverrideTarget, can_override,
        is_project_link, scene_asset_file, source_path,
    },
    ui::{
        icons,
        style::{ink, label},
        widgets::wide_button,
    },
};

#[derive(PartialEq, Default)]
pub(super) struct InstanceView {
    /// Where the overrides are stored.
    root: Option<Entity>,
    /// The link whose scene can be opened.
    source: Option<Entity>,
    member: Option<InstanceMember>,
    entries: Vec<(OverrideTarget, Option<String>, bool)>,
}

impl InstanceView {
    pub(super) fn read(
        entity: EntityRef,
        world: &Query<EntityRef, crate::editing::SceneFilter>,
    ) -> Self {
        let member = entity.get::<InstanceMember>().copied();
        let get = |entity: Entity| world.get(entity).ok();
        // The link that generated the entity, or the link itself.
        let link = member.map_or(entity.id(), |member| member.root);
        let source = get(link)
            .and_then(|link| link.get::<DynamicWorldRoot>())
            .is_some_and(is_project_link)
            .then_some(link);
        let root = member.map_or(Some(entity.id()), |member| member.owner);
        let Some((root, root_entity)) = root
            .and_then(|root| Some((root, get(root)?)))
            .filter(|(_, root)| can_override(*root))
        else {
            return Self {
                member,
                source,
                ..default()
            };
        };
        let path = source_path(
            |entity| get(entity)?.get::<InstanceMember>().copied(),
            entity.id(),
        );
        let problems = root_entity.get::<OverrideProblems>();
        let entries = root_entity
            .get::<InstanceOverrides>()
            .into_iter()
            .flat_map(|data| &data.0)
            .filter(|entry| member.is_none() || path.as_ref() == Some(&entry.target.path()))
            .map(|entry| {
                let missing = problems.is_some_and(|problems| problems.0.contains(&entry.target));
                (entry.target.clone(), entry.source_name.clone(), missing)
            })
            .collect();
        Self {
            root: Some(root),
            source,
            member,
            entries,
        }
    }

    pub(super) fn controls(&self) -> Vec<Box<dyn Scene>> {
        let mut controls: Vec<Box<dyn Scene>> = Vec::new();
        if let Some(root) = self.source {
            let open = InstanceAction {
                root,
                kind: Action::Open,
            };
            controls.push(Box::new(bsn! {
                @wide_button(icons::FILE, "Edit Scene Source")
                open
                TabIndex(0)
                on(run_action)
            }));
        }
        if self.member.is_some() {
            controls.push(Box::new(super::note(if self.root.is_some() {
                "Edits override the values of the file for this link"
            } else {
                "Linked asset contents are read-only"
            })));
        }
        let Some(root) = self.root else {
            return controls;
        };
        for (target, source_name, missing) in &self.entries {
            let component = target
                .component
                .rsplit("::")
                .next()
                .unwrap_or(&target.component);
            let status = if *missing {
                "Missing source field"
            } else {
                "Override"
            };
            let caption = if self.member.is_none() {
                let name = source_name.clone().unwrap_or_else(|| {
                    target
                        .file_id()
                        .map_or_else(|| "Unnamed".into(), |id| format!("Entity {id}"))
                });
                format!("{status} · {name} · {component}{}", target.field)
            } else {
                format!("{status} · {component}{}", target.field)
            };
            let revert = InstanceAction {
                root,
                kind: Action::Revert(target.clone()),
            };
            let apply = InstanceAction {
                root,
                kind: Action::Apply(target.clone()),
            };
            // A model file cannot take the value.
            let fixed = *missing || target.file_id().is_none();
            let disabled = fixed.then_some(bsn! { InteractionDisabled });
            controls.push(Box::new(bsn! {
                Node { flex_direction: FlexDirection::Column, row_gap: px(3) }
                Children [
                    @label(caption, ink::E6)
                    --
                    Node { column_gap: px(4) }
                    Children [
                        @wide_button(icons::FILE, "Apply to Source")
                        apply
                        TabIndex(0)
                        @{disabled}
                        on(run_action)
                        --
                        @wide_button(icons::FILE, "Revert")
                        revert
                        TabIndex(0)
                        on(run_action)
                    ]
                ]
            }));
        }
        controls
    }
}

#[derive(Component, Clone)]
struct InstanceAction {
    root: Entity,
    kind: Action,
}

#[derive(Clone)]
enum Action {
    Open,
    Revert(OverrideTarget),
    Apply(OverrideTarget),
}

fn run_action(event: On<Activate>, actions: Query<&InstanceAction>, mut commands: Commands) {
    let Ok(action) = actions.get(event.entity).cloned() else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if let Err(error) = action.run(world) {
            crate::dialog::message(world, "Could not edit linked scene", error.to_string());
        }
    });
}

impl InstanceAction {
    fn run(self, world: &mut World) -> Result<(), Box<dyn std::error::Error>> {
        cancel_previews(world);
        if let Action::Revert(target) = self.kind {
            change_overrides(world, self.root, |data| {
                data.0.retain(|entry| entry.target != target)
            });
            return Ok(());
        }
        let root = world
            .get::<DynamicWorldRoot>(self.root)
            .filter(|root| is_project_link(root))
            .ok_or("The scene link no longer exists")?;
        let path = scene_asset_file(world, root.0.path().unwrap()).ok_or("Missing scene source")?;
        match self.kind {
            Action::Open => try_open_tab(world, &path),
            Action::Apply(target) => {
                let entry = world
                    .get::<InstanceOverrides>(self.root)
                    .and_then(|data| data.0.iter().find(|entry| entry.target == target))
                    .cloned()
                    .ok_or("The override no longer exists")?;
                let docs = world.resource::<SceneDocuments>();
                let containing = docs.tabs[docs.active].id;
                apply_override_to_source(world, containing, &path, &entry)?;
                change_overrides(world, self.root, |data| {
                    data.0.retain(|entry| entry.target != target)
                });
                Ok(())
            }
            Action::Revert(_) => unreachable!(),
        }
    }
}

/// Asks for a file name and moves the selection to a scene of its own.
pub(crate) fn extract_scene(world: &mut World) {
    use crate::project_assets::{asset_file, relative_to};
    const TITLE: &str = "Could not make a linked scene";

    let start = |world: &mut World| -> Result<_, Box<dyn std::error::Error>> {
        let name = scene_edit::scene_name(world)?;
        Ok((name, super::project_assets_folder(world)?))
    };
    let (name, root) = match start(world) {
        Ok(start) => start,
        Err(error) => return crate::dialog::message(world, TITLE, error.to_string()),
    };
    let picker = rfd::AsyncFileDialog::new()
        .set_title("Make a linked scene")
        .set_directory(&root)
        .set_file_name(format!("{name}.scn.ron"))
        .add_filter("Bevy scene", &["scn.ron"]);
    crate::dialog::save_file(world, picker, move |world, path| {
        let Some(mut path) = path else {
            return;
        };
        if !path.to_string_lossy().ends_with(".scn.ron") {
            path.as_mut_os_string().push(".scn.ron");
        }
        let result = (|| {
            let relative = relative_to(&root, &path)?;
            let file = asset_file(&root, &relative)?;
            let asset = AssetPath::from_path_buf(relative).with_source(PROJECT_ASSET_SOURCE);
            scene_edit::extract_scene(world, &file, asset)
        })();
        if let Err(error) = result {
            crate::dialog::message(world, TITLE, error.to_string());
        }
    });
}

pub(crate) fn unpack_link(world: &mut World) {
    if let Err(error) = scene_edit::unpack_link(world) {
        crate::dialog::message(world, "Could not unpack the link", error.to_string());
    }
}
