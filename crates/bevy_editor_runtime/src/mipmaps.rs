//! Smaller versions of textures, made when they load, so that distant surfaces do not flicker.

use bevy::{
    ecs::system::SystemParam,
    platform::collections::HashMap,
    prelude::*,
    render::render_resource::{TextureDimension, TextureFormat},
    tasks::{AsyncComputeTaskPool, Task, futures::check_ready},
};

/// A finished image with all its levels.
struct Levels {
    size: UVec2,
    count: u32,
    data: Vec<u8>,
}

#[derive(Resource, Default)]
struct Pending(HashMap<AssetId<Image>, Task<Levels>>);

/// Makes mipmaps for the 8-bit color textures of the project.
pub fn add_systems(app: &mut App) {
    app.init_resource::<Pending>()
        .add_systems(PostUpdate, (start, finish).chain());
}

#[derive(SystemParam)]
struct Sources<'w> {
    server: Res<'w, AssetServer>,
    images: Res<'w, Assets<Image>>,
}

impl Sources<'_> {
    fn image(&self, id: AssetId<Image>) -> Option<&Image> {
        // Images without a file, such as render targets, and those of the editor are left alone.
        let path = self.server.get_path(id)?;
        if matches!(
            path.source().as_str(),
            Some("embedded" | "editor_inspection")
        ) {
            return None;
        }
        self.images.get(id).filter(|image| {
            let texture = &image.texture_descriptor;
            texture.dimension == TextureDimension::D2
                && texture.size.depth_or_array_layers == 1
                && texture.mip_level_count == 1
                && texture.size.width.max(texture.size.height) > 1
                && matches!(
                    texture.format,
                    TextureFormat::Rgba8Unorm | TextureFormat::Rgba8UnormSrgb
                )
        })
    }
}

fn start(
    mut events: MessageReader<AssetEvent<Image>>,
    sources: Sources,
    mut pending: ResMut<Pending>,
) {
    for event in events.read() {
        let (AssetEvent::Added { id } | AssetEvent::Modified { id }) = event else {
            continue;
        };
        let Some(image) = sources.image(*id) else {
            continue;
        };
        let Some(data) = image.data.clone() else {
            continue;
        };
        let size = image.size();
        let srgb = image.texture_descriptor.format.is_srgb();
        let task = AsyncComputeTaskPool::get().spawn(async move { levels(data, size, srgb) });
        pending.0.insert(*id, task);
    }
}

fn finish(mut pending: ResMut<Pending>, mut images: ResMut<Assets<Image>>) {
    if pending.0.is_empty() {
        return;
    }
    pending.0.retain(|id, task| {
        let Some(levels) = check_ready(task) else {
            return true;
        };
        let unchanged = images.get(*id).is_some_and(|image| {
            image.size() == levels.size && image.texture_descriptor.mip_level_count == 1
        });
        if unchanged && let Some(mut image) = images.get_mut(*id) {
            image.texture_descriptor.mip_level_count = levels.count;
            image.data = Some(levels.data);
        }
        false
    });
}

/// Every level has half the size of the one before, and is the average of its pixels. Colors are
/// averaged as light, not as sRGB numbers, which would darken them.
fn levels(mut data: Vec<u8>, size: UVec2, srgb: bool) -> Levels {
    let to_light: Vec<f32> = (0..=255u8)
        .map(|value| {
            let value = f32::from(value) / 255.0;
            if srgb {
                Color::srgb(value, 0.0, 0.0).to_linear().red
            } else {
                value
            }
        })
        .collect();
    // A table is fast, and fine enough for the darkest sRGB steps.
    const STEPS: usize = 1 << 14;
    let from_light: Vec<u8> = (0..=STEPS)
        .map(|step| {
            let value = step as f32 / STEPS as f32;
            let value = if srgb {
                Color::linear_rgb(value, 0.0, 0.0).to_srgba().red
            } else {
                value
            };
            (value * 255.0).round() as u8
        })
        .collect();
    let count = u32::BITS - size.max_element().leading_zeros();
    let mut start = 0;
    let mut from = size;
    for _ in 1..count {
        let to = (from / 2).max(UVec2::ONE);
        let end = data.len();
        let mut level = Vec::with_capacity((to.x * to.y * 4) as usize);
        {
            let source = &data[start..end];
            for y in 0..to.y {
                let rows = [y * 2, y * 2 + 1].map(|y| y.min(from.y - 1));
                for x in 0..to.x {
                    let columns = [x * 2, x * 2 + 1].map(|x| x.min(from.x - 1));
                    for channel in 0..4 {
                        let values = rows.into_iter().flat_map(|y| {
                            columns.map(|x| source[((y * from.x + x) * 4 + channel) as usize])
                        });
                        level.push(if channel == 3 {
                            let sum: u32 = values.map(u32::from).sum();
                            ((sum + 2) / 4) as u8
                        } else {
                            let light: f32 = values.map(|value| to_light[usize::from(value)]).sum();
                            from_light[(light / 4.0 * STEPS as f32).round() as usize]
                        });
                    }
                }
            }
        }
        data.extend(level);
        start = end;
        from = to;
    }
    Levels { size, count, data }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_halve_the_image_and_average_light() {
        // Black and white columns, 4 by 2.
        let row = [[0, 0, 0, 255], [255, 255, 255, 255]].concat().repeat(2);
        let image = row.repeat(2);
        let made = levels(image.clone(), UVec2::new(4, 2), true);
        assert_eq!(made.count, 3);
        assert_eq!(made.data.len(), (8 + 2 + 1) * 4);
        assert_eq!(made.data[..32], image);
        // Half the light is a brighter sRGB value than 128.
        assert_eq!(made.data[32..36], [188, 188, 188, 255]);
        assert_eq!(made.data[40..], [188, 188, 188, 255]);
        let linear = levels(image, UVec2::new(4, 2), false);
        assert_eq!(linear.data[40..], [128, 128, 128, 255]);
        // Sizes that cannot be halved evenly.
        let odd = levels(vec![200; 5 * 3 * 4], UVec2::new(5, 3), true);
        assert_eq!((odd.count, odd.data.len()), (3, (15 + 2 + 1) * 4));
        assert!(odd.data.iter().all(|value| *value == 200));
    }

    #[test]
    fn a_texture_of_the_project_gets_mipmaps_once() {
        let folder = std::env::temp_dir().join(format!("mipmaps-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let texture = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../examples/sample_project/assets/textures/stone-checker.png"
        );
        std::fs::copy(texture, folder.join("stone.png")).unwrap();
        let mut app = App::new();
        app.add_plugins((
            MinimalPlugins,
            AssetPlugin {
                file_path: folder.to_string_lossy().into_owned(),
                ..default()
            },
            ImagePlugin::default(),
        ))
        .register_asset_loader(bevy::image::ImageLoader::new(
            bevy::image::CompressedImageFormats::NONE,
        ));
        add_systems(&mut app);
        let server = app.world().resource::<AssetServer>().clone();
        let handle: Handle<Image> = server.load("stone.png");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let count = loop {
            app.update();
            let images = app.world().resource::<Assets<Image>>();
            let count = images
                .get(&handle)
                .map_or(1, |image| image.texture_descriptor.mip_level_count);
            if count > 1 || std::time::Instant::now() > deadline {
                break count;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        app.update();
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(count > 1);
        assert!(app.world().resource::<Pending>().0.is_empty());
    }
}
