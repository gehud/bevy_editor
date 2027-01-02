//! Asset files made in the editor: a RON struct with the fields that differ from the type's
//! defaults. Each asset type has its own file extension.

use std::{
    any::TypeId,
    marker::PhantomData,
    path::{Path, PathBuf},
};

use bevy::{
    asset::{
        AssetLoader, AssetPath, EphemeralHandleBehavior, HandleDeserializeProcessor,
        HandleSerializeProcessor, LoadContext, LoadFromPath, UntypedAssetId, UntypedHandle,
        io::Reader,
    },
    ecs::message::MessageCursor,
    prelude::*,
    reflect::{
        GetTypeRegistration, ReflectFromReflect, ReflectMut, ReflectRef, TypeRegistration,
        TypeRegistry, Typed,
        serde::{SerializationData, TypedReflectDeserializer, TypedReflectSerializer},
    },
};
use serde::de::DeserializeSeed;

use crate::{
    compat::{FormerNames, PathCollector, rename_fields},
    scene::scene_header,
};

const VERSION: u32 = 1;
const VERSION_HEADER: &str = "// bevy_editor_asset_version ";

/// What a type needs to be saved in asset files. `#[derive(Asset, Reflect, Default)]` is enough.
pub trait FileAsset: Asset + Reflect + FromReflect + Typed + GetTypeRegistration + Default {}

impl<T: Asset + Reflect + FromReflect + Typed + GetTypeRegistration + Default> FileAsset for T {}

