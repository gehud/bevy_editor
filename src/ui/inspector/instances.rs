//! What the Inspector shows about linked scenes: the file, and the overrides with a menu to apply or
//! revert them.

use std::path::Path;

use bevy::{
    asset::AssetPath,
    ecs::system::SystemState,
    input_focus::tab_navigation::TabIndex,
    prelude::*,
    ui::{InteractionDisabled, UiGlobalTransform},
    ui_widgets::{Activate, Button, MenuItem},
};

use crate::{
    project_assets::RootPath,
    scene_edit::{self, SceneEdit, cancel_previews, change_overrides, grouped},
    scene_file::{SceneDocuments, apply_override_to_source, try_open_tab},
    scene_instance::{
        InstanceMember, InstanceOverrides, OverrideKind, OverrideProblems, OverrideTarget,
        can_override, is_project_link, scene_asset_file, source_path,
    },
    ui::{
        asset_browser::Rescan,
        asset_files::free_name,
        dock::DockRoot,
        icons,
        style::{Badge, HoverBackground, Weight, badged_icon, colors, icon_sq, ink, label, text},
        widgets::{PopupMenu, show_popup_menu},
    },
};

#[derive(PartialEq, Default)]
pub(super) struct InstanceView {
    /// Where the overrides are stored.
    root: Option<Entity>,
    /// The link that shows the file: the entity itself, or the one that generated it.
    link: Option<Entity>,
    file: Option<AssetPath<'static>>,
    /// The file is a scene that can be opened.
    opens: bool,
    member: Option<InstanceMember>,
    /// How many differences there are in the whole link.
    count: usize,
    /// The overrides of the entity itself.
    pub(super) own: Vec<OverrideTarget>,
}

/// The file of a link.
fn linked_file(link: EntityRef) -> Option<AssetPath<'static>> {
    let scene = link
        .get::<DynamicWorldRoot>()
        .and_then(|root| root.0.path());
    let model = || link.get::<WorldAssetRoot>()?.0.path();
    scene.or_else(model).cloned()
}

impl InstanceView {
    pub(super) fn read(
        entity: EntityRef,
        world: &Query<EntityRef, crate::editing::SceneFilter>,
    ) -> Self {
        let member = entity.get::<InstanceMember>().copied();
        let get = |entity: Entity| world.get(entity).ok();
        let link = member.map_or(entity.id(), |member| member.root);
        let Some((link, file)) = get(link).and_then(|link| Some((link, linked_file(link)?))) else {
            return Self {
                member,
                ..default()
            };
        };
        let mut view = Self {
            link: Some(link.id()),
            file: Some(file),
            opens: link.get::<DynamicWorldRoot>().is_some_and(is_project_link),
            member,
            ..default()
        };
        let root = member.map_or(Some(entity.id()), |member| member.owner);
        let Some(root) = root.and_then(get).filter(|root| can_override(*root)) else {
            return view;
        };
        view.root = Some(root.id());
        let children = root.get::<Children>();
        view.count = (children.into_iter().flatten())
            .filter(|child| get(**child).is_some_and(|child| !child.contains::<InstanceMember>()))
            .count();
        if let Some(data) = root.get::<InstanceOverrides>() {
            view.count += data.0.len();
            if member.is_some()
                && let Some(path) = source_path(
                    |entity| get(entity)?.get::<InstanceMember>().copied(),
                    entity.id(),
                )
            {
                view.own = (data.0.iter())
                    .filter(|entry| entry.target.path() == path)
                    .map(|entry| entry.target.clone())
                    .collect();
            }
        }
        view
    }

    /// The icon of a link, for the header.
    pub(super) fn icon(&self) -> Option<(&'static str, Color)> {
        self.file.as_ref().filter(|_| self.member.is_none())?;
        let icon = if self.opens {
            icons::BOX_FILLED
        } else {
            icons::BOX_MODEL
        };
        Some((icon, colors::INSTANCE))
    }

