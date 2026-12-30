//! The Timeline panel: chooses, previews and edits the animation clip of an object.
//!
//! All times are seconds. The panel draws the clip as it is in memory; a drag shows its result
//! there, and the end of the drag saves it as one step of undo.

mod geometry;

use std::{any::TypeId, collections::BTreeSet};

use bevy::{
    asset::RenderAssetUsages,
    gltf::Gltf,
    input::mouse::MouseScrollUnit,
    picking::events::{PointerDrag, PointerPress, PointerScroll},
    prelude::*,
    reflect::ReflectRef,
    render::render_resource::{Extent3d, TextureDimension, TextureFormat},
    ui::UiGlobalTransform,
    ui_widgets::{Activate, Button},
    window::{PrimaryWindow, RequestRedraw},
};
use bevy_editor_runtime::{
    AnimatorPlayer, Clip, ClipMarker, ClipPlayer, ClipSource, Easing, Key, KeyValue, Track,
    TransformClip,
};

use crate::{
    clip_preview::{
        self, Animated, ClipPreview, clip_of, edit_clip, finish_edit, set_keys, show,
        target_entity, target_path,
    },
    editing::Selection,
    extensions::{EditorAppExt, edit_scene_field},
    scene_edit::{ComponentAction, grouped, is_authored, set_component},
};

use super::{
    asset_files::project_files,
    inspector::new_file,
    picker,
    style::{HoverBackground, Weight, colors, hex, hexa, ink, text},
    widgets::{block, caption},
};
use geometry::{Mark, ROW, Range, Row, View, marks, move_marks, plot, remove_marks, rows, seconds};

pub(super) const PANEL: &str = "bevy.animation";
const NAMES_WIDTH: f32 = 230.0;
const KEY_SIZE: f32 = 9.0;
/// How close the pointer has to be to a mark.
const REACH: f32 = 7.0;
/// The colors of X, Y, Z and W.
const CHANNELS: [Color; 4] = [hex(0xE05561), hex(0x8CC265), hex(0x4AA5F0), hex(0xB9B9B9)];

#[derive(Resource)]
pub(crate) struct Timeline {
    view: View,
    /// Whether the view follows the length of the clip.
    fit: bool,
    first_row: usize,
    /// Shows the curves of the chosen track instead of its keys.
    curves: bool,
    marks: BTreeSet<Mark>,
    track: Option<usize>,
    press: Option<Press>,
    player: Option<Entity>,
    /// Whether keys such as Delete are about the timeline.
    focused: bool,
    copied: Option<Clip>,
    /// The player, or the object that would get one.
    subject: Option<Entity>,
    /// Its model, for the names of its animations.
    model: Option<Handle<Gltf>>,
}

impl Default for Timeline {
    fn default() -> Self {
        Self {
            view: View::fit(0.0, 400.0),
            fit: true,
            first_row: 0,
            curves: false,
            marks: BTreeSet::new(),
            track: None,
            press: None,
            player: None,
            focused: false,
            copied: None,
            subject: None,
            model: None,
        }
    }
}

struct Press {
    start: Vec2,
    moved: bool,
    action: Action,
}

enum Action {
    Scrub,
    /// Selects what is inside the rectangle.
    Box(Vec2, BTreeSet<Mark>),
    Marks {
        grabbed: Mark,
        before: Clip,
        selected: BTreeSet<Mark>,
    },
    /// A key in the curve editor.
    Point {
        track: usize,
        key: usize,
        channel: usize,
        range: Range,
        before: Clip,
    },
    /// A control point of `Easing::Curve`.
    Handle {
        track: usize,
        key: usize,
        channel: usize,
        end: bool,
        range: Range,
        before: Clip,
    },
}

#[derive(Component, Clone, Default)]
struct TimelinePanel;

/// The rows with the names of the tracks.
#[derive(Component, Clone, Default)]
struct Names;

/// The area with the ruler and the keys.
#[derive(Component, Clone, Default)]
struct Lanes;

#[derive(Component, Clone, Default)]
struct LaneMarks;

#[derive(Component, Clone, Default)]
struct Playhead;

#[derive(Component, Clone, Default)]
struct Help;

#[derive(Component, Clone, Copy, Default)]
struct NameRow(Option<usize>);

#[derive(Component, Clone, Copy, Default, PartialEq, Debug)]
enum TimelineButton {
    #[default]
    Choose,
    Convert,
    First,
    Play,
    Stop,
    Record,
    AddKey,
    AddTrack,
    Event,
    Easing,
    Curves,
    Length,
    EditAsClip,
    TrimStart,
    TrimEnd,
}

const BUTTONS: [TimelineButton; 15] = [
    TimelineButton::Choose,
    TimelineButton::Convert,
    TimelineButton::EditAsClip,
    TimelineButton::First,
    TimelineButton::Play,
    TimelineButton::Stop,
    TimelineButton::Record,
    TimelineButton::AddKey,
    TimelineButton::AddTrack,
    TimelineButton::Event,
    TimelineButton::Easing,
    TimelineButton::Curves,
    TimelineButton::Length,
    TimelineButton::TrimStart,
    TimelineButton::TrimEnd,
];

#[derive(Component, Clone, Copy, Default)]
struct ButtonLabel(TimelineButton);

#[derive(Component, Clone, Default)]
struct TimeLabel;

pub(super) fn register(app: &mut App) {
    app.init_resource::<Timeline>()
        .register_type::<TransformClip>()
        .register_editor_panel(PANEL, "Timeline", content)
        .register_editor_command("bevy.capture-keyframe", Some(KeyCode::KeyK), add_key)
        .add_systems(
            Update,
            (
                (follow_focus, finish_press, update.before(finish_press))
                    .run_if(any_with_component::<TimelinePanel>),
                keep_drawing,
            ),
        );
}

fn content() -> impl Scene {
    let buttons: Vec<Box<dyn Scene>> = BUTTONS
        .into_iter()
        .map(|button| -> Box<dyn Scene> { Box::new(toolbar_button(button)) })
        .collect();
    bsn! {
        TimelinePanel
        Node { flex_grow: 1.0, min_height: px(0), flex_direction: FlexDirection::Column }
        BackgroundColor(colors::PANE_BG)
        Children [
            Node {
                flex_shrink: 0.0, padding: UiRect::all(px(5)), column_gap: px(5), row_gap: px(4),
                flex_wrap: FlexWrap::Wrap, align_items: AlignItems::Center,
            }
            BackgroundColor(colors::WINDOW_BG)
            Children [
                {buttons}
                --
                @text("", 12.0, Weight::Medium, ink::E6)
                TimeLabel
                Node { margin: UiRect::left(px(6)) }
            ]
            --
            Node { flex_grow: 1.0, min_height: px(0), overflow: Overflow::clip() }
            Children [
                Node {
                    width: px(NAMES_WIDTH), flex_shrink: 0.0, flex_direction: FlexDirection::Column,
                    padding: UiRect::top(px(ROW)), overflow: Overflow::clip(),
                }
                Names
                on(scroll_names)
                --
                Node { flex_grow: 1.0, min_width: px(0), overflow: Overflow::clip() }
                BackgroundColor(hex(0x1B1B1F))
                Lanes
                on(press)
                on(drag)
                on(scroll)
                Children [
                    Node {
                        position_type: PositionType::Absolute,
                        width: percent(100), height: percent(100),
                    }
                    LaneMarks
                    Pickable::IGNORE
                    --
                    Node {
                        position_type: PositionType::Absolute, width: px(1.5), top: px(0),
                        height: percent(100), display: Display::None,
                    }
                    BackgroundColor(hex(0xF0C75E))
                    Playhead
                    Pickable::IGNORE
                    --
                    @text("", 12.0, Weight::Regular, ink::B9B9)
                    Node {
                        position_type: PositionType::Absolute, left: px(16), top: px(36),
                        right: px(16),
                    }
                    TextLayout { linebreak: LineBreak::WordBoundary }
                    Help
                    Pickable::IGNORE
                ]
            ]
        ]
    }
}

fn toolbar_button(button: TimelineButton) -> impl Scene {
    let title = ButtonLabel(button);
    bsn! {
        Button
        Node {
            height: px(20), padding: UiRect::horizontal(px(8)), flex_shrink: 0.0,
            align_items: AlignItems::Center, border_radius: BorderRadius::all(px(4)),
        }
        BackgroundColor(colors::ITEM_BG)
        HoverBackground { normal: colors::ITEM_BG, hover: colors::ITEM_BG_ACTIVE }
        button
        on(use_button)
        Children [ @text("", 12.0, Weight::Regular, ink::E6) title Pickable::IGNORE ]
    }
}

// --- What the panel is about ------------------------------------------------------------------

