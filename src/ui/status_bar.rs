//! Footer: Git branch, project name, and the errors and warnings in the Console.

use std::time::{Duration, Instant};

use bevy::{
    prelude::*,
    ui_widgets::{Activate, Button},
};

use crate::{ProjectRoot, console::ConsoleLog, ui::icons};

use super::style::{icon, icon_sq, ink, label};

const BRANCH_REFRESH: Duration = Duration::from_secs(2);

pub fn status_bar() -> impl Scene {
    bsn! {
        Node {
            height: px(24),
            width: percent(100),
            flex_shrink: 0.0,
            padding: UiRect::horizontal(px(8)),
            align_items: AlignItems::Center,
            justify_content: JustifyContent::SpaceBetween,
        }
        Children [
            Node { column_gap: px(5), align_items: AlignItems::Center }
            Children [
                @icon_sq(icons::GIT_PULL_REQUEST_ARROW, 12.0, ink::E6.with_alpha(0.8))
                --
                @label("No repository", ink::E6.with_alpha(0.8))
                BranchLabel
            ]
            --
            @label("No project", ink::A4A4)
            ProjectLabel
            --
            Button
            Node { column_gap: px(8), align_items: AlignItems::Center }
            on(open_console)
            Children [
                Node { column_gap: px(4.643), align_items: AlignItems::Center }
                Pickable::IGNORE
                Children [
                    @icon_sq(icons::CIRCLE_X, 11.122, ink::E6.with_alpha(0.8)) Pickable::IGNORE
                    --
                    @label("0", ink::E6.with_alpha(0.8)) ProblemCount::Errors Pickable::IGNORE
                ]
                --
                Node { column_gap: px(4.643), align_items: AlignItems::Center }
                Pickable::IGNORE
                Children [
                    @icon(icons::TRIANGLE_ALERT, 11.13, 10.118, ink::E6.with_alpha(0.8)) Pickable::IGNORE
                    --
                    @label("0", ink::E6.with_alpha(0.8)) ProblemCount::Warnings Pickable::IGNORE
                ]
            ]
        ]
    }
}

/// Marks the status bar's project name.
#[derive(Component, Clone, Default)]
pub(super) struct ProjectLabel;

#[derive(Component, Clone, Default)]
pub(super) struct BranchLabel;

#[derive(Component, Clone, Default)]
pub(super) enum ProblemCount {
    #[default]
    Errors,
    Warnings,
}

pub(super) fn update_project_label(
    project: Option<Res<ProjectRoot>>,
    mut labels: Query<(Ref<ProjectLabel>, &mut Text)>,
) {
    // `name` touches the file system: only look it up when something changed.
    let project_changed = project.as_ref().is_some_and(|p| p.is_changed());
    for (marker, mut label) in &mut labels {
        if marker.is_added() || project_changed {
            label.0 = project
                .as_ref()
                .map_or_else(|| "No project".to_owned(), |p| p.name());
        }
    }
}

pub(super) fn update_branch(
    project: Option<Res<ProjectRoot>>,
    mut labels: Query<&mut Text, With<BranchLabel>>,
    mut next: Local<Option<Instant>>,
) {
    let now = Instant::now();
    if labels.is_empty() || next.is_some_and(|next| now < next) {
        return;
    }
    *next = Some(now + BRANCH_REFRESH);
    let branch = project
        .and_then(|project| crate::git::head(&project.0))
        .unwrap_or_else(|| "No repository".into());
    for mut label in &mut labels {
        label.set_if_neq(Text::new(branch.clone()));
    }
}

pub(super) fn update_problem_counts(
    log: Res<ConsoleLog>,
    mut labels: Query<(Ref<ProblemCount>, &mut Text)>,
) {
    if !log.is_changed() && !labels.iter().any(|(count, _)| count.is_added()) {
        return;
    }
    let (errors, warnings) = log.problems();
    for (count, mut label) in &mut labels {
        let count = match *count {
            ProblemCount::Errors => errors,
            ProblemCount::Warnings => warnings,
        };
        label.set_if_neq(Text::new(count.to_string()));
    }
}

fn open_console(_: On<Activate>, mut commands: Commands) {
    commands.queue(super::project_menu::show_console);
}
