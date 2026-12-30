//! Pipelines tab: runs on the left, the selected run's jobs on the right.

use std::sync::Arc;

use chrono::Utc;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::Button,
    h_flex,
    resizable::{h_resizable, resizable_panel},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px, uniform_list,
};
use reviewdesk_core::{
    Job, JobState, Pipeline, PipelineKind, PipelinesSnapshot, RerunAction, aggregate_pipeline_state,
};

use crate::app::ReviewDesk;
use crate::messages::{age, duration};
use crate::review_session::{Intent, LoadState, SessionView};
use crate::ui::check_rollup::{can_rerun, can_rerun_all, job_icon, job_words, rollup};
use crate::ui::common::{
    Desk, act, empty, failed, header_bar, hovered, list_row, loading, muted, scrolling, send,
};

/// Wider, and the result is too far from the name to read across.
const MAX_WIDTH: Pixels = px(880.);

pub(super) fn render_pipelines_tab(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    let snapshot = match &view.pipelines {
        LoadState::Idle | LoadState::Loading => return loading("Loading pipelines…", cx),
        LoadState::Error(error) => {
            return failed(
                "Could not load pipelines",
                error,
                send(&entity, || Intent::Refresh),
                cx,
            );
        }
        LoadState::Ready(snapshot) => snapshot.clone(),
    };
    let selected = desk
        .pipelines_cursor
        .resolve(snapshot.pipelines.len(), |ix| {
            snapshot.pipelines[ix].id.clone()
        });
    let Some(selected) = selected else {
        return empty(
            "No checks",
            "GitHub has no checks for the latest commit.",
            cx,
        )
        .into_any_element();
    };
    let (icon, label) = rollup(&view.pipelines, cx);
    let roomy = window.viewport_size().width >= px(1100.);
    v_flex()
        .size_full()
        .min_h_0()
        .child(
            header_bar(cx)
                .child(icon)
                .child(div().text_sm().child(label)),
        )
        .child(
            div().flex_1().min_h_0().w_full().child(
                h_resizable("pipelines-split")
                    .child(
                        resizable_panel()
                            .size(if roomy { px(260.) } else { px(200.) })
                            .size_range(px(200.)..px(380.))
                            .child(render_runs(desk, &snapshot, selected, &entity)),
                    )
                    .child(resizable_panel().child(render_jobs(
                        desk,
                        &snapshot,
                        selected,
                        view.rerunning.clone(),
                        &entity,
                        cx,
                    ))),
            ),
        )
        .into_any_element()
}

fn render_runs(
    desk: &ReviewDesk,
    snapshot: &Arc<PipelinesSnapshot>,
    selected: usize,
    entity: &Desk,
) -> impl IntoElement + use<> {
    let (snapshot, entity) = (snapshot.clone(), entity.clone());
    let rows = uniform_list("runs", snapshot.pipelines.len(), move |range, _, cx| {
        range
            .map(|ix| {
                let pipeline = &snapshot.pipelines[ix];
                let is_selected = ix == selected;
                let (id, hover) = (pipeline.id.clone(), hovered(cx));
                list_row(is_selected, cx)
                    .id(ix)
                    .h(px(48.))
                    .px_3()
                    .cursor_pointer()
                    .when(!is_selected, |row| row.hover(move |row| row.bg(hover)))
                    .on_click(act(&entity, move |desk, _, cx| {
                        desk.pipelines_cursor.set(ix, id.clone());
                        cx.notify();
                    }))
                    .child(
                        h_flex()
                            .size_full()
                            .gap_2()
                            .items_center()
                            .child(job_icon(aggregate_pipeline_state(&pipeline.jobs), cx))
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w_0()
                                    .child(div().text_sm().truncate().child(title(pipeline)))
                                    .child(muted(kind(pipeline.kind), cx).truncate()),
                            )
                            .child(muted(age(pipeline.created_at), cx).flex_none()),
                    )
                    .into_any_element()
            })
            .collect()
    })
    .size_full()
    .track_scroll(&desk.pipelines_scroll);
    v_flex()
        .size_full()
        .min_h_0()
        .child(scrolling(rows, &desk.pipelines_scroll))
}

fn render_jobs(
    desk: &ReviewDesk,
    snapshot: &Arc<PipelinesSnapshot>,
    selected: usize,
    rerunning: Option<SharedString>,
    entity: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    let pipeline = &snapshot.pipelines[selected];
    let state = aggregate_pipeline_state(&pipeline.jobs);
    let running = pipeline.jobs.iter();
    let running = running.filter(|job| job.state == JobState::Pending).count();
    let result = match (state, running) {
        (JobState::Pending, _) | (_, 0) => job_words(state).to_string(),
        (_, count) => format!("{}, {count} still running", job_words(state)),
    };
    let header = h_flex()
        .size_full()
        .max_w(MAX_WIDTH)
        .gap_2()
        .items_center()
        .child(job_icon(state, cx))
        .child(
            div()
                .min_w_0()
                .truncate()
                .text_sm()
                .font_medium()
                .child(title(pipeline)),
        )
        .child(
            muted(
                format!("{result}, started {}", age(pipeline.created_at)),
                cx,
            )
            .flex_none(),
        )
        .child(div().flex_1())
        .children(
            can_rerun_all(pipeline)
                .then(|| rerun_button(&pipeline.id, "Re-run all", rerunning.is_some(), entity)),
        );
    // Room for the reason under a name, even while no job has one. The rows
    // must not move when one fails or runs again.
    let height = px(44.);
    let (shown, entity) = (snapshot.clone(), entity.clone());
    let jobs = uniform_list("jobs", pipeline.jobs.len(), move |range, _, cx| {
        let run = &shown.pipelines[selected];
        let jobs = &run.jobs;
        let whole_run = rerunning.as_deref() == Some(run.id.as_str());
        range
            .map(|ix| {
                let job = &jobs[ix];
                let asked = whole_run || rerunning.as_deref() == Some(job.id.as_str());
                render_job(job, height, asked, rerunning.is_some(), &entity, cx)
            })
            .collect()
    })
    .size_full()
    .track_scroll(&desk.jobs_scroll);
    v_flex()
        .size_full()
        .min_h_0()
        .child(header_bar(cx).child(header))
        .child(scrolling(jobs, &desk.jobs_scroll))
}