/// The nearest object with a player, from the selected one upwards.
fn selected_player(world: &World) -> Option<Entity> {
    let mut next = world.resource::<Selection>().primary();
    while let Some(entity) = next {
        if world.get::<ClipPlayer>(entity).is_some() {
            return Some(entity);
        }
        next = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    None
}

/// The object that gets a player: the selected one, or the model or link that it belongs to.
pub(super) fn new_player(world: &World) -> Option<Entity> {
    let mut next = world.resource::<Selection>().primary();
    while let Some(entity) = next {
        if is_authored(world, entity) {
            return Some(entity);
        }
        next = world.get::<ChildOf>(entity).map(ChildOf::parent);
    }
    None
}

fn source(world: &World, player: Entity) -> Option<ClipSource> {
    Some(world.get::<ClipPlayer>(player)?.clip.clone())
}

pub(super) fn name_of(world: &World, entity: Entity) -> String {
    (world.get::<Name>(entity)).map_or_else(|| "Object".into(), |name| name.to_string())
}

/// The animations of a model and their names.
pub(super) fn model_animations(
    world: &World,
    model: Option<&Handle<Gltf>>,
) -> Vec<(String, Handle<AnimationClip>)> {
    let Some(model) = model.and_then(|model| world.resource::<Assets<Gltf>>().get(model)) else {
        return Vec::new();
    };
    let name = |(index, clip): (usize, &Handle<AnimationClip>)| {
        let named = model.named_animations.iter();
        let name = named.clone().find(|(_, other)| *other == clip);
        let name = name.map_or_else(
            || format!("Animation {index}"),
            |(name, _)| name.to_string(),
        );
        (name, clip.clone())
    };
    model.animations.iter().enumerate().map(name).collect()
}

pub(super) fn source_name(
    world: &World,
    model: Option<&Handle<Gltf>>,
    source: &ClipSource,
) -> String {
    let file = |path: Option<bevy::asset::AssetPath>| {
        path.map(|path| match path.label() {
            Some(label) => label.to_owned(),
            None => {
                let name = path.path().file_name().unwrap_or_default();
                name.to_string_lossy().trim_end_matches(".clip.ron").into()
            }
        })
    };
    let server = world.resource::<AssetServer>();
    match source {
        ClipSource::Clip(clip) => file(server.get_path(clip)),
        ClipSource::Imported(clip) => (model_animations(world, model).into_iter())
            .find(|(_, other)| other == clip)
            .map(|(name, _)| name)
            .or_else(|| file(server.get_path(clip))),
    }
    .unwrap_or_else(|| "None".into())
}

/// Everything that the rows and marks depend on.
#[derive(PartialEq, Default)]
struct Shown {
    clip: Option<Clip>,
    /// The length of the clip, or of the imported animation.
    length: f32,
    view: Option<View>,
    size: Vec2,
    first_row: usize,
    marks: BTreeSet<Mark>,
    track: Option<usize>,
    curves: Option<Range>,
    area: Option<(Vec2, Vec2)>,
    missing: Vec<bool>,
    help: String,
    /// The panel was opened again.
    layer: Option<Entity>,
}

type LaneNode = (&'static ComputedNode, &'static UiGlobalTransform);

fn update(
    world: &mut World,
    lanes: &mut QueryState<LaneNode, With<Lanes>>,
    layers: &mut QueryState<Entity, With<LaneMarks>>,
    names: &mut QueryState<Entity, With<Names>>,
    mut shown: Local<Shown>,
) {
    let size = match lanes.single(world) {
        Ok((node, _)) => node.size * node.inverse_scale_factor,
        Err(_) => Vec2::ZERO,
    };
    let (Ok(layer), Ok(names)) = (layers.single(world), names.single(world)) else {
        return;
    };
    if size.min_element() <= 0.0 {
        return;
    }
    let player = selected_player(world);
    let timeline = world.resource::<Timeline>();
    if player != timeline.player {
        change_player(world, player);
    }
    let subject = player.or_else(|| new_player(world));
    if subject != world.resource::<Timeline>().subject {
        let model = subject.and_then(|subject| model_of(world, subject));
        let mut timeline = world.resource_mut::<Timeline>();
        (timeline.subject, timeline.model) = (subject, model);
    }
    let source = player.and_then(|player| source(world, player));
    let length = (source.as_ref()).map_or(0.0, |source| clip_preview::length(world, source));
    let handle = player.and_then(|player| clip_of(world, player));
    world.resource_scope(|world, mut timeline: Mut<Timeline>| {
        let clips = world.resource::<Assets<Clip>>();
        let clip = handle.and_then(|handle| clips.get(&handle));
        // The view stays while something is dragged.
        if timeline.fit && timeline.press.is_none() {
            let view = View::fit(length, size.x);
            if view != timeline.view {
                timeline.view = view;
            }
        }
        let count = clip.map_or(0, |clip| rows(clip).len());
        let first_row = timeline.first_row.min(count.saturating_sub(1));
        if first_row != timeline.first_row {
            timeline.first_row = first_row;
        }
        let gone = |mark: &Mark| clip.and_then(|clip| seconds(clip, *mark)).is_none();
        if timeline.press.is_none() && timeline.marks.iter().any(gone) {
            timeline.marks.retain(|mark| !gone(mark));
        }
        if (timeline.track).is_some_and(|track| clip.is_none_or(|clip| track >= clip.tracks.len()))
        {
            timeline.track = None;
        }
        let missing = player.zip(clip).map(|(player, clip)| {
            let tracks = clip.tracks.iter();
            tracks
                .map(|track| target_entity(world, player, &track.target).is_none())
                .collect()
        });
        let next = Shown {
            clip: None,
            length,
            view: Some(timeline.view),
            size,
            first_row,
            marks: timeline.marks.clone(),
            track: timeline.track,
            curves: curve_range(&timeline, clip),
            area: match &timeline.press {
                Some(Press {
                    start,
                    action: Action::Box(end, _),
                    ..
                }) => Some((*start, *end)),
                _ => None,
            },
            missing: missing.unwrap_or_default(),
            help: help(world, player, clip),
            layer: Some(layer),
        };
        let same = shown.clip.as_ref() == clip;
        let old = shown.clip.take();
        if same && *shown == next {
            shown.clip = old;
            return;
        }
        let clip = clip.cloned();
        *shown = next;
        draw_names(world, names, &shown, clip.as_ref());
        draw_marks(world, layer, &shown, clip.as_ref());
        shown.clip = clip;
    });
    world.flush();
    update_labels(world, player, source, length);
}

fn change_player(world: &mut World, player: Option<Entity>) {
    let preview = world.resource::<ClipPreview>();
    if preview.animator().is_none() && preview.player().is_some() {
        clip_preview::stop(world);
    }
    let mut preview = world.resource_mut::<ClipPreview>();
    if preview.time != 0.0 {
        preview.time = 0.0;
    }
    let mut timeline = world.resource_mut::<Timeline>();
    let (curves, copied) = (timeline.curves, timeline.copied.take());
    *timeline = Timeline {
        player,
        curves,
        copied,
        focused: timeline.focused,
        ..default()
    };
}

pub(super) fn model_of(world: &World, entity: Entity) -> Option<Handle<Gltf>> {
    let root = world.get::<WorldAssetRoot>(entity)?;
    let server = world.resource::<AssetServer>();
    Some(server.load(server.get_path(&root.0)?.without_label().into_owned()))
}

fn help(world: &World, player: Option<Entity>, clip: Option<&Clip>) -> String {
    match (player, clip) {
        (None, _) => match new_player(world) {
            None => "Select an object to animate.".into(),
            Some(entity) => format!(
                "{} has no animation. Choose one, or make a new clip.",
                name_of(world, entity)
            ),
        },
        (Some(player), None) => match world.get::<ClipPlayer>(player).map(|player| &player.clip) {
            Some(ClipSource::Imported(clip))
                if world.resource::<Assets<AnimationClip>>().contains(clip) =>
            {
                "This animation belongs to the model. Edit it as a clip to cut it, to add events, \
                 or to animate more objects together with it."
                    .into()
            }
            _ => "Choose an animation.".into(),
        },
        (_, Some(clip)) if clip.tracks.is_empty() && clip.base.is_none() => {
            "Turn on Record and change something, or add a track. K adds a key for the selected \
             object."
                .into()
        }
        _ => String::new(),
    }
}

/// The values that the curve editor shows, if it is open. They stay during a drag.
fn curve_range(timeline: &Timeline, clip: Option<&Clip>) -> Option<Range> {
    if !timeline.curves {
        return None;
    }
    if let Some(Press {
        action: Action::Point { range, .. } | Action::Handle { range, .. },
        ..
    }) = &timeline.press
    {
        return Some(*range);
    }
    let track = clip?.tracks.get(timeline.track.unwrap_or(0))?;
    Some(Range::of(track))
}

// --- Drawing ----------------------------------------------------------------------------------

fn track_title(track: &Track) -> String {
    let component = track.component.rsplit("::").next().unwrap_or_default();
    format!("{component}{}", track.field)
}

fn draw_names(world: &mut World, names: Entity, shown: &Shown, clip: Option<&Clip>) {
    let mut lines: Vec<Box<dyn Scene>> = Vec::new();
    let visible = clip.map(rows).unwrap_or_default();
    for row in visible.into_iter().skip(shown.first_row) {
        let (target, title, color) = match (row, clip) {
            (Row::Track(index), Some(clip)) => {
                let track = &clip.tracks[index];
                let target = track
                    .target
                    .rsplit('/')
                    .next()
                    .unwrap_or_default()
                    .to_owned();
                let missing = shown.missing.get(index) == Some(&true);
                let color = if missing { hex(0xE0A030) } else { ink::DADA };
                let title = if missing {
                    format!("{} (missing)", track_title(track))
                } else {
                    track_title(track)
                };
                (target, title, color)
            }
            (Row::Imported, _) => ("Model".into(), "Imported animation".into(), ink::B9B9),
            _ => (String::new(), "Events".into(), ink::B9B9),
        };
        let track = match row {
            Row::Track(track) => Some(track),
            _ => None,
        };
        let chosen = track.is_some() && track == shown.track;
        let background = if chosen {
            colors::ITEM_BG_ACTIVE
        } else {
            Color::NONE
        };
        let row = NameRow(track);
        lines.push(Box::new(bsn! {
            Button
            Node {
                height: px(ROW), flex_shrink: 0.0, padding: UiRect::horizontal(px(8)),
                column_gap: px(6), align_items: AlignItems::Center,
                border: UiRect::bottom(px(1)), overflow: Overflow::clip(),
            }
            BorderColor::all(colors::PANEL_BORDER)
            BackgroundColor(background)
            row
            on(choose_track)
            Children [
                @text(target, 12.0, Weight::Medium, color) Pickable::IGNORE
                --
                @text(title, 12.0, Weight::Regular, color) Pickable::IGNORE
            ]
        }));
    }
    world
        .commands()
        .entity(names)
        .despawn_related::<Children>()
        .apply_scene(bsn! { Children [ {lines} ] });
}

fn point(at: Vec2, size: f32, color: Color, turned: bool, chosen: bool) -> Box<dyn Scene> {
    let border = if chosen { Color::WHITE } else { hex(0x1B1B1F) };
    let place = at - size / 2.0;
    let rotation = Rot2::degrees(if turned { 45.0 } else { 0.0 });
    Box::new(bsn! {
        Node {
            position_type: PositionType::Absolute,
            left: px(place.x), top: px(place.y), width: px(size), height: px(size),
            border: UiRect::all(px(1)),
        }
        UiTransform { rotation: rotation }
        BackgroundColor(color)
        BorderColor::all(border)
        Pickable::IGNORE
    })
}

fn draw_marks(world: &mut World, layer_id: Entity, shown: &Shown, clip: Option<&Clip>) {
    let Some(view) = shown.view else {
        return;
    };
    let size = shown.size;
    let mut marks_drawn: Vec<Box<dyn Scene>> = Vec::new();
    let full = |x: f32, width: f32| Rect::new(x, 0.0, x + width, size.y);
    if shown.length > 0.0 || clip.is_some() {
        marks_drawn.push(block(
            Rect::new(0.0, 0.0, size.x, ROW),
            colors::WINDOW_BG,
            0.0,
        ));
        for time in view.labels(size.x) {
            let x = view.x(time);
            let digits = (-view.step().log10().floor()).clamp(0.0, 3.0) as usize;
            marks_drawn.push(block(full(x, 1.0), hexa(0xFFFFFF, 14), 0.0));
            marks_drawn.push(caption(
                Vec2::new(x + 3.0, 5.0),
                format!("{time:.digits$}"),
                ink::A8A8,
            ));
        }
        let end = view.x(shown.length).max(0.0);
        if end < size.x {
            marks_drawn.push(block(
                Rect::new(end, 0.0, size.x, size.y),
                hexa(0x000000, 70),
                0.0,
            ));
        }
    }
    if let (Some(clip), None) = (clip, shown.curves) {
        draw_rows(&mut marks_drawn, &view, shown, clip);
    }
    let image = match (clip, shown.curves) {
        (Some(clip), Some(range)) => {
            draw_curves(world, &mut marks_drawn, &view, shown, clip, range)
        }
        _ => None,
    };
    if let Some((a, b)) = shown.area {
        marks_drawn.push(block(Rect::from_corners(a, b), hexa(0x206EC9, 60), 0.0));
    }
    let mut commands = world.commands();
    let mut layer = commands.entity(layer_id);
    layer.despawn_related::<Children>();
    layer.apply_scene(bsn! { Children [ {marks_drawn} ] });
    if let Some(image) = image {
        // The points are on top of the curves.
        let curves = commands.spawn((
            ImageNode::new(image),
            Node {
                position_type: PositionType::Absolute,
                top: px(ROW),
                width: px(size.x),
                height: px(size.y - ROW),
                ..default()
            },
            Pickable::IGNORE,
        ));
        let curves = curves.id();
        commands.entity(layer_id).insert_children(0, &[curves]);
    }
}

fn draw_rows(drawn: &mut Vec<Box<dyn Scene>>, view: &View, shown: &Shown, clip: &Clip) {
    let size = shown.size;
    for (line, row) in rows(clip).into_iter().skip(shown.first_row).enumerate() {
        let top = ROW * (line + 1) as f32;
        if top > size.y {
            break;
        }
        drawn.push(block(
            Rect::new(0.0, top + ROW - 1.0, size.x, top + ROW),
            colors::PANEL_BORDER,
            0.0,
        ));
        if matches!(row, Row::Track(track) if Some(track) == shown.track) {
            let rect = Rect::new(0.0, top, size.x, top + ROW - 1.0);
            drawn.push(block(rect, hexa(0xFFFFFF, 10), 0.0));
        }
        if row == Row::Imported {
            let end = view.x(shown.length).min(size.x);
            let bar = Rect::new(view.x(0.0).max(0.0), top + 4.0, end, top + ROW - 5.0);
            drawn.push(block(bar, hex(0x3B5C7A), 3.0));
            let cut = if clip.base_start > 0.0 || clip.base_end > 0.0 {
                let end = clip.base_start + shown.length;
                format!("{:.2} to {end:.2} s of the animation", clip.base_start)
            } else {
                "The whole animation".into()
            };
            let at = Vec2::new(view.x(0.0).max(0.0) + 6.0, top + 5.0);
            drawn.push(caption(at, cut, ink::DADA));
        }
        for mark in marks(clip, row) {
            let x = view.x(seconds(clip, mark).unwrap_or_default());
            if !(-KEY_SIZE..size.x + KEY_SIZE).contains(&x) {
                continue;
            }
            let chosen = shown.marks.contains(&mark);
            let color = match (mark, chosen) {
                (_, true) => colors::ACCENT,
                (Mark::Event(_), _) => hex(0xD9A441),
                _ => ink::C8C8,
            };
            let at = Vec2::new(x, top + ROW / 2.0);
            drawn.push(point(at, KEY_SIZE, color, true, chosen));
            if let Mark::Event(event) = mark {
                let at = at + Vec2::new(9.0, -6.0);
                drawn.push(caption(at, clip.events[event].name.clone(), ink::B9B9));
            }
        }
    }
}

/// A key or a control point in the curve editor.
struct CurvePoint {
    key: usize,
    channel: usize,
    /// The first or second control point of an `Easing::Curve`.
    handle: Option<bool>,
    at: Vec2,
}

fn curve_points(
    track: &Track,
    view: &View,
    range: &Range,
    size: Vec2,
    handles_of: impl Fn(usize) -> bool,
) -> Vec<CurvePoint> {
    let place = |time: f32, value: f32| {
        let height = size.y - ROW;
        Vec2::new(view.x(time), range.y(value, height) + ROW)
    };
    let mut points = Vec::new();
    for (key, from) in track.keys.iter().enumerate() {
        let next = track.keys.get(key + 1);
        for (channel, value) in from.value.channels().into_iter().enumerate() {
            let mut add = |handle, at| {
                points.push(CurvePoint {
                    key,
                    channel,
                    handle,
                    at,
                });
            };
            add(None, place(from.seconds, value));
            let (Some(to), Easing::Curve { start, end }) = (next, from.easing) else {
                continue;
            };
            let goal = to.value.channels().get(channel).copied().unwrap_or(value);
            if !handles_of(key) || (goal - value).abs() < 1e-5 {
                continue;
            }
            let control = |point: Vec2| {
                let time = from.seconds.lerp(to.seconds, point.x);
                place(time, value + (goal - value) * point.y)
            };
            add(Some(false), control(start));
            add(Some(true), control(end));
        }
    }
    points
}

/// The keys whose control points are visible.
fn shows_handles(marks: &BTreeSet<Mark>, track: usize) -> impl Fn(usize) -> bool {
    let chosen: BTreeSet<usize> = (marks.iter())
        .filter_map(|mark| match mark {
            Mark::Key(other, key) if *other == track => Some(*key),
            _ => None,
        })
        .collect();
    move |key| chosen.is_empty() || chosen.contains(&key)
}

fn draw_curves(
    world: &mut World,
    drawn: &mut Vec<Box<dyn Scene>>,
    view: &View,
    shown: &Shown,
    clip: &Clip,
    range: Range,
) -> Option<Handle<Image>> {
    let index = shown.track.unwrap_or(0);
    let track = clip.tracks.get(index)?;
    let area = shown.size - Vec2::new(0.0, ROW);
    let pixels = area.max(Vec2::ONE).as_uvec2();
    let mut data = vec![0_u8; (pixels.x * pixels.y * 4) as usize];
    for (channel, line) in plot(track, view, &range, area, pixels).iter().enumerate() {
        let color = CHANNELS[channel % CHANNELS.len()].to_srgba().to_u8_array();
        for (x, &(top, bottom)) in line.iter().enumerate() {
            for y in top..bottom {
                let at = ((y * pixels.x + x as u32) * 4) as usize;
                data[at..at + 4].copy_from_slice(&color);
            }
        }
    }
    let image = Image::new(
        Extent3d {
            width: pixels.x,
            height: pixels.y,
            depth_or_array_layers: 1,
        },
        TextureDimension::D2,
        data,
        TextureFormat::Rgba8UnormSrgb,
        RenderAssetUsages::RENDER_WORLD,
    );
    for value in [range.high, (range.high + range.low) / 2.0, range.low] {
        let y = range.y(value, area.y - 14.0) + ROW + 1.0;
        drawn.push(caption(Vec2::new(4.0, y), format!("{value:.2}"), ink::DIM));
    }
    let title = format!("{} {}", track.target, track_title(track));
    drawn.push(caption(Vec2::new(60.0, ROW + 4.0), title, ink::B9B9));
    for found in curve_points(
        track,
        view,
        &range,
        shown.size,
        shows_handles(&shown.marks, index),
    ) {
        let color = CHANNELS[found.channel % CHANNELS.len()];
        let chosen = shown.marks.contains(&Mark::Key(index, found.key));
        drawn.push(match found.handle {
            Some(_) => point(found.at, 7.0, ink::E6, true, false),
            None => point(found.at, 8.0, color, false, chosen),
        });
    }
    Some(world.resource_mut::<Assets<Image>>().add(image))
}

fn update_labels(
    world: &mut World,
    player: Option<Entity>,
    source: Option<ClipSource>,
    length: f32,
) {
    let preview = world.resource::<ClipPreview>();
    let (time, playing, recording) = (preview.time, preview.playing, preview.recording);
    let active = preview.player().is_some();
    let timeline = world.resource::<Timeline>();
    let (x, width) = (timeline.view.x(time), timeline.curves);
    let marks = timeline.marks.clone();
    let clip = player
        .and_then(|player| clip_of(world, player))
        .and_then(|clip| world.resource::<Assets<Clip>>().get(&clip));
    let imported = matches!(source, Some(ClipSource::Imported(_)));
    let based = clip.is_some_and(|clip| clip.base.is_some());
    let event = (marks.iter()).any(|mark| matches!(mark, Mark::Event(_)));
    let convertible = player.is_none()
        && (world.resource::<Selection>().primary())
            .is_some_and(|entity| world.get::<TransformClip>(entity).is_some());
    let title = |button: TimelineButton| -> Option<String> {
        let shown = match button {
            TimelineButton::Choose => new_player(world).is_some() || player.is_some(),
            TimelineButton::Convert => convertible,
            TimelineButton::First | TimelineButton::Play | TimelineButton::Stop => length > 0.0,
            TimelineButton::EditAsClip => imported,
            TimelineButton::TrimStart | TimelineButton::TrimEnd => based,
            _ => clip.is_some(),
        };
        shown.then(|| match button {
            TimelineButton::Choose => match &source {
                Some(source) => source_name(world, timeline.model.as_ref(), source),
                None => "Choose Animation…".into(),
            },
            TimelineButton::Convert => "Convert Transform Clip…".into(),
            TimelineButton::First => "Start".into(),
            TimelineButton::Play if playing => "Pause".into(),
            TimelineButton::Play => "Play".into(),
            TimelineButton::Stop => "Stop".into(),
            TimelineButton::Record => "Record".into(),
            TimelineButton::AddKey => "Add Key".into(),
            TimelineButton::AddTrack => "Add Track…".into(),
            TimelineButton::Event if event => "Rename Event…".into(),
            TimelineButton::Event => "Add Event…".into(),
            TimelineButton::Easing => "Easing…".into(),
            TimelineButton::Curves => "Curves".into(),
            TimelineButton::Length => match clip.map_or(0.0, |clip| clip.duration) {
                0.0 => "Length: Automatic".into(),
                seconds => format!("Length: {seconds} s"),
            },
            TimelineButton::EditAsClip => "Edit as Clip…".into(),
            TimelineButton::TrimStart => "Cut Before".into(),
            TimelineButton::TrimEnd => "Cut After".into(),
        })
    };
    let titles: Vec<_> = BUTTONS.map(|button| (button, title(button))).into();
    let find = |button: TimelineButton| {
        let found = titles.iter().find(|(other, _)| *other == button);
        found.and_then(|(_, title)| title.clone())
    };
    let mut labels = world.query::<(&ButtonLabel, &mut Text)>();
    for (label, mut text) in labels.iter_mut(world) {
        if let Some(title) = find(label.0)
            && text.0 != title
        {
            text.0 = title;
        }
    }
    let mut buttons = world.query::<(
        &TimelineButton,
        &mut Node,
        &mut HoverBackground,
        &mut BackgroundColor,
    )>();
    for (button, mut node, mut hover, mut background) in buttons.iter_mut(world) {
        let display = match find(*button) {
            Some(_) => Display::Flex,
            None => Display::None,
        };
        if node.display != display {
            node.display = display;
        }
        let color = match button {
            TimelineButton::Record if recording => hex(0xA83232),
            TimelineButton::Play if playing => colors::TOGGLE_ACTIVE_BG,
            TimelineButton::Curves if width => colors::TOGGLE_ACTIVE_BG,
            TimelineButton::Stop if active => colors::TOGGLE_ACTIVE_BG,
            _ => colors::ITEM_BG,
        };
        if hover.normal != color {
            hover.normal = color;
            background.0 = color;
        }
    }
    let label = if length > 0.0 {
        format!("{time:.2} / {length:.2} s")
    } else {
        String::new()
    };
    let help = help(world, player, clip_of_player(world, player));
    let mut texts = world.query::<(&mut Text, Has<TimeLabel>, Has<Help>)>();
    for (mut text, is_time, is_help) in texts.iter_mut(world) {
        let wanted = match (is_time, is_help) {
            (true, _) => &label,
            (_, true) => &help,
            _ => continue,
        };
        if text.0 != *wanted {
            text.0.clone_from(wanted);
        }
    }
    let shown = length > 0.0 || clip_of_player(world, player).is_some();
    let mut playheads = world.query_filtered::<&mut Node, With<Playhead>>();
    for mut node in playheads.iter_mut(world) {
        let display = if shown { Display::Flex } else { Display::None };
        if node.left != px(x) || node.display != display {
            (node.left, node.display) = (px(x), display);
        }
    }
}

fn clip_of_player(world: &World, player: Option<Entity>) -> Option<&Clip> {
    let handle = clip_of(world, player?)?;
    world.resource::<Assets<Clip>>().get(&handle)
}

fn keep_drawing(preview: Res<ClipPreview>, mut redraw: MessageWriter<RequestRedraw>) {
    if preview.playing || preview.animator().is_some() {
        redraw.write(RequestRedraw);
    }
}

// --- Pointer ----------------------------------------------------------------------------------

type LanePlaces<'w, 's> = Query<'w, 's, LaneNode, With<Lanes>>;

/// A place in the lanes, from the position of a pointer in the window.
fn local(lanes: &LanePlaces, pointer: Vec2) -> Option<Vec2> {
    let (node, transform) = lanes.single().ok()?;
    let corner = (transform.translation - node.size / 2.0) * node.inverse_scale_factor;
    Some(pointer - corner)
}

fn lane_size(world: &mut World) -> Vec2 {
    let mut lanes = world.query_filtered::<&ComputedNode, With<Lanes>>();
    (lanes.single(world)).map_or(Vec2::ONE, |node| node.size * node.inverse_scale_factor)
}

fn pressed(world: &World, keys: [KeyCode; 2]) -> bool {
    world.resource::<ButtonInput<KeyCode>>().any_pressed(keys)
}

fn press(event: On<PointerPress>, lanes: LanePlaces, mut commands: Commands) {
    let Some(at) = local(&lanes, event.pointer.position) else {
        return;
    };
    if event.button == PointerButton::Primary {
        commands.queue(move |world: &mut World| start_press(world, at));
    }
}

fn start_press(world: &mut World, at: Vec2) {
    let size = lane_size(world);
    let Some(player) = world.resource::<Timeline>().player else {
        return;
    };
    let handle = clip_of(world, player);
    let clip = clip_of_player(world, Some(player)).cloned();
    let shift = pressed(world, [KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let mut timeline = world.resource_mut::<Timeline>();
    let start = |timeline: &mut Timeline, action| {
        timeline.press = Some(Press {
            start: at,
            moved: false,
            action,
        });
    };
    if at.y < ROW || clip.is_none() {
        start(&mut timeline, Action::Scrub);
        let time = timeline.view.time(at.x);
        return scrub(world, player, time);
    }
    let (Some(clip), Some(_)) = (clip, handle) else {
        return;
    };
    if let Some(range) = curve_range(&timeline, Some(&clip)) {
        let track = timeline.track.unwrap_or(0);
        let points = curve_points(
            &clip.tracks[track],
            &timeline.view,
            &range,
            size,
            shows_handles(&timeline.marks, track),
        );
        // Control points are on top.
        let near = |point: &&CurvePoint| point.at.distance(at) <= REACH;
        let found = (points
            .iter()
            .filter(near)
            .min_by_key(|point| point.handle.is_none()))
        .map(|point| (point.key, point.channel, point.handle));
        let Some((key, channel, handle)) = found else {
            let marks = timeline.marks.clone();
            return start(&mut timeline, Action::Box(at, marks));
        };
        if handle.is_none() {
            timeline.marks = BTreeSet::from([Mark::Key(track, key)]);
        }
        let action = match handle {
            Some(end) => Action::Handle {
                track,
                key,
                channel,
                end,
                range,
                before: clip,
            },
            None => Action::Point {
                track,
                key,
                channel,
                range,
                before: clip,
            },
        };
        return start(&mut timeline, action);
    }
    let Some(grabbed) = mark_at(&timeline, &clip, at) else {
        let marks = if shift {
            timeline.marks.clone()
        } else {
            BTreeSet::new()
        };
        return start(&mut timeline, Action::Box(at, marks));
    };
    if shift {
        if !timeline.marks.remove(&grabbed) {
            timeline.marks.insert(grabbed);
        }
    } else if !timeline.marks.contains(&grabbed) {
        timeline.marks = BTreeSet::from([grabbed]);
    }
    if let Mark::Key(track, _) = grabbed {
        timeline.track = Some(track);
    }
    let selected = timeline.marks.clone();
    start(
        &mut timeline,
        Action::Marks {
            grabbed,
            before: clip,
            selected,
        },
    );
}

fn row_at(timeline: &Timeline, clip: &Clip, y: f32) -> Option<Row> {
    let line = (y / ROW).floor() as usize;
    let row = line.checked_sub(1)? + timeline.first_row;
    rows(clip).get(row).copied()
}

fn mark_at(timeline: &Timeline, clip: &Clip, at: Vec2) -> Option<Mark> {
    let distance = |mark: &Mark| {
        let time = seconds(clip, *mark).unwrap_or(f32::INFINITY);
        (timeline.view.x(time) - at.x).abs()
    };
    marks(clip, row_at(timeline, clip, at.y)?)
        .into_iter()
        .filter(|mark| distance(mark) <= REACH)
        .min_by(|a, b| distance(a).total_cmp(&distance(b)))
}

fn scrub(world: &mut World, player: Entity, time: f32) {
    let length = source(world, player).map_or(0.0, |source| clip_preview::length(world, &source));
    let free = pressed(world, [KeyCode::ControlLeft, KeyCode::ControlRight]);
    let view = world.resource::<Timeline>().view;
    let time = if free { time } else { view.snap(time) };
    // A new clip is empty, and its keys can be anywhere.
    let end = if clip_of(world, player).is_some() {
        f32::INFINITY
    } else {
        length
    };
    go_to(world, player, time.clamp(0.0, end));
}

fn go_to(world: &mut World, player: Entity, time: f32) {
    clip_preview::start(world, player);
    let mut preview = world.resource_mut::<ClipPreview>();
    preview.playing = false;
    preview.time = time;
    preview.refresh();
}

fn drag(event: On<PointerDrag>, lanes: LanePlaces, mut commands: Commands) {
    let Some(at) = local(&lanes, event.pointer.position) else {
        return;
    };
    let (button, delta) = (event.button, event.delta);
    let far = event.distance.length() >= 3.0;
    commands.queue(move |world: &mut World| {
        if button == PointerButton::Primary {
            continue_press(world, at, far);
        } else {
            let mut timeline = world.resource_mut::<Timeline>();
            timeline.view.start -= delta.x / timeline.view.scale;
            timeline.fit = false;
        }
    });
}

fn continue_press(world: &mut World, at: Vec2, far: bool) {
    let size = lane_size(world);
    let free = pressed(world, [KeyCode::ControlLeft, KeyCode::ControlRight]);
    let shift = pressed(world, [KeyCode::ShiftLeft, KeyCode::ShiftRight]);
    let copy = pressed(world, [KeyCode::AltLeft, KeyCode::AltRight]);
    let Some(player) = world.resource::<Timeline>().player else {
        return;
    };
    let handle = clip_of(world, player);
    let current = clip_of_player(world, Some(player)).cloned();
    let mut timeline = world.resource_mut::<Timeline>();
    let timeline = &mut *timeline;
    let view = timeline.view;
    let snap = |time: f32| {
        if free { time.max(0.0) } else { view.snap(time) }
    };
    let Some(press) = &mut timeline.press else {
        return;
    };
    if !press.moved && !far {
        return;
    }
    press.moved = true;
    let by = view.time(at.x) - view.time(press.start.x);
    let next = match &mut press.action {
        Action::Scrub => {
            let time = view.time(at.x);
            return scrub(world, player, time);
        }
        Action::Box(end, before) => {
            *end = at;
            let Some(clip) = current else {
                return;
            };
            let area = Rect::from_corners(press.start, at);
            let mut marks = before.clone();
            for (line, row) in rows(&clip).into_iter().skip(timeline.first_row).enumerate() {
                let y = ROW * (line as f32 + 1.5);
                for mark in geometry::marks(&clip, row) {
                    let x = view.x(seconds(&clip, mark).unwrap_or(f32::INFINITY));
                    // Curves have the keys at other places.
                    let inside = if timeline.curves {
                        matches!(mark, Mark::Key(track, _) if track == timeline.track.unwrap_or(0))
                            && (area.min.x..=area.max.x).contains(&x)
                    } else {
                        area.contains(Vec2::new(x, y))
                    };
                    if inside {
                        marks.insert(mark);
                    }
                }
            }
            timeline.marks = marks;
            return;
        }
        Action::Marks {
            grabbed,
            before,
            selected,
        } => {
            let from = seconds(before, *grabbed).unwrap_or_default();
            let (clip, marks) = move_marks(before, selected, snap(from + by) - from, copy);
            timeline.marks = marks;
            clip
        }
        Action::Point {
            track,
            key,
            channel,
            range,
            before,
        } => {
            let mut clip = before.clone();
            let moved = &mut clip.tracks[*track].keys[*key];
            let from = moved.seconds;
            let value = range.value(at.y - ROW, size.y - ROW);
            // Shift moves in one direction only.
            let across = (at - press.start).abs();
            let straight = shift;
            if !straight || across.y >= across.x {
                moved.value.set_channel(*channel, value);
            }
            let by = if straight && across.y >= across.x {
                0.0
            } else {
                snap(from + by) - from
            };
            let selected = BTreeSet::from([Mark::Key(*track, *key)]);
            let (clip, marks) = move_marks(&clip, &selected, by, false);
            timeline.marks = marks;
            clip
        }
        Action::Handle {
            track,
            key,
            channel,
            end: is_end,
            range,
            before,
        } => {
            let mut clip = before.clone();
            let keys = &mut clip.tracks[*track].keys;
            let Some(to) = keys.get(*key + 1).cloned() else {
                return;
            };
            let from = &mut keys[*key];
            let number = |key: &Key| key.value.channels().get(*channel).copied().unwrap_or(0.0);
            let (low, high) = (number(from), number(&to));
            let time = (view.time(at.x) - from.seconds) / (to.seconds - from.seconds);
            let value = range.value(at.y - ROW, size.y - ROW);
            let place = Vec2::new(time.clamp(0.0, 1.0), (value - low) / (high - low));
            if let Easing::Curve { start, end } = &mut from.easing {
                *(if *is_end { end } else { start }) = place;
            }
            clip
        }
    };
    if let Some(handle) = handle {
        show(world, &handle, next);
    }
}

fn finish_press(world: &mut World) {
    if world.resource::<Timeline>().press.is_none() {
        return;
    }
    let canceled = (world.resource::<ButtonInput<KeyCode>>()).just_pressed(KeyCode::Escape);
    let held = world.resource::<ButtonInput<MouseButton>>();
    if !canceled && held.pressed(MouseButton::Left) {
        return;
    }
    let mut timeline = world.resource_mut::<Timeline>();
    let (Some(press), Some(player)) = (timeline.press.take(), timeline.player) else {
        return;
    };
    let handle = clip_of(world, player);
    let before = match press.action {
        Action::Scrub => return,
        Action::Box(..) => {
            if !press.moved {
                click_empty(world, player, press.start);
            }
            return;
        }
        Action::Marks {
            before, grabbed, ..
        } => {
            if !press.moved {
                // The playhead goes to the key, so that Record changes it.
                if let Some(time) = seconds(&before, grabbed) {
                    go_to(world, player, time);
                }
                return;
            }
            before
        }
        Action::Point { before, .. } | Action::Handle { before, .. } => before,
    };
    let Some(handle) = handle else {
        return;
    };
    if canceled {
        return show(world, &handle, before);
    }
    if let Some(after) = world.resource::<Assets<Clip>>().get(&handle).cloned() {
        finish_edit(world, &handle, before, after);
    }
}

fn click_empty(world: &mut World, player: Entity, at: Vec2) {
    let clip = clip_of_player(world, Some(player)).cloned();
    let mut timeline = world.resource_mut::<Timeline>();
    timeline.marks.clear();
    if timeline.curves {
        return;
    }
    if let Some(clip) = clip
        && let Some(Row::Track(track)) = row_at(&timeline, &clip, at.y)
    {
        timeline.track = Some(track);
    }
}

pub(super) fn wheel(event: &PointerScroll) -> f32 {
    match event.unit {
        MouseScrollUnit::Line => event.y,
        MouseScrollUnit::Pixel => event.y / 20.0,
    }
}

fn scroll(mut event: On<PointerScroll>, lanes: LanePlaces, mut commands: Commands) {
    event.propagate(false);
    let lines = wheel(&event);
    let Some(at) = local(&lanes, event.pointer.position).filter(|_| lines != 0.0) else {
        return;
    };
    commands.queue(move |world: &mut World| {
        if pressed(world, [KeyCode::ShiftLeft, KeyCode::ShiftRight]) {
            return scroll_rows(world, lines);
        }
        let mut timeline = world.resource_mut::<Timeline>();
        timeline.view.zoom(at.x, 1.15_f32.powf(lines));
        timeline.fit = false;
    });
}

fn scroll_names(mut event: On<PointerScroll>, mut commands: Commands) {
    event.propagate(false);
    let lines = wheel(&event);
    commands.queue(move |world: &mut World| scroll_rows(world, lines));
}

fn scroll_rows(world: &mut World, lines: f32) {
    let mut timeline = world.resource_mut::<Timeline>();
    let by = if lines > 0.0 { -1 } else { 1 };
    timeline.first_row = timeline.first_row.saturating_add_signed(by);
}

fn choose_track(event: On<Activate>, names: Query<&NameRow>, mut timeline: ResMut<Timeline>) {
    if let Ok(row) = names.get(event.entity)
        && timeline.track != row.0
    {
        timeline.track = row.0;
        timeline.marks.clear();
    }
}

/// Whether the last press was in the panel.
fn follow_focus(
    mouse: Res<ButtonInput<MouseButton>>,
    window: Query<&Window, With<PrimaryWindow>>,
    panels: Query<LaneNode, With<TimelinePanel>>,
    mut timeline: ResMut<Timeline>,
) {
    if !mouse.just_pressed(MouseButton::Left) {
        return;
    }
    let cursor = window
        .single()
        .ok()
        .and_then(Window::physical_cursor_position);
    let inside = panels.single().is_ok_and(|(node, transform)| {
        cursor.is_some_and(|cursor| node.contains_point(*transform, cursor))
    });
    if timeline.focused != inside {
        timeline.focused = inside;
    }
}

// --- Commands ---------------------------------------------------------------------------------

fn use_button(event: On<Activate>, buttons: Query<&TimelineButton>, mut commands: Commands) {
    if let Ok(&button) = buttons.get(event.entity) {
        commands.queue(move |world: &mut World| run(world, button));
    }
}

fn run(world: &mut World, button: TimelineButton) {
    let player = world.resource::<Timeline>().player;
    match button {
        TimelineButton::Choose => return choose_clip(world),
        TimelineButton::Convert => return convert(world),
        _ => {}
    }
    let Some(player) = player else {
        return;
    };
    match button {
        TimelineButton::First => go_to(world, player, 0.0),
        TimelineButton::Play => play(world),
        TimelineButton::Stop => clip_preview::stop(world),
        TimelineButton::Record => {
            clip_preview::start(world, player);
            let mut preview = world.resource_mut::<ClipPreview>();
            preview.recording = !preview.recording;
            preview.playing = false;
        }
        TimelineButton::AddKey => add_key(world),
        TimelineButton::AddTrack => add_track(world, player),
        TimelineButton::Event => edit_event(world, player),
        TimelineButton::Easing => choose_easing(world, player),
        TimelineButton::Curves => {
            let mut timeline = world.resource_mut::<Timeline>();
            timeline.curves = !timeline.curves;
        }
        TimelineButton::Length => {
            let length = clip_of_player(world, Some(player)).map_or(0.0, |clip| clip.duration);
            let title = "Length in seconds. 0 ends with the last key.";
            crate::dialog::prompt(
                world,
                title,
                length.to_string(),
                "Set",
                move |world, text| {
                    let Some(length) = text.trim().parse::<f32>().ok().filter(|l| *l >= 0.0) else {
                        return crate::dialog::message(world, "Length", "That is not a length.");
                    };
                    edit(world, player, |clip| clip.duration = length);
                },
            );
        }
        TimelineButton::EditAsClip => edit_as_clip(world, player),
        TimelineButton::TrimStart | TimelineButton::TrimEnd => {
            let time = world.resource::<ClipPreview>().time;
            let start = button == TimelineButton::TrimStart;
            edit(world, player, |clip| trim(clip, time, start));
            if start {
                world.resource_mut::<ClipPreview>().time = 0.0;
            }
        }
        TimelineButton::Choose | TimelineButton::Convert => {}
    }
}

fn edit(world: &mut World, player: Entity, change: impl FnOnce(&mut Clip)) {
    if let Some(handle) = clip_of(world, player) {
        edit_clip(world, &handle, change);
    }
}

/// Removes what is before or after a time, also from the imported animation.
fn trim(clip: &mut Clip, time: f32, start: bool) {
    if start {
        clip.base_start += time;
        for track in &mut clip.tracks {
            track.keys.retain_mut(|key| {
                key.seconds -= time;
                key.seconds >= 0.0
            });
        }
        clip.events.retain_mut(|event| {
            event.seconds -= time;
            event.seconds >= 0.0
        });
        if clip.duration > 0.0 {
            clip.duration = (clip.duration - time).max(0.0);
        }
    } else if time > 0.0 {
        clip.base_end = clip.base_start + time;
        for track in &mut clip.tracks {
            track.keys.retain(|key| key.seconds <= time);
        }
        clip.events.retain(|event| event.seconds <= time);
        clip.duration = 0.0;
    }
}

/// Plays or pauses the clip of the selected object.
pub(crate) fn play(world: &mut World) {
    if world.resource::<ClipPreview>().playing {
        world.resource_mut::<ClipPreview>().playing = false;
        return;
    }
    if let Some(player) = selected_player(world) {
        clip_preview::start(world, player);
        world.resource_mut::<ClipPreview>().playing = true;
    }
}

/// Adds keys at the playhead for the selected object: for all fields of it that have tracks, or
/// for its place if there are none.
pub(crate) fn add_key(world: &mut World) {
    let Some(entity) = world.resource::<Selection>().primary() else {
        return crate::dialog::message(world, "Add Key", "Select an object to animate.");
    };
    let Some(player) = selected_player(world) else {
        super::show_panel(world, PANEL);
        return choose_clip(world);
    };
    let Some(target) = target_path(world, player, entity) else {
        let text = "Give the object a name first. Tracks find objects by their names.";
        return crate::dialog::message(world, "Add Key", text);
    };
    let chosen = world.resource::<Timeline>().track;
    let tracks = clip_of_player(world, Some(player)).map_or(&[][..], |clip| &clip.tracks);
    let registry = world.resource::<AppTypeRegistry>().read();
    let animated = |track: &Track| {
        Some(Animated {
            entity: target_entity(world, player, &track.target)?,
            component: clip_preview::component_type(&registry, &track.component)?,
            field: track.field.clone(),
        })
    };
    let mut fields: Vec<_> = match chosen.and_then(|chosen| tracks.get(chosen)) {
        Some(track) => animated(track).into_iter().collect(),
        None => (tracks.iter())
            .filter(|track| track.target == target)
            .filter_map(animated)
            .collect(),
    };
    drop(registry);
    if fields.is_empty() {
        let fields_of_place = [".translation", ".rotation", ".scale"].map(|field| Animated {
            entity,
            component: TypeId::of::<Transform>(),
            field: field.into(),
        });
        if world.get::<Transform>(entity).is_none() {
            return add_track(world, player);
        }
        fields.extend(fields_of_place);
    }
    if let Err(error) = set_keys(world, player, &fields) {
        crate::dialog::message(world, "Could not add a key", error);
    }
}

fn add_track(world: &mut World, player: Entity) {
    let entity = world.resource::<Selection>().primary().unwrap_or(player);
    let fields = animated_fields(world, entity);
    let name = name_of(world, entity);
    let items = (fields.iter())
        .map(|(_, title)| picker::Item::new(title, &name))
        .collect();
    picker::open(world, "Animate a field", items, move |world, index| {
        let field = fields[index].0.clone();
        match set_keys(world, player, &[field]) {
            Ok(()) => {
                let last = clip_of_player(world, Some(player)).map(|clip| clip.tracks.len());
                let mut timeline = world.resource_mut::<Timeline>();
                timeline.track = last.and_then(|count| count.checked_sub(1));
                timeline.marks.clear();
            }
            Err(error) => crate::dialog::message(world, "Could not add the track", error),
        }
    });
}

/// The fields of an entity that tracks can animate.
fn animated_fields(world: &World, entity: Entity) -> Vec<(Animated, String)> {
    let registry = world.resource::<AppTypeRegistry>().read();
    let Ok(entity_ref) = world.get_entity(entity) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for &component in entity_ref.archetype().components() {
        let type_id = world
            .components()
            .get_info(component)
            .and_then(|info| info.type_id());
        let Some(type_id) = type_id.filter(|id| !crate::scene_edit::editor_managed(*id)) else {
            continue;
        };
        let Some(registration) = registry.get(type_id) else {
            continue;
        };
        let name = registration.type_info().type_path_table().short_path();
        let ours = [
            TypeId::of::<ClipPlayer>(),
            TypeId::of::<AnimatorPlayer>(),
            TypeId::of::<TransformClip>(),
            TypeId::of::<Name>(),
        ];
        // The engine writes these itself.
        if ours.contains(&type_id) || name.contains("Computed") || name.contains("Animat") {
            continue;
        }
        let Some(value) = registration
            .data::<ReflectComponent>()
            .and_then(|component| component.reflect(entity_ref))
        else {
            continue;
        };
        let mut fields = Vec::new();
        collect_fields(
            value.as_partial_reflect(),
            String::new(),
            0,
            &registry,
            &mut fields,
        );
        found.extend(fields.into_iter().map(|field| {
            let title = format!("{name}{field}");
            let field = Animated {
                entity,
                component: type_id,
                field,
            };
            (field, title)
        }));
    }
    // What is animated most often comes first.
    found.sort_by_key(|(field, title)| {
        (field.component != TypeId::of::<Transform>(), title.clone())
    });
    found
}

fn collect_fields(
    value: &dyn PartialReflect,
    path: String,
    depth: usize,
    registry: &bevy::reflect::TypeRegistry,
    found: &mut Vec<String>,
) {
    let is_enum = matches!(value.reflect_ref(), ReflectRef::Enum(_));
    match KeyValue::of(value, registry) {
        Some(KeyValue::Text(_)) if !is_enum && !value.represents::<String>() => {}
        Some(_) => return found.push(path),
        None => {}
    }
    if depth > 2 {
        return;
    }
    match value.reflect_ref() {
        ReflectRef::Struct(fields) => {
            for (name, field) in fields.iter_fields() {
                collect_fields(field, format!("{path}.{name}"), depth + 1, registry, found);
            }
        }
        ReflectRef::TupleStruct(fields) => {
            for (index, field) in fields.iter_fields().enumerate() {
                collect_fields(field, format!("{path}.{index}"), depth + 1, registry, found);
            }
        }
        _ => {}
    }
}

/// Adds an event at the playhead, or changes the name of the selected one.
fn edit_event(world: &mut World, player: Entity) {
    let selected = (world.resource::<Timeline>().marks.iter()).find_map(|mark| match mark {
        Mark::Event(event) => Some(*event),
        Mark::Key(..) => None,
    });
    let clip = clip_of_player(world, Some(player));
    let old = selected.and_then(|event| clip?.events.get(event));
    let text = old.map_or_else(
        || "footstep".into(),
        |event| format!("{} {}", event.name, event.value).trim().to_owned(),
    );
    let title = "Name of the event. More words are its value.";
    crate::dialog::prompt(world, title, text, "OK", move |world, text| {
        let time = world.resource::<ClipPreview>().time;
        let (name, value) = text.trim().split_once(' ').unwrap_or((text.trim(), ""));
        let (name, value) = (name.to_owned(), value.trim().to_owned());
        edit(world, player, |clip| {
            match selected.and_then(|event| clip.events.get_mut(event)) {
                Some(event) => (event.name, event.value) = (name, value),
                None => clip.events.push(ClipMarker {
                    seconds: time,
                    name,
                    value,
                }),
            }
        });
    });
}

fn choose_easing(world: &mut World, player: Entity) {
    let timeline = world.resource::<Timeline>();
    let mut keys: Vec<(usize, usize)> = (timeline.marks.iter())
        .filter_map(|mark| match mark {
            Mark::Key(track, key) => Some((*track, *key)),
            Mark::Event(_) => None,
        })
        .collect();
    if keys.is_empty()
        && let Some(track) = timeline.track
    {
        let clip = clip_of_player(world, Some(player));
        let count = clip.and_then(|clip| Some(clip.tracks.get(track)?.keys.len()));
        keys = (0..count.unwrap_or(0)).map(|key| (track, key)).collect();
    }
    if keys.is_empty() {
        let text = "Select keys first. The easing is about the way to the next key.";
        return crate::dialog::message(world, "Easing", text);
    }
    const EASINGS: [(Easing, &str, &str); 8] = [
        (Easing::Linear, "Linear", "Always the same speed"),
        (Easing::EaseInOut, "Ease In and Out", "Slow at both ends"),
        (Easing::EaseIn, "Ease In", "Starts slowly"),
        (Easing::EaseOut, "Ease Out", "Ends slowly"),
        (Easing::Overshoot, "Overshoot", "Goes too far and returns"),
        (Easing::Bounce, "Bounce", "Falls and bounces"),
        (Easing::Step, "Step", "Changes at the next key"),
        (
            Easing::Curve {
                start: Vec2::new(0.4, 0.0),
                end: Vec2::new(0.2, 1.0),
            },
            "Curve",
            "Two handles in the curve editor",
        ),
    ];
    let items = EASINGS.map(|(_, name, detail)| picker::Item::new(name, detail));
    picker::open(world, "Easing", items.into(), move |world, index| {
        let easing = EASINGS[index].0;
        edit(world, player, |clip| {
            for (track, key) in keys {
                let key = (clip.tracks.get_mut(track)).and_then(|track| track.keys.get_mut(key));
                if let Some(key) = key {
                    key.easing = easing;
                }
            }
        });
        if matches!(easing, Easing::Curve { .. }) {
            world.resource_mut::<Timeline>().curves = true;
        }
    });
}

/// Gives an entity a clip to play.
fn set_clip(world: &mut World, entity: Entity, clip: ClipSource) {
    if world.get::<ClipPlayer>(entity).is_some() {
        edit_scene_field::<ClipPlayer>(world, entity, ".clip", clip);
    } else {
        let player = ClipPlayer { clip, ..default() };
        set_component(world, entity, &player);
    }
    world.resource_mut::<Selection>().select(entity);
}

fn choose_clip(world: &mut World) {
    let player = selected_player(world).or_else(|| new_player(world));
    let Some(entity) = player else {
        return crate::dialog::message(world, "Animation", "Select an object to animate.");
    };
    if world.resource::<Timeline>().model.is_none() {
        // The panel may be closed.
        world.resource_mut::<Timeline>().model = model_of(world, entity);
    }
    let model = world.resource::<Timeline>().model.clone();
    let (mut items, clips) = clip_choices(world, model.as_ref());
    items.insert(0, picker::Item::new("New Clip…", ""));
    let title = "Animation to play";
    picker::open(world, title, items, move |world, index| {
        match index.checked_sub(1) {
            None => new_clip(world, entity, Clip::default()),
            Some(index) => {
                let clip = clips[index].load(world);
                set_clip(world, entity, clip);
            }
        }
    });
}

/// An animation in a picker. Files are only loaded once they are chosen.
pub(super) enum ClipChoice {
    Imported(Handle<AnimationClip>),
    File(String),
}

impl ClipChoice {
    pub fn load(&self, world: &World) -> ClipSource {
        match self {
            Self::Imported(clip) => ClipSource::Imported(clip.clone()),
            Self::File(file) => {
                let path = format!("{}://{file}", crate::project::PROJECT_ASSET_SOURCE);
                ClipSource::Clip(world.resource::<AssetServer>().load(path))
            }
        }
    }
}

/// The animations of a model and the clips of the project, for a picker.
pub(super) fn clip_choices(
    world: &World,
    model: Option<&Handle<Gltf>>,
) -> (Vec<picker::Item>, Vec<ClipChoice>) {
    let mut choices = Vec::new();
    for (name, clip) in model_animations(world, model) {
        let item = picker::Item::new(name, "In the model");
        choices.push((item, ClipChoice::Imported(clip)));
    }
    for file in project_files(world, ".clip.ron") {
        let name = file.rsplit('/').next().unwrap_or(&file);
        let name = name.trim_end_matches(".clip.ron").to_owned();
        choices.push((picker::Item::new(name, &file), ClipChoice::File(file)));
    }
    choices.into_iter().unzip()
}

fn new_clip(world: &mut World, entity: Entity, clip: Clip) {
    let name = name_of(world, entity)
        .to_lowercase()
        .replace([' ', '/'], "-");
    new_file(world, clip, &name, move |world, path| {
        let clip = world.resource::<AssetServer>().load(path);
        set_clip(world, entity, ClipSource::Clip(clip));
    });
}

/// Makes a clip that plays the imported animation.
fn edit_as_clip(world: &mut World, player: Entity) {
    if let Some(ClipSource::Imported(base)) = source(world, player) {
        let clip = Clip {
            base: Some(base),
            ..default()
        };
        new_clip(world, player, clip);
    }
}

fn converted(old: &TransformClip) -> Clip {
    let track = |field: &str, value: fn(&Transform) -> KeyValue| {
        let keys = old.keyframes.iter().map(|key| Key {
            seconds: key.seconds,
            value: value(&key.transform),
            easing: Easing::Linear,
        });
        let mut track = Track {
            target: String::new(),
            component: <Transform as bevy::reflect::TypePath>::type_path().into(),
            field: field.into(),
            keys: keys.collect(),
        };
        track.sort();
        // Fields that never change need no track.
        let changes = track
            .keys
            .windows(2)
            .any(|pair| pair[0].value != pair[1].value);
        changes.then_some(track)
    };
    Clip {
        tracks: [
            track(".translation", |place| KeyValue::Vec3(place.translation)),
            track(".rotation", |place| KeyValue::Rotation(place.rotation)),
            track(".scale", |place| KeyValue::Vec3(place.scale)),
        ]
        .into_iter()
        .flatten()
        .collect(),
        ..default()
    }
}

/// Replaces the older `TransformClip` component by a clip.
fn convert(world: &mut World) {
    let Some(entity) = world.resource::<Selection>().primary() else {
        return;
    };
    let Some(old) = world.get::<TransformClip>(entity) else {
        return;
    };
    let (clip, repeat) = (converted(old), old.repeat);
    let name = name_of(world, entity)
        .to_lowercase()
        .replace([' ', '/'], "-");
    new_file(world, clip, &name, move |world, path| {
        let clip = ClipSource::Clip(world.resource::<AssetServer>().load(path));
        let player = ClipPlayer {
            clip,
            repeat,
            ..default()
        };
        let _ = grouped(world, "Convert transform clip", |world| {
            let old = TypeId::of::<TransformClip>();
            (ComponentAction::Remove.commit(world, &[entity], old)
                && set_component(world, entity, &player))
            .then_some(())
            .ok_or(())
        });
    });
}

// --- Keyboard ---------------------------------------------------------------------------------

/// The clip that commands such as Delete are about, if the panel was used last.
fn focused_clip(world: &World) -> Option<Entity> {
    let timeline = world.resource::<Timeline>();
    let used = timeline.focused && (!timeline.marks.is_empty() || timeline.track.is_some());
    let player = timeline.player.filter(|_| used)?;
    clip_of(world, player).map(|_| player)
}

/// Deletes the selected keys, or the chosen track. Returns whether there were any.
pub(crate) fn delete(world: &mut World) -> bool {
    let Some(player) = focused_clip(world) else {
        return false;
    };
    let mut timeline = world.resource_mut::<Timeline>();
    let marks = std::mem::take(&mut timeline.marks);
    let track = if marks.is_empty() {
        timeline.track.take()
    } else {
        None
    };
    edit(world, player, |clip| match track {
        Some(track) if track < clip.tracks.len() => {
            clip.tracks.remove(track);
        }
        _ => remove_marks(clip, &marks),
    });
    true
}

/// Copies the selected keys.
pub(crate) fn copy(world: &mut World) -> bool {
    let Some(player) = focused_clip(world) else {
        return false;
    };
    let marks = world.resource::<Timeline>().marks.clone();
    let Some(mut clip) = clip_of_player(world, Some(player)).cloned() else {
        return false;
    };
    if marks.is_empty() {
        return true;
    }
    let first =
        (marks.iter().filter_map(|mark| seconds(&clip, *mark))).fold(f32::INFINITY, f32::min);
    for (index, track) in clip.tracks.iter_mut().enumerate() {
        let mut key = 0;
        track.keys.retain_mut(|value| {
            key += 1;
            value.seconds -= first;
            marks.contains(&Mark::Key(index, key - 1))
        });
    }
    let mut event = 0;
    clip.events.retain_mut(|value| {
        event += 1;
        value.seconds -= first;
        marks.contains(&Mark::Event(event - 1))
    });
    clip.tracks.retain(|track| !track.keys.is_empty());
    world.resource_mut::<Timeline>().copied = Some(clip);
    true
}

/// Adds the copied keys at the playhead.
pub(crate) fn paste(world: &mut World) -> bool {
    let timeline = world.resource::<Timeline>();
    let Some(player) = timeline.player.filter(|_| timeline.focused) else {
        return false;
    };
    let Some(copied) = timeline.copied.clone() else {
        return false;
    };
    let time = world.resource::<ClipPreview>().time;
    edit(world, player, |clip| {
        for track in copied.tracks {
            let same = |other: &Track| {
                (&other.target, &other.component, &other.field)
                    == (&track.target, &track.component, &track.field)
            };
            let index = clip.tracks.iter().position(same).unwrap_or_else(|| {
                clip.tracks.push(Track {
                    keys: Vec::new(),
                    ..track.clone()
                });
                clip.tracks.len() - 1
            });
            for key in track.keys {
                let seconds = key.seconds + time;
                clip_preview::set_key(&mut clip.tracks[index], seconds, key.value);
                let added = clip.tracks[index].keys.iter_mut();
                for added in
                    added.filter(|key| (key.seconds - seconds).abs() < clip_preview::SAME_TIME)
                {
                    added.easing = key.easing;
                }
            }
        }
        clip.events
            .extend(copied.events.into_iter().map(|event| ClipMarker {
                seconds: event.seconds + time,
                ..event
            }));
    });
    true
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::TransformKeyframe;

    use super::*;

    #[test]
    fn transform_clips_become_clips() {
        let key = |seconds, x| TransformKeyframe {
            seconds,
            transform: Transform::from_xyz(x, 0.0, 0.0),
        };
        let clip = converted(&TransformClip {
            repeat: true,
            keyframes: vec![key(2.0, 4.0), key(0.0, 1.0)],
        });
        assert_eq!(clip.tracks.len(), 1);
        assert_eq!(clip.tracks[0].field, ".translation");
        assert_eq!(
            clip.tracks[0].sample(1.0),
            Some(KeyValue::Vec3(Vec3::X * 2.5))
        );
    }

    #[test]
    fn cutting_keeps_the_rest_in_step_with_the_model() {
        let key = |seconds| Key {
            seconds,
            ..default()
        };
        let mut clip = Clip {
            tracks: vec![Track {
                keys: vec![key(0.0), key(1.0), key(3.0)],
                ..default()
            }],
            ..default()
        };
        trim(&mut clip, 0.5, true);
        trim(&mut clip, 1.0, false);
        assert_eq!((clip.base_start, clip.base_end), (0.5, 1.5));
        let times: Vec<_> = clip.tracks[0].keys.iter().map(|key| key.seconds).collect();
        assert_eq!(times, [0.5]);
    }

    #[test]
    fn fields_that_can_be_animated_are_listed() {
        let mut world = World::new();
        world.init_resource::<AppTypeRegistry>();
        {
            let registry = world.resource::<AppTypeRegistry>().clone();
            let mut registry = registry.write();
            registry.register::<Transform>();
            registry.register::<PointLight>();
            registry.register::<Visibility>();
        }
        let light = world
            .spawn((Transform::default(), PointLight::default()))
            .id();
        let fields = animated_fields(&world, light);
        let titles: Vec<_> = fields.iter().map(|field| field.1.as_str()).collect();
        assert_eq!(
            titles[..3],
            [
                "Transform.rotation",
                "Transform.scale",
                "Transform.translation"
            ]
        );
        for title in ["PointLight.color", "PointLight.intensity", "Visibility"] {
            assert!(titles.contains(&title), "{title} in {titles:?}");
        }
    }
}
