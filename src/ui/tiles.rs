//! The Tiles panel: shows the image of the selected tilemap or sprite sheet, to choose a tile or a
//! frame, and paints tilemaps in 2D viewports.

use std::any::TypeId;

use bevy::{
    ecs::system::SystemParam,
    picking::events::{PointerClick, PointerDrag, PointerPress},
    prelude::*,
    ui::{UiGlobalTransform, widget::ViewportNode},
    ui_widgets::{Activate, ScrollArea},
    window::{PrimaryWindow, RequestRedraw},
};
use bevy_editor_runtime::{
    SheetGrid, SpriteAnimation, SpriteAnimationTime, SpriteSheet, Tilemap, sprites::play_sprites,
};

use crate::{
    editing::{SceneFilter, Selection},
    editor_camera::viewport_ray,
    extensions::{EditorAppExt, edit_scene_field},
    flat_view::FlatGizmos,
    scene_edit::{SceneField, cancel_previews},
};

use super::{
    style::{HoverBackground, colors, ink, label},
    transform_gizmo::{Tool, Tools, set_tool},
    widgets::{tool_button, vertical_divider},
};

const PANEL: &str = "bevy.tiles";
/// Tiles are shown at least this large.
const SHOWN_SIZE: f32 = 32.0;

#[derive(Component, Clone, Copy, Default, PartialEq, Eq)]
enum Brush {
    #[default]
    Paint,
    Erase,
    Rectangle,
    Fill,
    Pick,
}

const BRUSHES: [(Brush, &str); 5] = [
    (Brush::Paint, "Paint"),
    (Brush::Erase, "Erase"),
    (Brush::Rectangle, "Rectangle"),
    (Brush::Fill, "Fill"),
    (Brush::Pick, "Pick"),
];

#[derive(Resource, Default)]
pub(super) struct TilePaint {
    brush: Brush,
    tile: u16,
    stroke: Option<Stroke>,
}

struct Stroke {
    viewport: Entity,
    map: Entity,
    /// The map before the stroke.
    before: Tilemap,
    /// The map with what the stroke has changed.
    painted: Tilemap,
    start: UVec2,
    last: UVec2,
}

/// Plays sprite animations in the editor.
#[derive(Resource, Default, PartialEq)]
struct PreviewAnimations(bool);

#[derive(Component, Clone, Default)]
struct TilesPanel;

#[derive(Component, Clone, Default)]
struct Status;

#[derive(Component, Clone, Default)]
struct Palette;

/// Frames the chosen tile, or a frame of the animation.
#[derive(Component, Clone, Default)]
struct Highlight;

/// Divides the image into squares of this many pixels.
#[derive(Component, Clone, Copy, Default)]
struct SliceButton(u32);

pub(super) fn register(app: &mut App) {
    app.init_resource::<TilePaint>()
        .init_resource::<PreviewAnimations>()
        .register_editor_panel(PANEL, "Tiles", content)
        .add_systems(
            Update,
            (
                finish_stroke,
                leave_paint_tool,
                update_panel,
                play_sprites.run_if(|preview: Res<PreviewAnimations>| preview.0),
                keep_drawing.run_if(|preview: Res<PreviewAnimations>| preview.0),
            ),
        )
        .add_systems(
            PostUpdate,
            draw_cursor.after(bevy::transform::TransformSystems::Propagate),
        );
}

pub(crate) fn toggle_animation_preview(world: &mut World) {
    let mut preview = world.resource_mut::<PreviewAnimations>();
    preview.0 = !preview.0;
    if !preview.0 {
        // The sheets show their own frame again.
        let mut clocks = world.query_filtered::<Entity, With<SpriteAnimationTime>>();
        let playing: Vec<_> = clocks.iter(world).collect();
        for entity in playing {
            world.entity_mut(entity).remove::<SpriteAnimationTime>();
        }
    }
}

fn keep_drawing(
    animations: Query<(), With<SpriteAnimation>>,
    mut redraw: MessageWriter<RequestRedraw>,
) {
    if !animations.is_empty() {
        redraw.write(RequestRedraw);
    }
}

