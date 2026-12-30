//! Sprite sheets and frame animation for sprites and UI images.

use bevy::{camera::visibility::VisibilitySystems, prelude::*, ui::UiSystems};

/// How an image is divided into frames or tiles of the same size.
#[derive(Reflect, Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[reflect(Default, PartialEq, Clone)]
pub struct SheetGrid {
    pub columns: u32,
    pub rows: u32,
    /// Pixels between the edge of the image and the frames.
    pub margin: UVec2,
    /// Pixels between frames.
    pub spacing: UVec2,
}

impl Default for SheetGrid {
    fn default() -> Self {
        Self {
            columns: 1,
            rows: 1,
            margin: UVec2::ZERO,
            spacing: UVec2::ZERO,
        }
    }
}

impl SheetGrid {
    pub fn count(&self) -> usize {
        self.columns as usize * self.rows as usize
    }

    /// The size of a frame in pixels. `None` if the image is too small for the grid.
    pub fn frame_size(&self, image: UVec2) -> Option<UVec2> {
        let count = UVec2::new(self.columns, self.rows);
        if count.min_element() == 0 {
            return None;
        }
        let gaps = self
            .margin
            .checked_mul(UVec2::splat(2))?
            .checked_add(self.spacing.checked_mul(count - 1)?)?;
        let size = image.checked_sub(gaps)? / count;
        (size.min_element() > 0).then_some(size)
    }

    /// The pixels of a frame. Frames are counted from the top left, row by row.
    pub fn frame(&self, image: UVec2, index: usize) -> Option<URect> {
        let size = self.frame_size(image)?;
        let index = u32::try_from(index)
            .ok()
            .filter(|&index| (index as usize) < self.count())?;
        let cell = UVec2::new(index % self.columns, index / self.columns);
        let min = self.margin + cell * (size + self.spacing);
        Some(URect {
            min,
            max: min + size,
        })
    }
}

/// Shows one frame of an image with many. Works on a [`Sprite`] and on an [`ImageNode`], and sets
/// their `rect`.
#[derive(Component, Reflect, Clone, Debug, Default, PartialEq)]
#[reflect(Component, Default, PartialEq, Clone)]
pub struct SpriteSheet {
    pub grid: SheetGrid,
    /// The frame to show, counted from the top left. An animation takes precedence.
    pub frame: usize,
}

#[derive(Reflect, Clone, Copy, Debug, Default, PartialEq, Eq)]
#[reflect(Default, PartialEq, Clone)]
pub enum Playback {
    #[default]
    Loop,
    /// Stops at the last frame.
    Once,
    /// Forward and backward in turn.
    PingPong,
}

/// Plays frames of a [`SpriteSheet`].
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, PartialEq, Clone)]
#[require(SpriteSheet)]
pub struct SpriteAnimation {
    pub first: usize,
    pub last: usize,
    pub frames_per_second: f32,
    pub playback: Playback,
    pub playing: bool,
}

impl Default for SpriteAnimation {
    fn default() -> Self {
        Self {
            first: 0,
            last: 0,
            frames_per_second: 12.0,
            playback: Playback::default(),
            playing: true,
        }
    }
}

impl SpriteAnimation {
    fn steps(&self) -> usize {
        self.last.abs_diff(self.first) + 1
    }

    /// The frame shown after this many seconds. `last` can be before `first` to play backward.
    pub fn frame_at(&self, seconds: f32) -> usize {
        let steps = self.steps();
        let passed = (seconds.max(0.0) * self.frames_per_second.max(0.0)) as usize;
        let step = match self.playback {
            Playback::Loop => passed % steps,
            Playback::Once => passed.min(steps - 1),
            Playback::PingPong if steps == 1 => 0,
            Playback::PingPong => {
                let step = passed % (2 * steps - 2);
                step.min(2 * steps - 2 - step)
            }
        };
        if self.last >= self.first {
            self.first + step
        } else {
            self.first - step
        }
    }

    /// Whether an animation that plays once has shown all its frames for this long.
    pub fn is_finished_at(&self, seconds: f32) -> bool {
        self.playback == Playback::Once && seconds * self.frames_per_second >= self.steps() as f32
    }
}

/// How long a [`SpriteAnimation`] has been playing. Appears by itself, and starts again when other
/// frames are chosen. Remove it to play from the start.
#[derive(Component, Clone, Debug, Default)]
pub struct SpriteAnimationTime {
    pub seconds: f32,
    frames: Option<(usize, usize)>,
}

/// Advances animations. The game runs this with its own time.
#[doc(hidden)]
pub fn play_sprites(
    time: Res<Time>,
    mut animations: Query<(Entity, &SpriteAnimation, Option<&mut SpriteAnimationTime>)>,
    mut commands: Commands,
) {
    for (entity, animation, clock) in &mut animations {
        let frames = Some((animation.first, animation.last));
        let Some(mut clock) = clock else {
            commands.entity(entity).insert(SpriteAnimationTime {
                seconds: 0.0,
                frames,
            });
            continue;
        };
        if clock.frames != frames {
            clock.frames = frames;
            clock.seconds = 0.0;
        } else if animation.playing {
            clock.seconds += time.delta_secs();
        }
    }
}

