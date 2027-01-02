//! Pictures of models, meshes, materials and scenes for the tiles of the Assets panel.
//!
//! Each is rendered once in the background, a few at a time, and again when its file changes.

use std::collections::{HashMap, HashSet};

use bevy::{
    asset::{AssetPath, LoadState, RecursiveDependencyLoadState},
    mesh::skinning::SkinnedMeshInverseBindposes,
    prelude::*,
    window::RequestRedraw,
};

use crate::ui::inspector::{Shape, Stage, sphere_mesh};

/// One layer for each picture that is rendered at the same time.
const LAYERS: std::ops::Range<usize> = 56..60;
/// Enough for the largest tiles.
const SIZE: u32 = 192;
/// Shaders compile in the background, and what needs them is missing until then.
const FRAMES: u32 = 45;
/// Scenes linked inside other scenes, to stop at one that contains itself.
const DEPTH: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(in crate::ui) enum Subject {
    #[default]
    Material,
    Mesh,
    /// A scene in a glTF file.
    Model,
    /// A scene of the editor.
    Scene,
}

impl Subject {
    pub(in crate::ui) fn load(
        self,
        server: &AssetServer,
        path: AssetPath<'static>,
    ) -> UntypedHandle {
        match self {
            Self::Material => server.load::<StandardMaterial>(path).untyped(),
            Self::Mesh => server.load::<Mesh>(path).untyped(),
            Self::Model => server.load::<WorldAsset>(path).untyped(),
            Self::Scene => server.load::<DynamicWorld>(path).untyped(),
        }
    }
}

/// The art of a tile. It starts with an icon, which the picture replaces.
#[derive(Component, Clone, Default)]
pub(super) struct ThumbnailSlot {
    pub path: AssetPath<'static>,
    pub subject: Subject,
}

#[derive(Resource, Default)]
pub(in crate::ui) struct Thumbnails {
    /// `None` for assets without anything to show.
    done: HashMap<AssetPath<'static>, Option<Handle<Image>>>,
    /// Files that changed since their picture was made.
    outdated: HashSet<AssetPath<'static>>,
    jobs: Vec<Job>,
    sphere: Option<Handle<Mesh>>,
}

struct Job {
    slot: ThumbnailSlot,
    layer: usize,
    state: State,
}

enum State {
    Loading(UntypedHandle),
    Rendering {
        root: Entity,
        image: Handle<Image>,
        frames: u32,
    },
}

impl Thumbnails {
    pub(super) fn file_changed(&mut self, file: &AssetPath<'static>) {
        let outdated = self
            .done
            .keys()
            .filter(|path| path.without_label() == *file);
        self.outdated.extend(outdated.cloned());
        // What a job has loaded may be old already.
        let jobs = self.jobs.iter().map(|job| &job.slot.path);
        self.outdated
            .extend(jobs.filter(|path| path.without_label() == *file).cloned());
    }

    /// The first slot that needs a picture, and a free layer to render it on.
    fn next(&self, slots: &Query<(Entity, Ref<ThumbnailSlot>)>) -> Option<(ThumbnailSlot, usize)> {
        let layer = LAYERS
            .into_iter()
            .find(|layer| self.jobs.iter().all(|job| job.layer != *layer))?;
        let slot = slots.iter().map(|(_, slot)| slot).find(|slot| {
            (!self.done.contains_key(&slot.path) || self.outdated.contains(&slot.path))
                && self.jobs.iter().all(|job| job.slot.path != slot.path)
        })?;
        Some((ThumbnailSlot::clone(&slot), layer))
    }
}

/// The assets that a picture is made from.
#[derive(bevy::ecs::system::SystemParam)]
pub(in crate::ui) struct Sources<'w> {
    pub server: Res<'w, AssetServer>,
    models: Res<'w, Assets<WorldAsset>>,
    scenes: Res<'w, Assets<DynamicWorld>>,
    pub meshes: ResMut<'w, Assets<Mesh>>,
    bind_poses: Res<'w, Assets<SkinnedMeshInverseBindposes>>,
    pub images: ResMut<'w, Assets<Image>>,
}

