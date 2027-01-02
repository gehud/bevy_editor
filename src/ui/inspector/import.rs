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
        meta::{AssetAction, AssetActionMinimal, AssetMeta, AssetMetaMinimal, META_FORMAT_VERSION},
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

use bevy_editor_runtime::{processing::Processing, texture::TextureSettings};

use super::EntityInspector;
use crate::{
    editing::Selection,
    project::{PROJECT_ASSET_SOURCE, ProjectRoot, ProjectSettings},
    project_assets::{RootPath, Roots},
    ui::{
        asset_browser::{
            AssetBrowserState, AssetDetails, inspection_request, reload_asset_inspection,
        },
        asset_files::selects_more,
        icons,
        style::{colors, icon_sq, ink, label},
        widgets::{PopupMenu, wide_button},
    },
};

#[derive(Resource, Default)]
pub(in crate::ui) struct AssetSelection(Option<(AssetPath<'static>, Tick)>);

impl AssetSelection {
    pub(in crate::ui) fn path(&self) -> Option<&AssetPath<'static>> {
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
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut selection: ResMut<AssetSelection>,
) {
    if event.button == PointerButton::Primary
        && !selects_more(keys.as_deref())
        && let Ok(target) = assets.get(event.entity)
    {
        selection.0 = Some((target.0.clone(), entities.last_changed()));
    }
}

pub(in crate::ui) fn activate_asset(
    event: On<Activate>,
    assets: Query<&AssetTarget>,
    entities: Res<Selection>,
    keys: Option<Res<ButtonInput<KeyCode>>>,
    mut selection: ResMut<AssetSelection>,
) {
    if !selects_more(keys.as_deref())
        && let Ok(target) = assets.get(event.entity)
    {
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
        let importers = &world.resource::<crate::extensions::Extensions>().importers;
        let custom: Vec<&str> = importers
            .iter()
            .flat_map(|importer| importer.extensions.iter().copied())
            .collect();
        let all = [images, MODELS, AUDIO, FONTS, &custom].concat();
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
    let folder = world.resource::<AssetBrowserState>().target_folder();
    let root = asset_roots(world).and_then(|roots| {
        let root = roots.folder(&folder.root)?;
        fs::create_dir_all(root)?;
        Ok(root.to_owned())
    });
    let root = match root {
        Ok(root) => root,
        Err(error) => return import_error(world, error.to_string()),
    };
    let project = world.resource::<ProjectRoot>().0.clone();
    let importers = world
        .resource::<crate::extensions::Extensions>()
        .importers
        .clone();
    let task = IoTaskPool::get().spawn(async move {
        let files = crate::project_assets::import(&sources, &root, &folder.path, &importers)
            .map_err(|error| error.to_string())?;
        let first = files.into_iter().next().ok_or("The folder is empty")?;
        Ok(RootPath::new(folder.root, first).asset())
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
    (registry, settings): (Res<AppTypeRegistry>, Option<Res<ProjectSettings>>),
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
            && super::asset_file::can_copy(&registry.read(), settings.as_deref(), kind, &path)
        {
            children.push(Box::new(bsn! {
                @wide_button(icons::PLUS, "New Asset from This…")
                TabIndex(0)
                on(super::asset_file::copy_asset)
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
    Image(ImageImport),
    Gltf(GltfLoaderSettings),
}

struct ImageImport {
    loader: ImageLoaderSettings,
    compression: Compression,
    /// Whether to store a compressed texture with smaller versions of itself.
    mipmaps: bool,
}

/// When a texture is stored in a format for graphics cards.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Compression {
    /// In exported games, if only materials and models use the texture.
    Automatic,
    Always,
    Never,
}

const COMPRESSIONS: [(&str, Compression); 3] = [
    ("Automatic", Compression::Automatic),
    ("Always", Compression::Always),
    ("Never", Compression::Never),
];

impl ImageImport {
    fn read(bytes: Option<&[u8]>, mipmaps: bool) -> Result<Self, String> {
        if let Some(settings) = bytes.and_then(TextureSettings::read) {
            return Ok(Self {
                loader: settings.loader,
                compression: match settings.compress {
                    true => Compression::Always,
                    false => Compression::Never,
                },
                mipmaps: settings.mipmaps,
            });
        }
        Ok(Self {
            loader: read_settings::<ImageLoader>(bytes)?,
            compression: Compression::Automatic,
            mipmaps,
        })
    }

    fn serialize(&self) -> Result<Vec<u8>, String> {
        if self.compression == Compression::Automatic {
            return serialize::<ImageLoader>(&self.loader);
        }
        let settings = TextureSettings {
            loader: self.loader.clone(),
            compress: self.compression == Compression::Always,
            mipmaps: self.mipmaps,
        };
        Ok(settings.meta())
    }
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
        let place = RootPath::of(path, settings).ok_or("This asset is read-only.")?;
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
        let roots = Roots::read(project, settings).map_err(|err| err.to_string())?;
        let root = (roots.folder(&place.root)).map_err(|err| err.to_string())?;
        let source = root
            .join(path.path())
            .canonicalize()
            .map_err(|err| err.to_string())?;
        if !source.starts_with(root) || source != root.join(path.path()) {
            return Err("Import settings require a regular project asset path.".into());
        }
        let file = source.with_extension(format!("{}.meta", extension));
        let original = read_sidecar(&file).map_err(|err| err.to_string())?;
        let settings = if image {
            let mipmaps = settings.is_some_and(|settings| settings.mipmaps);
            LoaderSettings::Image(ImageImport::read(original.as_deref(), mipmaps)?)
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
            LoaderSettings::Image(image) => image.serialize(),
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

pub(crate) fn read_settings<L: AssetLoader>(bytes: Option<&[u8]>) -> Result<L::Settings, String> {
    let Some(bytes) = bytes else {
        return Ok(L::Settings::default());
    };
    if let Ok(meta) = ron::de::from_bytes::<AssetMetaMinimal>(bytes)
        && let AssetActionMinimal::Process { processor } = meta.asset
    {
        return Err(format!(
            "This file is processed by {processor}. Its settings are in the .meta file."
        ));
    }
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

pub(crate) fn serialize<L: AssetLoader>(settings: &L::Settings) -> Result<Vec<u8>, String> {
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
    registry: Res<AppTypeRegistry>,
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
        if RootPath::of(path, settings.as_deref()).is_some() {
            scenes.extend(crate::ui::asset_files::buttons());
        }
        if super::asset_file::editable(&registry.read(), settings.as_deref(), path).is_some() {
            scenes.push(Box::new(super::asset_file::content(path)));
        }
        match Draft::read(project.as_deref(), settings.as_deref(), path) {
            Ok(draft) => {
                scenes.push(Box::new(label("Import Settings", ink::E6)));
                let options = match &draft.settings {
                    LoaderSettings::Image(image) => vec![
                        (OptionField::Srgb, "sRGB", image.loader.is_srgb),
                        (
                            OptionField::ExpandGrayscale,
                            "Expand grayscale to RGBA",
                            image.loader.expand_grayscale,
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
                if let LoaderSettings::Image(image) = &draft.settings {
                    scenes.extend(ImageField::ALL.map(|field| {
                        Box::new(image_row(field, field.name(image))) as Box<dyn Scene>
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
            Err(_)
                if super::asset_file::editable(&registry.read(), settings.as_deref(), path)
                    .is_some() => {}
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

/// How a texture is stored, and how a material reads it.
#[derive(Component, Clone, Copy, PartialEq, Debug)]
enum ImageField {
    Filter,
    Wrap,
    Anisotropy,
    Compression,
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

impl ImageField {
    const ALL: [Self; 4] = [
        Self::Filter,
        Self::Wrap,
        Self::Anisotropy,
        Self::Compression,
    ];

    fn choices(self) -> Vec<&'static str> {
        match self {
            Self::Filter => FILTERS.map(|(name, _)| name).to_vec(),
            Self::Wrap => WRAPS.map(|(name, _)| name).to_vec(),
            Self::Anisotropy => ANISOTROPY.map(|(name, _)| name).to_vec(),
            Self::Compression => COMPRESSIONS.map(|(name, _)| name).to_vec(),
        }
    }

    fn name(self, image: &ImageImport) -> &'static str {
        let settings = sampler_settings(&image.loader.sampler);
        match self {
            Self::Filter => find_name(&FILTERS, settings.mag_filter),
            Self::Wrap => find_name(&WRAPS, settings.address_mode_u),
            Self::Anisotropy => find_name(&ANISOTROPY, settings.anisotropy_clamp),
            Self::Compression => find_name(&COMPRESSIONS, image.compression),
        }
    }

    fn choose(self, image: &mut ImageImport, index: usize) {
        let mut settings = sampler_settings(&image.loader.sampler);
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
            Self::Compression => {
                image.compression = COMPRESSIONS[index].1;
                return;
            }
        }
        image.loader.sampler = ImageSampler::Descriptor(settings);
    }
}

fn find_name<T: PartialEq>(choices: &[(&'static str, T)], value: T) -> &'static str {
    choices
        .iter()
        .find(|(_, choice)| *choice == value)
        .map_or("Custom", |(name, _)| name)
}

fn image_row(field: ImageField, current: &'static str) -> impl Scene {
    let caption = match field {
        ImageField::Filter => "Filter",
        ImageField::Wrap => "Outside the image",
        ImageField::Anisotropy => "Sharpness at flat angles",
        ImageField::Compression => "Compress for graphics cards",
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
            on(open_image_choices)
            Children [
                @label(current, ink::E6) Pickable::IGNORE
                --
                @icon_sq(icons::CHEVRON_DOWN, 12.0, ink::C4C4) Pickable::IGNORE
            ]
        ]
    }
}

#[derive(Component, Clone, Copy)]
struct ImageChoice(ImageField, usize);

fn open_image_choices(
    event: On<Activate>,
    buttons: Query<(&ImageField, &ComputedNode, &UiGlobalTransform)>,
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
            let choice = ImageChoice(field, index);
            Box::new(bsn! {
                @FeathersMenuItem { @caption: bsn! { @menu_caption(title) Pickable::IGNORE } }
                choice
                on(choose_image_option)
            }) as Box<dyn Scene>
        })
        .collect();
    super::show_component_menu(node, transform, *root, &menus, items, "", &mut commands);
}

fn choose_image_option(
    event: On<Activate>,
    choices: Query<&ImageChoice>,
    mut drafts: Query<&mut ImportDraft>,
    fields: Query<(&ImageField, &Children)>,
    mut texts: Query<&mut Text>,
) {
    let (Ok(&ImageChoice(field, index)), Ok(mut draft)) =
        (choices.get(event.entity), drafts.single_mut())
    else {
        return;
    };
    let LoaderSettings::Image(image) = &mut draft.data.settings else {
        return;
    };
    field.choose(image, index);
    for (field, children) in &fields {
        if let Some(mut text) = children
            .first()
            .and_then(|&child| texts.get_mut(child).ok())
        {
            text.0 = field.name(image).into();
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
        (OptionField::Srgb, LoaderSettings::Image(image)) => image.loader.is_srgb = value,
        (OptionField::ExpandGrayscale, LoaderSettings::Image(image)) => {
            image.loader.expand_grayscale = value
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
    processing: Option<Res<Processing>>,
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
            // An asset that is processed first is loaded again when that is done.
            if !processing.is_some_and(|processing| processing.file_changed(path)) {
                server.reload(path.without_label());
                reload_asset_inspection(&server, path);
            }
            "Import settings saved.".into()
        }
        Err(err) => format!("Could not save import settings: {err}"),
    };
}

/// The selected file of the project.
pub(crate) fn selected_file(world: &World) -> Option<RootPath> {
    let path = world.resource::<AssetSelection>().path()?;
    RootPath::of(path, world.get_resource::<ProjectSettings>())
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
        crate::ui::context_menu::open(
            world,
            position,
            crate::ui::context_menu::ASSET,
            Some(crate::extensions::CommandPlace::AssetMenu),
        );
    });
}

/// Shows another asset, or nothing, in place of the shown one.
pub(in crate::ui) fn replace_shown_asset(world: &mut World, path: Option<RootPath>) {
    match path {
        Some(path) => show_asset(world, path.asset()),
        None => world.resource_mut::<AssetSelection>().0 = None,
    }
}

/// Shows an asset in the Inspector.
pub(crate) fn show_asset(world: &mut World, path: AssetPath<'static>) {
    let tick = world.resource_ref::<Selection>().last_changed();
    world.resource_mut::<AssetSelection>().set(path, tick);
}

/// The asset folders of the project. Its main one is created if it is missing.
pub(in crate::ui) fn asset_roots(world: &World) -> Result<Roots, Box<dyn std::error::Error>> {
    let project = world
        .get_resource::<ProjectRoot>()
        .ok_or("No project is open")?;
    let settings = world.get_resource::<ProjectSettings>();
    fs::create_dir_all(project.assets(settings))?;
    Ok(Roots::read(project, settings)?)
}

/// The asset folders, and the full path of the folder where new files go: the one that is open in
/// the Assets panel.
pub(in crate::ui) fn place_for_new_files(
    world: &World,
) -> Result<(Roots, PathBuf), Box<dyn std::error::Error>> {
    let roots = asset_roots(world)?;
    let open = world.get_resource::<AssetBrowserState>();
    let folder = match open.map(AssetBrowserState::target_folder) {
        Some(open) => roots.folder(&open.root)?.join(&open.path),
        None => roots.folder(PROJECT_ASSET_SOURCE)?.to_owned(),
    };
    let folder = if folder.is_dir() {
        folder
    } else {
        roots.folder(PROJECT_ASSET_SOURCE)?.to_owned()
    };
    Ok((roots, folder))
}

pub(in crate::ui) fn create_scene_asset(_: On<Activate>, mut commands: Commands) {
    use crate::project_assets::create_scene;

    fn show(world: &mut World, error: &str) {
        crate::dialog::message(world, "Could not create scene asset", error);
    }
    fn create(
        world: &mut World,
        roots: &Roots,
        path: &Path,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let path = roots.full(&roots.locate(path)?)?;
        if !path.to_string_lossy().ends_with(".bsn") {
            return Err("Give the scene a .bsn extension".into());
        }
        create_scene(world, &path)?;
        crate::scene_file::open_tab(world, &path);
        Ok(())
    }

    commands.queue(|world: &mut World| {
        let (roots, folder) = match place_for_new_files(world) {
            Ok(place) => place,
            Err(error) => return show(world, &error.to_string()),
        };
        let picker = rfd::AsyncFileDialog::new()
            .set_title("Create reusable scene")
            .set_directory(folder)
            .set_file_name("New Scene.bsn")
            .add_filter("Bevy scene", &["bsn"]);
        crate::dialog::save_file(world, picker, move |world, path| {
            if let Some(path) = path
                && let Err(error) = create(world, &roots, &path)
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
        let path = crate::project_assets::asset_path(filename).with_source(PROJECT_ASSET_SOURCE);
        (dir, root, path)
    }

    #[test]
    fn import_settings_round_trip_and_detect_external_changes() {
        let (_dir, root, path) = project_asset("test.png");
        let mut draft = Draft::read(Some(&root), None, &path).unwrap();
        let LoaderSettings::Image(image) = &mut draft.settings else {
            panic!("expected image settings");
        };
        image.loader.is_srgb = false;
        ImageField::Anisotropy.choose(image, 4);
        ImageField::Wrap.choose(image, 1);
        assert_eq!(ImageField::Anisotropy.name(image), "16×");
        ImageField::Filter.choose(image, 1);
        draft.save().unwrap();

        let mut reopened = Draft::read(Some(&root), None, &path).unwrap();
        let LoaderSettings::Image(image) = &mut reopened.settings else {
            panic!("expected image settings");
        };
        assert!(!image.loader.is_srgb);
        let names = ImageField::ALL.map(|field| field.name(image));
        assert_eq!(names, ["Pixelated", "Repeat", "Off", "Automatic"]);
        assert!(TextureSettings::read(&fs::read(&reopened.file).unwrap()).is_none());
        ImageField::Compression.choose(image, 2);
        reopened.save().unwrap();
        let meta = TextureSettings::read(&fs::read(&reopened.file).unwrap()).unwrap();
        assert!(!meta.compress && !meta.loader.is_srgb);
        let mut reopened = Draft::read(Some(&root), None, &path).unwrap();
        let LoaderSettings::Image(image) = &mut reopened.settings else {
            panic!("expected image settings");
        };
        assert_eq!(ImageField::Compression.name(image), "Never");
        image.loader.expand_grayscale = false;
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
