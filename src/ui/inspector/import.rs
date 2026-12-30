//! Asset context and project-local Bevy loader settings.

use std::{
    any::type_name,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

use bevy::{
    asset::{
        AssetEvent, AssetLoader, AssetPath, LoadState,
        meta::{AssetAction, AssetMeta, META_FORMAT_VERSION},
    },
    ecs::change_detection::Tick,
    feathers::{
        controls::{FeathersCheckbox, FeathersMenuItem},
        display::caption as menu_caption,
    },
    gltf::{GltfLoader, GltfLoaderSettings},
    image::{
        ImageAddressMode, ImageFilterMode, ImageLoader, ImageLoaderSettings, ImageSampler,
        ImageSamplerDescriptor,
    },
    input_focus::tab_navigation::TabIndex,
    picking::events::PointerClick,
    prelude::*,
    tasks::{IoTaskPool, Task, futures::check_ready},
    ui::{Checked, UiGlobalTransform},
    ui_widgets::{Activate, Button, ScrollArea, ValueChange},
    window::FileDragAndDrop,
};

use super::EntityInspector;
use crate::{
    editing::Selection,
    project::{PROJECT_ASSET_SOURCE, ProjectRoot, ProjectSettings},
    ui::{
        asset_browser::{
            AssetBrowserState, AssetDetails, inspection_request, reload_asset_inspection,
        },
        icons,
        style::{colors, icon_sq, ink, label},
        widgets::{PopupMenu, wide_button},
    },
};

#[derive(Resource, Default)]
pub(in crate::ui) struct AssetSelection(Option<(AssetPath<'static>, Tick)>);

impl AssetSelection {
    pub(super) fn path(&self) -> Option<&AssetPath<'static>> {
        self.0.as_ref().map(|(path, _)| path)
    }

    /// Shows an asset until the entity selection changes from what it was at `entities`.
    pub(super) fn set(&mut self, path: AssetPath<'static>, entities: Tick) {
        self.0 = Some((path, entities));
    }
}

#[derive(Component, Clone)]
pub(in crate::ui) struct AssetTarget(pub AssetPath<'static>);

pub(in crate::ui) fn select_asset(
    event: On<PointerClick>,
    assets: Query<&AssetTarget>,
    entities: Res<Selection>,
    mut selection: ResMut<AssetSelection>,
) {
    if event.button == PointerButton::Primary
        && let Ok(target) = assets.get(event.entity)
    {
        selection.0 = Some((target.0.clone(), entities.last_changed()));
    }
}

pub(in crate::ui) fn activate_asset(
    event: On<Activate>,
    assets: Query<&AssetTarget>,
    entities: Res<Selection>,
    mut selection: ResMut<AssetSelection>,
) {
    if let Ok(target) = assets.get(event.entity) {
        selection.0 = Some((target.0.clone(), entities.last_changed()));
    }
}

pub(in crate::ui) fn import_source(_: On<Activate>, mut commands: Commands) {
    commands.queue(import_files);
}

pub(crate) fn import_files(world: &mut World) {
    pick_sources(world, false);
}

pub(crate) fn import_folder(world: &mut World) {
    pick_sources(world, true);
}

/// Formats that need a feature of Bevy import too, but only load in a project that enables it.
const AUDIO: &[&str] = &["ogg", "oga", "spx", "wav", "mp3", "flac"];
const FONTS: &[&str] = &["ttf", "otf"];
const MODELS: &[&str] = &["glb", "gltf"];

fn pick_sources(world: &mut World, folders: bool) {
    if world.get_resource::<ProjectRoot>().is_none() {
        return import_error(world, "Open a project to import assets".into());
    }
    let mut picker = rfd::AsyncFileDialog::new();
    if !folders {
        let images = ImageLoader::SUPPORTED_FILE_EXTENSIONS;
        let all = [images, MODELS, AUDIO, FONTS].concat();
        picker = picker
            .add_filter("Assets", &all)
            .add_filter("Textures and environment maps", images)
            .add_filter("glTF models", MODELS)
            .add_filter("Audio", AUDIO)
            .add_filter("Fonts", FONTS)
            .add_filter("All files", &["*"]);
    }
    crate::dialog::open_many(world, picker, folders, |world, sources| {
        world.resource_mut::<ImportQueue>().0.extend(sources);
    });
}

/// Files and folders waiting to be copied into the project.
#[derive(Resource, Default)]
pub(in crate::ui) struct ImportQueue(Vec<PathBuf>);

/// Files dropped on the window are imported. Wayland does not deliver them yet.
pub(in crate::ui) fn import_dropped_files(
    mut drops: MessageReader<FileDragAndDrop>,
    mut queue: ResMut<ImportQueue>,
) {
    for drop in drops.read() {
        if let FileDragAndDrop::DroppedFile { path_buf, .. } = drop {
            queue.0.push(path_buf.clone());
        }
    }
}

/// Copies the waiting files into the folder that is open in the Assets panel.
fn start_import(world: &mut World) {
    if world.contains_resource::<SourceImport>() || world.resource::<ImportQueue>().0.is_empty() {
        return;
    }
    let sources = std::mem::take(&mut world.resource_mut::<ImportQueue>().0);
    let root = match project_assets_folder(world) {
        Ok(root) => root,
        Err(error) => return import_error(world, error.to_string()),
    };
    let project = world.resource::<ProjectRoot>().0.clone();
    let folder = world
        .resource::<AssetBrowserState>()
        .project_folder()
        .unwrap_or_default();
    let task = IoTaskPool::get().spawn(async move {
        let files = crate::project_assets::import(&sources, &root, &folder)
            .map_err(|error| error.to_string())?;
        let first = files.into_iter().next().ok_or("The folder is empty")?;
        Ok(AssetPath::from_path_buf(first).with_source(PROJECT_ASSET_SOURCE))
    });
    world.insert_resource(SourceImport {
        task,
        project,
        entities: world.resource_ref::<Selection>().last_changed(),
        assets: world.resource_ref::<AssetSelection>().last_changed(),
    });
}

#[derive(Resource)]
struct SourceImport {
    task: Task<Result<AssetPath<'static>, String>>,
    project: PathBuf,
    entities: Tick,
    assets: Tick,
}

pub(in crate::ui) fn finish_source_import(world: &mut World) {
    start_import(world);
    let Some(result) = world
        .get_resource_mut::<SourceImport>()
        .and_then(|mut import| check_ready(&mut import.task))
    else {
        return;
    };
    let import = world.remove_resource::<SourceImport>().unwrap();
    match result {
        Ok(path) => {
            if world
                .get_resource::<ProjectRoot>()
                .is_some_and(|project| project.0 == import.project)
                && world.resource_ref::<Selection>().last_changed() == import.entities
                && world.resource_ref::<AssetSelection>().last_changed() == import.assets
            {
                world.resource_mut::<AssetSelection>().0 = Some((path, import.entities));
            }
        }
        Err(error) => import_error(world, error),
    }
}

fn import_error(world: &mut World, error: String) {
    crate::dialog::message(world, "Could not import", error);
}

#[derive(Component, Clone, Default)]
pub(in crate::ui) struct ImportBody;

#[derive(Component, Clone, Default)]
struct SettingsStatus;

#[derive(Component)]
pub(in crate::ui) struct PreviewRequest {
    path: AssetPath<'static>,
    details: Handle<AssetDetails>,
}

#[derive(Component, Clone, Default)]
pub(in crate::ui) struct PreviewBody;

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(in crate::ui) fn refresh_asset_preview(
    server: Res<AssetServer>,
    details: Option<Res<Assets<AssetDetails>>>,
    request: Query<&PreviewRequest>,
    body: Query<Entity, With<PreviewBody>>,
    mut shown: Local<Option<(Entity, AssetPath<'static>, String)>>,
    extensions: Res<crate::extensions::Extensions>,
    mut events: MessageReader<AssetEvent<AssetDetails>>,
    mut commands: Commands,
) {
    let (Ok(request), Ok(body), Some(details)) = (request.single(), body.single(), details) else {
        *shown = None;
        return;
    };
    let result = details.get(&request.details).map(|details| &details.0);
    let data = result.and_then(|result| result.as_ref().ok());
    let description = match server.get_load_state(request.details.id()) {
        Some(LoadState::Failed(error)) => format!("Import failed: {error}"),
        _ => match result {
            Some(Ok(data)) => {
                if let Some(size) = data.dimensions {
                    format!("{} × {}", size.x, size.y)
                } else if let Some(label) = request.path.label() {
                    match data.labels.iter().find(|(name, _, _)| name == label) {
                        Some((_, kind, _)) => format!("{label} · {kind}"),
                        None => format!("Import did not produce {label}"),
                    }
                } else {
                    format!("{} · {} subassets", data.root_type, data.labels.len())
                }
            }
            Some(Err(error)) => format!("Import failed: {error}"),
            None => "Importing…".into(),
        },
    };
    let modified = events
        .read()
        .any(|event| event.is_modified(request.details.id()));
    let current = (body, request.path.clone(), description.clone());
    if !modified && shown.as_ref() == Some(&current) {
        return;
    }
    *shown = Some(current);
    let mut children: Vec<Box<dyn Scene>> = vec![Box::new(wrapped_label(description, ink::DIM))];
    if let Some(data) = data
        && let (Some(image), Some(size)) = (&data.thumbnail, data.dimensions)
    {
        let texture = image.clone();
        let scale = (192.0 / size.max_element() as f32).min(1.0);
        let width = px(size.x as f32 * scale);
        let ratio = size.x as f32 / size.y as f32;
        children.push(Box::new(bsn! {
            ImageNode { image: {texture} }
            Node { width, max_width: percent(100), aspect_ratio: {Some(ratio)}, flex_shrink: 0.0 }
        }));
    }
    if let Some(data) = data {
        let preview = if let Some(label) = request.path.label() {
            data.labels
                .iter()
                .find(|(name, _, _)| name == label)
                .map(|(_, _, kind)| (*kind, request.path.clone()))
        } else if let Some(path) = &data.preview_scene {
            Some((std::any::TypeId::of::<WorldAsset>(), path.clone()))
        } else {
            Some((data.root_type_id, request.path.clone()))
        };
        if let Some((kind, path)) = &preview
            && let Some(draw) = extensions.preview(*kind)
        {
            children.push(draw(&server, path.clone()));
        }
        if let Some((kind, path)) = preview
            && kind == std::any::TypeId::of::<StandardMaterial>()
            && !super::material::is_editable(&path)
        {
            children.push(Box::new(bsn! {
                @wide_button(icons::PLUS, "New Material from This…")
                TabIndex(0)
                on(super::material::copy_material)
            }));
        }
    }
    commands
        .entity(body)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {children} ] });
}

pub(super) fn content() -> impl Scene {
    bsn! {
        ImportBody
        ScrollArea
        Node {
            display: Display::None,
            flex_grow: 1.0,
            flex_direction: FlexDirection::Column,
            min_height: px(0),
            padding: UiRect::all(px(8)),
            row_gap: px(8),
            overflow: Overflow::scroll_y(),
        }
    }
}

enum LoaderSettings {
    Image(ImageLoaderSettings),
    Gltf(GltfLoaderSettings),
}

struct Draft {
    file: PathBuf,
    original: Option<Vec<u8>>,
    settings: LoaderSettings,
}

impl Draft {
    fn read(
        project: Option<&ProjectRoot>,
        settings: Option<&ProjectSettings>,
        path: &AssetPath,
    ) -> Result<Self, String> {
        if path.source().as_str() != Some(PROJECT_ASSET_SOURCE) {
            return Err("This asset source is read-only.".into());
        }
        let project = project.ok_or("No project is open.")?;
        let extension = path
            .path()
            .extension()
            .and_then(|ext| ext.to_str())
            .unwrap_or_default();
        let image = match extension {
            "gltf" | "glb" => false,
            ext if ImageLoader::SUPPORTED_FILE_EXTENSIONS.contains(&ext) => true,
            _ => return Err("No import settings are available for this file type.".into()),
        };
        let root = project
            .assets(settings)
            .canonicalize()
            .map_err(|err| err.to_string())?;
        let source = root
            .join(path.path())
            .canonicalize()
            .map_err(|err| err.to_string())?;
        if !source.starts_with(&root) || source != root.join(path.path()) {
            return Err("Import settings require a regular project asset path.".into());
        }
        let file = source.with_extension(format!("{}.meta", extension));
        let original = read_sidecar(&file).map_err(|err| err.to_string())?;
        let settings = if image {
            LoaderSettings::Image(read_settings::<ImageLoader>(original.as_deref())?)
        } else {
            LoaderSettings::Gltf(read_settings::<GltfLoader>(original.as_deref())?)
        };
        Ok(Self {
            file,
            original,
            settings,
        })
    }

    fn save(&mut self) -> Result<(), String> {
        let bytes = match &self.settings {
            LoaderSettings::Image(settings) => serialize::<ImageLoader>(settings),
            LoaderSettings::Gltf(settings) => serialize::<GltfLoader>(settings),
        }?;
        let directory = self.file.parent().ok_or("Missing metadata directory.")?;
        let mut temp = tempfile::NamedTempFile::new_in(directory).map_err(|err| err.to_string())?;
        temp.write_all(&bytes).map_err(|err| err.to_string())?;
        temp.as_file().sync_all().map_err(|err| err.to_string())?;
        if read_sidecar(&self.file).map_err(|err| err.to_string())? != self.original {
            return Err("Settings changed on disk. Reselect the asset to reload them.".into());
        }
        if self.original.is_some() {
            temp.persist(&self.file)
        } else {
            temp.persist_noclobber(&self.file)
        }
        .map_err(|err| err.to_string())?;
        self.original = Some(bytes);
        Ok(())
    }
}

fn read_sidecar(file: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::symlink_metadata(file) {
        Ok(metadata) if metadata.is_file() => fs::read(file).map(Some),
        Ok(_) => Err(io::Error::other("Settings sidecar must be a regular file.")),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err),
    }
}

