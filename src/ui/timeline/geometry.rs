//! Places of times and values in the timeline, and what a drag does to keys.

use std::collections::BTreeSet;

use bevy::prelude::*;
use bevy_editor_runtime::{Clip, Key, Track};

use crate::clip_preview::SAME_TIME;

pub(super) const ROW: f32 = 22.0;
/// Pixels between the labels of the ruler.
const LABEL_SPACE: f32 = 64.0;

/// The part of the clip that is visible.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct View {
    /// The time at the left edge.
    pub start: f32,
    /// Pixels for each second.
    pub scale: f32,
}

impl View {
    /// Shows all of a clip.
    pub fn fit(length: f32, width: f32) -> Self {
        let margin = 14.0;
        let length = if length > 0.0 { length } else { 2.0 };
        let scale = ((width - 2.0 * margin) / length).max(1.0);
        Self {
            start: -margin / scale,
            scale,
        }
    }

    pub fn x(&self, seconds: f32) -> f32 {
        (seconds - self.start) * self.scale
    }

    pub fn time(&self, x: f32) -> f32 {
        x / self.scale + self.start
    }

    /// Seconds between two labels.
    pub fn step(&self) -> f32 {
        let wanted = LABEL_SPACE / self.scale;
        let power = 10_f32.powf(wanted.log10().floor());
        [1.0, 2.0, 5.0, 10.0]
            .into_iter()
            .map(|factor| factor * power)
            .find(|step| *step >= wanted * 0.999)
            .unwrap_or(10.0 * power)
    }

    /// The times with a label.
    pub fn labels(&self, width: f32) -> Vec<f32> {
        let step = self.step();
        let first = (self.start / step).ceil().max(0.0) as i32;
        let last = (self.time(width) / step).floor() as i32;
        (first..=last).map(|index| index as f32 * step).collect()
    }

    /// The nearest tenth of the distance between two labels.
    pub fn snap(&self, seconds: f32) -> f32 {
        // Dividing by a whole number gives the float that is written with the fewest digits.
        let per_second = match 10.0 / self.step() {
            many if many > 1.0 => many.round(),
            few => few,
        };
        ((seconds * per_second).round() / per_second).max(0.0)
    }

    /// Zooms so that the time at `x` keeps its place.
    pub fn zoom(&mut self, x: f32, factor: f32) {
        let time = self.time(x);
        self.scale = (self.scale * factor).clamp(2.0, 20_000.0);
        self.start = time - x / self.scale;
    }
}

/// Something at a time that can be selected and moved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Mark {
    Key(usize, usize),
    Event(usize),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Row {
    Imported,
    Events,
    Track(usize),
}

pub(super) fn rows(clip: &Clip) -> Vec<Row> {
    (clip.base.is_some().then_some(Row::Imported).into_iter())
        .chain([Row::Events])
        .chain((0..clip.tracks.len()).map(Row::Track))
        .collect()
}

pub(super) fn seconds(clip: &Clip, mark: Mark) -> Option<f32> {
    Some(match mark {
        Mark::Key(track, key) => clip.tracks.get(track)?.keys.get(key)?.seconds,
        Mark::Event(event) => clip.events.get(event)?.seconds,
    })
}

/// All marks of a row.
pub(super) fn marks(clip: &Clip, row: Row) -> Vec<Mark> {
    match row {
        Row::Imported => Vec::new(),
        Row::Events => (0..clip.events.len()).map(Mark::Event).collect(),
        Row::Track(track) => {
            let keys = clip.tracks.get(track).map_or(0, |track| track.keys.len());
            (0..keys).map(|key| Mark::Key(track, key)).collect()
        }
    }
}

