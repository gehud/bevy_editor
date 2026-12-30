//! Tilemaps that are painted in the editor.

use std::collections::HashMap;

use bevy::{
    asset::RenderAssetUsages,
    image::TextureFormatPixelInfo,
    prelude::*,
    render::render_resource::{Extent3d, TextureDimension},
    sprite_render::{TileData, TilemapChunk, TilemapChunkTileData},
};

use crate::sprites::SheetGrid;

/// A grid of tiles from one image. Its center is at the entity's position.
///
/// Bevy's [`TilemapChunk`] draws it. That component appears by itself, and is not saved.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component, Default, PartialEq, Clone)]
#[require(Transform, Visibility)]
pub struct Tilemap {
    /// The image with all tiles.
    pub tileset: Handle<Image>,
    /// How the image is divided into tiles.
    pub grid: SheetGrid,
    /// The size of a tile in the world.
    pub tile_size: UVec2,
    /// Columns and rows of the map.
    pub size: UVec2,
    /// The tiles of each row, from the top, as numbers with spaces between them. A dot is a cell
    /// without a tile. Cells that are not listed are empty.
    pub rows: Vec<String>,
}

impl Default for Tilemap {
    fn default() -> Self {
        Self {
            tileset: Handle::default(),
            grid: SheetGrid::default(),
            tile_size: UVec2::splat(16),
            size: UVec2::splat(16),
            rows: Vec::new(),
        }
    }
}

fn parse_cell(cell: &str) -> Option<u16> {
    cell.parse().ok()
}

impl Tilemap {
    /// The tile in a cell. Cells are counted from the top left.
    pub fn tile(&self, cell: UVec2) -> Option<u16> {
        let row = self.rows.get(cell.y as usize)?;
        parse_cell(row.split_whitespace().nth(cell.x as usize)?)
    }

    /// Changes a tile. Use [`Tilemap::set_tiles`] for more than one.
    pub fn set_tile(&mut self, cell: UVec2, tile: Option<u16>) {
        self.set_tiles([(cell, tile)]);
    }

    /// Changes tiles. Cells outside of the map are left out.
    pub fn set_tiles(&mut self, tiles: impl IntoIterator<Item = (UVec2, Option<u16>)>) {
        let mut rows: HashMap<u32, Vec<Option<u16>>> = HashMap::new();
        for (cell, tile) in tiles {
            if cell.cmpge(self.size).any() {
                continue;
            }
            let row = rows.entry(cell.y).or_insert_with(|| {
                let text = self.rows.get(cell.y as usize);
                text.into_iter()
                    .flat_map(|row| row.split_whitespace().map(parse_cell))
                    .collect()
            });
            let column = cell.x as usize;
            if row.len() <= column {
                row.resize(column + 1, None);
            }
            row[column] = tile;
        }
        for (index, mut row) in rows {
            let length = row.iter().rposition(Option::is_some).map_or(0, |x| x + 1);
            row.truncate(length);
            let text: Vec<_> = row
                .into_iter()
                .map(|tile| tile.map_or_else(|| ".".to_owned(), |tile| tile.to_string()))
                .collect();
            let index = index as usize;
            if self.rows.len() <= index {
                self.rows.resize(index + 1, String::new());
            }
            self.rows[index] = text.join(" ");
        }
        let length = self
            .rows
            .iter()
            .rposition(|row| !row.is_empty())
            .map_or(0, |y| y + 1);
        self.rows.truncate(length);
    }

    /// The cell at a point relative to the entity.
    pub fn cell_at(&self, point: Vec2) -> Option<UVec2> {
        let size = self.size.as_vec2();
        let cell = point * Vec2::new(1.0, -1.0) / self.tile_size.as_vec2() + size / 2.0;
        let cell = cell.floor();
        let inside = cell.is_finite() && cell.cmpge(Vec2::ZERO).all() && cell.cmplt(size).all();
        inside.then(|| cell.as_uvec2())
    }

    /// The area of a cell, relative to the entity.
    pub fn cell_rect(&self, cell: UVec2) -> Rect {
        let tile = self.tile_size.as_vec2();
        let corner = (cell.as_vec2() - self.size.as_vec2() / 2.0) * tile * Vec2::new(1.0, -1.0);
        Rect::from_corners(corner, corner + tile * Vec2::new(1.0, -1.0))
    }

