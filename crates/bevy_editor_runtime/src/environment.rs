//! The look of a whole scene: sky, light from the sky, fog, exposure and post-processing.

use std::collections::HashMap;

use bevy::{
    asset::RenderAssetUsages,
    camera::{Exposure, Hdr},
    core_pipeline::tonemapping::Tonemapping,
    ecs::{change_detection::Tick, query::QueryFilter},
    light::{
        Atmosphere, AtmosphereEnvironmentMapLight, EnvironmentMapLight,
        GeneratedEnvironmentMapLight, Skybox, atmosphere::ScatteringMedium,
    },
    pbr::{AtmosphereSettings, DistanceFog},
    post_process::bloom::Bloom,
    prelude::*,
    render::render_resource::{
        Extent3d, TextureDimension, TextureFormat, TextureViewDescriptor, TextureViewDimension,
    },
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};

/// Gives every 3D camera of the scene its sky, light from the sky, fog, exposure and
/// post-processing. Put it on one entity of the scene.
///
/// Settings that a camera has itself, such as its own [`Bloom`], are kept.
#[derive(Component, Reflect, Clone)]
#[reflect(Component, Default, Clone)]
pub struct SceneEnvironment {
    pub sky: Sky,
    /// How strongly the sky lights the scene. 1 matches how bright it looks.
    pub sky_light: f32,
    /// Light from all sides, in addition to that of the sky.
    pub ambient_color: Color,
    /// In candela per square meter.
    pub ambient_brightness: f32,
    /// Exposure value at ISO 100. Higher is darker. Bright sun needs about 13 to 15.
    pub exposure: f32,
    pub tonemapping: Tonemapping,
    pub fog: Option<DistanceFog>,
    pub bloom: Option<Bloom>,
}

impl Default for SceneEnvironment {
    fn default() -> Self {
        let ambient = GlobalAmbientLight::default();
        Self {
            sky: Sky::default(),
            sky_light: 1.0,
            ambient_color: ambient.color,
            ambient_brightness: ambient.brightness,
            exposure: Exposure::default().ev100,
            tonemapping: Tonemapping::default(),
            fog: None,
            bloom: None,
        }
    }
}

#[derive(Reflect, Clone, Debug, Default)]
#[reflect(Default, Clone)]
pub enum Sky {
    /// The background color of the camera.
    None,
    Color(Color),
    /// An environment map.
    Image(SkyImage),
    /// The air of the earth, lit by the directional lights.
    #[default]
    Atmosphere,
}

#[derive(Reflect, Clone, Debug)]
#[reflect(Default, Clone)]
pub struct SkyImage {
    /// A panorama twice as wide as high, a cube map, or six square images below each other.
    pub image: Option<Handle<Image>>,
    /// In candela per square meter for a white pixel.
    pub brightness: f32,
    /// Degrees around the vertical axis.
    pub rotation: f32,
}

impl Default for SkyImage {
    fn default() -> Self {
        Self {
            image: None,
            brightness: 1000.0,
            rotation: 0.0,
        }
    }
}

/// Sky images as cube maps, by the image they were made from.
#[derive(Resource, Default)]
struct SkyMaps(HashMap<AssetId<Image>, SkyMap>);

enum SkyMap {
    Converting(Task<Result<Image, String>>),
    Ready(Handle<Image>),
    Failed,
}

/// What a camera had before the environment was applied, and which version was applied.
#[derive(Component)]
struct Applied {
    environment: Version,
    clear_color: ClearColorConfig,
    tonemapping: Option<Tonemapping>,
    exposure: Option<Exposure>,
    fog: bool,
    bloom: bool,
    skybox: bool,
    light: bool,
    atmosphere: bool,
    hdr: bool,
}

/// The environment entity, its last change and the cube map of its sky.
type Version = (Entity, Tick, Option<AssetId<Image>>);

/// The entity that holds the air for [`Sky::Atmosphere`], and the ambient light to go back to.
#[derive(Resource, Default)]
struct EnvironmentState {
    air: Option<Entity>,
    ambient: Option<GlobalAmbientLight>,
    applied: Option<Version>,
}