fn read_settings<L: AssetLoader>(bytes: Option<&[u8]>) -> Result<L::Settings, String> {
    let Some(bytes) = bytes else {
        return Ok(L::Settings::default());
    };
    let meta = AssetMeta::<L, ()>::deserialize(bytes).map_err(|err| err.to_string())?;
    if meta.meta_format_version == META_FORMAT_VERSION
        && meta.processed_info.is_none()
        && let AssetAction::Load { loader, settings } = meta.asset
        && loader == type_name::<L>()
    {
        return Ok(settings);
    }
    Err("This sidecar uses an unsupported loader or metadata format.".into())
}

fn serialize<L: AssetLoader>(settings: &L::Settings) -> Result<Vec<u8>, String> {
    let asset = AssetAction::<_, ()>::Load {
        loader: type_name::<L>().into(),
        settings,
    };
    // Serializing borrowed settings uses the same document format as AssetMeta.
    #[derive(serde::Serialize)]
    struct Meta<T> {
        meta_format_version: &'static str,
        asset: T,
    }
    ron::ser::to_string_pretty(
        &Meta {
            meta_format_version: META_FORMAT_VERSION,
            asset,
        },
        ron::ser::PrettyConfig::default(),
    )
    .map(String::into_bytes)
    .map_err(|err| err.to_string())
}