    pub(super) fn controls(&self) -> Vec<Box<dyn Scene>> {
        let mut controls: Vec<Box<dyn Scene>> = Vec::new();
        if let (Some(link), Some(file)) = (self.link, &self.file) {
            let (icon, title) = if self.opens {
                (icons::BOX_FILLED, "Scene")
            } else {
                (icons::BOX_MODEL, "File")
            };
            let name = file
                .path()
                .file_name()
                .map_or_else(String::new, |name| name.to_string_lossy().into_owned());
            let overrides = self.root.map(|root| {
                let title = match self.count {
                    0 => "Overrides".to_owned(),
                    count => format!("Overrides ({count})"),
                };
                let menu = OverridesButton(root);
                bsn! {
                    Button
                    TabIndex(0)
                    menu
                    Node {
                        flex_grow: 1.0, height: px(22), padding: UiRect::horizontal(px(7)), column_gap: px(4),
                        align_items: AlignItems::Center, justify_content: JustifyContent::SpaceBetween,
                        border_radius: BorderRadius::all(px(4)),
                    }
                    BackgroundColor(colors::ITEM_BG)
                    HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
                    on(open_overrides)
                    Children [
                        @label(title, ink::E6) Pickable::IGNORE
                        --
                        @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::C4C4) Pickable::IGNORE
                    ]
                }
            });
            let select = InstanceAction {
                root: link,
                kind: Action::Select,
            };
            let open = self.opens.then(|| {
                let open = InstanceAction {
                    root: link,
                    kind: Action::Open,
                };
                bsn! { @header_button("Open") open on(run_action) }
            });
            controls.push(Box::new(bsn! {
                Node {
                    width: percent(100), flex_shrink: 0.0, flex_direction: FlexDirection::Column,
                    row_gap: px(6),
                }
                Children [
                    Node { column_gap: px(6), align_items: AlignItems::Center, overflow: Overflow::clip() }
                    Children [
                        @label(title, ink::A8A8)
                        --
                        @icon_sq(icon, 15.0, colors::INSTANCE)
                        --
                        @text(name, 12.0, Weight::Medium, ink::E6)
                    ]
                    --
                    Node { column_gap: px(4) }
                    Children [
                        @{overrides}
                        --
                        @header_button("Select") select on(run_action)
                        --
                        @{open}
                    ]
                ]
            }));
        }
        if self.member.is_some() {
            controls.push(Box::new(super::note(if self.root.is_some() {
                "Edits override the values of the file for this link"
            } else {
                "Linked asset contents are read-only"
            })));
        }
        controls
    }

    /// Menu items to apply and revert these overrides of the entity.
    pub(super) fn menu_items(root: Entity, targets: Vec<OverrideTarget>) -> Vec<Box<dyn Scene>> {
        let mut items = Vec::new();
        let applies = targets.iter().all(|target| target.file_id().is_some());
        let actions = [
            (
                "Apply Overrides to the File",
                applies,
                Action::Apply(targets.clone()),
            ),
            (
                "Revert Overrides",
                true,
                Action::Revert(targets, Vec::new()),
            ),
        ];
        for (title, available, kind) in actions {
            if available {
                let action = InstanceAction { root, kind };
                items.push(Box::new(bsn! {
                    @super::FeathersMenuItem { @caption: bsn! { @super::menu_caption(title) Pickable::IGNORE } }
                    Node { flex_shrink: 0.0 }
                    action
                    on(run_action)
                }) as Box<dyn Scene>);
            }
        }
        items
    }
}