type SheetData = (
    &'static SpriteSheet,
    Option<(&'static SpriteAnimation, &'static SpriteAnimationTime)>,
    Option<&'static mut Sprite>,
    Option<&'static mut ImageNode>,
);

/// Shows the current frame of every sheet.
fn show_frames(mut sheets: Query<SheetData>, images: Res<Assets<Image>>) {
    for (sheet, animation, sprite, node) in &mut sheets {
        let frame = animation.map_or(sheet.frame, |(animation, clock)| {
            animation.frame_at(clock.seconds)
        });
        let rect = |image: &Handle<Image>| {
            // Keep the old one until the image is there.
            let size = images.get(image)?.size();
            Some(sheet.grid.frame(size, frame).map(|rect| rect.as_rect()))
        };
        if let Some(mut sprite) = sprite
            && let Some(rect) = rect(&sprite.image)
            && sprite.rect != rect
        {
            sprite.rect = rect;
        }
        if let Some(mut node) = node
            && let Some(rect) = rect(&node.image)
            && node.rect != rect
        {
            node.rect = rect;
        }
    }
}

fn show_whole_image(
    removed: On<Remove<SpriteSheet>>,
    mut sprites: Query<&mut Sprite>,
    mut nodes: Query<&mut ImageNode>,
) {
    if let Ok(mut sprite) = sprites.get_mut(removed.entity) {
        sprite.rect = None;
    }
    if let Ok(mut node) = nodes.get_mut(removed.entity) {
        node.rect = None;
    }
}

#[doc(hidden)]
pub fn register(app: &mut App) {
    app.register_type::<SpriteSheet>()
        .register_type::<SpriteAnimation>()
        // Bevy does not say that they have defaults, which the editor needs to offer nine-slices.
        .register_type_data::<TextureSlicer, ReflectDefault>()
        .register_type_data::<BorderRect, ReflectDefault>();
}

#[doc(hidden)]
pub fn add_systems(app: &mut App) {
    app.add_observer(show_whole_image).add_systems(
        PostUpdate,
        show_frames
            .before(VisibilitySystems::CalculateBounds)
            .before(UiSystems::Content),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_leave_out_margins_and_gaps() {
        let grid = SheetGrid {
            columns: 3,
            rows: 2,
            margin: UVec2::splat(1),
            spacing: UVec2::splat(2),
        };
        let size = UVec2::new(3 * 16 + 2 * 2 + 2, 2 * 16 + 2 + 2);
        assert_eq!(grid.frame_size(size), Some(UVec2::splat(16)));
        assert_eq!(grid.frame(size, 0), Some(URect::new(1, 1, 17, 17)));
        assert_eq!(grid.frame(size, 5), Some(URect::new(37, 19, 53, 35)));
        assert_eq!(grid.frame(size, 6), None);
        assert_eq!(grid.frame(UVec2::splat(3), 0), None);
        let empty = SheetGrid {
            columns: 0,
            ..default()
        };
        assert_eq!(empty.frame_size(size), None);
    }

    #[test]
    fn animations_loop_stop_and_turn_around() {
        let mut animation = SpriteAnimation {
            first: 4,
            last: 6,
            frames_per_second: 1.0,
            ..default()
        };
        let frames = |animation: &SpriteAnimation| {
            [0, 1, 2, 3, 4, 5].map(|second| animation.frame_at(second as f32 + 0.5))
        };
        assert_eq!(frames(&animation), [4, 5, 6, 4, 5, 6]);
        animation.playback = Playback::Once;
        assert_eq!(frames(&animation), [4, 5, 6, 6, 6, 6]);
        assert!(!animation.is_finished_at(2.9) && animation.is_finished_at(3.0));
        animation.playback = Playback::PingPong;
        assert_eq!(frames(&animation), [4, 5, 6, 5, 4, 5]);
        (animation.first, animation.last) = (6, 4);
        assert_eq!(frames(&animation), [6, 5, 4, 5, 6, 5]);
        animation.last = 6;
        assert_eq!(frames(&animation), [6; 6]);
    }

    #[test]
    fn sheets_choose_the_part_of_the_image_and_give_it_back() {
        let mut app = App::new();
        app.add_plugins((MinimalPlugins, AssetPlugin::default()))
            .init_asset::<Image>();
        add_systems(&mut app);
        let mut image = Image::default();
        image.resize(bevy::render::render_resource::Extent3d {
            width: 32,
            height: 16,
            depth_or_array_layers: 1,
        });
        let image = app.world_mut().resource_mut::<Assets<Image>>().add(image);
        let sheet = SpriteSheet {
            grid: SheetGrid {
                columns: 2,
                ..default()
            },
            frame: 1,
        };
        let entity = app
            .world_mut()
            .spawn((Sprite::from_image(image), sheet))
            .id();
        app.update();
        let rect = |app: &App| app.world().get::<Sprite>(entity).unwrap().rect;
        assert_eq!(rect(&app), Some(Rect::new(16.0, 0.0, 32.0, 16.0)));
        app.world_mut().entity_mut(entity).remove::<SpriteSheet>();
        assert_eq!(rect(&app), None);
    }
}