#[derive(Component)]
struct ImportDraft {
    path: AssetPath<'static>,
    data: Draft,
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
pub(in crate::ui) fn sync_import_settings(
    mut assets: ResMut<AssetSelection>,
    entities: Res<Selection>,
    project: Option<Res<ProjectRoot>>,
    settings: Option<Res<ProjectSettings>>,
    mut entity_view: Single<&mut Node, (With<EntityInspector>, Without<ImportBody>)>,
    mut asset_view: Single<(Entity, &mut Node, &mut ScrollPosition), With<ImportBody>>,
    server: Res<AssetServer>,
    mut shown: Local<Option<(AssetPath<'static>, PathBuf)>>,
    mut commands: Commands,
) {
    if assets
        .0
        .as_ref()
        .is_some_and(|(_, tick)| *tick != entities.last_changed())
    {
        assets.0 = None;
    }
    let next = assets.0.as_ref().map(|(path, _)| {
        (
            path.clone(),
            project
                .as_deref()
                .map(|root| root.0.clone())
                .unwrap_or_default(),
        )
    });
    if *shown == next && !assets.is_changed() {
        return;
    }
    let active = next.is_some();
    entity_view.display = if active { Display::None } else { Display::Flex };
    asset_view.1.display = if active { Display::Flex } else { Display::None };
    asset_view.2.0 = Vec2::ZERO;
    let mut container = commands.entity(asset_view.0);
    container
        .despawn_related::<Children>()
        .remove::<ImportDraft>()
        .remove::<PreviewRequest>();
    if let Some((path, _)) = &next {
        let heading = path.to_string();
        let mut scenes: Vec<Box<dyn Scene>> = vec![Box::new(wrapped_label(heading, ink::E6))];
        if let Some(source) = path.source().as_str()
            && server.get_source("editor_inspection").is_ok()
        {
            container.insert(PreviewRequest {
                path: path.clone(),
                details: server.load(inspection_request(source, path.path())),
            });
            scenes.insert(
                1,
                Box::new(bsn! {
                    PreviewBody
                    Node { flex_direction: FlexDirection::Column, row_gap: px(4) }
                }),
            );
        }
        if path.source().as_str() == Some(PROJECT_ASSET_SOURCE) {
            let move_file = FileOperation::Move;
            let delete_file = FileOperation::Delete;
            scenes.extend([
                Box::new(bsn! {
                    @wide_button(icons::FILE, "Move / Rename…")
                    move_file
                    TabIndex(0)
                    on(asset_operation)
                }) as Box<dyn Scene>,
                Box::new(bsn! {
                    @wide_button(icons::FILE, "Delete Asset…")
                    delete_file
                    TabIndex(0)
                    on(asset_operation)
                }),
            ]);
        }
        if super::material::is_editable(path) {
            scenes.push(Box::new(super::material::content(path)));
        }
        match Draft::read(project.as_deref(), settings.as_deref(), path) {
            Ok(draft) => {
                scenes.push(Box::new(label("Import Settings", ink::E6)));
                let options = match &draft.settings {
                    LoaderSettings::Image(settings) => vec![
                        (OptionField::Srgb, "sRGB", settings.is_srgb),
                        (
                            OptionField::ExpandGrayscale,
                            "Expand grayscale to RGBA",
                            settings.expand_grayscale,
                        ),
                    ],
                    LoaderSettings::Gltf(settings) => vec![
                        (
                            OptionField::Cameras,
                            "Import cameras",
                            settings.load_cameras,
                        ),
                        (OptionField::Lights, "Import lights", settings.load_lights),
                        (
                            OptionField::Animations,
                            "Import animations",
                            settings.load_animations,
                        ),
                    ],
                };
                scenes.extend(options.into_iter().map(|(field, caption, checked)| {
                    Box::new(option_row(field, caption, checked)) as Box<dyn Scene>
                }));
                if let LoaderSettings::Image(settings) = &draft.settings {
                    scenes.extend(SamplerField::ALL.map(|field| {
                        Box::new(sampler_row(field, field.name(&settings.sampler)))
                            as Box<dyn Scene>
                    }));
                }
                scenes.push(Box::new(bsn! {
                    @wide_button(icons::FILE, "Apply Import Settings")
                    TabIndex(0)
                    on(apply_settings)
                }));
                container.insert(ImportDraft {
                    path: path.clone(),
                    data: draft,
                });
            }
            Err(_) if super::material::is_editable(path) => {}
            Err(message) => scenes.push(Box::new(wrapped_label(message, ink::DIM))),
        }
        scenes.push(Box::new(
            bsn! { @wrapped_label("", ink::DIM) SettingsStatus },
        ));
        container.apply_scene(bsn! { Children [ {scenes} ] });
    }
    *shown = next;
}

pub(super) fn wrapped_label(value: impl Into<String>, color: Color) -> impl Scene {
    bsn! {
        @label(value, color)
        TextLayout { linebreak: LineBreak::WordOrCharacter }
        Node { flex_shrink: 0.0, min_width: px(0) }
    }
}

#[derive(Component, Clone, Copy)]
enum OptionField {
    Srgb,
    ExpandGrayscale,
    Cameras,
    Lights,
    Animations,
}

fn option_row(field: OptionField, caption: &'static str, checked: bool) -> impl Scene {
    let checked = checked.then_some(bsn! { Checked });
    bsn! {
        Node { column_gap: px(6), align_items: AlignItems::Center }
        Children [
            @FeathersCheckbox
            TabIndex(0)
            field
            @{checked}
            on(change_option)
            --
            @label(caption, ink::D1D1)
        ]
    }
}

/// How a material reads a texture.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum SamplerField {
    Filter,
    Wrap,
    Anisotropy,
}

const FILTERS: [(&str, ImageFilterMode); 2] = [
    ("Smooth", ImageFilterMode::Linear),
    ("Pixelated", ImageFilterMode::Nearest),
];
const WRAPS: [(&str, ImageAddressMode); 3] = [
    ("Clamp to edge", ImageAddressMode::ClampToEdge),
    ("Repeat", ImageAddressMode::Repeat),
    ("Repeat mirrored", ImageAddressMode::MirrorRepeat),
];
const ANISOTROPY: [(&str, u16); 5] = [("Off", 1), ("2×", 2), ("4×", 4), ("8×", 8), ("16×", 16)];

/// The settings in a sampler. Games read textures smoothly and clamped by default.
fn sampler_settings(sampler: &ImageSampler) -> ImageSamplerDescriptor {
    match sampler {
        ImageSampler::Default => ImageSamplerDescriptor::linear(),
        ImageSampler::Descriptor(settings) => settings.clone(),
    }
}

impl SamplerField {
    const ALL: [Self; 3] = [Self::Filter, Self::Wrap, Self::Anisotropy];