fn header_button(title: &'static str) -> impl Scene {
    bsn! {
        Button
        TabIndex(0)
        Node {
            height: px(22), padding: UiRect::horizontal(px(10)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        Children [ @label(title, ink::E6) Pickable::IGNORE ]
    }
}

// --- The menu of overrides --------------------------------------------------------------------

/// Opens the menu with the overrides of this link.
#[derive(Component, Clone, Copy)]
struct OverridesButton(Entity);

impl Default for OverridesButton {
    fn default() -> Self {
        Self(Entity::PLACEHOLDER)
    }
}

fn open_overrides(event: On<Activate>, mut commands: Commands) {
    let button = event.entity;
    commands.queue(move |world: &mut World| show_overrides(world, button));
}

/// One line of the menu.
struct OverrideRow {
    icon: &'static str,
    color: Color,
    badge: Option<Badge>,
    indent: f32,
    name: String,
    detail: String,
    apply: Option<Action>,
    revert: Option<Action>,
}

/// The overrides, below the names of the objects that they change. Added objects come last.
fn override_rows(
    data: &InstanceOverrides,
    problems: &[OverrideTarget],
    added: &[(Entity, String)],
) -> Vec<OverrideRow> {
    let mut groups: Vec<(Vec<_>, Vec<_>)> = Vec::new();
    for entry in &data.0 {
        let path = entry.target.path();
        match groups.iter_mut().find(|(other, _)| *other == path) {
            Some((_, entries)) => entries.push(entry),
            None => groups.push((path, vec![entry])),
        }
    }
    let mut rows = Vec::new();
    for (_, entries) in groups {
        let first = entries[0];
        let name = first.source_name.clone().unwrap_or_else(|| {
            let id = first.target.file_id();
            id.map_or_else(|| "Unnamed".into(), |id| format!("Entity {id}"))
        });
        let object = |badge, apply, revert, detail| OverrideRow {
            icon: icons::BOX,
            color: colors::INSTANCE,
            badge,
            indent: 0.0,
            name: name.clone(),
            detail,
            apply,
            revert,
        };
        let removed = |kind| kind == OverrideKind::RemovedEntity;
        if entries.iter().any(|entry| !removed(entry.target.kind)) {
            rows.push(object(None, None, None, String::new()));
        }
        for entry in entries {
            let target = &entry.target;
            let missing = problems.contains(target);
            // A model file cannot take the value.
            let apply = (!missing && target.file_id().is_some())
                .then(|| Action::Apply(vec![target.clone()]));
            let revert = Some(Action::Revert(vec![target.clone()], Vec::new()));
            let mut detail = field_title(&target.field);
            if missing {
                detail = "missing in the file".into();
            }
            if removed(target.kind) {
                rows.push(object(Some(Badge::Removed), apply, revert, detail));
                continue;
            }
            let component = target.component.rsplit("::").next();
            rows.push(OverrideRow {
                icon: icons::BOX,
                color: ink::C4C4,
                badge: match target.kind {
                    OverrideKind::AddedComponent => Some(Badge::Added),
                    OverrideKind::RemovedComponent => Some(Badge::Removed),
                    _ => None,
                },
                indent: 16.0,
                name: component.unwrap_or_default().to_owned(),
                detail,
                apply,
                revert,
            });
        }
    }
    rows.extend(added.iter().map(|(entity, name)| OverrideRow {
        icon: icons::BOX,
        color: ink::E6,
        badge: Some(Badge::Added),
        indent: 0.0,
        name: name.clone(),
        detail: "only in this scene".into(),
        apply: None,
        revert: Some(Action::Revert(Vec::new(), vec![*entity])),
    }));
    rows
}

/// `.translation.x` as "Translation X".
fn field_title(path: &str) -> String {
    let parts: Vec<_> = path
        .split('.')
        .filter(|part| !part.is_empty())
        .map(super::caption)
        .collect();
    parts.join(" ")
}

/// The objects that were put into the link in this scene.
fn added_objects(world: &World, root: Entity) -> Vec<(Entity, String)> {
    (world.get::<Children>(root).into_iter().flatten())
        .filter_map(|&child| {
            let entity = world.get_entity(child).ok()?;
            (crate::editing::belongs_to_scene(entity) && !entity.contains::<InstanceMember>()).then(
                || {
                    let name = entity.get::<Name>();
                    let name = name.map_or_else(|| format!("Entity {child}"), ToString::to_string);
                    (child, name)
                },
            )
        })
        .collect()
}

type MenuState<'w, 's> = SystemState<(
    Single<'w, 's, (Entity, &'static ComputedNode, &'static UiGlobalTransform), With<DockRoot>>,
    Query<'w, 's, Entity, With<PopupMenu>>,
    Commands<'w, 's>,
)>;

fn show_overrides(world: &mut World, button: Entity) {
    let (Some(&OverridesButton(root)), Some(node), Some(transform)) = (
        world.get::<OverridesButton>(button),
        world.get::<ComputedNode>(button),
        world.get::<UiGlobalTransform>(button),
    ) else {
        return;
    };
    let anchor = Rect::from_center_size(
        transform.translation * node.inverse_scale_factor,
        node.size() * node.inverse_scale_factor,
    );
    let data = world.get::<InstanceOverrides>(root).cloned();
    let data = data.unwrap_or_default();
    let problems = world.get::<OverrideProblems>(root);
    let problems = problems.map_or(&[][..], |problems| &problems.0);
    let added = added_objects(world, root);
    let rows = override_rows(&data, problems, &added);

    let targets: Vec<_> = data.0.iter().map(|entry| entry.target.clone()).collect();
    let applicable: Vec<_> = (targets.iter())
        .filter(|target| target.file_id().is_some() && !problems.contains(target))
        .cloned()
        .collect();
    let apply_all = (!applicable.is_empty()).then_some(Action::Apply(applicable));
    let entities = added.iter().map(|(entity, _)| *entity).collect();
    let revert_all = (!rows.is_empty()).then_some(Action::Revert(targets, entities));

    let name = world.get::<Name>(root);
    let name = name.map_or_else(|| format!("Entity {root}"), ToString::to_string);
    let icon = if world.get::<DynamicWorldRoot>(root).is_some() {
        icons::BOX_FILLED
    } else {
        icons::BOX_MODEL
    };
    let documents = world.resource::<SceneDocuments>();
    let scene = documents.tabs[documents.active].title();
    let place = |word: &'static str, icon, color, name: String| {
        bsn! {
            Node { column_gap: px(5), align_items: AlignItems::Center }
            Children [
                Node { width: px(16) } Children [ @label(word, ink::DIM) ]
                --
                @icon_sq(icon, 14.0, color)
                --
                @label(name, ink::E6)
            ]
        }
    };
    let list: Vec<Box<dyn Scene>> = if rows.is_empty() {
        vec![Box::new(bsn! {
            @label("Nothing differs from the file", ink::DIM)
            Node { margin: UiRect::axes(px(10), px(4)) }
        })]
    } else {
        rows.into_iter()
            .map(|row| override_row(root, row))
            .collect()
    };
    let content: Box<dyn Scene> = Box::new(bsn! {
        Node { flex_direction: FlexDirection::Column, min_width: px(290), row_gap: px(4), flex_shrink: 0.0 }
        Children [
            Node { flex_direction: FlexDirection::Column, row_gap: px(4), padding: UiRect::axes(px(10), px(4)) }
            Children [
                @text("Review, Revert or Apply Overrides", 12.0, Weight::Medium, ink::E6)
                --
                @place("on", icon, colors::INSTANCE, name)
                --
                @place("in", icons::FILE_SMALL, ink::C4C4, scene)
            ]
            --
            Node { height: px(1), flex_shrink: 0.0 } BackgroundColor(colors::DIVIDER)
            --
            Node { flex_direction: FlexDirection::Column }
            Children [ {list} ]
            --
            Node { height: px(1), flex_shrink: 0.0 } BackgroundColor(colors::DIVIDER)
            --
            Node { column_gap: px(6), padding: UiRect::axes(px(8), px(3)), justify_content: JustifyContent::End }
            Children [
                @menu_button("Revert All", root, revert_all)
                --
                @menu_button("Apply All", root, apply_all)
            ]
        ]
    });
    let mut state: MenuState = SystemState::new(world);
    if let Ok((dock, menus, mut commands)) = state.get_mut(world) {
        show_popup_menu(
            "Overrides",
            anchor,
            *dock,
            &menus,
            vec![content],
            &mut commands,
        );
    }
    state.apply(world);
}

fn override_row(root: Entity, row: OverrideRow) -> Box<dyn Scene> {
    let apply = (row.apply).map(|action| bsn! { @menu_button("Apply", root, Some(action)) });
    let revert = (row.revert).map(|action| bsn! { @menu_button("Revert", root, Some(action)) });
    Box::new(bsn! {
        Node {
            height: px(24), flex_shrink: 0.0, column_gap: px(6), align_items: AlignItems::Center,
            padding: UiRect { left: px(10.0 + row.indent), right: px(8) },
        }
        Children [
            @badged_icon(row.icon, 14.0, row.color, row.badge)
            --
            @label(row.name, ink::E6)
            --
            @label(row.detail, ink::DIM)
            --
            Node { flex_grow: 1.0, min_width: px(12) }
            --
            @{apply}
            --
            @{revert}
        ]
    })
}

/// A small button in the menu, which closes the menu. Without an action it is disabled.
fn menu_button(title: &'static str, root: Entity, action: Option<Action>) -> impl Scene {
    let color = if action.is_some() { ink::E6 } else { ink::DIM };
    let disabled = action.is_none().then_some(bsn! { InteractionDisabled });
    let hover = if action.is_some() {
        colors::TOGGLE_ACTIVE_BG
    } else {
        colors::ITEM_BG_ACTIVE
    };
    let action = InstanceAction {
        root,
        kind: action.unwrap_or(Action::Select),
    };
    bsn! {
        MenuItem
        TabIndex(0)
        Node {
            height: px(20), padding: UiRect::horizontal(px(8)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(3)),
        }
        BackgroundColor(colors::ITEM_BG_ACTIVE)
        HoverBackground { normal: colors::ITEM_BG_ACTIVE, hover: hover }
        action
        @{disabled}
        on(run_action)
        Children [ @text(title, 11.0, Weight::Regular, color) Pickable::IGNORE ]
    }
}

// --- Actions ----------------------------------------------------------------------------------

#[derive(Component, Clone)]
struct InstanceAction {
    root: Entity,
    kind: Action,
}

#[derive(Clone)]
enum Action {
    /// Open the linked scene.
    Open,
    /// Show the file in the Assets panel.
    Select,
    /// Remove these overrides and these added objects.
    Revert(Vec<OverrideTarget>, Vec<Entity>),
    Apply(Vec<OverrideTarget>),
}

fn run_action(event: On<Activate>, actions: Query<&InstanceAction>, mut commands: Commands) {
    if let Ok(action) = actions.get(event.entity).cloned() {
        commands.queue(move |world: &mut World| action.run_or_report(world));
    }
}

/// Opens the scene of a link in a tab.
pub(crate) fn open_link(world: &mut World, link: Entity) {
    InstanceAction {
        root: link,
        kind: Action::Open,
    }
    .run_or_report(world);
}

impl InstanceAction {
    fn run_or_report(self, world: &mut World) {
        if let Err(error) = self.run(world) {
            crate::dialog::message(world, "Could not edit linked scene", error.to_string());
        }
    }

    fn run(self, world: &mut World) -> Result<(), Box<dyn std::error::Error>> {
        cancel_previews(world);
        match self.kind {
            Action::Revert(targets, added) => grouped(world, "Revert overrides", |world| {
                change_overrides(world, self.root, |data| {
                    data.0.retain(|entry| !targets.contains(&entry.target));
                });
                if !added.is_empty() {
                    SceneEdit::Delete(added).commit(world);
                }
                Ok(())
            }),
            Action::Select => {
                let link = world.get_entity(self.root)?;
                let file = linked_file(link).ok_or("The scene link no longer exists")?;
                super::show_asset(world, file.without_label().into_owned());
                Ok(())
            }
            Action::Open => {
                let path = link_source(world, self.root)?;
                try_open_tab(world, &path)
            }
            Action::Apply(targets) => {
                let path = link_source(world, self.root)?;
                let entries: Vec<_> = world
                    .get::<InstanceOverrides>(self.root)
                    .into_iter()
                    .flat_map(|data| &data.0)
                    .filter(|entry| targets.contains(&entry.target))
                    .cloned()
                    .collect();
                if entries.len() != targets.len() {
                    return Err("The override no longer exists".into());
                }
                let documents = world.resource::<SceneDocuments>();
                let containing = documents.tabs[documents.active].id;
                let mut applied = Vec::new();
                let mut result = Ok(());
                for entry in entries {
                    result = apply_override_to_source(world, containing, &path, &entry);
                    if result.is_err() {
                        break;
                    }
                    applied.push(entry.target);
                }
                // The file has these now, even if a later one failed.
                change_overrides(world, self.root, |data| {
                    data.0.retain(|entry| !applied.contains(&entry.target));
                });
                result
            }
        }
    }
}

fn link_source(
    world: &World,
    link: Entity,
) -> Result<std::path::PathBuf, Box<dyn std::error::Error>> {
    let root = world
        .get::<DynamicWorldRoot>(link)
        .filter(|root| is_project_link(root))
        .ok_or("The scene link no longer exists")?;
    let path = root.0.path().ok_or("Missing scene source")?;
    Ok(scene_asset_file(world, path).ok_or("Missing scene source")?)
}

/// Asks for a file name and moves the selection to a scene of its own.
pub(crate) fn extract_scene(world: &mut World) {
    const ERROR: &str = "Could not make a linked scene";
    match scene_edit::scene_name(world) {
        Ok(name) => save_scene(
            world,
            "Make a linked scene",
            ERROR,
            &name,
            scene_edit::extract_scene,
        ),
        Err(error) => crate::dialog::message(world, ERROR, error.to_string()),
    }
}

/// Moves objects to a new scene in a folder, and puts a link to it in their place.
pub(in crate::ui) fn make_scene(world: &mut World, entities: Vec<Entity>, folder: &RootPath) {
    let mut selection = world.resource_mut::<crate::editing::Selection>();
    selection.clear();
    for entity in entities {
        selection.add(entity);
    }
    let result = (|| -> SceneResult {
        let roots = super::asset_roots(world)?;
        let name = scene_edit::scene_name(world)?;
        let place = roots.folder(&folder.root)?.join(&folder.path);
        let place = folder.join(free_name(&place, &format!("{name}.bsn")));
        let file = roots.full(&place)?;
        scene_edit::extract_scene(world, &file, place.asset())?;
        world.resource_mut::<Rescan>().0 = true;
        Ok(())
    })();
    if let Err(error) = result {
        crate::dialog::message(world, "Could not make a linked scene", error.to_string());
    }
}

/// Asks for a file name and makes a scene there that is based on the selected scene file.
pub(crate) fn new_variant(world: &mut World) {
    const ERROR: &str = "Could not make a variant";
    let base = world.resource::<super::AssetSelection>().path().cloned();
    let name = base.as_ref().and_then(|base| {
        let name = base.path().file_name()?.to_str()?;
        name.strip_suffix(".bsn").map(ToOwned::to_owned)
    });
    let Some((base, name)) = base.zip(name) else {
        return crate::dialog::message(world, ERROR, "Select a scene file in the Assets panel.");
    };
    save_scene(
        world,
        "Make a variant",
        ERROR,
        &format!("{name} Variant"),
        move |world, file, _| {
            scene_edit::create_variant(world, base, file)?;
            try_open_tab(world, file)
        },
    );
}

type SceneResult = Result<(), Box<dyn std::error::Error>>;

/// Asks for the file of a new scene in the project.
fn save_scene(
    world: &mut World,
    title: &'static str,
    error_title: &'static str,
    name: &str,
    write: impl FnOnce(&mut World, &Path, AssetPath<'static>) -> SceneResult + Send + Sync + 'static,
) {
    let (roots, folder) = match super::place_for_new_files(world) {
        Ok(place) => place,
        Err(error) => return crate::dialog::message(world, error_title, error.to_string()),
    };
    let picker = rfd::AsyncFileDialog::new()
        .set_title(title)
        .set_directory(folder)
        .set_file_name(format!("{name}.bsn"))
        .add_filter("Bevy scene", &["bsn"]);
    crate::dialog::save_file(world, picker, move |world, path| {
        let Some(mut path) = path else {
            return;
        };
        if !path.to_string_lossy().ends_with(".bsn") {
            path.as_mut_os_string().push(".bsn");
        }
        let result = (|| {
            let place = roots.locate(&path)?;
            write(world, &roots.full(&place)?, place.asset())
        })();
        if let Err(error) = result {
            crate::dialog::message(world, error_title, error.to_string());
        }
    });
}

pub(crate) fn unpack_link(world: &mut World) {
    if let Err(error) = scene_edit::unpack_link(world) {
        crate::dialog::message(world, "Could not unpack the link", error.to_string());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dropped_objects_become_a_scene_in_one_step() {
        use crate::{dialog::Dialogs, editing::Selection};

        let project = tempfile::tempdir().unwrap();
        let props = project.path().join("assets/props");
        std::fs::create_dir_all(&props).unwrap();
        std::fs::write(props.join("Lamp.bsn"), "other").unwrap();
        let mut app = App::new();
        crate::project::register_asset_source(&mut app, project.path());
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::world_serialization::WorldSerializationPlugin,
            crate::scene_file::SceneFilePlugin,
        ))
        .init_resource::<Selection>()
        .init_resource::<Dialogs>()
        .init_resource::<Rescan>()
        .insert_resource(crate::ProjectRoot(project.path().into()));
        let world = app.world_mut();
        let lamp = world.spawn((Transform::default(), Name::new("Lamp"))).id();
        let other = world.spawn((Transform::default(), Name::new("Other"))).id();
        // What is dropped counts, and not what was selected.
        world.resource_mut::<Selection>().select(other);
        make_scene(world, vec![lamp], &"props".into());
        assert!(!world.resource::<Dialogs>().is_busy());
        assert!(props.join("Lamp 1.bsn").is_file());
        assert_eq!(std::fs::read(props.join("Lamp.bsn")).unwrap(), b"other");
        let links = |world: &mut World| {
            let mut links = world.query::<(&DynamicWorldRoot, &Name)>();
            links.iter(world).count()
        };
        assert_eq!(links(world), 1);
        assert!(world.get_entity(other).is_ok());

        crate::scene_edit::step_history(world, false);
        assert_eq!(links(world), 0);
        let mut names = world.query::<&Name>();
        assert!(names.iter(world).any(|name| name.as_str() == "Lamp"));
    }

    #[test]
    fn the_menu_groups_overrides_by_object() {
        let data: InstanceOverrides = ron::from_str(
            r#"([
                (target: (source: 4, component: "bevy::Transform", field: ".translation.x", value_type: "f32"),
                    source_name: Some("Body"), value: "1.0"),
                (target: (source: 5, component: "", field: "", value_type: "", kind: RemovedEntity),
                    source_name: Some("Hat"), value: ""),
                (target: (source: 4, component: "game::Health", field: "", value_type: "", kind: AddedComponent),
                    source_name: Some("Body"), value: "()"),
                (target: (inside: [GltfNode(1)], component: "Name", field: "", value_type: ""), value: "()"),
            ])"#,
        )
        .unwrap();
        let problems = [data.0[0].target.clone()];
        let added = [(Entity::PLACEHOLDER, "Extra".to_owned())];
        let rows: Vec<_> = override_rows(&data, &problems, &added)
            .into_iter()
            .map(|row| {
                let text = format!("{} {}", row.name, row.detail);
                (text, row.badge, row.apply.is_some(), row.revert.is_some())
            })
            .collect();
        let row = |text: &str, badge, apply, revert| (text.to_owned(), badge, apply, revert);
        assert_eq!(
            rows,
            [
                row("Body ", None, false, false),
                row("Transform missing in the file", None, false, true),
                row("Health ", Some(Badge::Added), true, true),
                row("Hat ", Some(Badge::Removed), true, true),
                // The file of a model cannot be changed.
                row("Unnamed ", None, false, false),
                row("Name ", None, false, true),
                row("Extra only in this scene", Some(Badge::Added), false, true),
            ]
        );
        assert_eq!(field_title(".base_color.x"), "Base Color X");
    }
}