    /// In the order that Bevy uses, which starts at the bottom left.
    fn data(&self) -> TilemapChunkTileData {
        let count = self.grid.count();
        let mut data = Vec::with_capacity(self.size.element_product() as usize);
        for y in (0..self.size.y as usize).rev() {
            let text = self.rows.get(y).map_or("", String::as_str);
            let mut row = text.split_whitespace().map(parse_cell);
            for _ in 0..self.size.x {
                let tile = row.next().flatten();
                // A tile that the image does not have would show another one.
                let tile = tile.filter(|&tile| usize::from(tile) < count);
                data.push(tile.map(TileData::from_tileset_index));
            }
        }
        TilemapChunkTileData(data)
    }
}

/// The tiles of an image below each other, as layers of one texture.
fn layers(image: &Image, grid: &SheetGrid) -> Result<Image, String> {
    let size = image.size();
    let tile = grid.frame_size(size).ok_or_else(|| {
        format!(
            "its {} by {} pixels are too few for the grid",
            size.x, size.y
        )
    })?;
    let format = image.texture_descriptor.format;
    let bytes = format
        .pixel_size()
        .map_err(|_| "compressed images cannot be used".to_owned())?;
    let data = image.data.as_ref().ok_or("its pixels are not in memory")?;
    if image.texture_descriptor.size.depth_or_array_layers != 1 {
        return Err("it has several layers".into());
    }
    // A texture with one layer would not count as an array.
    let count = grid.count().max(2);
    let length = tile.element_product() as usize * bytes;
    let mut pixels = Vec::with_capacity(length * count);
    for index in 0..grid.count() {
        let area = grid.frame(size, index).expect("the tile is in the grid");
        for y in area.min.y..area.max.y {
            let start = (y * size.x + area.min.x) as usize * bytes;
            let line = data.get(start..start + tile.x as usize * bytes);
            pixels.extend_from_slice(line.ok_or("its pixels are incomplete")?);
        }
    }
    pixels.resize(length * count, 0);
    let mut layers = Image::new(
        Extent3d {
            width: tile.x,
            height: tile.y,
            depth_or_array_layers: count as u32,
        },
        TextureDimension::D2,
        pixels,
        format,
        RenderAssetUsages::default(),
    );
    layers.sampler = image.sampler.clone();
    Ok(layers)
}

/// The layered versions of tilesets. `None` for images that cannot be used.
#[derive(Resource, Default)]
struct Tilesets(HashMap<(AssetId<Image>, SheetGrid), Option<Handle<Image>>>);

fn draw_tilemaps(
    maps: Query<(Entity, Ref<Tilemap>, Option<&TilemapChunk>)>,
    mut images: ResMut<Assets<Image>>,
    mut events: MessageReader<AssetEvent<Image>>,
    mut tilesets: ResMut<Tilesets>,
    mut commands: Commands,
) {
    for event in events.read() {
        if let AssetEvent::Modified { id } | AssetEvent::Removed { id } = event
            && tilesets.0.keys().any(|(image, _)| image == id)
        {
            tilesets.0.retain(|(image, _), _| image != id);
        }
    }
    for (entity, map, chunk) in &maps {
        let key = (map.tileset.id(), map.grid);
        let empty = map.size.min_element() == 0 || map.tile_size.min_element() == 0;
        let tileset = match tilesets.0.get(&key) {
            _ if empty => None,
            Some(known) => known.clone(),
            None => {
                let Some(image) = images.get(&map.tileset) else {
                    continue;
                };
                let layers = match layers(image, &map.grid) {
                    Ok(layers) => Some(images.add(layers)),
                    Err(error) => {
                        let name = map.tileset.path().map(ToString::to_string);
                        let name = name.unwrap_or_default();
                        warn!("Cannot use {name} as a tileset: {error}");
                        None
                    }
                };
                tilesets.0.insert(key, layers.clone());
                layers
            }
        };
        let Some(tileset) = tileset else {
            if chunk.is_some() {
                remove_chunk(commands.entity(entity));
            }
            continue;
        };
        let same = chunk.is_some_and(|chunk| {
            chunk.tileset == tileset
                && chunk.chunk_size == map.size
                && chunk.tile_display_size == map.tile_size
        });
        if !same {
            // The tiles go first, because the chunk reads them when it is added.
            commands
                .entity(entity)
                .insert(map.data())
                .insert(TilemapChunk {
                    chunk_size: map.size,
                    tile_display_size: map.tile_size,
                    tileset,
                    alpha_mode: bevy::sprite_render::AlphaMode2d::Blend,
                });
        } else if map.is_changed() {
            commands.entity(entity).insert(map.data());
        }
    }
}

