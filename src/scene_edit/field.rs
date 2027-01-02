use std::any::TypeId;

use bevy::{
    asset::{AssetPath, ReflectHandle},
    prelude::*,
    reflect::{
        ReflectMut, TypeRegistry,
        enums::{DynamicEnum, DynamicVariant, EnumInfo, VariantInfo},
        list::List,
        serde::TypedReflectDeserializer,
        std_traits::ReflectDefault,
        structs::DynamicStruct,
        tuple::DynamicTuple,
    },
};

use serde::de::DeserializeSeed;

pub(crate) use bevy_editor_runtime::field::{MapKey, clone_value, field_value};
use bevy_editor_runtime::field::{ReflectVariantDefaults, read_field, same, write_field};

use crate::clip_preview::{before_edit, leave_pose, record_keys};

use super::{HistoryEntry, TransformPreview, is_active, record};

#[derive(PartialEq)]
pub(crate) struct SceneField {
    pub entity: Entity,
    pub component: TypeId,
    pub path: String,
    pub map_keys: Vec<MapKey>,
}

impl SceneField {
    fn read(&self, world: &World) -> Option<Box<dyn Reflect>> {
        if !is_active(world, self.entity) {
            return None;
        }
        self.read_unchecked(world)
    }

    pub(crate) fn read_unchecked(&self, world: &World) -> Option<Box<dyn Reflect>> {
        read_field(
            world,
            self.entity,
            self.component,
            &self.map_keys,
            &self.path,
        )
    }

    pub(crate) fn write(&self, world: &mut World, new: &dyn Reflect) -> bool {
        write_field(
            world,
            self.entity,
            self.component,
            &self.map_keys,
            &self.path,
            new,
        )
    }

    pub(crate) fn record_replacement(
        self,
        world: &mut World,
        before: Box<dyn Reflect>,
        after: Box<dyn Reflect>,
    ) {
        if !same(&*before, &*after) {
            record(
                world,
                HistoryEntry::Field(FieldChange {
                    field: self,
                    before,
                    after,
                }),
            );
        }
    }

    /// Assigns an asset to this field and to the same field of `peers`.
    pub fn assign_asset(
        self,
        world: &mut World,
        source: Entity,
        peers: &[Entity],
        path: Option<AssetPath<'static>>,
    ) {
        let Some(current) = self.read(world) else {
            return;
        };
        let registry = world.resource::<AppTypeRegistry>().read();
        let Some((handle, optional)) = handle_type(current.as_partial_reflect(), &registry) else {
            return;
        };
        if path.is_none() && !optional {
            return;
        }
        let handle = handle.clone();
        drop(registry);
        // The materials of a model are replaced by name, on the model.
        if let Some(path) = &path
            && self.component == TypeId::of::<MeshMaterial3d<StandardMaterial>>()
            && let Some(member) = world.get::<crate::scene_instance::InstanceMember>(self.entity)
            && world.get::<WorldAssetRoot>(member.root).is_some()
        {
            if let Err(error) = crate::material::assign(world, self.entity, path.clone()) {
                crate::dialog::message(world, "Cannot assign the material", error);
            }
            return;
        }
        let asset = path.map(|path| {
            let mut builder = world.resource::<AssetServer>().load_builder();
            if crate::asset_file::is_data_texture(world, &self) {
                builder = builder.with_settings(bevy_editor_runtime::material::linear);
            }
            builder.load_erased(handle.asset_type_id(), path)
        });
        let assign = |target: &mut dyn PartialReflect| {
            let value = asset.clone().map(|asset| handle.typed(asset));
            if optional {
                let option = match value {
                    Some(value) => {
                        let mut fields = DynamicTuple::default();
                        fields.insert_boxed(value.into_partial_reflect());
                        DynamicEnum::new("Some", DynamicVariant::Tuple(fields))
                    }
                    None => DynamicEnum::new("None", DynamicVariant::Unit),
                };
                let _ = target.try_apply(&option);
            } else if let (Some(target), Some(value)) = (target.try_as_reflect_mut(), value) {
                let _ = target.set(value);
            }
        };
        if peers.is_empty() {
            self.edit(world, source, true, assign);
        } else {
            Self::edit_batch(self.with_peers(peers), world, assign);
        }
    }

    pub fn insert_default_entry(self, world: &mut World, source: Entity) {
        self.insert_entry(world, source, None);
    }