/// Saves assets of the game's own types in files that the editor creates and edits.
pub trait AssetFileExt {
    /// Files that end with `.` and `extension` hold a `T`, for example `"weapon"` for
    /// `sword.weapon`.
    ///
    /// This replaces `init_asset`, `register_asset_reflect` and an asset loader. Call it in the
    /// project's shared plugin, once for each type.
    ///
    /// # Panics
    ///
    /// Panics if the extension is not usable or belongs to another type.
    fn register_asset_file<T: FileAsset>(&mut self, extension: &'static str) -> &mut Self;
}

impl AssetFileExt for App {
    fn register_asset_file<T: FileAsset>(&mut self, extension: &'static str) -> &mut Self {
        // A second `init_asset` would drop the assets that exist already.
        if !self.world().contains_resource::<Assets<T>>() {
            self.init_asset::<T>();
        }
        self.register_asset_reflect::<T>();
        register::<T>(self, AssetFile::new::<T>(extension));
        self
    }
}

/// Adds the file format for a type that is an asset already.
pub(crate) fn register<T: FileAsset>(app: &mut App, file: AssetFile) {
    let extensions = [file.extension];
    register_format::<T>(app, file);
    let registry = app.world().resource::<AppTypeRegistry>().clone();
    app.register_asset_loader(AssetFileLoader::<T> {
        registry,
        extensions,
        asset: PhantomData,
    });
}

/// Adds the file format without a loader, for files that load as another type than `T`.
pub(crate) fn register_format<T: FileAsset>(app: &mut App, file: AssetFile) {
    let extension = file.extension;
    assert!(
        !extension.starts_with('.')
            && !extension.ends_with(".ron")
            && !["", "ron", "meta", "bsn", "gltf", "glb"].contains(&extension),
        "\"{extension}\" cannot be the extension of an asset file. Use one like \"weapon\"."
    );
    app.register_type::<T>().register_type::<AssetDraft<T>>();
    let registry = app.world().resource::<AppTypeRegistry>().clone();
    {
        let mut registry = registry.write();
        let taken = registry
            .iter()
            .filter(|other| other.type_id() != TypeId::of::<T>())
            .find(|other| {
                other
                    .data::<AssetFile>()
                    .is_some_and(|other| other.extension == extension)
            })
            .map(|other| other.type_info().type_path());
        if let Some(other) = taken {
            panic!("The asset file extension \"{extension}\" already belongs to {other}");
        }
        registry
            .get_mut(TypeId::of::<T>())
            .expect("registered above")
            .insert(file);
    }
}

/// The values of an open asset file. The editor edits them like a scene component.
#[derive(Component, Reflect)]
#[reflect(Component, from_reflect = false)]
#[type_path = "bevy_editor::asset_file"]
pub struct AssetDraft<T: FileAsset>(pub T);

/// Returns whether the asset was modified since the last call.
pub type Watch = Box<dyn FnMut(&World) -> bool + Send + Sync>;

type Finish = fn(&mut dyn Reflect);

/// Type data of asset types that have a file format. Everything here works without knowing the
/// type.
#[derive(Clone)]
pub struct AssetFile {
    /// The type of the values in the file.
    pub type_id: TypeId,
    /// The type that the file loads as. It is another one for files that an asset is made from.
    pub asset_type: TypeId,
    pub extension: &'static str,
    /// The component that holds the values while they are edited: an [`AssetDraft`].
    pub draft_type: TypeId,
    pub default: fn() -> Box<dyn Reflect>,
    /// The values of a loaded asset, unless they can only be read from the file.
    pub copy: fn(&World, UntypedAssetId) -> Option<Box<dyn Reflect>>,
    pub(crate) is_shown: fn(&Self, &World, UntypedAssetId, &dyn Reflect) -> bool,
    pub draft: fn(&World, Entity) -> Option<&dyn Reflect>,
    pub set_draft: fn(&mut World, Entity, Box<dyn Reflect>),
    pub(crate) write_draft: fn(&mut World, Entity, UntypedAssetId, Finish),
    pub watch: fn(UntypedAssetId) -> Watch,
    /// Whether a texture field holds numbers instead of colors.
    pub is_data_texture: Option<fn(&str) -> bool>,
    pub(crate) version_header: &'static str,
    /// Sets the values that reflection does not reach.
    pub(crate) finish: Finish,
    pub(crate) registration: fn() -> TypeRegistration,
}

impl AssetFile {
    pub(crate) fn new<T: FileAsset>(extension: &'static str) -> Self {
        Self {
            type_id: TypeId::of::<T>(),
            asset_type: TypeId::of::<T>(),
            extension,
            draft_type: TypeId::of::<AssetDraft<T>>(),
            default: || Box::new(T::default()),
            copy: |world, id| {
                let asset = world.get_resource::<Assets<T>>()?.get(id.typed::<T>())?;
                Some(Box::new(T::from_reflect(asset)?))
            },
            is_shown: |file, world, id, value| {
                let registry = world.resource::<AppTypeRegistry>().read();
                let encode = |value: &dyn Reflect| file.encode(&registry, value).ok();
                (file.copy)(world, id).is_none_or(|shown| encode(shown.as_ref()) == encode(value))
            },
            draft: |world, entity| {
                let draft = world.get::<AssetDraft<T>>(entity)?;
                Some(&draft.0)
            },
            set_draft: |world, entity, value| {
                if let Ok(value) = value.downcast::<T>()
                    && let Ok(mut entity) = world.get_entity_mut(entity)
                {
                    entity.insert(AssetDraft(*value));
                }
            },
            write_draft: |world, entity, id, finish| {
                let Some(mut value) = world
                    .get::<AssetDraft<T>>(entity)
                    .and_then(|draft| T::from_reflect(&draft.0))
                else {
                    return;
                };
                finish(&mut value);
                if let Some(mut asset) = world.resource_mut::<Assets<T>>().get_mut(id.typed::<T>())
                {
                    *asset = value;
                }
            },
            watch: watch::<T>,
            is_data_texture: None,
            version_header: VERSION_HEADER,
            finish: |_| {},
            registration: TypeRegistration::of::<T>,
        }
    }

    /// Puts the values of the draft into the asset.
    pub fn apply_draft(&self, world: &mut World, entity: Entity, id: UntypedAssetId) {
        (self.write_draft)(world, entity, id, self.finish);
    }

    /// Whether a loaded asset has these values. Also `true` if it is not loaded.
    pub fn is_shown(&self, world: &World, id: UntypedAssetId, value: &dyn Reflect) -> bool {
        (self.is_shown)(self, world, id, value)
    }

    /// The format of a file, by its name.
    pub fn find(registry: &TypeRegistry, path: &Path) -> Option<Self> {
        registry
            .iter()
            .filter_map(|registration| registration.data::<Self>())
            .filter(|file| file.matches(path))
            .max_by_key(|file| file.extension.len())
            .cloned()
    }

