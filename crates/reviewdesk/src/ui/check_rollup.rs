//! Icons, colors, and words for check results.

use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, tooltip::Tooltip};
use gpui_kit::{
    App, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    StatefulInteractiveElement as _, Styled as _, div, px,
};
use reviewdesk_core::{
    CheckRollupState, JobState, Pipeline, PipelinesSnapshot, PullRequestState, RerunAction,
};

use crate::review_session::LoadState;
use crate::ui::common::hint;

pub(super) fn job_icon(state: JobState, cx: &App) -> Icon {
    let icon = match state {
        JobState::Success => IconName::CircleCheck,
        JobState::Pending => IconName::LoaderCircle,
        JobState::Failure | JobState::Error => IconName::CircleX,
        JobState::Skipped => IconName::Minus,
    };
    Icon::new(icon).xsmall().text_color(job_color(state, cx))
}

pub(super) fn job_color(state: JobState, cx: &App) -> Hsla {
    match state {
        JobState::Success => cx.theme().success,
        JobState::Pending => cx.theme().warning,
        JobState::Failure | JobState::Error => cx.theme().danger,
        JobState::Skipped => cx.theme().muted_foreground,
    }
}

/// GitHub refuses to re-run something that is still running.
pub(super) fn can_rerun(state: JobState, action: &RerunAction) -> bool {
    state != JobState::Pending && matches!(action, RerunAction::Allowed(_))
}

pub(super) fn can_rerun_all(run: &Pipeline) -> bool {
    let running = run.jobs.iter().any(|job| job.state == JobState::Pending);
    !running && matches!(run.rerun, RerunAction::Allowed(_))
}

pub(super) fn job_words(state: JobState) -> &'static str {
    match state {
        JobState::Success => "Passed",
        JobState::Pending => "Running",
        JobState::Failure => "Failed",
        JobState::Error => "Could not run",
        JobState::Skipped => "Skipped",
    }
}

/// The overall result as an icon, a color, and a word.
fn rollup_parts(state: CheckRollupState, cx: &App) -> (IconName, Hsla, &'static str) {
    let theme = cx.theme();
    match state {
        CheckRollupState::Success => (IconName::CircleCheck, theme.success, "Checks passed"),
        CheckRollupState::Pending => (IconName::LoaderCircle, theme.warning, "Checks running"),
        CheckRollupState::Failure | CheckRollupState::Error => {
            (IconName::CircleX, theme.danger, "Checks failed")
        }
        CheckRollupState::Absent => (IconName::Minus, theme.muted_foreground, "No checks"),
    }
}

/// Check result for a list row, or an empty space when it has no checks.
pub(super) fn checks_icon(state: CheckRollupState, cx: &App) -> impl IntoElement + use<> {
    let (icon, color, words) = rollup_parts(state, cx);
    let place = div().id("checks").flex_none().size(px(14.));
    if state == CheckRollupState::Absent {
        return place;
    }
    place
        .tooltip(move |window, cx| Tooltip::new(words).build(window, cx))
        .child(Icon::new(icon).xsmall().text_color(color))
}

/// Warns that somebody has to resolve conflicts before it can merge.
pub(super) fn conflicts_icon(conflicts: bool, cx: &App) -> Option<impl IntoElement + use<>> {
    conflicts.then(|| {
        let icon = Icon::new(IconName::TriangleAlert).xsmall();
        hint(
            "conflicts",
            "Has conflicts with its base branch",
            icon.text_color(cx.theme().danger),
        )
    })
}

/// Where a pull request that is no longer open ended up.
pub(super) fn ended_icon(state: PullRequestState, cx: &App) -> impl IntoElement + use<> {
    let (icon, words, color) = ended_parts(state, cx);
    hint("ended", words, Icon::new(icon).xsmall().text_color(color))
}

pub(super) fn ended_parts(state: PullRequestState, cx: &App) -> (IconName, &'static str, Hsla) {
    match state {
        PullRequestState::Merged => (IconName::GitMerge, "Merged", cx.theme().info),
        PullRequestState::Closed => (IconName::GitPullRequestClosed, "Closed", cx.theme().danger),
        PullRequestState::Open => (IconName::GitPullRequest, "Open", cx.theme().success),
    }
}

pub(super) fn checks_words(state: CheckRollupState) -> &'static str {
    match state {
        CheckRollupState::Success => "Checks passed",
        CheckRollupState::Pending => "Checks are running",
        CheckRollupState::Failure | CheckRollupState::Error => "Checks failed",
        CheckRollupState::Absent => "Checks finished",
    }
}

/// The overall result with its icon.
pub(super) fn rollup(
    pipelines: &LoadState<std::sync::Arc<PipelinesSnapshot>>,
    cx: &App,
) -> (Icon, String) {
    let (icon, color, label) = match pipelines {
        LoadState::Ready(snapshot) => {
            let (icon, color, _) = rollup_parts(snapshot.rollup.state, cx);
            (icon, color, snapshot.rollup.label.clone())
        }
        LoadState::Loading | LoadState::Idle => (
            IconName::LoaderCircle,
            cx.theme().muted_foreground,
            "Loading checks".into(),
        ),
        LoadState::Error(_) => (
            IconName::CircleAlert,
            cx.theme().danger,
            "Checks did not load".into(),
        ),
    };
    (Icon::new(icon).xsmall().text_color(color), label)
}