    pub fn insert_entry(self, world: &mut World, source: Entity, custom: Option<&str>) {
        let Some(current) = self.read(world) else {
            return;
        };
        if !same(&*current, &*current) {
            return;
        }
        let (key, value) = {
            let registry = world.resource::<AppTypeRegistry>().read();
            let Some((key_type, value_type)) = entry_types(current.as_partial_reflect()) else {
                return;
            };
            let value = match value_type {
                Some(ty) => {
                    let Some(default) = registry.get_type_data::<ReflectDefault>(ty) else {
                        return;
                    };
                    Some(default.default())
                }
                None => None,
            };
            let key = if let Some(text) = custom {
                if key_type == TypeId::of::<String>() {
                    Some(Box::new(text.to_owned()) as Box<dyn Reflect>)
                } else {
                    parse_entry_key(text, key_type, &registry)
                }
            } else {
                registry
                    .get_type_data::<ReflectDefault>(key_type)
                    .map(ReflectDefault::default)
            };
            let Some(key) = key else {
                warn!("Cannot read the collection key or member");
                return;
            };
            (key, value)
        };
        if !same(&*key, &*key)
            || value
                .as_ref()
                .is_some_and(|value| !same(&**value, &**value))
        {
            return;
        }
        self.edit(world, source, true, |target| {
            match (target.reflect_mut(), value) {
                (ReflectMut::Map(map), Some(value))
                    if map.get(key.as_partial_reflect()).is_none() =>
                {
                    map.insert_boxed(key.into_partial_reflect(), value.into_partial_reflect());
                }
                (ReflectMut::Set(set), None) if !set.contains(key.as_partial_reflect()) => {
                    set.insert_boxed(key.into_partial_reflect());
                }
                _ => {}
            }
        });
    }

    pub fn remove_entry(self, world: &mut World, source: Entity, key: &dyn PartialReflect) {
        let Some(current) = self.read(world) else {
            return;
        };
        if !same(&*current, &*current) {
            return;
        }
        self.edit(world, source, true, |target| match target.reflect_mut() {
            ReflectMut::Map(map) => {
                map.remove(key);
            }
            ReflectMut::Set(set) => {
                set.remove(key);
            }
            _ => {}
        });
    }

    /// Changes the variant of this field and of the same field of `peers`.
    pub fn select_variant(self, world: &mut World, source: Entity, peers: &[Entity], index: usize) {
        let variant = {
            let Some(current) = self.read(world) else {
                return;
            };
            let Some(value) = current.reflect_ref().as_enum().ok() else {
                return;
            };
            if value.variant_index() == index && peers.is_empty() {
                return;
            }
            let Some(info) = current.get_represented_type_info() else {
                return;
            };
            let Ok(enum_info) = info.as_enum() else {
                return;
            };
            let registry = world.resource::<AppTypeRegistry>().read();
            let Some(mut dynamic) = new_variant(enum_info, index, &registry) else {
                return;
            };
            dynamic.set_represented_type(Some(info));
            dynamic
        };
        if peers.is_empty() {
            return self.edit(world, source, true, move |target| {
                let _ = target.try_apply(&variant);
            });
        }
        Self::edit_batch(self.with_peers(peers), world, |target| {
            // Entities that have the variant already keep their values.
            let same = target
                .reflect_ref()
                .as_enum()
                .is_ok_and(|value| value.variant_index() == index);
            if !same {
                let _ = target.try_apply(&variant);
            }
        });
    }

    /// The same field of the peers and of this entity.
    fn with_peers(self, peers: &[Entity]) -> Vec<Self> {
        let mut fields: Vec<_> = peers
            .iter()
            .map(|&entity| Self {
                entity,
                component: self.component,
                path: self.path.clone(),
                map_keys: self.map_keys.clone(),
            })
            .collect();
        fields.push(self);
        fields
    }

    pub fn edit_batch(
        fields: Vec<Self>,
        world: &mut World,
        mut update: impl FnMut(&mut dyn PartialReflect),
    ) {
        cancel_pending(world);
        before_edit(world);
        let Some(mut edits) = fields
            .into_iter()
            .map(|field| {
                if !super::is_authored(world, field.entity) {
                    return None;
                }
                let before = field.read(world)?;
                let mut after = before.reflect_clone().ok().or_else(|| field.read(world))?;
                update(after.as_partial_reflect_mut());
                Some(FieldChange {
                    field,
                    before,
                    after,
                })
            })
            .collect::<Option<Vec<_>>>()
        else {
            return;
        };
        if let Some(first) = edits.first()
            && edits
                .iter()
                .any(|edit| edit.before.as_any().type_id() != first.before.as_any().type_id())
        {
            return;
        }
        edits.retain(|edit| !same(&*edit.before, &*edit.after));
        if !edits.is_empty() && apply_fields(world, &edits, true) {
            record(world, HistoryEntry::Fields(edits));
        }
    }

