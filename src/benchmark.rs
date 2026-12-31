//! Measures frame times while driving the editor. Set `BEVY_EDITOR_BENCHMARK=1` to run it: the
//! editor prints one line for each kind of use and exits.
//!
//! With `BEVY_EDITOR_BENCHMARK=headless`, it runs without a window and without a GPU, so build servers
//! can run it too. The times then are those of the editor's own work. The variables
//! `BEVY_EDITOR_BENCHMARK_MAX_MS` and `BEVY_EDITOR_BENCHMARK_MAX_MB` set limits for the median frame
//! times and for the memory. The editor exits with an error if it exceeds one.

use std::time::Instant;

use bevy::{
    prelude::*,
    ui_widgets::ScrollArea,
    window::{PresentMode, PrimaryWindow},
};

use crate::{
    editing::{SceneFilter, Selection},
    scene_edit::TransformPreview,
    ui::SceneTreeRows,
};

pub(crate) const BENCHMARK_ENV: &str = "BEVY_EDITOR_BENCHMARK";

const MAX_MS_ENV: &str = "BEVY_EDITOR_BENCHMARK_MAX_MS";
const MAX_MB_ENV: &str = "BEVY_EDITOR_BENCHMARK_MAX_MB";

/// Whether to measure without a window and a GPU.
pub(crate) fn is_headless() -> bool {
    std::env::var_os(BENCHMARK_ENV).is_some_and(|mode| mode == "headless")
}

fn limit(variable: &str) -> Option<f32> {
    let text = std::env::var(variable).ok()?;
    Some(text.parse().expect("the limit is a number"))
}

/// The most memory that this program had at once, in megabytes. Only known on Linux.
fn peak_memory() -> Option<f32> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status
        .lines()
        .find_map(|line| line.strip_prefix("VmHWM:"))?;
    let kilobytes: f32 = line.trim().strip_suffix(" kB")?.parse().ok()?;
    Some(kilobytes / 1024.0)
}

const WARM_UP_SECS: f32 = 4.0;
const PHASE_SECS: f32 = 2.5;

#[derive(Clone, Copy, Debug)]
enum Phase {
    Idle,
    Scroll,
    Select,
    Drag,
    /// The `many` folder of the project's assets.
    Assets,
}

const PHASES: [Phase; 5] = [
    Phase::Idle,
    Phase::Scroll,
    Phase::Select,
    Phase::Drag,
    Phase::Assets,
];

pub(crate) struct BenchmarkPlugin;

impl Plugin for BenchmarkPlugin {
    fn build(&self, app: &mut App) {
        if std::env::var_os(BENCHMARK_ENV).is_some() {
            app.add_systems(Startup, unlock_frame_rate)
                .add_systems(First, run);
        }
    }
}

fn unlock_frame_rate(mut window: Single<&mut Window, With<PrimaryWindow>>) {
    window.present_mode = PresentMode::AutoNoVsync;
}

#[derive(Default)]
struct Progress {
    phase: usize,
    started: Option<Instant>,
    last: Option<Instant>,
    frames: Vec<f32>,
    count: usize,
    failed: bool,
}

fn run(world: &mut World, mut progress: Local<Progress>) {
    let now = Instant::now();
    let started = *progress.started.get_or_insert(now);
    let elapsed = (now - started).as_secs_f32();
    if progress.phase == 0 {
        if elapsed >= WARM_UP_SECS {
            progress.phase = 1;
            progress.started = Some(now);
        }
        return;
    }
    if let Some(last) = progress.last.replace(now) {
        progress.frames.push((now - last).as_secs_f32() * 1000.0);
    }
    let phase = PHASES[progress.phase - 1];
    if elapsed >= PHASE_SECS {
        let mut frames = std::mem::take(&mut progress.frames);
        frames.sort_by(f32::total_cmp);
        let at = |share: f32| frames[((frames.len() - 1) as f32 * share) as usize];
        if limit(MAX_MS_ENV).is_some_and(|limit| at(0.5) > limit) {
            println!("benchmark {phase:?} is slower than allowed");
            progress.failed = true;
        }
        println!(
            "benchmark {phase:?}: median {:.1} ms, 95% {:.1} ms, worst {:.1} ms, {} frames",
            at(0.5),
            at(0.95),
            at(1.0),
            frames.len()
        );
        TransformPreview::finish(world, false);
        progress.phase += 1;
        progress.started = Some(now);
        progress.last = None;
        if progress.phase > PHASES.len() {
            let entities = world
                .query_filtered::<(), SceneFilter>()
                .iter(world)
                .count();
            println!("benchmark entities: {entities}");
            if let Some(memory) = peak_memory() {
                println!("benchmark memory: {memory:.0} MB");
                if limit(MAX_MB_ENV).is_some_and(|limit| memory > limit) {
                    println!("benchmark uses more memory than allowed");
                    progress.failed = true;
                }
            }
            world.write_message(if progress.failed {
                AppExit::error()
            } else {
                AppExit::Success
            });
        }
        return;
    }
    progress.count += 1;
    drive(world, phase, progress.count);
}

fn drive(world: &mut World, phase: Phase, frame: usize) {
    match phase {
        Phase::Idle => {}
        Phase::Assets => {
            if world.contains_resource::<crate::ProjectRoot>() {
                crate::ui::show_project_assets(world);
            }
        }
        Phase::Scroll => {
            let mut areas = world
                .query_filtered::<(&ComputedNode, &mut ScrollPosition), (With<SceneTreeRows>, With<ScrollArea>)>();
            for (node, mut scroll) in areas.iter_mut(world) {
                let max = (node.content_size().y - node.size().y) * node.inverse_scale_factor;
                scroll.y = (frame as f32 * 20.0) % max.max(1.0);
            }
        }
        Phase::Select => {
            let entities: Vec<_> = world
                .query_filtered::<Entity, (SceneFilter, With<Mesh3d>)>()
                .iter(world)
                .collect();
            // A few frames per entity, like quick clicks.
            if frame.is_multiple_of(5) && !entities.is_empty() {
                let entity = entities[(frame * 7) % entities.len()];
                world.resource_mut::<Selection>().select(entity);
            }
        }
        Phase::Drag => {
            let Some(entity) = world.resource::<Selection>().primary() else {
                return;
            };
            let Some(&transform) = world.get::<Transform>(entity) else {
                return;
            };
            if !world.contains_resource::<TransformPreview>() {
                let parent = world.get::<ChildOf>(entity).map(ChildOf::parent);
                TransformPreview::begin_group(world, vec![(entity, transform, parent)]);
            }
            let moved = transform.with_translation(transform.translation + Vec3::X * 0.01);
            TransformPreview::update_group(world, vec![(entity, moved)]);
        }
    }
}