    fn choices(self) -> Vec<&'static str> {
        match self {
            Self::Filter => FILTERS.map(|(name, _)| name).to_vec(),
            Self::Wrap => WRAPS.map(|(name, _)| name).to_vec(),
            Self::Anisotropy => ANISOTROPY.map(|(name, _)| name).to_vec(),
        }
    }

    fn name(self, sampler: &ImageSampler) -> &'static str {
        let settings = sampler_settings(sampler);
        match self {
            Self::Filter => find_name(&FILTERS, settings.mag_filter),
            Self::Wrap => find_name(&WRAPS, settings.address_mode_u),
            Self::Anisotropy => find_name(&ANISOTROPY, settings.anisotropy_clamp),
        }
    }

    fn choose(self, sampler: &mut ImageSampler, index: usize) {
        let mut settings = sampler_settings(sampler);
        match self {
            Self::Filter => {
                let filter = FILTERS[index].1;
                settings.set_filter(filter);
                // The graphics API allows anisotropy only for smooth textures.
                if matches!(filter, ImageFilterMode::Nearest) {
                    settings.anisotropy_clamp = 1;
                }
            }
            Self::Wrap => {
                settings.set_address_mode(WRAPS[index].1);
            }
            Self::Anisotropy => {
                settings.set_anisotropic_filter(ANISOTROPY[index].1);
            }
        }
        *sampler = ImageSampler::Descriptor(settings);
    }
}