    pub fn edit(
        self,
        world: &mut World,
        source: Entity,
        final_value: bool,
        update: impl FnOnce(&mut dyn PartialReflect),
    ) {
        if world
            .get_resource::<CanceledScrub>()
            .is_some_and(|cancel| cancel.0 == source)
        {
            return;
        }
        TransformPreview::finish(world, false);
        before_edit(world);
        let mut pending = world.remove_resource::<FieldPreview>();
        if pending
            .as_ref()
            .is_some_and(|preview| preview.source != source || preview.edit.field != self)
            && let Some(preview) = pending.take()
        {
            preview.restore(world);
        }

        let Some(current) = self.read(world) else {
            return;
        };
        if pending
            .as_ref()
            .is_some_and(|preview| !same(&*current, &*preview.edit.after))
        {
            return;
        }
        let Some(mut next) = current.reflect_clone().ok().or_else(|| self.read(world)) else {
            return;
        };
        update(next.as_partial_reflect_mut());
        let member = world
            .get::<crate::scene_instance::InstanceMember>(self.entity)
            .copied();
        let owner = member.and_then(|member| member.owner);
        let entry = owner.and_then(|_| {
            crate::scene_instance::make_override(
                world,
                self.entity,
                self.component,
                (&self.map_keys, &self.path),
                next.as_ref(),
            )
        });
        if member.is_some() && entry.is_none() {
            return;
        }
        if !same(&*current, &*next) && !self.write(world, &*next) {
            return;
        }

        let before = pending.map_or(current, |preview| preview.edit.before);
        let edit = FieldChange {
            field: self,
            before,
            after: next,
        };
        if final_value {
            if !same(&*edit.before, &*edit.after) {
                if let (Some(owner), Some(entry)) = (owner, entry) {
                    if record_keys(world, vec![edit.for_keys(world)])[0] {
                        return;
                    }
                    super::set_override(world, owner, entry);
                } else {
                    record(world, HistoryEntry::Field(edit));
                }
            }
        } else {
            world.insert_resource(FieldPreview { source, edit });
        }
    }
}

/// The handle type of a `Handle<T>` or `Option<Handle<T>>`, and whether it is optional.
pub(crate) fn handle_type<'a>(
    value: &dyn PartialReflect,
    registry: &'a TypeRegistry,
) -> Option<(&'a ReflectHandle, bool)> {
    let info = value.get_represented_type_info()?;
    if let Some(handle) = registry.get_type_data::<ReflectHandle>(info.type_id()) {
        return Some((handle, false));
    }
    if !info.type_path().starts_with("core::option::Option<") {
        return None;
    }
    let VariantInfo::Tuple(some) = info.as_enum().ok()?.variant("Some")? else {
        return None;
    };
    let handle = registry.get_type_data::<ReflectHandle>(some.field_at(0)?.type_id())?;
    Some((handle, true))
}

fn parse_entry_key(
    text: &str,
    key_type: TypeId,
    registry: &TypeRegistry,
) -> Option<Box<dyn Reflect>> {
    let registration = registry.get(key_type)?;
    let mut deserializer = ron::de::Deserializer::from_str(text).ok()?;
    let key = TypedReflectDeserializer::new(registration, registry)
        .deserialize(&mut deserializer)
        .ok()?;
    deserializer.end().ok()?;
    clone_value(key.as_ref(), registry)
}

pub(crate) fn entry_types(value: &dyn PartialReflect) -> Option<(TypeId, Option<TypeId>)> {
    match value.get_represented_type_info()? {
        bevy::reflect::TypeInfo::Map(map) => Some((map.key_ty().id(), Some(map.value_ty().id()))),
        bevy::reflect::TypeInfo::Set(set) => Some((set.value_ty().id(), None)),
        _ => None,
    }
}

pub(crate) fn entry_defaults<'a>(
    value: &dyn PartialReflect,
    registry: &'a TypeRegistry,
) -> Option<(&'a ReflectDefault, Option<&'a ReflectDefault>)> {
    let (key, value) = entry_types(value)?;
    let default = |ty| registry.get_type_data::<ReflectDefault>(ty);
    Some((
        default(key)?,
        match value {
            Some(ty) => Some(default(ty)?),
            None => None,
        },
    ))
}