    pub fn matches(&self, path: &Path) -> bool {
        has_extension(path, self.extension)
    }

    /// The path with the extension of this format, if it does not have it yet.
    pub fn with_extension(&self, path: &Path) -> PathBuf {
        if self.matches(path) {
            return path.to_owned();
        }
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        path.with_file_name(format!("{name}.{}", self.extension))
    }

    pub fn encode(&self, registry: &TypeRegistry, asset: &dyn Reflect) -> Result<String, String> {
        let handles = HandleSerializeProcessor {
            ephemeral_handle_behavior: EphemeralHandleBehavior::Error,
        };
        let write = |value: &dyn PartialReflect| {
            let value_ref = value.reflect_ref();
            let many = matches!(
                value_ref,
                ReflectRef::List(_) | ReflectRef::Map(_) | ReflectRef::Set(_)
            );
            let value = TypedReflectSerializer::with_processor(value, registry, &handles);
            if many {
                // One item per line.
                let config = ron::ser::PrettyConfig::new().depth_limit(1).new_line("\n");
                ron::ser::to_string_pretty(&value, config)
            } else {
                ron::to_string(&value)
            }
            .map_err(|error| error.to_string())
        };
        let mut text = format!("{}{VERSION}\n", self.version_header);
        let default = (self.default)();
        let (ReflectRef::Struct(fields), ReflectRef::Struct(defaults)) =
            (asset.reflect_ref(), default.reflect_ref())
        else {
            text.push_str(&write(asset.as_partial_reflect())?);
            text.push('\n');
            return Ok(text);
        };
        let skipped = registry.get_type_data::<SerializationData>(self.type_id);
        text.push_str("(\n");
        for (index, (name, value)) in fields.iter_fields().enumerate() {
            let unchanged = defaults
                .field_at(index)
                .is_some_and(|default| value.reflect_partial_eq(default) == Some(true));
            if unchanged || skipped.is_some_and(|skipped| skipped.is_field_skipped(index)) {
                continue;
            }
            let value = write(value).map_err(|error| format!("{name}: {error}"))?;
            let value = value.replace('\n', "\n    ");
            text.push_str(&format!("    {name}: {value},\n"));
        }
        text.push_str(")\n");
        Ok(text)
    }

    /// Reads a file. `loader` gets the paths of the assets it refers to.
    pub fn decode(
        &self,
        registry: &TypeRegistry,
        bytes: &[u8],
        loader: &mut dyn LoadFromPath,
    ) -> Result<Box<dyn Reflect>, String> {
        let version: u32 = scene_header(bytes, self.version_header)
            .map(ron::de::from_bytes)
            .transpose()
            .map_err(|error| error.to_string())?
            .unwrap_or(VERSION);
        if version > VERSION {
            return Err("This file was saved by a newer version of the editor".into());
        }
        let registration = registry
            .get(self.type_id)
            .ok_or("The asset type is not registered")?;
        let renamed = registration.data::<FormerNames>().and_then(|names| {
            let text = without_comments(std::str::from_utf8(bytes).ok()?);
            rename_fields(text, &names.fields)
        });
        let bytes = renamed.as_deref().map_or(bytes, str::as_bytes);

        let mut asset = (self.default)();
        let is_struct = matches!(asset.reflect_ref(), ReflectRef::Struct(_));
        // Without the type data, because a type's own `Deserialize` could refuse missing fields.
        let mut plain = (self.registration)();
        if let Some(skipped) = registration.data::<SerializationData>() {
            plain.insert(skipped.clone());
        }
        let registration = if is_struct { &plain } else { registration };
        let mut processor = HandleDeserializeProcessor {
            load_from_path: loader,
        };
        let mut deserializer =
            ron::de::Deserializer::from_bytes(bytes).map_err(|error| error.to_string())?;
        let read = TypedReflectDeserializer::with_processor(registration, registry, &mut processor)
            .deserialize(&mut deserializer)
            .map_err(|error| deserializer.span_error(error).to_string())?;
        deserializer
            .end()
            .map_err(|error| deserializer.span_error(error).to_string())?;

        if let (ReflectMut::Struct(target), ReflectRef::Struct(fields)) =
            (asset.reflect_mut(), read.reflect_ref())
        {
            for (name, value) in fields.iter_fields() {
                if let Some(target) = target.field_mut(name) {
                    replace(registry, target, value).map_err(|error| format!("{name}: {error}"))?;
                }
            }
        } else {
            replace(registry, asset.as_partial_reflect_mut(), read.as_ref())?;
        }
        (self.finish)(asset.as_mut());
        Ok(asset)
    }