/// Starts painting the selected tilemap.
pub(crate) fn paint_tiles(world: &mut World) {
    let selected = world.resource::<Selection>().primary();
    if selected.is_none_or(|entity| world.get::<Tilemap>(entity).is_none()) {
        let text = "Select a tilemap. Add Entity can make one.";
        return crate::dialog::message(world, "Paint Tiles", text);
    }
    set_tool(world, Tool::Paint);
    super::show_panel(world, PANEL);
}

fn content() -> impl Scene {
    let brushes: Vec<Box<dyn Scene>> = BRUSHES
        .into_iter()
        .map(|(brush, title)| -> Box<dyn Scene> {
            Box::new(bsn! { @tool_button(title) brush on(choose_brush) })
        })
        .collect();
    let slices: Vec<Box<dyn Scene>> = [8, 16, 24, 32, 48, 64]
        .into_iter()
        .map(|size| -> Box<dyn Scene> {
            let slice = SliceButton(size);
            Box::new(bsn! { @tool_button(size.to_string()) slice on(slice_image) })
        })
        .collect();
    bsn! {
        TilesPanel
        Node {
            flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column,
            padding: UiRect::all(px(8)), row_gap: px(8),
        }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node {
                height: px(24), flex_shrink: 0.0, column_gap: px(5), align_items: AlignItems::Center,
                overflow: Overflow::clip_x(),
            }
            Children [
                {brushes}
                --
                @vertical_divider()
                --
                @label("Slice into pixels:", ink::B9B9)
                --
                {slices}
            ]
            --
            @label("", ink::B9B9) Status
            --
            Node { flex_grow: 1.0, min_height: px(0), overflow: Overflow::scroll() }
            ScrollArea
            Children [
                Node { flex_shrink: 0.0 }
                Palette
                on(choose_tile)
            ]
        ]
    }
}

fn choose_brush(event: On<Activate>, buttons: Query<&Brush>, mut commands: Commands) {
    if let Ok(&brush) = buttons.get(event.entity) {
        commands.queue(move |world: &mut World| {
            world.resource_mut::<TilePaint>().brush = brush;
            paint_tiles(world);
        });
    }
}

/// What the panel shows: an image and its grid.
#[derive(Clone, PartialEq)]
struct Sheet {
    entity: Entity,
    image: Handle<Image>,
    grid: SheetGrid,
    size: UVec2,
    /// The chosen tiles or frames.
    chosen: Vec<usize>,
    tilemap: bool,
}

type SheetData = (
    &'static SpriteSheet,
    Option<&'static SpriteAnimation>,
    AnyOf<(&'static Sprite, &'static ImageNode)>,
);

#[derive(SystemParam)]
struct Sheets<'w, 's> {
    selection: Res<'w, Selection>,
    maps: Query<'w, 's, &'static Tilemap, SceneFilter>,
    sheets: Query<'w, 's, SheetData, SceneFilter>,
    images: Res<'w, Assets<Image>>,
    paint: Res<'w, TilePaint>,
}

impl Sheets<'_, '_> {
    fn selected(&self) -> Result<Sheet, &'static str> {
        const HELP: &str = "Select a tilemap, or a sprite or UI image with a SpriteSheet.";
        let entity = self.selection.primary().ok_or(HELP)?;
        let (image, grid, chosen, tilemap) = if let Ok(map) = self.maps.get(entity) {
            let chosen = vec![usize::from(self.paint.tile)];
            (&map.tileset, map.grid, chosen, true)
        } else {
            let (sheet, animation, image) = self.sheets.get(entity).map_err(|_| HELP)?;
            let image = match image {
                (Some(sprite), _) => &sprite.image,
                (_, Some(node)) => &node.image,
                (None, None) => return Err(HELP),
            };
            let chosen = match animation {
                Some(animation) => {
                    let (a, b) = (animation.first, animation.last);
                    (a.min(b)..=a.max(b)).take(256).collect()
                }
                None => vec![sheet.frame],
            };
            (image, sheet.grid, chosen, false)
        };
        let size = self.images.get(image).map(Image::size);
        Ok(Sheet {
            entity,
            image: image.clone(),
            grid,
            size: size.ok_or("Choose an image in the Inspector.")?,
            chosen,
            tilemap,
        })
    }
}