/// Why a job failed, when GitHub says.
fn failure(job: &Job) -> Option<&String> {
    let failed = matches!(job.state, JobState::Failure | JobState::Error);
    job.summary.as_ref().filter(|_| failed)
}

/// `asked` is whether GitHub is being asked to run this job again, and `busy`
/// whether it is asked to run any.
fn render_job(
    job: &Job,
    height: Pixels,
    asked: bool,
    busy: bool,
    entity: &Desk,
    cx: &App,
) -> AnyElement {
    let failed = matches!(job.state, JobState::Failure | JobState::Error);
    // GitHub has the request and has not said that the job runs.
    let starting =
        asked && job.state == JobState::Pending && matches!(job.rerun, RerunAction::Allowed(_));
    let took = match (job.state, job.started_at, job.completed_at) {
        (JobState::Skipped, ..) | (_, None, _) => String::new(),
        (JobState::Pending, Some(from), _) => duration(from, Utc::now()),
        (_, Some(from), to) => to.map_or_else(String::new, |to| duration(from, to)),
    };
    let summary = failure(job).map(|summary| {
        let full = SharedString::from(summary.clone());
        muted(full.clone(), cx)
            .id("summary")
            .truncate()
            // Shorter ones are never cut off.
            .when(full.chars().count() > 60, |summary| {
                summary.tooltip(move |window, cx| Tooltip::new(full.clone()).build(window, cx))
            })
    });
    let group = SharedString::from(format!("job-{}", job.id));
    list_row(false, cx)
        // The lines between the rows end where the rows do.
        .max_w(MAX_WIDTH + px(32.))
        .id(group.clone())
        .group(group.clone())
        .h(height)
        .px_4()
        .child(
            h_flex()
                .size_full()
                .max_w(MAX_WIDTH)
                .gap_2()
                .items_center()
                .child(job_icon(job.state, cx))
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .items_start()
                        .child(
                            h_flex()
                                .max_w_full()
                                .gap_3()
                                .child(
                                    h_flex()
                                        .id("name")
                                        .min_w_0()
                                        .gap_2()
                                        .items_center()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .truncate()
                                                .text_sm()
                                                .child(job.name.clone()),
                                        )
                                        .when_some(job.web_url.clone(), |name, url| {
                                            name.cursor_pointer()
                                                .hover(|name| name.underline())
                                                .tooltip(|window, cx| {
                                                    Tooltip::new("Open the log in your browser")
                                                        .build(window, cx)
                                                })
                                                .on_click(act(entity, move |desk, _, cx| {
                                                    desk.browse(&url, cx)
                                                }))
                                                .child(
                                                    Icon::new(IconName::ExternalLink)
                                                        .xsmall()
                                                        .flex_none()
                                                        .text_color(cx.theme().muted_foreground),
                                                )
                                        }),
                                )
                                .when(job.required, |row| {
                                    row.child(muted("Required", cx).flex_none())
                                }),
                        )
                        .children(summary.map(|summary| div().w_full().child(summary))),
                )
                .child(
                    muted(job_words(job.state), cx)
                        .flex_none()
                        .w(px(84.))
                        .text_right(),
                )
                .child(muted(took, cx).flex_none().w(px(56.)).text_right())
                .child(
                    h_flex()
                        .flex_none()
                        .w(px(84.))
                        .justify_end()
                        // Running a job again matters most when it failed.
                        .when(!failed && !starting, |place| {
                            place
                                .opacity(0.)
                                .group_hover(group, |place| place.opacity(1.))
                        })
                        .children(if starting {
                            Some(rerun_button(&job.id, "Re-running", true, entity))
                        } else {
                            can_rerun(job.state, &job.rerun).then(|| {
                                let button = rerun_button(&job.id, "Re-run", busy, entity);
                                button.tab_stop(failed)
                            })
                        }),
                ),
        )
        .into_any_element()
}

fn rerun_button(target_id: &str, label: &'static str, busy: bool, entity: &Desk) -> Button {
    let id = target_id.to_string();
    Button::new(SharedString::from(format!("rerun-{target_id}")))
        .outline()
        .xsmall()
        .label(label)
        .disabled(busy)
        .on_click({
            let rerun = send(entity, move || Intent::Rerun {
                target_id: id.clone(),
            });
            move |event, window, cx| {
                cx.stop_propagation();
                rerun(event, window, cx);
            }
        })
}

fn title(pipeline: &Pipeline) -> String {
    format!("{} {}", pipeline.name, pipeline.run_label)
        .trim()
        .to_string()
}

fn kind(kind: PipelineKind) -> &'static str {
    match kind {
        PipelineKind::WorkflowRun => "Workflow",
        PipelineKind::CheckSuite => "Check suite",
        PipelineKind::StatusContext => "Commit status",
    }
}