    /// Reads a file and loads the assets it refers to.
    pub fn load(
        &self,
        registry: &TypeRegistry,
        bytes: &[u8],
        loader: &mut dyn LoadTextures,
    ) -> Result<Box<dyn Reflect>, String> {
        let Some(is_data_texture) = self.is_data_texture else {
            return self.decode(registry, bytes, &mut Loader(loader));
        };
        // The first pass finds out which of the paths are in fields for data textures.
        let mut paths = PathCollector::default();
        let asset = self.decode(registry, bytes, &mut paths)?;
        let mut data = Vec::new();
        if let ReflectRef::Struct(fields) = asset.reflect_ref() {
            for (name, value) in fields.iter_fields() {
                if is_data_texture(name)
                    && let Some(Some(Handle::Uuid(uuid, _))) =
                        value.try_downcast_ref::<Option<Handle<Image>>>()
                {
                    data.push(*uuid);
                }
            }
        }
        let is_data = paths.ids().iter().map(|id| data.contains(id)).collect();
        let mut loader = FieldLoader {
            loader,
            is_data,
            next: 0,
        };
        self.decode(registry, bytes, &mut loader)
    }
}

pub(crate) fn watch<T: Asset>(id: UntypedAssetId) -> Watch {
    let id = id.typed::<T>();
    let mut cursor = MessageCursor::<AssetEvent<T>>::default();
    Box::new(move |world| {
        world
            .get_resource::<Messages<AssetEvent<T>>>()
            .is_some_and(|events| {
                cursor
                    .read(events)
                    .fold(false, |found, event| found | event.is_modified(id))
            })
    })
}

/// Sets a value to one that was read. The read value can be a dynamic one.
fn replace(
    registry: &TypeRegistry,
    target: &mut dyn PartialReflect,
    value: &dyn PartialReflect,
) -> Result<(), String> {
    // Applying a list or a map would keep the items that only the default has.
    let concrete = value
        .get_represented_type_info()
        .and_then(|info| registry.get_type_data::<ReflectFromReflect>(info.type_id()))
        .and_then(|from_reflect| from_reflect.from_reflect(value));
    match (target.try_as_reflect_mut(), concrete) {
        (Some(target), Some(value)) => target
            .set(value)
            .map_err(|_| "The value has another type".into()),
        _ => target.try_apply(value).map_err(|error| error.to_string()),
    }
}

/// The text after the comments at the start of a file.
fn without_comments(mut text: &str) -> &str {
    loop {
        text = text.trim_start();
        if !text.starts_with("//") {
            return text;
        }
        text = text.split_once('\n').map_or("", |(_, rest)| rest);
    }
}

pub(crate) fn has_extension(path: &Path, extension: &str) -> bool {
    path.file_name()
        .and_then(|name| name.to_str())
        .and_then(|name| name.strip_suffix(extension)?.strip_suffix('.'))
        .is_some_and(|name| !name.is_empty())
}

/// Loads assets, and textures that hold numbers without conversion from sRGB.
pub trait LoadTextures: LoadFromPath {
    fn load_data_texture(&mut self, path: AssetPath<'static>) -> UntypedHandle;
}

impl LoadTextures for LoadContext<'_> {
    fn load_data_texture(&mut self, path: AssetPath<'static>) -> UntypedHandle {
        self.load_builder()
            .with_settings(crate::material::linear)
            .load::<Image>(path)
            .untyped()
    }
}

impl LoadTextures for &AssetServer {
    fn load_data_texture(&mut self, path: AssetPath<'static>) -> UntypedHandle {
        self.load_builder()
            .with_settings(crate::material::linear)
            .load::<Image>(path)
            .untyped()
    }
}

struct Loader<'a>(&'a mut dyn LoadTextures);