/// Moves or copies marks by a time. Keys in their way are replaced. Also returns where the moved
/// ones are in the new clip.
pub(super) fn move_marks(
    clip: &Clip,
    selected: &BTreeSet<Mark>,
    by: f32,
    copy: bool,
) -> (Clip, BTreeSet<Mark>) {
    let first = selected.iter().filter_map(|&mark| seconds(clip, mark));
    let by = by.max(-first.fold(f32::INFINITY, f32::min));
    if copy && by.abs() < SAME_TIME || !by.is_finite() {
        return (clip.clone(), selected.clone());
    }
    let mut next = clip.clone();
    let mut places = BTreeSet::new();
    for (index, track) in next.tracks.iter_mut().enumerate() {
        let mut moved: Vec<Key> = Vec::new();
        let mut kept: Vec<Key> = Vec::new();
        for (key, value) in track.keys.iter().enumerate() {
            if selected.contains(&Mark::Key(index, key)) {
                let mut value = value.clone();
                value.seconds += by;
                moved.push(value);
                if !copy {
                    continue;
                }
            }
            kept.push(value.clone());
        }
        if moved.is_empty() {
            continue;
        }
        let times: Vec<_> = moved.iter().map(|key| key.seconds).collect();
        let is_moved = |key: &Key| {
            times
                .iter()
                .any(|time| (time - key.seconds).abs() < SAME_TIME)
        };
        kept.retain(|key| !is_moved(key));
        kept.extend(moved);
        track.keys = kept;
        track.sort();
        let keys = track.keys.iter().enumerate();
        places.extend(
            keys.filter(|(_, key)| is_moved(key))
                .map(|(key, _)| Mark::Key(index, key)),
        );
    }
    let mut events: Vec<_> = Vec::new();
    for (index, event) in clip.events.iter().enumerate() {
        let selected = selected.contains(&Mark::Event(index));
        if !selected || copy {
            events.push((event.clone(), false));
        }
        if selected {
            let mut event = event.clone();
            event.seconds += by;
            events.push((event, true));
        }
    }
    events.sort_by(|a, b| a.0.seconds.total_cmp(&b.0.seconds));
    for (index, _) in events.iter().enumerate().filter(|(_, event)| event.1) {
        places.insert(Mark::Event(index));
    }
    next.events = events.into_iter().map(|event| event.0).collect();
    (next, places)
}

pub(super) fn remove_marks(clip: &mut Clip, marks: &BTreeSet<Mark>) {
    for (index, track) in clip.tracks.iter_mut().enumerate() {
        let mut key = 0;
        track.keys.retain(|_| {
            key += 1;
            !marks.contains(&Mark::Key(index, key - 1))
        });
    }
    let mut event = 0;
    clip.events.retain(|_| {
        event += 1;
        !marks.contains(&Mark::Event(event - 1))
    });
}

/// The lowest and highest value that the curve editor shows, with some room.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Range {
    pub low: f32,
    pub high: f32,
}

impl Range {
    pub fn of(track: &Track) -> Self {
        let end = track.keys.last().map_or(0.0, |key| key.seconds);
        let samples = (0..=64).map(|index| end * index as f32 / 64.0);
        let times = track.keys.iter().map(|key| key.seconds).chain(samples);
        let (mut low, mut high) = (f32::INFINITY, f32::NEG_INFINITY);
        for value in times.filter_map(|time| track.sample(time)) {
            for number in value.channels() {
                (low, high) = (low.min(number), high.max(number));
            }
        }
        if !(low.is_finite() && high.is_finite()) {
            return Self {
                low: 0.0,
                high: 1.0,
            };
        }
        let room = ((high - low) * 0.12).max(if high == low { 1.0 } else { 0.0 });
        Self {
            low: low - room,
            high: high + room,
        }
    }

    pub fn y(&self, value: f32, height: f32) -> f32 {
        (self.high - value) / (self.high - self.low) * height
    }

    pub fn value(&self, y: f32, height: f32) -> f32 {
        self.high - y / height.max(1.0) * (self.high - self.low)
    }
}

/// The numbers of a track, as rows of pixels in `0..height` for each column.
pub(super) fn plot(
    track: &Track,
    view: &View,
    range: &Range,
    size: Vec2,
    pixels: UVec2,
) -> Vec<Vec<(u32, u32)>> {
    let mut lines: Vec<Vec<(u32, u32)>> = Vec::new();
    let mut before: Vec<f32> = Vec::new();
    for column in 0..pixels.x {
        let time = view.time((column as f32 + 0.5) / pixels.x as f32 * size.x);
        let Some(value) = track.sample(time) else {
            return lines;
        };
        let rows: Vec<f32> = (value.channels().iter())
            .map(|value| range.y(*value, pixels.y as f32))
            .collect();
        lines.resize_with(rows.len(), Vec::new);
        for (channel, &row) in rows.iter().enumerate() {
            let last = before.get(channel).copied().unwrap_or(row);
            // Steep parts need more than one pixel in a column. The line is two pixels wide.
            let (top, bottom) = (row.min(last) - 1.0, row.max(last) + 1.0);
            let clamp = |y: f32| y.clamp(0.0, pixels.y as f32) as u32;
            lines[channel].push((clamp(top), clamp(bottom)));
        }
        before = rows;
    }
    lines
}