pub(super) fn update(
    slots: Query<(Entity, Ref<ThumbnailSlot>)>,
    mut thumbnails: ResMut<Thumbnails>,
    mut sources: Sources,
    mut redraw: MessageWriter<RequestRedraw>,
    mut commands: Commands,
) {
    // Working on pictures changes nothing that other systems look at.
    let thumbnails = thumbnails.bypass_change_detection();
    for (entity, slot) in &slots {
        if slot.is_added()
            && let Some(Some(image)) = thumbnails.done.get(&slot.path)
        {
            show(entity, image, &mut commands);
        }
    }
    while let Some((slot, layer)) = thumbnails.next(&slots) {
        thumbnails.outdated.remove(&slot.path);
        let handle = slot.subject.load(&sources.server, slot.path.clone());
        thumbnails.jobs.push(Job {
            slot,
            layer,
            state: State::Loading(handle),
        });
    }

    let mut jobs = std::mem::take(&mut thumbnails.jobs);
    jobs.retain_mut(|job| match &mut job.state {
        State::Loading(handle) => {
            let failed = match sources.server.get_recursive_dependency_load_state(&*handle) {
                Some(RecursiveDependencyLoadState::Loaded) => false,
                Some(RecursiveDependencyLoadState::Failed(_)) => true,
                _ => return true,
            };
            let loaded = matches!(
                sources.server.get_load_state(&*handle),
                Some(LoadState::Loaded)
            );
            // A missing texture still leaves something to show.
            let stage = if failed && !loaded {
                Stage::default()
            } else {
                stage(
                    handle,
                    job.slot.subject,
                    &mut thumbnails.sphere,
                    &mut sources,
                )
            };
            if stage.parts.is_empty() {
                thumbnails.done.insert(job.slot.path.clone(), None);
                return false;
            }
            let (root, image) = stage.spawn(
                &mut commands,
                &mut sources.images,
                job.layer,
                UVec2::splat(SIZE),
                Color::NONE,
            );
            job.state = State::Rendering {
                root,
                image,
                frames: 0,
            };
            true
        }
        State::Rendering {
            root,
            image,
            frames,
        } => {
            *frames += 1;
            redraw.write(RequestRedraw);
            if *frames < FRAMES {
                return true;
            }
            commands.entity(*root).despawn();
            for (entity, slot) in &slots {
                if slot.path == job.slot.path {
                    show(entity, image, &mut commands);
                }
            }
            let path = job.slot.path.clone();
            thumbnails.done.insert(path, Some(image.clone()));
            false
        }
    });
    thumbnails.jobs = jobs;
}

fn show(slot: Entity, image: &Handle<Image>, commands: &mut Commands) {
    commands
        .entity(slot)
        .despawn_related::<Children>()
        .insert(ImageNode::new(image.clone()));
}

/// Everything that a picture of an asset shows. A material is shown on `sphere`.
pub(in crate::ui) fn stage(
    handle: &UntypedHandle,
    subject: Subject,
    sphere: &mut Option<Handle<Mesh>>,
    sources: &mut Sources,
) -> Stage {
    let mut stage = Stage::default();
    match subject {
        Subject::Material => {
            let mesh = sphere.get_or_insert_with(|| sources.meshes.add(sphere_mesh()));
            stage = Stage::sphere(mesh.clone(), handle.clone().typed());
        }
        Subject::Mesh => {
            stage = Stage::mesh(handle.clone().typed(), &sources.meshes, &sources.bind_poses);
        }
        Subject::Model => {
            if let Some(model) = sources.models.get(&handle.clone().typed()) {
                let root = GlobalTransform::IDENTITY;
                stage.add_world(model, root, &sources.meshes, &sources.bind_poses);
            }
        }
        Subject::Scene => add_scene(
            &mut stage,
            &handle.clone().typed(),
            GlobalTransform::IDENTITY,
            sources,
            DEPTH,
        ),
    }
    stage
}

fn add_scene(
    stage: &mut Stage,
    scene: &Handle<DynamicWorld>,
    root: GlobalTransform,
    sources: &Sources,
    depth: usize,
) {
    let Some(scene) = sources.scenes.get(scene).filter(|_| depth > 0) else {
        return;
    };
    let entities: HashMap<_, _> = scene
        .entities
        .iter()
        .map(|entity| (entity.entity, entity))
        .collect();
    for entity in &scene.entities {
        if get::<Visibility>(entity) == Some(&Visibility::Hidden) {
            continue;
        }
        let global = root * place(entity, &entities);
        if let Some((mesh, material)) = get(entity).zip(get(entity)) {
            let find = |entity| entities.get(&entity).copied();
            let shape = Shape::new(
                get(entity),
                get(entity),
                |joint| Some(root * place(find(joint)?, &entities)),
                |entity| get(find(entity)?),
            );
            let (meshes, bind_poses) = (&sources.meshes, &sources.bind_poses);
            stage.add(mesh, material, global, shape, meshes, bind_poses);
        }
        if let Some(WorldAssetRoot(model)) = get(entity)
            && let Some(model) = sources.models.get(model)
        {
            stage.add_world(model, global, &sources.meshes, &sources.bind_poses);
        }
        if let Some(DynamicWorldRoot(linked)) = get(entity) {
            add_scene(stage, linked, global, sources, depth - 1);
        }
    }
}

type SavedEntity = bevy::world_serialization::DynamicEntity;

fn get<C: Component>(entity: &SavedEntity) -> Option<&C> {
    entity
        .components
        .iter()
        .find_map(|component| component.try_downcast_ref::<C>())
}

fn place(entity: &SavedEntity, entities: &HashMap<Entity, &SavedEntity>) -> GlobalTransform {
    let mut global = GlobalTransform::IDENTITY;
    let mut next = Some(entity);
    // A damaged file could contain a loop.
    for _ in 0..entities.len() {
        let Some(entity) = next else {
            break;
        };
        if let Some(transform) = get::<Transform>(entity) {
            global = GlobalTransform::from(*transform) * global;
        }
        next = get::<ChildOf>(entity).and_then(|parent| entities.get(&parent.parent()).copied());
    }
    global
}
