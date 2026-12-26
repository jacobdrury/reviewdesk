//! Overview tab: title, description, and CODEOWNERS in one virtualized list.

use chrono::{DateTime, Utc};
use gpui_kit::component::{ActiveTheme as _, StyledExt as _, h_flex, text::TextView, v_flex};
use gpui_kit::{
    AnyElement, App, Context, Div, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px,
};
use reviewdesk_core::{PullRequestDetail, PullRequestState};

use crate::app::ReviewDesk;
use crate::messages::age;
use crate::overview_body::OverviewRow;
use crate::review_session::{Intent, LoadState, SessionView};
use crate::ui::common::{
    Desk, avatar, copies_branch, disclosure, failed, hovered, loading, muted, row_list, send,
};

/// Reading width for prose.
const MAX_WIDTH: f32 = 880.;
const INDENT: f32 = 18.;
/// Height of a short paragraph, used until a row is measured.
const ROW_HEIGHT: f32 = 60.;

pub(super) fn render_overview(
    desk: &mut ReviewDesk,
    view: &SessionView,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    let detail = match &view.detail {
        LoadState::Idle | LoadState::Loading => return render_loading(view, cx),
        LoadState::Error(error) => {
            return failed(
                "Could not load this pull request",
                error,
                send(&entity, || Intent::RetryDetail),
                cx,
            );
        }
        LoadState::Ready(detail) => detail.clone(),
    };
    desk.overview.sync(&detail.id, &view.overview_rows);
    let updated = view.list_item.as_ref().map(|item| item.updated_at);
    let rows = view.overview_rows.clone();
    let last = rows.len().saturating_sub(1);
    v_flex()
        .size_full()
        .min_h_0()
        .child(row_list(
            &desk.overview.state,
            px(ROW_HEIGHT),
            move |ix, _, cx| {
                let Some(row) = rows.get(ix) else {
                    return div().into_any_element();
                };
                div()
                    .w_full()
                    .px_6()
                    .when(ix == last, |el| el.pb_6())
                    .child(
                        div()
                            .w_full()
                            .max_w(px(MAX_WIDTH))
                            .mx_auto()
                            .child(render_row(row, &detail, updated, &entity, cx)),
                    )
                    .into_any_element()
            },
        ))
        .into_any_element()
}

fn render_row(
    row: &OverviewRow,
    detail: &PullRequestDetail,
    updated: Option<DateTime<Utc>>,
    desk: &Desk,
    cx: &App,
) -> AnyElement {
    match row {
        OverviewRow::Header => render_header(detail, updated, desk, cx),
        OverviewRow::NoDescription => muted("No description.", cx).text_sm().into_any_element(),
        OverviewRow::Markdown {
            id,
            text,
            continues_list,
            depth,
        } => div()
            .w_full()
            .pl(px(INDENT * *depth as f32))
            // As far as the items of one list are from each other.
            .map(|el| {
                if *continues_list {
                    el.pt(px(3.))
                } else {
                    el.pt_2()
                }
            })
            .child(
                TextView::markdown(id.clone(), text.clone())
                    .text_sm()
                    .selectable(true)
                    .on_task_toggle({
                        let (desk, text) = (desk.clone(), text.clone());
                        move |event, _, cx| {
                            let intent = Intent::SetTask {
                                text: text.clone(),
                                marker: event.marker_range(),
                                checked: event.checked(),
                            };
                            desk.update(cx, |desk, cx| desk.dispatch(intent, cx)).ok();
                        }
                    }),
            )
            .into_any_element(),
        OverviewRow::Details {
            id,
            summary,
            open,
            depth,
        } => {
            let (id, open) = (*id, *open);
            let hover = hovered(cx);
            h_flex()
                .id(("details", id))
                .w_full()
                .mt_1()
                .ml(px(INDENT * *depth as f32))
                .py_1()
                .gap_1()
                .items_center()
                .rounded_sm()
                .cursor_pointer()
                .hover(move |el| el.bg(hover))
                .on_click(send(desk, move || Intent::ToggleDetails {
                    id,
                    currently_open: open,
                }))
                .child(disclosure(open, cx))
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_sm()
                        .font_medium()
                        .child(summary.clone()),
                )
                .into_any_element()
        }
        OverviewRow::CodeownersHeading => v_flex()
            .w_full()
            .pt_6()
            .pb_1()
            .child(div().text_sm().font_semibold().child("Code owners"))
            .child(muted(
                "Rules in CODEOWNERS that match files in this pull request.",
                cx,
            ))
            .into_any_element(),
        OverviewRow::CodeownersRule(ix) => match detail.codeowners_rules.get(*ix) {
            Some(rule) => {
                let files = match rule.matched_paths.len() {
                    1 => "1 file".to_string(),
                    count => format!("{count} files"),
                };
                h_flex()
                    .w_full()
                    .py_1()
                    .gap_3()
                    .border_b_1()
                    .border_color(cx.theme().border.opacity(0.5))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .font_family(cx.theme().mono_font_family.clone())
                            .child(rule.pattern.clone()),
                    )
                    .child(div().text_sm().child(rule.owners.join(", ")))
                    .child(muted(files, cx))
                    .into_any_element()
            }
            None => div().into_any_element(),
        },
    }
}