fn find_name<T: PartialEq>(choices: &[(&'static str, T)], value: T) -> &'static str {
    choices
        .iter()
        .find(|(_, choice)| *choice == value)
        .map_or("Custom", |(name, _)| name)
}

fn sampler_row(field: SamplerField, current: &'static str) -> impl Scene {
    let caption = match field {
        SamplerField::Filter => "Filter",
        SamplerField::Wrap => "Outside the image",
        SamplerField::Anisotropy => "Sharpness at flat angles",
    };
    bsn! {
        Node { flex_direction: FlexDirection::Column, row_gap: px(3), flex_shrink: 0.0 }
        Children [
            @label(caption, ink::D1D1)
            --
            Button
            TabIndex(0)
            field
            Node {
                height: px(22),
                padding: UiRect::horizontal(px(5)),
                align_items: AlignItems::Center,
                justify_content: JustifyContent::SpaceBetween,
                border_radius: BorderRadius::all(px(3)),
            }
            BackgroundColor(colors::ITEM_BG)
            on(open_sampler_choices)
            Children [
                @label(current, ink::E6) Pickable::IGNORE
                --
                @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::C4C4) Pickable::IGNORE
            ]
        ]
    }
}

#[derive(Component, Clone, Copy)]
struct SamplerChoice(SamplerField, usize);

fn open_sampler_choices(
    event: On<Activate>,
    buttons: Query<(&SamplerField, &ComputedNode, &UiGlobalTransform)>,
    root: super::PopupRoot,
    menus: Query<Entity, With<PopupMenu>>,
    mut commands: Commands,
) {
    let Ok((&field, node, transform)) = buttons.get(event.entity) else {
        return;
    };
    let items = field
        .choices()
        .into_iter()
        .enumerate()
        .map(|(index, title)| {
            let choice = SamplerChoice(field, index);
            Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                choice
                on(choose_sampler)
            }) as Box<dyn Scene>
        })
        .collect();
    super::show_component_menu(node, transform, *root, &menus, items, "", &mut commands);
}

fn choose_sampler(
    event: On<Activate>,
    choices: Query<&SamplerChoice>,
    mut drafts: Query<&mut ImportDraft>,
    fields: Query<(&SamplerField, &Children)>,
    mut texts: Query<&mut Text>,
) {
    let (Ok(&SamplerChoice(field, index)), Ok(mut draft)) =
        (choices.get(event.entity), drafts.single_mut())
    else {
        return;
    };
    let LoaderSettings::Image(settings) = &mut draft.data.settings else {
        return;
    };
    field.choose(&mut settings.sampler, index);
    for (field, children) in &fields {
        if let Some(mut text) = children
            .first()
            .and_then(|&child| texts.get_mut(child).ok())
        {
            text.0 = field.name(&settings.sampler).into();
        }
    }
}

fn change_option(
    event: On<ValueChange<bool>>,
    fields: Query<&OptionField>,
    mut drafts: Query<&mut ImportDraft>,
    mut commands: Commands,
) {
    let (Ok(field), Ok(mut draft)) = (fields.get(event.source), drafts.single_mut()) else {
        return;
    };
    let value = event.value;
    match (field, &mut draft.data.settings) {
        (OptionField::Srgb, LoaderSettings::Image(settings)) => settings.is_srgb = value,
        (OptionField::ExpandGrayscale, LoaderSettings::Image(settings)) => {
            settings.expand_grayscale = value
        }
        (OptionField::Cameras, LoaderSettings::Gltf(settings)) => settings.load_cameras = value,
        (OptionField::Lights, LoaderSettings::Gltf(settings)) => settings.load_lights = value,
        (OptionField::Animations, LoaderSettings::Gltf(settings)) => {
            settings.load_animations = value
        }
        _ => return,
    }
    if value {
        commands.entity(event.source).insert(Checked);
    } else {
        commands.entity(event.source).remove::<Checked>();
    }
}