impl LoadFromPath for Loader<'_> {
    fn load_from_path_erased(&mut self, ty: TypeId, path: AssetPath<'static>) -> UntypedHandle {
        self.0.load_from_path_erased(ty, path)
    }
}

/// Knows for each path of a file, in their order, whether it is a data texture.
struct FieldLoader<'a> {
    loader: &'a mut dyn LoadTextures,
    is_data: Vec<bool>,
    next: usize,
}

impl LoadFromPath for FieldLoader<'_> {
    fn load_from_path_erased(&mut self, ty: TypeId, path: AssetPath<'static>) -> UntypedHandle {
        let is_data = self.is_data.get(self.next) == Some(&true);
        self.next += 1;
        if is_data {
            self.loader.load_data_texture(path)
        } else {
            self.loader.load_from_path_erased(ty, path)
        }
    }
}

/// Reads the values of a file in an asset loader.
pub(crate) async fn read<T: FileAsset>(
    registry: &AppTypeRegistry,
    reader: &mut dyn Reader,
    context: &mut LoadContext<'_>,
) -> Result<T, BevyError> {
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes).await?;
    let registry = registry.read();
    let file = registry
        .get_type_data::<AssetFile>(TypeId::of::<T>())
        .ok_or("The asset type is not registered")?;
    let asset = file.load(&registry, &bytes, context)?;
    let asset = asset
        .downcast::<T>()
        .map_err(|_| "The file has another asset type")?;
    Ok(*asset)
}

#[derive(TypePath)]
#[type_path = "bevy_editor::asset_file"]
struct AssetFileLoader<T: FileAsset> {
    registry: AppTypeRegistry,
    extensions: [&'static str; 1],
    asset: PhantomData<fn() -> T>,
}

impl<T: FileAsset> AssetLoader for AssetFileLoader<T> {
    type Asset = T;
    type Settings = ();
    type Error = BevyError;

    async fn load(
        &self,
        reader: &mut dyn Reader,
        _: &(),
        context: &mut LoadContext<'_>,
    ) -> Result<T, BevyError> {
        read(&self.registry, reader, context).await
    }

    fn extensions(&self) -> &[&str] {
        &self.extensions
    }
}

#[cfg(test)]
mod tests {
    use bevy::platform::collections::HashMap;
    use serde::{Deserialize, Serialize};

    use super::*;
    use crate::SceneCompatibilityExt;

    #[derive(Reflect, Clone, Debug, PartialEq, Serialize, Deserialize)]
    enum Effect {
        Burn { seconds: f32 },
        Push(f32),
    }

    // Its own `Deserialize` wants all fields, and there is no `ReflectDefault`.
    #[derive(Asset, Reflect, Serialize, Deserialize)]
    #[reflect(Serialize, Deserialize)]
    struct Weapon {
        title: String,
        damage: f32,
        effects: Vec<Effect>,
        prices: HashMap<String, u32>,
        #[serde(skip)]
        next: Option<Handle<Weapon>>,
        #[reflect(ignore)]
        #[serde(skip)]
        cache: u32,
    }

    impl Default for Weapon {
        fn default() -> Self {
            Self {
                title: "Fists".into(),
                damage: 1.0,
                effects: vec![Effect::Push(1.0), Effect::Push(2.0)],
                prices: [("gold".to_owned(), 1)].into_iter().collect(),
                next: None,
                cache: 7,
            }
        }
    }

    #[derive(Asset, Reflect, Default, Debug, PartialEq)]
    enum Mood {
        #[default]
        Calm,
        Angry(u8),
    }