fn title(text: &str) -> Div {
    div().text_xl().font_semibold().child(text.to_string())
}

/// Shows what the list knows, in the same place the description will keep it.
fn render_loading(view: &SessionView, cx: &App) -> AnyElement {
    let Some(item) = &view.list_item else {
        return loading("Loading overview…", cx);
    };
    div()
        .size_full()
        .px_6()
        .child(
            v_flex()
                .size_full()
                .max_w(px(MAX_WIDTH))
                .mx_auto()
                .pt_5()
                .gap_2()
                .child(title(&item.title))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(avatar(&item.author_login, px(20.)))
                        .child(
                            div()
                                .text_sm()
                                .font_medium()
                                .child(item.author_login.clone()),
                        ),
                )
                .child(muted(format!("Updated {}", age(item.updated_at)), cx))
                .child(
                    div()
                        .flex_1()
                        .child(loading("Loading the description…", cx)),
                ),
        )
        .into_any_element()
}

fn render_header(
    detail: &PullRequestDetail,
    updated: Option<DateTime<Utc>>,
    desk: &Desk,
    cx: &App,
) -> AnyElement {
    let dates = match (detail.created_at.map(age), updated.map(age)) {
        (Some(opened), Some(updated)) => Some(format!("Opened {opened}, updated {updated}")),
        (Some(opened), None) => Some(format!("Opened {opened}")),
        (None, Some(updated)) => Some(format!("Updated {updated}")),
        (None, None) => None,
    };
    let author = SharedString::from(detail.author_login.clone());
    let into = match detail.state {
        PullRequestState::Open => "into",
        PullRequestState::Merged => "was merged into",
        PullRequestState::Closed => "was closed without merging into",
    };
    v_flex()
        .w_full()
        .pt_5()
        .pb_3()
        .gap_2()
        .child(title(&detail.title))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_center()
                .flex_wrap()
                .child(avatar(&author, px(20.)))
                .child(div().text_sm().font_medium().child(author))
                .child(
                    muted(
                        match detail.state {
                            PullRequestState::Open => "wants to merge",
                            PullRequestState::Merged | PullRequestState::Closed => "opened this.",
                        },
                        cx,
                    )
                    .text_sm(),
                )
                .child(branch("head", &detail.head_ref, desk, cx))
                .child(
                    // On one line, so the branch never wraps alone.
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(muted(into, cx).text_sm())
                        .child(branch("base", &detail.base_ref, desk, cx)),
                ),
        )
        .children(dates.map(|dates| muted(dates, cx)))
        .into_any_element()
}

fn branch(id: &'static str, name: &str, desk: &Desk, cx: &App) -> AnyElement {
    let el = div()
        .id(id)
        .px_1p5()
        .rounded_sm()
        .bg(hovered(cx))
        .text_xs()
        .font_family(cx.theme().mono_font_family.clone())
        .child(name.to_string());
    copies_branch(name, el, desk).into_any_element()
}