/// Applies the environment to the cameras that match the filter.
pub fn add_systems<F: QueryFilter + 'static>(app: &mut App) {
    app.init_resource::<SkyMaps>()
        .init_resource::<EnvironmentState>()
        .add_systems(PostUpdate, (convert_sky_images, apply::<F>).chain());
}

fn convert_sky_images(
    environments: Query<&SceneEnvironment>,
    mut images: ResMut<Assets<Image>>,
    mut events: MessageReader<AssetEvent<Image>>,
    mut maps: ResMut<SkyMaps>,
) {
    for event in events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event
            && maps.0.contains_key(id)
        {
            maps.0.remove(id);
        }
    }
    let source = environments
        .iter()
        .next()
        .and_then(|environment| match &environment.sky {
            Sky::Image(sky) => sky.image.as_ref(),
            _ => None,
        });
    let Some(source) = source else {
        if !maps.0.is_empty() {
            maps.0.clear();
        }
        return;
    };
    let map = match maps.0.get_mut(&source.id()) {
        Some(SkyMap::Converting(task)) => match check_ready(task) {
            Some(Ok(image)) => SkyMap::Ready(images.add(image)),
            Some(Err(error)) => {
                let name = source.path().map(ToString::to_string).unwrap_or_default();
                error!("Cannot use {name} as a sky: {error}");
                SkyMap::Failed
            }
            None => return,
        },
        Some(_) => return,
        None => {
            let Some(image) = images.get(source).cloned() else {
                return;
            };
            SkyMap::Converting(AsyncComputeTaskPool::get().spawn(async move { cube_map(image) }))
        }
    };
    maps.0.insert(source.id(), map);
}

/// The largest side of the cube maps made from panoramas.
const MAX_FACE: u32 = 1024;

fn cube_map(mut image: Image) -> Result<Image, String> {
    let size = image.texture_descriptor.size;
    if size.depth_or_array_layers != 6 {
        if size.height == size.width * 6 {
            image
                .reinterpret_stacked_2d_as_array(6)
                .map_err(|error| error.to_string())?;
        } else if size.width == size.height * 2 {
            image = panorama_to_cube(&image)?;
        } else {
            return Err(format!(
                "it is {} by {} pixels, which is neither a panorama nor a cube map",
                size.width, size.height
            ));
        }
    }
    image.texture_view_descriptor = Some(TextureViewDescriptor {
        dimension: Some(TextureViewDimension::Cube),
        ..default()
    });
    Ok(image)
}

fn panorama_to_cube(panorama: &Image) -> Result<Image, String> {
    let (width, height) = (panorama.width(), panorama.height());
    let mut pixels = Vec::with_capacity((width * height) as usize);
    for y in 0..height {
        for x in 0..width {
            let color = panorama
                .get_color_at(x, y)
                .map_err(|error| error.to_string())?;
            let color = color.to_linear();
            // The sun in a photo can be brighter than the cube map can store.
            pixels.push(Vec3::new(color.red, color.green, color.blue).min(Vec3::splat(60_000.0)));
        }
    }
    let read = |x: i64, y: i64| {
        let x = x.rem_euclid(i64::from(width)) as usize;
        let y = y.clamp(0, i64::from(height) - 1) as usize;
        pixels[y * width as usize + x]
    };
    // A face covers a quarter of the panorama's width.
    let face = (width / 4).max(1).next_power_of_two().clamp(16, MAX_FACE);
    let layer = Extent3d {
        width: face,
        height: face * 6,
        depth_or_array_layers: 1,
    };
    let mut cube = Image::new_fill(
        layer,
        TextureDimension::D2,
        &[0; 8],
        TextureFormat::Rgba16Float,
        RenderAssetUsages::RENDER_WORLD,
    );
    for y in 0..face * 6 {
        for x in 0..face {
            let point = |value: u32| (value as f32 + 0.5) / face as f32 * 2.0 - 1.0;
            let direction = face_direction(y / face, point(x), point(y % face)).normalize();
            // The middle of the panorama is forward, which is -Z.
            let u = direction.x.atan2(-direction.z) / std::f32::consts::TAU + 0.5;
            let v = direction.y.clamp(-1.0, 1.0).acos() / std::f32::consts::PI;
            let (u, v) = (u * width as f32 - 0.5, v * height as f32 - 0.5);
            let (left, top) = (u.floor(), v.floor());
            let (left_pixel, top_pixel) = (left as i64, top as i64);
            let row = |y| read(left_pixel, y).lerp(read(left_pixel + 1, y), u - left);
            let color = row(top_pixel).lerp(row(top_pixel + 1), v - top);
            cube.set_color_at(x, y, LinearRgba::rgb(color.x, color.y, color.z).into())
                .map_err(|error| error.to_string())?;
        }
    }
    cube.reinterpret_stacked_2d_as_array(6)
        .map_err(|error| error.to_string())?;
    Ok(cube)
}