pub(crate) fn list_item_default<'a>(
    list: &dyn List,
    registry: &'a TypeRegistry,
) -> Option<&'a ReflectDefault> {
    let item = list.get_represented_type_info()?.as_list().ok()?.item_ty();
    registry.get_type_data::<ReflectDefault>(item.id())
}

#[derive(Clone, Copy)]
pub(crate) enum ListAction {
    Append,
    Remove(usize),
}

impl ListAction {
    pub(crate) fn apply(
        self,
        field: SceneField,
        world: &mut World,
        source: Entity,
        expected_len: usize,
    ) {
        let Some(current) = field.read(world) else {
            return;
        };
        let Ok(list) = current.reflect_ref().as_list() else {
            return;
        };
        if list.len() != expected_len || !same(&*current, &*current) {
            return;
        }
        let item = match self {
            Self::Append => {
                let registry = world.resource::<AppTypeRegistry>().read();
                let Some(default) = list_item_default(list, &registry) else {
                    return;
                };
                let item = default.default();
                if !same(&*item, &*item) {
                    return;
                }
                Some(item)
            }
            Self::Remove(index) if index < expected_len => None,
            Self::Remove(_) => return,
        };
        field.edit(world, source, true, |value| {
            let Ok(list) = value.reflect_mut().as_list() else {
                return;
            };
            match (self, item) {
                (Self::Append, Some(item)) => list.push(item.into_partial_reflect()),
                (Self::Remove(index), _) => {
                    list.remove(index);
                }
                _ => {}
            }
        });
    }
}

/// The value that a field gets when the variant is chosen.
fn new_variant(info: &EnumInfo, index: usize, registry: &TypeRegistry) -> Option<DynamicEnum> {
    if let Some(ReflectVariantDefaults(default)) = registry.get_type_data(info.type_id()) {
        return default(index)?
            .reflect_ref()
            .as_enum()
            .ok()?
            .to_dynamic_enum()
            .ok();
    }
    let variant = info.variant_at(index)?;
    let payload = variant_payload(variant, registry)?;
    Some(DynamicEnum::new_with_index(index, variant.name(), payload))
}

pub(crate) fn variant_available(variant: &VariantInfo, registry: &TypeRegistry) -> bool {
    let has_default = |id| registry.get_type_data::<ReflectDefault>(id).is_some();
    match variant {
        VariantInfo::Unit(_) => true,
        VariantInfo::Tuple(info) => info.iter().all(|field| has_default(field.type_id())),
        VariantInfo::Struct(info) => info.iter().all(|field| has_default(field.type_id())),
    }
}

fn variant_payload(variant: &VariantInfo, registry: &TypeRegistry) -> Option<DynamicVariant> {
    let default = |type_id| {
        Some(
            registry
                .get_type_data::<ReflectDefault>(type_id)?
                .default()
                .into_partial_reflect(),
        )
    };
    Some(match variant {
        VariantInfo::Unit(_) => DynamicVariant::Unit,
        VariantInfo::Tuple(info) => {
            let mut fields = DynamicTuple::default();
            for field in info.iter() {
                fields.insert_boxed(default(field.type_id())?);
            }
            DynamicVariant::Tuple(fields)
        }
        VariantInfo::Struct(info) => {
            let mut fields = DynamicStruct::default();
            for field in info.iter() {
                fields.insert_boxed(field.name(), default(field.type_id())?);
            }
            DynamicVariant::Struct(fields)
        }
    })
}

pub(crate) struct FieldChange {
    field: SceneField,
    before: Box<dyn Reflect>,
    after: Box<dyn Reflect>,
}

impl FieldChange {
    /// The field and its value before the change.
    pub fn for_keys(&self, world: &World) -> (SceneField, Box<dyn Reflect>) {
        let field = SceneField {
            entity: self.field.entity,
            component: self.field.component,
            path: self.field.path.clone(),
            map_keys: self.field.map_keys.clone(),
        };
        let registry = world.resource::<AppTypeRegistry>().read();
        let before = clone_value(self.before.as_partial_reflect(), &registry);
        (field, before.unwrap_or_else(|| Box::new(())))
    }

    pub fn entity(&self) -> Entity {
        self.field.entity
    }

    /// The field's path in words, such as `translation x`.
    pub fn name(&self) -> String {
        let name = self.field.path.trim_matches('.').replace(['.', '_'], " ");
        if name.trim().is_empty() {
            "component".into()
        } else {
            name
        }
    }