/// How much larger than its pixels an image is shown.
fn zoom(sheet: &Sheet) -> f32 {
    let frame = sheet.grid.frame_size(sheet.size).unwrap_or(sheet.size);
    let smallest = frame.min_element().max(1) as f32;
    (SHOWN_SIZE / smallest).ceil().clamp(1.0, 8.0)
}

#[expect(clippy::too_many_arguments, reason = "a Bevy system")]
fn update_panel(
    panel: Query<&ComputedNode, With<TilesPanel>>,
    sheets: Sheets,
    tools: Res<Tools>,
    palette: Query<Entity, With<Palette>>,
    mut status: Query<&mut Text, With<Status>>,
    mut brushes: Query<(&Brush, &mut HoverBackground, &mut BackgroundColor)>,
    mut shown: Local<Option<Sheet>>,
    mut commands: Commands,
) {
    if panel.single().is_ok_and(|node| node.size.y <= 0.0) {
        return;
    }
    for (brush, mut hover, mut background) in &mut brushes {
        let active = tools.is(Tool::Paint) && *brush == sheets.paint.brush;
        let color = if active {
            colors::TOGGLE_ACTIVE_BG
        } else {
            colors::ITEM_BG
        };
        if hover.normal != color {
            hover.normal = color;
            background.0 = color;
        }
    }
    let sheet = sheets.selected();
    let text = match &sheet {
        Err(help) => (*help).to_owned(),
        Ok(sheet) => match sheet.grid.frame_size(sheet.size) {
            None => "The image is too small for this grid.".into(),
            Some(size) => {
                let help = if sheet.tilemap {
                    "Click a tile and paint in a 2D viewport."
                } else if sheets.sheets.get(sheet.entity).is_ok_and(|s| s.1.is_some()) {
                    "Click the first frame of the animation, and Shift+click the last one."
                } else {
                    "Click the frame to show."
                };
                format!("{} by {} pixels each. {help}", size.x, size.y)
            }
        },
    };
    for mut label in &mut status {
        if label.0 != text {
            label.0.clone_from(&text);
        }
    }
    let sheet = sheet.ok();
    let (Ok(palette), true) = (palette.single(), *shown != sheet) else {
        return;
    };
    shown.clone_from(&sheet);
    let mut palette = commands.entity(palette);
    palette.despawn_related::<Children>();
    let Some(sheet) = sheet else {
        palette.remove::<ImageNode>();
        return;
    };
    let zoom = zoom(&sheet);
    let size = sheet.size.as_vec2() * zoom;
    palette.insert((
        ImageNode::new(sheet.image.clone()),
        Node {
            width: px(size.x),
            height: px(size.y),
            flex_shrink: 0.0,
            ..default()
        },
    ));
    let frames: Vec<Box<dyn Scene>> = sheet
        .chosen
        .iter()
        .filter_map(|&index| sheet.grid.frame(sheet.size, index))
        .map(|area| -> Box<dyn Scene> {
            let area = area.as_rect();
            let (min, size) = (area.min * zoom, area.size() * zoom);
            Box::new(bsn! {
                Highlight
                Node {
                    position_type: PositionType::Absolute,
                    left: px(min.x), top: px(min.y), width: px(size.x), height: px(size.y),
                    border: UiRect::all(px(2)),
                }
                BorderColor::all(colors::ACCENT)
                Pickable::IGNORE
            })
        })
        .collect();
    palette.apply_scene(bsn! { Children [ {frames} ] });
}

/// The frame at a point of the image, in pixels.
fn frame_at(grid: &SheetGrid, size: UVec2, point: Vec2) -> Option<usize> {
    (0..grid.count()).find(|&index| {
        grid.frame(size, index)
            .is_some_and(|area| area.as_rect().contains(point))
    })
}