fn apply_settings(
    _: On<Activate>,
    assets: Res<AssetSelection>,
    entities: Res<Selection>,
    mut drafts: Query<&mut ImportDraft>,
    mut status: Query<&mut Text, With<SettingsStatus>>,
    server: Res<AssetServer>,
) {
    let (Some((path, tick)), Ok(mut draft), Ok(mut status)) =
        (&assets.0, drafts.single_mut(), status.single_mut())
    else {
        return;
    };
    if *tick != entities.last_changed() || path != &draft.path {
        return;
    }
    status.0 = match draft.data.save() {
        Ok(()) => {
            server.reload(path.without_label());
            reload_asset_inspection(&server, path);
            "Import settings saved.".into()
        }
        Err(err) => format!("Could not save import settings: {err}"),
    };
}

#[derive(Component, Clone, Copy)]
enum FileOperation {
    Move,
    Delete,
}

fn asset_operation(event: On<Activate>, actions: Query<&FileOperation>, mut commands: Commands) {
    if let Ok(&action) = actions.get(event.entity) {
        commands.queue(move |world: &mut World| change_selected_asset(world, action));
    }
}

pub(crate) fn move_selected_asset(world: &mut World) {
    change_selected_asset(world, FileOperation::Move);
}

pub(crate) fn delete_selected_asset(world: &mut World) {
    change_selected_asset(world, FileOperation::Delete);
}

/// The selected file of the project, relative to its assets folder.
pub(in crate::ui) fn selected_project_asset(world: &World) -> Option<PathBuf> {
    let path = world.resource::<AssetSelection>().path()?;
    (path.source().as_str() == Some(PROJECT_ASSET_SOURCE)).then(|| path.path().to_owned())
}

fn change_selected_asset(world: &mut World, action: FileOperation) {
    let Some(path) = selected_project_asset(world) else {
        return asset_change_error(world, "Select a file of the project first.".into());
    };
    if let Err(error) = change_asset(world, &path, action) {
        asset_change_error(world, error.to_string());
    }
}

/// Selects the asset under the pointer and opens its menu.
pub(in crate::ui) fn asset_menu(
    mut click: On<PointerClick>,
    assets: Query<&AssetTarget>,
    mut commands: Commands,
) {
    if click.button != PointerButton::Secondary {
        return;
    }
    let Ok(target) = assets.get(click.entity).cloned() else {
        return;
    };
    click.propagate(false);
    let position = click.pointer.position;
    commands.queue(move |world: &mut World| {
        let tick = world.resource_ref::<Selection>().last_changed();
        world.resource_mut::<AssetSelection>().0 = Some((target.0, tick));
        crate::ui::context_menu::open(world, position, crate::ui::context_menu::ASSET);
    });
}

/// Shows an asset in the Inspector.
pub(crate) fn show_asset(world: &mut World, path: AssetPath<'static>) {
    let tick = world.resource_ref::<Selection>().last_changed();
    world.resource_mut::<AssetSelection>().set(path, tick);
}

fn change_asset(
    world: &mut World,
    source: &Path,
    action: FileOperation,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::project_assets::asset_root;
    if world.contains_resource::<PendingAssetChange>() {
        return Err("An asset operation is already indexing project references".into());
    }
    let root = asset_root(
        world.resource::<ProjectRoot>(),
        world.get_resource::<ProjectSettings>(),
    )?;
    let source = source.to_owned();
    match action {
        FileOperation::Move => {
            let picker = rfd::AsyncFileDialog::new()
                .set_title("Move or rename project asset")
                .set_directory(root.join(source.parent().unwrap_or(Path::new(""))))
                .set_file_name(source.file_name().unwrap_or_default().to_string_lossy());
            crate::dialog::save_file(world, picker, move |world, destination| {
                let Some(destination) = destination else {
                    return;
                };
                let result = crate::project_assets::relative_to(&root, &destination)
                    .and_then(|path| index_asset_change(world, root.clone(), source, Some(path)));
                if let Err(error) = result {
                    asset_change_error(world, error.to_string());
                }
            });
            Ok(())
        }
        FileOperation::Delete => index_asset_change(world, root, source, None),
    }
}

fn index_asset_change(
    world: &mut World,
    root: PathBuf,
    source: PathBuf,
    destination: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::project_assets::AssetChangeContext;
    let context = AssetChangeContext::capture(world)?;
    let task = IoTaskPool::get().spawn(async move {
        let plan = context
            .prepare(&source, destination.as_deref())
            .map_err(|error| error.to_string())?;
        Ok((plan, root, source, destination))
    });
    world.insert_resource(PendingAssetChange(task));
    Ok(())
}

type AssetChangeResult = Result<
    (
        crate::project_assets::AssetChange,
        PathBuf,
        PathBuf,
        Option<PathBuf>,
    ),
    String,
>;

#[derive(Resource)]
struct PendingAssetChange(Task<AssetChangeResult>);