#[cfg(test)]
mod tests {
    use bevy_editor_runtime::{ClipMarker, Easing, KeyValue};

    use super::*;

    fn clip(keys: &[f32], events: &[f32]) -> Clip {
        let key = |&seconds: &f32| Key {
            seconds,
            value: KeyValue::Number(seconds),
            easing: Easing::Linear,
        };
        Clip {
            tracks: vec![Track {
                keys: keys.iter().map(key).collect(),
                ..default()
            }],
            events: (events.iter())
                .map(|&seconds| ClipMarker {
                    seconds,
                    name: seconds.to_string(),
                    ..default()
                })
                .collect(),
            ..default()
        }
    }

    fn values(clip: &Clip) -> Vec<(f32, f32)> {
        let keys = clip.tracks[0].keys.iter();
        keys.map(|key| (key.seconds, key.value.channels()[0]))
            .collect()
    }

    #[test]
    fn labels_have_room_and_times_snap_between_them() {
        let mut view = View::fit(2.0, 428.0);
        assert_eq!(view.scale, 200.0);
        assert_eq!(view.x(0.0), 14.0);
        assert_eq!(view.step(), 0.5);
        assert_eq!(view.labels(428.0), [0.0, 0.5, 1.0, 1.5, 2.0]);
        assert_eq!(view.snap(0.337), 0.35);
        assert_eq!(view.snap(-3.0), 0.0);
        view.zoom(214.0, 10.0);
        assert!((view.x(1.0) - 214.0).abs() < 0.01);
        assert!((view.step() - 0.05).abs() < 1e-6);
        assert_eq!(view.snap(0.3331), 0.335);
    }

    #[test]
    fn marks_move_together_and_replace_keys_in_their_way() {
        let clip = clip(&[0.0, 1.0, 2.0], &[0.5, 1.5]);
        let selected = BTreeSet::from([Mark::Key(0, 0), Mark::Key(0, 1), Mark::Event(0)]);
        let (moved, places) = move_marks(&clip, &selected, 1.0, false);
        assert_eq!(values(&moved), [(1.0, 0.0), (2.0, 1.0)]);
        assert_eq!(moved.events.len(), 2);
        assert!(places.contains(&Mark::Key(0, 0)) && places.contains(&Mark::Key(0, 1)));
        // Copies leave the others where they are.
        let (copied, places) = move_marks(&clip, &selected, 3.0, true);
        let times: Vec<_> = values(&copied).iter().map(|key| key.0).collect();
        assert_eq!(times, [0.0, 1.0, 2.0, 3.0, 4.0]);
        assert_eq!(
            places,
            BTreeSet::from([Mark::Key(0, 3), Mark::Key(0, 4), Mark::Event(2)])
        );
        // Nothing goes before the start.
        assert_eq!(move_marks(&clip, &selected, -5.0, false).0, clip);
        let later = BTreeSet::from([Mark::Key(0, 1)]);
        let (moved, _) = move_marks(&clip, &later, -5.0, false);
        assert_eq!(values(&moved), [(0.0, 1.0), (2.0, 2.0)]);
        let mut rest = clip.clone();
        remove_marks(&mut rest, &selected);
        assert_eq!(values(&rest), [(2.0, 2.0)]);
        assert_eq!(rest.events[0].seconds, 1.5);
    }

    #[test]
    fn curves_fill_the_room() {
        let track = &clip(&[0.0, 1.0], &[]).tracks[0];
        let range = Range::of(track);
        assert!(range.low < 0.0 && range.high > 1.0);
        assert!((range.value(range.y(0.3, 100.0), 100.0) - 0.3).abs() < 1e-4);
        let view = View {
            start: 0.0,
            scale: 100.0,
        };
        let lines = plot(track, &view, &range, Vec2::splat(100.0), UVec2::splat(100));
        assert_eq!((lines.len(), lines[0].len()), (1, 100));
        assert!(lines[0][0].0 > lines[0][99].1);
        // Neighbors touch, so that the line has no gaps.
        assert!(lines[0].windows(2).all(|pair| pair[1].1 >= pair[0].0));
    }
}