fn choose_tile(
    click: On<PointerClick>,
    nodes: Query<(&ComputedNode, &UiGlobalTransform)>,
    sheets: Sheets,
    keys: Res<ButtonInput<KeyCode>>,
    mut commands: Commands,
) {
    let (Ok((node, transform)), Ok(sheet)) = (nodes.get(click.entity), sheets.selected()) else {
        return;
    };
    let pointer = click.pointer.position / node.inverse_scale_factor();
    let Some(local) = transform.try_inverse() else {
        return;
    };
    let fraction = local.transform_point2(pointer) / node.size() + 0.5;
    let Some(index) = frame_at(&sheet.grid, sheet.size, fraction * sheet.size.as_vec2()) else {
        return;
    };
    let last = keys.any_pressed([KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    commands.queue(move |world: &mut World| {
        if sheet.tilemap {
            let mut paint = world.resource_mut::<TilePaint>();
            paint.tile = index.min(usize::from(u16::MAX)) as u16;
            if matches!(paint.brush, Brush::Erase | Brush::Pick) {
                paint.brush = Brush::Paint;
            }
            set_tool(world, Tool::Paint);
        } else if world.get::<SpriteAnimation>(sheet.entity).is_some() {
            let field = if last { ".last" } else { ".first" };
            edit_scene_field::<SpriteAnimation>(world, sheet.entity, field, index);
        } else {
            edit_scene_field::<SpriteSheet>(world, sheet.entity, ".frame", index);
        }
    });
}

fn slice_image(
    event: On<Activate>,
    buttons: Query<&SliceButton>,
    sheets: Sheets,
    mut commands: Commands,
) {
    let (Ok(&SliceButton(tile)), Ok(sheet)) = (buttons.get(event.entity), sheets.selected()) else {
        return;
    };
    let grid = sheet.grid;
    let space = sheet.size.saturating_sub(grid.margin * 2) + grid.spacing;
    let count = (space / (UVec2::splat(tile) + grid.spacing)).max(UVec2::ONE);
    let grid = SheetGrid {
        columns: count.x,
        rows: count.y,
        ..grid
    };
    commands.queue(move |world: &mut World| {
        if sheet.tilemap {
            edit_scene_field::<Tilemap>(world, sheet.entity, ".grid", grid);
        } else {
            edit_scene_field::<SpriteSheet>(world, sheet.entity, ".grid", grid);
        }
    });
}

/// Painting ends when something else is selected.
fn leave_paint_tool(
    tools: Res<Tools>,
    selection: Res<Selection>,
    maps: Query<(), With<Tilemap>>,
    mut commands: Commands,
) {
    if tools.is(Tool::Paint) && !selection.primary().is_some_and(|map| maps.contains(map)) {
        commands.queue(|world: &mut World| set_tool(world, Tool::Select));
    }
}

/// Finds the cell of the selected tilemap under a pointer.
#[derive(SystemParam)]
pub(super) struct MapCells<'w, 's> {
    selection: Res<'w, Selection>,
    tools: Res<'w, Tools>,
    maps: Query<'w, 's, (&'static Tilemap, &'static GlobalTransform), SceneFilter>,
    viewports: Query<
        'w,
        's,
        (
            Entity,
            &'static ViewportNode,
            &'static ComputedNode,
            &'static UiGlobalTransform,
        ),
    >,
    cameras: Query<'w, 's, (&'static Camera, &'static GlobalTransform)>,
    flat: Query<'w, 's, (), With<Camera2d>>,
}

impl MapCells<'_, '_> {
    /// The map that is being painted.
    fn map(&self) -> Option<(Entity, &Tilemap, &GlobalTransform)> {
        let map = self.selection.primary()?;
        let (tiles, transform) = self.maps.get(map).ok()?;
        self.tools
            .is(Tool::Paint)
            .then_some((map, tiles, transform))
    }

    fn cell(&self, viewport: Entity, pointer: Vec2) -> Option<UVec2> {
        let (_, tiles, transform) = self.map()?;
        let (_, viewport, node, place) = self.viewports.get(viewport).ok()?;
        self.flat.get(viewport.camera?).ok()?;
        let ray = viewport_ray(pointer, viewport, node, place, &self.cameras)?;
        let point = ray.origin.truncate().extend(transform.translation().z);
        let local = transform.affine().inverse().transform_point3(point);
        tiles.cell_at(local.truncate())
    }
}

/// All cells on a line, so that quick movements leave no gaps.
fn line(from: UVec2, to: UVec2) -> impl Iterator<Item = UVec2> {
    let (from, to) = (from.as_vec2(), to.as_vec2());
    let steps = (to - from).abs().max_element().max(1.0) as u32;
    (0..=steps).map(move |step| from.lerp(to, step as f32 / steps as f32).round().as_uvec2())
}

/// The connected cells with the same tile as the first one.
fn area_to_fill(map: &Tilemap, start: UVec2) -> Vec<UVec2> {
    let size = map.size;
    let mut tiles = vec![None; size.element_product() as usize];
    for (y, row) in map.rows.iter().enumerate().take(size.y as usize) {
        for (x, tile) in row.split_whitespace().enumerate().take(size.x as usize) {
            tiles[y * size.x as usize + x] = tile.parse::<u16>().ok();
        }
    }
    let index = |cell: UVec2| (cell.y * size.x + cell.x) as usize;
    let wanted = tiles[index(start)];
    let mut found = Vec::new();
    let mut seen = vec![false; tiles.len()];
    let mut next = vec![start];
    seen[index(start)] = true;
    while let Some(cell) = next.pop() {
        found.push(cell);
        for offset in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
            let near = cell.as_ivec2() + offset;
            if near.min_element() < 0 || near.as_uvec2().cmpge(size).any() {
                continue;
            }
            let near = near.as_uvec2();
            if !seen[index(near)] && tiles[index(near)] == wanted {
                seen[index(near)] = true;
                next.push(near);
            }
        }
    }
    found
}

pub(super) fn begin_stroke(
    press: On<PointerPress>,
    cells: MapCells,
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut paint: ResMut<TilePaint>,
    mut commands: Commands,
) {
    if press.button != PointerButton::Primary
        || press.original_event_target() != press.entity
        || mouse.any_pressed([MouseButton::Right, MouseButton::Middle])
        || keys.any_pressed([KeyCode::AltLeft, KeyCode::AltRight])
    {
        return;
    }
    let (Some(cell), Some((map, tiles, _))) = (
        cells.cell(press.entity, press.pointer.position),
        cells.map(),
    ) else {
        return;
    };
    if paint.brush == Brush::Pick {
        if let Some(tile) = tiles.tile(cell) {
            paint.tile = tile;
            paint.brush = Brush::Paint;
        }
        return;
    }
    paint.stroke = Some(Stroke {
        viewport: press.entity,
        map,
        before: tiles.clone(),
        painted: tiles.clone(),
        start: cell,
        last: cell,
    });
    commands.queue(move |world: &mut World| extend_stroke(world, cell));
}

pub(super) fn continue_stroke(
    drag: On<PointerDrag>,
    cells: MapCells,
    paint: Res<TilePaint>,
    mut commands: Commands,
) {
    if let Some(stroke) = &paint.stroke
        && stroke.viewport == drag.entity
        && drag.button == PointerButton::Primary
        && let Some(cell) = cells.cell(drag.entity, drag.pointer.position)
        && cell != stroke.last
    {
        commands.queue(move |world: &mut World| extend_stroke(world, cell));
    }
}

fn extend_stroke(world: &mut World, cell: UVec2) {
    let mut paint = world.resource_mut::<TilePaint>();
    let (brush, tile) = (paint.brush, paint.tile);
    let Some(stroke) = &mut paint.stroke else {
        return;
    };
    match brush {
        Brush::Paint | Brush::Erase => {
            let tile = (brush == Brush::Paint).then_some(tile);
            let cells = line(stroke.last, cell);
            stroke.painted.set_tiles(cells.map(|cell| (cell, tile)));
        }
        Brush::Rectangle => {
            let (min, max) = (stroke.start.min(cell), stroke.start.max(cell));
            let cells = (min.y..=max.y).flat_map(|y| (min.x..=max.x).map(move |x| uvec2(x, y)));
            stroke.painted = stroke.before.clone();
            stroke
                .painted
                .set_tiles(cells.map(|cell| (cell, Some(tile))));
        }
        Brush::Fill if cell == stroke.start => {
            let cells = area_to_fill(&stroke.before, cell);
            let cells = cells.into_iter().map(|cell| (cell, Some(tile)));
            stroke.painted.set_tiles(cells);
        }
        Brush::Fill | Brush::Pick => return,
    }
    stroke.last = cell;
    let (map, viewport, rows) = (stroke.map, stroke.viewport, stroke.painted.rows.clone());
    write_rows(world, map, viewport, rows, false);
}

/// Changes the tiles. Until the last one, changes are a preview that becomes one step of undo.
fn write_rows(world: &mut World, map: Entity, source: Entity, rows: Vec<String>, last: bool) {
    let field = SceneField {
        entity: map,
        component: TypeId::of::<Tilemap>(),
        path: ".rows".into(),
        map_keys: Vec::new(),
    };
    field.edit(world, source, last, |value| {
        if let Some(value) = value.try_downcast_mut::<Vec<String>>() {
            *value = rows;
        }
    });
}

fn finish_stroke(
    mouse: Res<ButtonInput<MouseButton>>,
    keys: Res<ButtonInput<KeyCode>>,
    mut paint: ResMut<TilePaint>,
    mut commands: Commands,
) {
    if paint.stroke.is_none() {
        return;
    }
    if keys.just_pressed(KeyCode::Escape) {
        paint.stroke = None;
        commands.queue(|world: &mut World| cancel_previews(world));
    } else if !mouse.pressed(MouseButton::Left)
        && let Some(stroke) = paint.stroke.take()
    {
        commands.queue(move |world: &mut World| {
            write_rows(
                world,
                stroke.map,
                stroke.viewport,
                stroke.painted.rows,
                true,
            );
        });
    }
}

/// Frames the map that is painted and the cell under the pointer.
fn draw_cursor(
    cells: MapCells,
    paint: Res<TilePaint>,
    window: Option<Single<&Window, With<PrimaryWindow>>>,
    mut gizmos: Gizmos<FlatGizmos>,
) {
    let Some((_, map, transform)) = cells.map() else {
        return;
    };
    let mut frame = |area: Rect, color: Color| {
        let corners = [
            area.min,
            Vec2::new(area.max.x, area.min.y),
            area.max,
            Vec2::new(area.min.x, area.max.y),
            area.min,
        ];
        let corners = corners.map(|corner| transform.transform_point(corner.extend(0.0)).xy());
        gizmos.linestrip_2d(corners, color);
    };
    let size = (map.size * map.tile_size).as_vec2();
    frame(Rect::from_center_size(Vec2::ZERO, size), colors::ACCENT);
    let Some(cursor) = window.and_then(|window| window.physical_cursor_position()) else {
        return;
    };
    let hovered = cells
        .viewports
        .iter()
        .find(|(_, _, node, place)| node.contains_point(**place, cursor));
    if let Some((viewport, _, node, _)) = hovered
        && let Some(cell) = cells.cell(viewport, cursor * node.inverse_scale_factor())
    {
        let mut area = map.cell_rect(cell);
        if paint.brush == Brush::Rectangle
            && let Some(stroke) = &paint.stroke
        {
            area = area.union(map.cell_rect(stroke.start));
        }
        frame(area, Color::WHITE);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lines_have_no_gaps() {
        let cells: Vec<_> = line(UVec2::new(1, 1), UVec2::new(4, 2)).collect();
        assert_eq!(cells.first(), Some(&UVec2::new(1, 1)));
        assert_eq!(cells.last(), Some(&UVec2::new(4, 2)));
        for pair in cells.windows(2) {
            let step = pair[1].as_ivec2() - pair[0].as_ivec2();
            assert!(step.abs().max_element() == 1);
        }
        assert!(line(UVec2::ONE, UVec2::ONE).all(|cell| cell == UVec2::ONE));
    }

    #[test]
    fn filling_stops_at_other_tiles() {
        let map = Tilemap {
            size: UVec2::new(4, 3),
            rows: vec![". 1 . .".into(), ". 1".into(), ". 1 2".into()],
            ..default()
        };
        let mut left = area_to_fill(&map, UVec2::ZERO);
        left.sort_by_key(|cell| cell.y);
        assert_eq!(left, [uvec2(0, 0), uvec2(0, 1), uvec2(0, 2)]);
        // The cell at the bottom right is only reached from above.
        let right = area_to_fill(&map, UVec2::new(3, 0));
        assert_eq!(right.len(), 5);
        assert_eq!(area_to_fill(&map, UVec2::new(1, 1)).len(), 3);
    }
}