pub(in crate::ui) fn finish_asset_change(world: &mut World) {
    let Some(result) = world
        .get_resource_mut::<PendingAssetChange>()
        .and_then(|mut pending| check_ready(&mut pending.0))
    else {
        return;
    };
    world.remove_resource::<PendingAssetChange>();
    match result {
        Ok((plan, root, source, destination)) => {
            confirm_asset_change(world, plan, root, source, destination);
        }
        Err(error) => asset_change_error(world, error),
    }
}

fn asset_change_error(world: &mut World, error: String) {
    crate::dialog::message(world, "Could not change project asset", error);
}

fn confirm_asset_change(
    world: &mut World,
    plan: crate::project_assets::AssetChange,
    root: PathBuf,
    source: PathBuf,
    destination: Option<PathBuf>,
) {
    let mut message = match &destination {
        Some(path) => format!("Move {} to {}?", source.display(), path.display()),
        None => format!("Permanently delete {}?", source.display()),
    };
    if !plan.documents.is_empty() {
        message.push_str("\n\nAffected scenes and materials:");
        for path in &plan.documents {
            message.push_str(&format!("\n{}", path.display()));
        }
    }
    if !plan.models.is_empty() {
        message.push_str("\n\nAffected glTF models:");
        for path in &plan.models {
            message.push_str(&format!("\n{}", path.display()));
        }
    }
    if !plan.unreadable.is_empty() {
        message.push_str(
            "\n\nThese files could not be read. They do not mention the asset and stay unchanged:",
        );
        for path in &plan.unreadable {
            message.push_str(&format!("\n{}", path.display()));
        }
    }
    if destination.is_none() && (!plan.documents.is_empty() || !plan.models.is_empty()) {
        message.push_str("\n\nRemove these asset references before deleting the file.");
        crate::dialog::message(world, "Asset is referenced", message);
        return;
    }
    if !plan.open_tabs.is_empty() {
        message.push_str("\n\nAffected open scenes will reload with a fresh undo history.");
    }
    let action = if destination.is_some() {
        "Move"
    } else {
        "Delete"
    };
    crate::dialog::ask(
        world,
        "Project asset change",
        message,
        &[action, "Cancel"],
        move |world, choice| {
            if choice == Some(0)
                && let Err(error) = apply_asset_change(world, plan, &root, &source, destination)
            {
                asset_change_error(world, error.to_string());
            }
        },
    );
}

fn apply_asset_change(
    world: &mut World,
    plan: crate::project_assets::AssetChange,
    root: &Path,
    source: &Path,
    destination: Option<PathBuf>,
) -> Result<(), Box<dyn std::error::Error>> {
    use crate::scene_file::{SceneDocuments, close_tab, open_tab, select_tab};

    let active_id = {
        let docs = world.resource::<SceneDocuments>();
        docs.tabs[docs.active].id
    };
    let tabs: Vec<_> = world
        .resource::<SceneDocuments>()
        .tabs
        .iter()
        .filter_map(|tab| {
            if !plan.open_tabs.contains(&tab.id) {
                return None;
            }
            let mut path = tab.path.clone()?;
            if path == root.join(source) {
                path = root.join(destination.as_ref()?);
            }
            Some((tab.id, path))
        })
        .collect();
    let close = plan.open_tabs.clone();
    plan.commit(world)?;
    for id in close {
        close_tab(world, id);
    }
    for (_, path) in tabs
        .iter()
        .filter(|(id, _)| *id != active_id)
        .chain(tabs.iter().filter(|(id, _)| *id == active_id))
    {
        open_tab(world, path);
    }
    select_tab(world, active_id);
    let selected = destination.map(|path| {
        let tick = world.resource_ref::<Selection>().last_changed();
        (
            AssetPath::from_path_buf(path).with_source(PROJECT_ASSET_SOURCE),
            tick,
        )
    });
    world.resource_mut::<AssetSelection>().0 = selected;
    Ok(())
}

/// The assets folder of the project, which is created if it is missing.
pub(super) fn project_assets_folder(world: &World) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let project = world
        .get_resource::<ProjectRoot>()
        .ok_or("No project is open")?;
    let settings = world.get_resource::<ProjectSettings>();
    fs::create_dir_all(project.assets(settings))?;
    Ok(crate::project_assets::asset_root(project, settings)?)
}