    pub fn remap_entities(
        &mut self,
        replacements: &mut bevy::ecs::entity::EntityHashMap<Entity>,
        registry: &TypeRegistry,
    ) {
        use bevy::ecs::{entity::MapEntities, reflect::ReflectMapEntities};
        self.field.entity.map_entities(replacements);
        let mut remap = |value: &mut dyn Reflect| {
            if let Some(entity) = value.downcast_mut::<Entity>() {
                entity.map_entities(replacements);
            } else if let Some(mapping) =
                registry.get_type_data::<ReflectMapEntities>(value.as_any().type_id())
            {
                mapping.map_entities(value.as_partial_reflect_mut(), replacements);
            }
        };
        remap(self.before.as_mut());
        remap(self.after.as_mut());
        for entry in &mut self.field.map_keys {
            if let Some(mut key) = clone_value(entry.key.as_ref().as_partial_reflect(), registry) {
                remap(key.as_mut());
                entry.key = key.into();
            }
        }
    }

    pub fn apply(&self, world: &mut World, forward: bool) -> bool {
        let (expected, next) = if forward {
            (&self.before, &self.after)
        } else {
            (&self.after, &self.before)
        };
        self.field
            .read(world)
            .is_some_and(|current| same(&*current, &**expected))
            && self.field.write(world, &**next)
    }
}

pub(super) fn apply_fields(world: &mut World, edits: &[FieldChange], forward: bool) -> bool {
    if !edits.iter().all(|edit| {
        let expected = if forward { &edit.before } else { &edit.after };
        edit.field
            .read(world)
            .is_some_and(|current| same(&*current, &**expected))
    }) {
        return false;
    }
    for (index, edit) in edits.iter().enumerate() {
        if !edit.apply(world, forward) {
            for applied in edits[..index].iter().rev() {
                applied.apply(world, !forward);
            }
            return false;
        }
    }
    true
}

#[derive(Resource)]
pub(crate) struct FieldPreview {
    pub source: Entity,
    edit: FieldChange,
}

#[derive(Resource)]
pub(crate) struct CanceledScrub(Entity);

impl FieldPreview {
    pub fn cancel(world: &mut World) {
        if let Some(preview) = world.remove_resource::<Self>() {
            let source = preview.source;
            preview.restore(world);
            world.insert_resource(CanceledScrub(source));
        }
    }

    pub fn clear_canceled(world: &mut World) {
        world.remove_resource::<CanceledScrub>();
    }

    fn restore(self, world: &mut World) {
        if !same(&*self.edit.before, &*self.edit.after) {
            self.edit.apply(world, false);
        }
    }
}

/// Ends unfinished edits.
pub(super) fn cancel_pending(world: &mut World) {
    TransformPreview::finish(world, false);
    FieldPreview::cancel(world);
}