/// The direction in the world of a point on a face of a cube map. Cube maps are left-handed, so Z
/// is flipped.
fn face_direction(face: u32, u: f32, v: f32) -> Vec3 {
    let direction = match face {
        0 => Vec3::new(1.0, -v, -u),
        1 => Vec3::new(-1.0, -v, u),
        2 => Vec3::new(u, 1.0, v),
        3 => Vec3::new(u, -1.0, -v),
        4 => Vec3::new(u, -v, 1.0),
        _ => Vec3::new(-u, -v, -1.0),
    };
    direction * Vec3::new(1.0, 1.0, -1.0)
}

type Cameras<F> = QueryState<(Entity, Option<&'static Applied>), (With<Camera3d>, F)>;

fn apply<F: QueryFilter + 'static>(
    world: &mut World,
    environments: &mut QueryState<(Entity, Ref<SceneEnvironment>)>,
    cameras: &mut Cameras<F>,
) {
    let current = environments
        .iter(world)
        .next()
        .map(|(entity, environment)| {
            let map = match &environment.sky {
                Sky::Image(sky) => sky.image.as_ref().and_then(|image| {
                    match world.resource::<SkyMaps>().0.get(&image.id()) {
                        Some(SkyMap::Ready(map)) => Some(map.clone()),
                        _ => None,
                    }
                }),
                _ => None,
            };
            let version = (
                entity,
                environment.last_changed(),
                map.as_ref().map(Handle::id),
            );
            (version, map)
        });
    let version = current.as_ref().map(|(version, _)| *version);
    let outdated: Vec<_> = cameras
        .iter(world)
        .filter(|(_, applied)| applied.map(|applied| applied.environment) != version)
        .map(|(camera, _)| camera)
        .collect();
    if outdated.is_empty() && world.resource::<EnvironmentState>().applied == version {
        return;
    }
    let environment = current.and_then(|(version, map)| {
        let environment = world.get::<SceneEnvironment>(version.0)?.clone();
        Some((version, environment, map))
    });
    update_world(world, environment.as_ref().map(|(_, value, _)| value));
    world.resource_mut::<EnvironmentState>().applied = version;
    for camera in outdated {
        restore(world, camera);
        if let Some((version, environment, map)) = &environment {
            dress(world, camera, *version, environment, map.as_ref());
        }
    }
}

/// Updates what all cameras share.
fn update_world(world: &mut World, environment: Option<&SceneEnvironment>) {
    let mut state = world
        .remove_resource::<EnvironmentState>()
        .unwrap_or_default();
    match environment {
        Some(environment) => {
            let mut ambient = world.get_resource_or_init::<GlobalAmbientLight>();
            state.ambient.get_or_insert_with(|| ambient.clone());
            ambient.color = environment.ambient_color;
            ambient.brightness = environment.ambient_brightness;
        }
        None => {
            if let Some(ambient) = state.ambient.take() {
                world.insert_resource(ambient);
            }
        }
    }
    let wanted = environment.is_some_and(|value| matches!(value.sky, Sky::Atmosphere));
    if wanted && state.air.is_none() {
        let medium = world
            .get_resource_mut::<Assets<ScatteringMedium>>()
            .map(|mut media| media.add(ScatteringMedium::earth(256, 256)));
        state.air = medium.map(|medium| world.spawn(Atmosphere::earth(medium)).id());
    } else if !wanted && let Some(air) = state.air.take() {
        world.despawn(air);
    }
    world.insert_resource(state);
}