    fn app(folder: &Path) -> App {
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: folder.to_string_lossy().into_owned(),
                ..default()
            },
        ))
        .register_asset_file::<Weapon>("weapon")
        .register_asset_file::<Mood>("mood");
        app
    }

    fn file<T: FileAsset>(app: &App) -> AssetFile {
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let file = registry.get_type_data::<AssetFile>(TypeId::of::<T>());
        file.unwrap().clone()
    }

    #[test]
    fn assets_of_the_game_round_trip_with_only_changed_fields() {
        let mut app = app(Path::new("assets"));
        app.register_former_field::<Weapon>("power", "damage");
        let registry = app.world().resource::<AppTypeRegistry>().read();
        let format = file::<Weapon>(&app);
        let mut server = app.world().resource::<AssetServer>();
        let empty = format.encode(&registry, &Weapon::default()).unwrap();
        assert_eq!(empty, "// bevy_editor_asset_version 1\n(\n)\n");

        let weapon = Weapon {
            effects: vec![Effect::Burn { seconds: 2.5 }],
            prices: HashMap::default(),
            next: Some(server.load("axe.weapon")),
            ..default()
        };
        let text = format.encode(&registry, &weapon).unwrap();
        assert_eq!(
            text,
            "// bevy_editor_asset_version 1\n(\n    effects: [\n        Burn(seconds: 2.5),\n    \
             ],\n    prices: {},\n    next: Some(Path(\"axe.weapon\")),\n)\n"
        );
        let read = format
            .load(&registry, text.as_bytes(), &mut server)
            .unwrap();
        let read = read.downcast::<Weapon>().unwrap();
        // The items of the default lists are gone.
        assert_eq!(read.effects, weapon.effects);
        assert!(read.prices.is_empty());
        assert_eq!((read.title.as_str(), read.cache), ("Fists", 7));
        assert_eq!(format.encode(&registry, read.as_ref()).unwrap(), text);

        let mut paths = PathCollector::default();
        let old = b"// bevy_editor_asset_version 1\n(power: 3.0)";
        let read = format.decode(&registry, old, &mut paths).unwrap();
        assert_eq!(read.downcast::<Weapon>().unwrap().damage, 3.0);
        let mut fails = |text: &[u8]| format.decode(&registry, text, &mut paths).is_err();
        assert!(fails(b"(damage: \"much\")"));
        assert!(fails(b"(unknown: 1)"));
        assert!(fails(b"// bevy_editor_asset_version 2\n()"));

        let format = file::<Mood>(&app);
        let text = format.encode(&registry, &Mood::Angry(3)).unwrap();
        let read = format.decode(&registry, text.as_bytes(), &mut paths);
        assert_eq!(*read.unwrap().downcast::<Mood>().unwrap(), Mood::Angry(3));
    }

    #[test]
    fn files_load_by_their_extension() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, text| std::fs::write(folder.path().join(name), text).unwrap();
        write(
            "axe.weapon",
            "(damage: 5.0, next: Some(Path(\"bow.weapon\")))",
        );
        write("bow.weapon", "(damage: 2.0)");
        write("orc.mood", "Angry(9)");
        let mut app = app(folder.path());
        let server = app.world().resource::<AssetServer>().clone();
        let axe: Handle<Weapon> = server.load("axe.weapon");
        let untyped = server.load_builder().load_untyped("orc.mood");
        let start = std::time::Instant::now();
        while !(server.is_loaded_with_dependencies(&axe)
            && server.is_loaded_with_dependencies(&untyped))
        {
            assert!(start.elapsed().as_secs() < 20, "The assets did not load");
            app.update();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let weapons = app.world().resource::<Assets<Weapon>>();
        let axe = weapons.get(&axe).unwrap();
        assert_eq!(axe.damage, 5.0);
        assert_eq!(weapons.get(axe.next.as_ref().unwrap()).unwrap().damage, 2.0);
        let moods = app.world().resource::<Assets<Mood>>();
        assert_eq!(moods.iter().next().unwrap().1, &Mood::Angry(9));

        let registry = app.world().resource::<AppTypeRegistry>().read();
        let find =
            |name: &str| AssetFile::find(&registry, Path::new(name)).map(|file| file.type_id);
        assert_eq!(find("a/b.c.weapon"), Some(TypeId::of::<Weapon>()));
        assert_eq!(find("a/.weapon"), None);
        assert_eq!(find("a/myweapon"), None);
        let format = file::<Weapon>(&app);
        for name in ["a/sword", "a/sword.weapon"] {
            assert_eq!(
                format.with_extension(Path::new(name)),
                Path::new("a/sword.weapon")
            );
        }
    }

    #[test]
    #[should_panic(expected = "already belongs to")]
    fn two_types_cannot_share_an_extension() {
        #[derive(Asset, Reflect, Default)]
        struct Other;
        app(Path::new("assets")).register_asset_file::<Other>("weapon");
    }
}