/// Ends unfinished edits, and shows the scene as it is saved.
pub(crate) fn cancel_previews(world: &mut World) {
    cancel_pending(world);
    leave_pose(world);
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::scene_edit::{SceneDocuments, step_history};

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Settings {
        speed: f32,
        enabled: bool,
        label: String,
        rotation: Quat,
    }

    #[derive(Reflect, Debug, PartialEq)]
    enum Choice {
        Unit,
        Tuple(i32),
        Record { enabled: bool },
    }

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct ChoiceComponent(Choice);

    #[test]
    fn batch_field_edits_restore_each_original_value_in_one_step() {
        let mut app = App::new();
        app.register_type::<Collection>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let first = world
            .spawn((
                Transform::default(),
                Collection {
                    list: vec![10],
                    array: [0; 2],
                },
            ))
            .id();
        let second = world
            .spawn((
                Transform::default(),
                Collection {
                    list: vec![20],
                    array: [0; 2],
                },
            ))
            .id();
        let field = |entity, path: &str| SceneField {
            entity,
            component: TypeId::of::<Collection>(),
            path: path.into(),
            map_keys: Vec::new(),
        };
        let read = |world: &World| {
            [first, second].map(|entity| world.get::<Collection>(entity).unwrap().list[0])
        };
        let write =
            |target: &mut dyn PartialReflect| *target.try_downcast_mut::<i32>().unwrap() = 99;
        SceneField::edit_batch(
            vec![field(first, ".list[0]"), field(second, ".list[8]")],
            world,
            write,
        );
        assert_eq!(read(world), [10, 20]);
        SceneField::edit_batch(
            vec![field(first, ".list[0]"), field(second, ".list[0]")],
            world,
            write,
        );
        assert_eq!(read(world), [99, 99]);
        step_history(world, false);
        assert_eq!(read(world), [10, 20]);
        step_history(world, true);
        assert_eq!(read(world), [99, 99]);
    }

    #[test]
    fn set_insertion_accepts_a_typed_custom_member() {
        use bevy::platform::collections::HashSet;

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct NumberSet(HashSet<i32>);

        let mut app = App::new();
        app.register_type::<NumberSet>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((Transform::default(), NumberSet(HashSet::default())))
            .id();
        let field = || SceneField {
            entity,
            component: TypeId::of::<NumberSet>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        };
        field().insert_entry(world, Entity::PLACEHOLDER, Some("17"));
        field().insert_entry(world, Entity::PLACEHOLDER, Some("17"));
        field().insert_entry(world, Entity::PLACEHOLDER, Some("invalid"));
        assert!(world.get::<NumberSet>(entity).unwrap().0.contains(&17));
        assert_eq!(world.get::<NumberSet>(entity).unwrap().0.len(), 1);
        step_history(world, false);
        assert!(world.get::<NumberSet>(entity).unwrap().0.is_empty());
        step_history(world, true);
        assert!(world.get::<NumberSet>(entity).unwrap().0.contains(&17));
    }

    #[test]
    fn asset_assignment_replays_a_typed_handle() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct AssetField(Handle<Image>);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .register_type::<AssetField>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((Transform::default(), AssetField(Handle::default())))
            .id();
        let field = SceneField {
            entity,
            component: TypeId::of::<AssetField>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        };
        field.assign_asset(
            world,
            Entity::PLACEHOLDER,
            &[],
            Some(AssetPath::parse("example.png").into_owned()),
        );
        assert_eq!(
            world
                .get::<AssetField>(entity)
                .unwrap()
                .0
                .path()
                .unwrap()
                .to_string(),
            "example.png"
        );
        step_history(world, false);
        assert_eq!(
            world.get::<AssetField>(entity).unwrap().0,
            Handle::default()
        );
        step_history(world, true);
        assert_eq!(
            world
                .get::<AssetField>(entity)
                .unwrap()
                .0
                .path()
                .unwrap()
                .to_string(),
            "example.png"
        );
    }

    #[test]
    fn asset_assignment_covers_the_selection_in_one_undo_step() {
        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct AssetField(Handle<Image>);

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .register_type::<AssetField>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let all = [0; 2].map(|_| {
            world
                .spawn((Transform::default(), AssetField(Handle::default())))
                .id()
        });
        SceneField {
            entity: all[1],
            component: TypeId::of::<AssetField>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        }
        .assign_asset(
            world,
            Entity::PLACEHOLDER,
            &all[..1],
            Some(AssetPath::parse("example.png").into_owned()),
        );
        for entity in all {
            let handle = &world.get::<AssetField>(entity).unwrap().0;
            assert_eq!(handle.path().unwrap().to_string(), "example.png");
        }
        step_history(world, false);
        for entity in all {
            assert_eq!(
                world.get::<AssetField>(entity).unwrap().0,
                Handle::default()
            );
        }
    }

    #[test]
    fn reflected_enum_variant_changes_restore_the_previous_payload() {
        let mut app = App::new();
        app.register_type::<ChoiceComponent>()
            .register_type_data::<i32, ReflectDefault>()
            .register_type_data::<bool, ReflectDefault>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((Transform::IDENTITY, ChoiceComponent(Choice::Tuple(42))))
            .id();
        let binding = || SceneField {
            entity,
            component: TypeId::of::<ChoiceComponent>(),
            path: ".0".into(),
            map_keys: Vec::new(),
        };
        let source = world.spawn_empty().id();
        binding().select_variant(world, source, &[], 2);
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Record { enabled: false }
        );
        binding().select_variant(world, source, &[], 0);
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Unit
        );
        step_history(world, false);
        step_history(world, false);
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Tuple(42)
        );
        step_history(world, true);
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Record { enabled: false }
        );
    }

    #[test]
    fn payload_and_collection_item_edits_survive_variant_undo() {
        let mut app = App::new();
        app.register_type::<ChoiceComponent>()
            .register_type::<Collection>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((
                Transform::IDENTITY,
                ChoiceComponent(Choice::Tuple(42)),
                Collection {
                    list: vec![1, 2],
                    array: [3, 4],
                },
            ))
            .id();
        let source = world.spawn_empty().id();
        let field = |component, path: &str| SceneField {
            entity,
            component,
            path: path.into(),
            map_keys: Vec::new(),
        };
        let choice = TypeId::of::<ChoiceComponent>();
        let collection = TypeId::of::<Collection>();
        for (component, path) in [
            (choice, ".0.0"),
            (collection, ".list[1]"),
            (collection, ".array[0]"),
        ] {
            field(component, path).edit(world, source, true, |value| {
                *value.try_downcast_mut::<i32>().unwrap() = 9;
            });
        }
        field(choice, ".0").select_variant(world, source, &[], 0);
        step_history(world, false);
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Tuple(9)
        );
        assert_eq!(world.get::<Collection>(entity).unwrap().list, [1, 9]);
        assert_eq!(world.get::<Collection>(entity).unwrap().array, [9, 4]);
        for _ in 0..3 {
            step_history(world, false);
        }
        assert_eq!(
            world.get::<ChoiceComponent>(entity).unwrap().0,
            Choice::Tuple(42)
        );
        assert_eq!(world.get::<Collection>(entity).unwrap().list, [1, 2]);
        assert_eq!(world.get::<Collection>(entity).unwrap().array, [3, 4]);
    }

    #[test]
    fn map_value_history_resolves_nested_keys_and_preserves_other_entries() {
        use bevy::platform::collections::HashMap;

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct NestedMap(HashMap<String, HashMap<String, i32>>);

        let mut app = App::new();
        app.register_type::<NestedMap>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((
                Transform::IDENTITY,
                NestedMap(HashMap::from_iter([(
                    "outer".into(),
                    HashMap::from_iter([("edited".into(), 12), ("other".into(), 7)]),
                )])),
            ))
            .id();
        let source = world.spawn_empty().id();
        let field = SceneField {
            entity,
            component: TypeId::of::<NestedMap>(),
            path: String::new(),
            map_keys: vec![
                MapKey {
                    path: ".0".into(),
                    key: Arc::new(String::from("outer")),
                },
                MapKey {
                    path: String::new(),
                    key: Arc::new(String::from("edited")),
                },
            ],
        };
        field.edit(world, source, true, |value| {
            *value.try_downcast_mut::<i32>().unwrap() = 21
        });
        let edited = |world: &World| world.get::<NestedMap>(entity).unwrap().0["outer"]["edited"];
        assert_eq!(edited(world), 21);
        world
            .get_mut::<NestedMap>(entity)
            .unwrap()
            .0
            .get_mut("outer")
            .unwrap()
            .insert("other".into(), 99);
        step_history(world, false);
        assert_eq!(edited(world), 12);
        assert_eq!(
            world.get::<NestedMap>(entity).unwrap().0["outer"]["other"],
            99
        );
        step_history(world, true);
        assert_eq!(edited(world), 21);
    }

    #[test]
    fn map_and_set_edits_replay_in_both_directions() {
        use bevy::platform::collections::{HashMap, HashSet};

        #[derive(Component, Reflect)]
        #[reflect(Component)]
        struct Keyed {
            map: HashMap<String, i32>,
            set: HashSet<String>,
        }

        let mut app = App::new();
        app.register_type::<Keyed>()
            .register_type_data::<String, ReflectDefault>()
            .register_type_data::<i32, ReflectDefault>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let key = String::from("first");
        let entity = world
            .spawn((
                Transform::IDENTITY,
                Keyed {
                    map: HashMap::from_iter([(key.clone(), 17), (String::from("second"), 33)]),
                    set: HashSet::from_iter([key.clone()]),
                },
            ))
            .id();
        let source = world.spawn_empty().id();
        for path in [".map", ".set"] {
            SceneField {
                entity,
                component: TypeId::of::<Keyed>(),
                path: path.into(),
                map_keys: Vec::new(),
            }
            .remove_entry(world, source, &key);
        }
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert_eq!(keyed.map.len(), 1);
        assert_eq!(keyed.map["second"], 33);
        assert!(keyed.set.is_empty());
        step_history(world, false);
        step_history(world, false);
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert_eq!(keyed.map[&key], 17);
        assert!(keyed.set.contains(&key));
        step_history(world, true);
        step_history(world, true);
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert!(!keyed.map.contains_key(&key));
        assert!(keyed.set.is_empty());
        let field = |path: &str| SceneField {
            entity,
            component: TypeId::of::<Keyed>(),
            path: path.into(),
            map_keys: Vec::new(),
        };
        field(".map").insert_default_entry(world, source);
        field(".set").insert_default_entry(world, source);
        field(".map").insert_default_entry(world, source);
        field(".set").insert_default_entry(world, source);
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert_eq!(keyed.map[""], 0);
        assert!(keyed.set.contains(""));
        step_history(world, false);
        step_history(world, false);
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert!(!keyed.map.contains_key(""));
        assert!(keyed.set.is_empty());
        step_history(world, true);
        step_history(world, true);
        let keyed = world.get::<Keyed>(entity).unwrap();
        assert_eq!(keyed.map[""], 0);
        assert!(keyed.set.contains(""));
        *world
            .get_mut::<Keyed>(entity)
            .unwrap()
            .map
            .get_mut("")
            .unwrap() = 41;
        field(".map").insert_default_entry(world, source);
        assert_eq!(world.get::<Keyed>(entity).unwrap().map[""], 41);
    }

    #[test]
    fn list_length_changes_replay_in_both_directions() {
        let mut app = App::new();
        app.register_type::<Collection>()
            .register_type_data::<i32, ReflectDefault>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((
                Transform::IDENTITY,
                Collection {
                    list: vec![3, 7],
                    array: [0; 2],
                },
            ))
            .id();
        let source = world.spawn_empty().id();
        let field = || SceneField {
            entity,
            component: TypeId::of::<Collection>(),
            path: ".list".into(),
            map_keys: Vec::new(),
        };
        let list = |world: &World| world.get::<Collection>(entity).unwrap().list.clone();
        ListAction::Append.apply(field(), world, source, 2);
        assert_eq!(list(world), [3, 7, 0]);
        ListAction::Remove(0).apply(field(), world, source, 2);
        assert_eq!(list(world), [3, 7, 0]);
        ListAction::Remove(1).apply(field(), world, source, 3);
        assert_eq!(list(world), [3, 0]);
        step_history(world, false);
        assert_eq!(list(world), [3, 7, 0]);
        step_history(world, false);
        assert_eq!(list(world), [3, 7]);
        step_history(world, true);
        step_history(world, true);
        assert_eq!(list(world), [3, 0]);
    }

    #[derive(Component, Reflect)]
    #[reflect(Component)]
    struct Collection {
        list: Vec<i32>,
        array: [i32; 2],
    }

    #[test]
    fn reflected_fields_can_be_undone_without_restoring_the_whole_component() {
        let mut app = App::new();
        app.register_type::<Settings>()
            .init_resource::<SceneDocuments>();
        let world = app.world_mut();
        let entity = world
            .spawn((
                Transform::IDENTITY,
                Settings {
                    speed: 1.,
                    enabled: false,
                    label: "Before".into(),
                    rotation: Quat::IDENTITY,
                },
            ))
            .id();
        let field = |path: &str| SceneField {
            entity,
            component: TypeId::of::<Settings>(),
            path: path.into(),
            map_keys: Vec::new(),
        };
        let source = world.spawn_empty().id();

        for (speed, final_value) in [(2., false), (3., false), (4., true)] {
            field(".speed").edit(world, source, final_value, |target| {
                *target.try_downcast_mut::<f32>().unwrap() = speed;
            });
        }
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);
        world.get_mut::<Settings>(entity).unwrap().enabled = true;
        step_history(world, false);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 1.);
        assert!(world.get::<Settings>(entity).unwrap().enabled);
        step_history(world, true);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);

        field(".label").edit(world, source, true, |target| {
            *target.try_downcast_mut::<String>().unwrap() = "After".into();
        });
        field(".rotation").edit(world, source, true, |target| {
            *target.try_downcast_mut::<Quat>().unwrap() = Quat::from_rotation_x(0.5);
        });
        assert_eq!(world.get::<Settings>(entity).unwrap().label, "After");
        assert_eq!(
            world.get::<Settings>(entity).unwrap().rotation,
            Quat::from_rotation_x(0.5)
        );
        step_history(world, false);
        step_history(world, false);
        assert_eq!(
            world.get::<Settings>(entity).unwrap().rotation,
            Quat::IDENTITY
        );
        assert_eq!(world.get::<Settings>(entity).unwrap().label, "Before");

        field(".speed").edit(world, source, false, |target| {
            *target.try_downcast_mut::<f32>().unwrap() = 7.;
        });
        FieldPreview::cancel(world);
        field(".speed").edit(world, source, true, |target| {
            *target.try_downcast_mut::<f32>().unwrap() = 8.;
        });
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 4.);
        step_history(world, false);
        assert_eq!(world.get::<Settings>(entity).unwrap().speed, 1.);
    }
}