fn remove_chunk(mut entity: EntityCommands) {
    use bevy::sprite_render::TilemapChunkMaterial;
    entity.try_remove::<(
        TilemapChunk,
        TilemapChunkTileData,
        Mesh2d,
        MeshMaterial2d<TilemapChunkMaterial>,
    )>();
}

#[doc(hidden)]
pub fn register(app: &mut App) {
    app.register_type::<Tilemap>();
}

#[doc(hidden)]
pub fn add_systems(app: &mut App) {
    app.init_resource::<Tilesets>()
        .add_observer(|removed: On<Remove<Tilemap>>, mut commands: Commands| {
            if let Ok(entity) = commands.get_entity(removed.entity) {
                remove_chunk(entity);
            }
        })
        .add_systems(
            Update,
            draw_tilemaps.before(bevy::sprite_render::update_tilemap_chunk_indices),
        );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_are_kept_as_short_rows_of_text() {
        let mut map = Tilemap {
            size: UVec2::new(4, 3),
            grid: SheetGrid {
                columns: 4,
                rows: 3,
                ..default()
            },
            ..default()
        };
        let at = UVec2::new;
        map.set_tiles([
            (at(2, 1), Some(11)),
            (at(0, 1), Some(3)),
            (at(3, 0), Some(1)),
            (at(9, 9), Some(5)),
        ]);
        assert_eq!(map.rows, [". . . 1", "3 . 11"]);
        assert_eq!(map.tile(at(2, 1)), Some(11));
        assert_eq!(map.tile(at(1, 1)), None);
        assert_eq!(map.tile(at(3, 2)), None);
        let data = map.data().0;
        assert_eq!(data.len(), 12);
        let index = |tile: &Option<TileData>| tile.map(|tile| tile.tileset_index);
        assert_eq!(index(&data[4]), Some(3), "the second row from the bottom");
        assert_eq!(index(&data[11]), Some(1), "the top right corner");
        map.set_tiles([(at(0, 1), None), (at(2, 1), None)]);
        assert_eq!(map.rows, [". . . 1"]);
        map.set_tile(at(3, 0), None);
        assert!(map.rows.is_empty());
    }

    #[test]
    fn cells_and_points_match() {
        let map = Tilemap {
            size: UVec2::new(4, 3),
            tile_size: UVec2::new(16, 8),
            ..default()
        };
        assert_eq!(map.cell_at(Vec2::new(-31.0, 11.0)), Some(UVec2::ZERO));
        assert_eq!(map.cell_at(Vec2::new(31.0, -11.0)), Some(UVec2::new(3, 2)));
        assert_eq!(map.cell_at(Vec2::new(0.0, 13.0)), None);
        let cell = UVec2::new(2, 1);
        assert_eq!(map.cell_at(map.cell_rect(cell).center()), Some(cell));
    }

    #[test]
    fn tiles_become_layers_without_the_gaps() {
        let mut pixels = Vec::new();
        for y in 0..2_u8 {
            for x in 0..5_u8 {
                pixels.extend([x, y, 0, 255]);
            }
        }
        let size = Extent3d {
            width: 5,
            height: 2,
            depth_or_array_layers: 1,
        };
        let format = bevy::render::render_resource::TextureFormat::Rgba8UnormSrgb;
        let usage = RenderAssetUsages::default();
        let image = Image::new(size, TextureDimension::D2, pixels, format, usage);
        let grid = SheetGrid {
            columns: 2,
            rows: 1,
            spacing: UVec2::X,
            ..default()
        };
        let layers = layers(&image, &grid).unwrap();
        assert_eq!(layers.texture_descriptor.size.depth_or_array_layers, 2);
        let pixels: Vec<_> = layers
            .data
            .unwrap()
            .chunks(4)
            .map(|p| (p[0], p[1]))
            .collect();
        let expected = [
            [(0, 0), (1, 0), (0, 1), (1, 1)],
            [(3, 0), (4, 0), (3, 1), (4, 1)],
        ];
        assert_eq!(pixels, expected.concat());
    }
}