pub(in crate::ui) fn create_scene_asset(_: On<Activate>, mut commands: Commands) {
    use crate::project_assets::{asset_file, create_scene, relative_to};

    fn show(world: &mut World, error: &str) {
        crate::dialog::message(world, "Could not create scene asset", error);
    }
    fn create(
        world: &mut World,
        root: &Path,
        path: &Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let path = asset_file(root, &relative_to(root, path)?)?;
        if !path.to_string_lossy().ends_with(".scn.ron") {
            return Err("Give the scene a .scn.ron extension".into());
        }
        create_scene(world, &path)?;
        crate::scene_file::open_tab(world, &path);
        Ok(())
    }

    commands.queue(|world: &mut World| {
        let root = match project_assets_folder(world) {
            Ok(root) => root,
            Err(error) => return show(world, &error.to_string()),
        };
        let picker = rfd::AsyncFileDialog::new()
            .set_title("Create reusable scene")
            .set_directory(&root)
            .set_file_name("New Scene.scn.ron")
            .add_filter("Bevy scene", &["scn.ron"]);
        crate::dialog::save_file(world, picker, move |world, path| {
            if let Some(path) = path
                && let Err(error) = create(world, &root, &path)
            {
                show(world, &error.to_string());
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn project_asset(filename: &str) -> (tempfile::TempDir, ProjectRoot, AssetPath<'static>) {
        let dir = tempfile::tempdir().unwrap();
        let root = ProjectRoot(dir.path().to_owned());
        let assets = dir.path().join("assets");
        fs::create_dir(&assets).unwrap();
        fs::write(assets.join(filename), []).unwrap();
        let path = AssetPath::from_path_buf(filename.into()).with_source(PROJECT_ASSET_SOURCE);
        (dir, root, path)
    }

    #[test]
    fn import_settings_round_trip_and_detect_external_changes() {
        let (_dir, root, path) = project_asset("test.png");
        let mut draft = Draft::read(Some(&root), None, &path).unwrap();
        let LoaderSettings::Image(settings) = &mut draft.settings else {
            panic!("expected image settings");
        };
        settings.is_srgb = false;
        SamplerField::Anisotropy.choose(&mut settings.sampler, 4);
        SamplerField::Wrap.choose(&mut settings.sampler, 1);
        assert_eq!(SamplerField::Anisotropy.name(&settings.sampler), "16×");
        SamplerField::Filter.choose(&mut settings.sampler, 1);
        draft.save().unwrap();

        let mut reopened = Draft::read(Some(&root), None, &path).unwrap();
        let LoaderSettings::Image(settings) = &mut reopened.settings else {
            panic!("expected image settings");
        };
        assert!(!settings.is_srgb);
        let names = SamplerField::ALL.map(|field| field.name(&settings.sampler));
        assert_eq!(names, ["Pixelated", "Repeat", "Off"]);
        settings.expand_grayscale = false;
        fs::write(&reopened.file, b"external edit").unwrap();
        assert!(reopened.save().is_err());
        assert_eq!(fs::read(&reopened.file).unwrap(), b"external edit");
    }

    #[test]
    fn labeled_assets_share_source_settings_and_embedded_sources_are_read_only() {
        let (_dir, root, path) = project_asset("test.gltf");
        let mut draft = Draft::read(Some(&root), None, &path.clone().with_label("Scene0")).unwrap();
        let LoaderSettings::Gltf(settings) = &mut draft.settings else {
            panic!("expected glTF settings");
        };
        settings.load_cameras = false;
        draft.save().unwrap();
        let reopened = Draft::read(Some(&root), None, &path).unwrap();
        assert!(
            matches!(reopened.settings, LoaderSettings::Gltf(settings) if !settings.load_cameras)
        );
        assert!(Draft::read(Some(&root), None, &path.with_source("embedded")).is_err());
    }

    #[test]
    fn asset_activation_shows_import_settings_until_entity_is_reselected() {
        let (_dir, root, path) = project_asset("test.png");
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin::default(),
            bevy::scene::ScenePlugin,
        ))
        .init_resource::<Selection>()
        .init_resource::<AssetSelection>()
        .init_asset::<Font>()
        .init_asset::<bevy_ui_svg::Svg>()
        .insert_resource(root)
        .add_systems(Update, sync_import_settings);
        let entity = app.world_mut().spawn_empty().id();
        let entity_view = app
            .world_mut()
            .spawn((EntityInspector, Node::default()))
            .id();
        let asset_view = app
            .world_mut()
            .spawn((ImportBody, Node::default(), ScrollPosition::default()))
            .id();
        let asset = app
            .world_mut()
            .spawn(AssetTarget(path))
            .observe(activate_asset)
            .id();
        app.world_mut().resource_mut::<Selection>().select(entity);
        app.update();

        app.world_mut().trigger(Activate { entity: asset });
        app.update();
        let world = app.world();
        assert_eq!(
            world.get::<Node>(entity_view).unwrap().display,
            Display::None
        );
        assert_eq!(
            world.get::<Node>(asset_view).unwrap().display,
            Display::Flex
        );
        assert!(world.get::<ImportDraft>(asset_view).is_some());

        let world = app.world_mut();
        let field = world
            .query::<(Entity, &OptionField)>()
            .iter(world)
            .find_map(|(entity, field)| matches!(field, OptionField::Srgb).then_some(entity))
            .unwrap();
        world.trigger(ValueChange {
            source: field,
            value: false,
            is_final: true,
        });
        let mut apply = world.query::<(Entity, &Children)>();
        let button = apply
            .iter(world)
            .find_map(|(entity, children)| {
                children
                    .iter()
                    .any(|child| {
                        world
                            .get::<Text>(child)
                            .is_some_and(|text| text.0 == "Apply Import Settings")
                    })
                    .then_some(entity)
            })
            .unwrap();
        world.trigger(Activate { entity: button });
        let file = world
            .resource::<ProjectRoot>()
            .0
            .join("assets/test.png.meta");
        let bytes = fs::read(file).unwrap();
        assert!(!read_settings::<ImageLoader>(Some(&bytes)).unwrap().is_srgb);

        app.world_mut().resource_mut::<Selection>().select(entity);
        app.update();
        let world = app.world();
        assert_eq!(
            world.get::<Node>(entity_view).unwrap().display,
            Display::Flex
        );
        assert_eq!(
            world.get::<Node>(asset_view).unwrap().display,
            Display::None
        );
        assert!(world.get::<ImportDraft>(asset_view).is_none());
    }
}