fn restore(world: &mut World, camera: Entity) {
    let mut camera = world.entity_mut(camera);
    let Some(applied) = camera.take::<Applied>() else {
        return;
    };
    if applied.skybox {
        camera.remove::<Skybox>();
    }
    if applied.light {
        camera.remove::<(
            AtmosphereEnvironmentMapLight,
            GeneratedEnvironmentMapLight,
            EnvironmentMapLight,
        )>();
    }
    if applied.atmosphere {
        camera.remove::<AtmosphereSettings>();
    }
    if applied.fog {
        camera.remove::<DistanceFog>();
    }
    if applied.bloom {
        camera.remove::<Bloom>();
    }
    if applied.hdr {
        camera.remove::<Hdr>();
    }
    if let Some(tonemapping) = applied.tonemapping {
        camera.insert(tonemapping);
    }
    if let Some(exposure) = applied.exposure {
        camera.insert(exposure);
    }
    if let Some(mut view) = camera.get_mut::<Camera>() {
        view.clear_color = applied.clear_color;
    }
}

/// Gives the camera the settings it does not have itself.
fn dress(
    world: &mut World,
    camera: Entity,
    version: Version,
    environment: &SceneEnvironment,
    map: Option<&Handle<Image>>,
) {
    let mut camera = world.entity_mut(camera);
    let own_light = camera.contains::<EnvironmentMapLight>()
        || camera.contains::<GeneratedEnvironmentMapLight>();
    let own_tonemapping = camera.get::<Tonemapping>().copied();
    let own_exposure = camera.get::<Exposure>().copied();
    let default_exposure = Exposure::default().ev100;
    let mut applied = Applied {
        environment: version,
        clear_color: camera
            .get::<Camera>()
            .map(|view| view.clear_color)
            .unwrap_or_default(),
        // Every camera has these two. One that is not the default was set on purpose.
        tonemapping: own_tonemapping.filter(|own| *own == Tonemapping::default()),
        exposure: own_exposure.filter(|own| own.ev100 == default_exposure),
        fog: environment.fog.is_some() && !camera.contains::<DistanceFog>(),
        bloom: environment.bloom.is_some() && !camera.contains::<Bloom>(),
        skybox: false,
        light: false,
        atmosphere: false,
        hdr: !camera.contains::<Hdr>(),
    };
    if applied.tonemapping.is_some() || own_tonemapping.is_none() {
        camera.insert(environment.tonemapping);
    }
    if applied.exposure.is_some() || own_exposure.is_none() {
        applied.exposure = Some(Exposure::default());
        camera.insert(Exposure {
            ev100: environment.exposure,
        });
    }
    if let Some(fog) = environment.fog.clone().filter(|_| applied.fog) {
        camera.insert(fog);
    }
    if let Some(bloom) = environment.bloom.clone().filter(|_| applied.bloom) {
        camera.insert(bloom);
    }
    match &environment.sky {
        Sky::None => {}
        Sky::Color(color) => {
            if let Some(mut view) = camera.get_mut::<Camera>() {
                view.clear_color = ClearColorConfig::Custom(*color);
            }
        }
        Sky::Image(sky) => {
            if let Some(map) = map {
                let rotation = Quat::from_rotation_y(sky.rotation.to_radians());
                if !camera.contains::<Skybox>() {
                    applied.skybox = true;
                    camera.insert(Skybox {
                        image: Some(map.clone()),
                        brightness: sky.brightness,
                        rotation,
                    });
                }
                if !own_light && environment.sky_light > 0.0 {
                    applied.light = true;
                    camera.insert(GeneratedEnvironmentMapLight {
                        environment_map: map.clone(),
                        intensity: sky.brightness * environment.sky_light,
                        rotation,
                        ..default()
                    });
                }
            }
        }
        Sky::Atmosphere => {
            if !camera.contains::<AtmosphereSettings>() {
                applied.atmosphere = true;
                camera.insert(AtmosphereSettings::default());
            }
            if !own_light && environment.sky_light > 0.0 {
                applied.light = true;
                camera.insert(AtmosphereEnvironmentMapLight {
                    intensity: environment.sky_light,
                    ..default()
                });
            }
        }
    }
    applied.hdr &= camera.contains::<Hdr>();
    camera.insert(applied);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panorama_keeps_its_directions_as_a_cube_map() {
        // Red to the right, green above, blue behind, white elsewhere.
        let (width, height) = (64, 32);
        let mut panorama = Image::new_fill(
            Extent3d {
                width,
                height,
                depth_or_array_layers: 1,
            },
            TextureDimension::D2,
            &[0; 16],
            TextureFormat::Rgba32Float,
            RenderAssetUsages::all(),
        );
        for y in 0..height {
            for x in 0..width {
                let color = match (x, y) {
                    (_, 0..6) => Color::linear_rgb(0.0, 1.0, 0.0),
                    (44..52, _) => Color::linear_rgb(1.0, 0.0, 0.0),
                    (0..4 | 60.., _) => Color::linear_rgb(0.0, 0.0, 1.0),
                    _ => Color::linear_rgb(1.0, 1.0, 1.0),
                };
                panorama.set_color_at(x, y, color).unwrap();
            }
        }
        let cube = cube_map(panorama).unwrap();
        assert_eq!(cube.texture_descriptor.size.depth_or_array_layers, 6);
        let face = cube.width();
        let middle = |layer| {
            let color = cube.get_color_at_3d(face / 2, face / 2, layer).unwrap();
            color.to_linear().to_f32_array_no_alpha()
        };
        assert_eq!(middle(0), [1.0, 0.0, 0.0]);
        assert_eq!(middle(2), [0.0, 1.0, 0.0]);
        // The world's -Z, forward, is the +Z face of a cube map.
        assert_eq!(middle(4), [1.0, 1.0, 1.0]);
        assert_eq!(middle(5), [0.0, 0.0, 1.0]);
        assert!(
            cube_map(Image::new_target_texture(
                8,
                5,
                TextureFormat::Rgba8Unorm,
                None
            ))
            .is_err()
        );
    }

    #[test]
    fn cameras_follow_the_environment_and_get_their_own_settings_back() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>()
            .init_asset::<ScatteringMedium>();
        add_systems::<()>(&mut app);
        let world = app.world_mut();
        let plain = world.spawn(Camera3d::default()).id();
        let own = world
            .spawn((Camera3d::default(), DistanceFog::default(), Hdr))
            .id();
        let environment = world
            .spawn(SceneEnvironment {
                exposure: 13.0,
                fog: Some(DistanceFog {
                    color: Color::BLACK,
                    ..default()
                }),
                ..default()
            })
            .id();
        app.update();
        let world = app.world_mut();
        assert_eq!(world.get::<Exposure>(plain).unwrap().ev100, 13.0);
        assert_eq!(world.get::<DistanceFog>(plain).unwrap().color, Color::BLACK);
        assert_ne!(world.get::<DistanceFog>(own).unwrap().color, Color::BLACK);
        assert!(world.get::<AtmosphereSettings>(own).is_some());
        assert_eq!(world.query::<&Atmosphere>().iter(world).count(), 1);

        world.get_mut::<SceneEnvironment>(environment).unwrap().sky = Sky::Color(Color::WHITE);
        app.update();
        let world = app.world_mut();
        assert!(matches!(
            world.get::<Camera>(plain).unwrap().clear_color,
            ClearColorConfig::Custom(Color::WHITE)
        ));
        assert!(world.get::<AtmosphereSettings>(plain).is_none());
        assert_eq!(world.query::<&Atmosphere>().iter(world).count(), 0);

        world.despawn(environment);
        app.update();
        let world = app.world();
        assert!(world.get::<DistanceFog>(plain).is_none() && world.get::<Hdr>(plain).is_none());
        assert!(world.get::<DistanceFog>(own).is_some() && world.get::<Hdr>(own).is_some());
        assert_eq!(
            world.get::<Exposure>(plain).unwrap().ev100,
            Exposure::default().ev100
        );
        assert!(matches!(
            world.get::<Camera>(plain).unwrap().clear_color,
            ClearColorConfig::Default
        ));
    }
}
