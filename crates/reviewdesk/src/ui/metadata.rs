//! Metadata panel: checks, merging, people, labels, and branches.
//!
//! Everything the panel can change is also in the command palette, through
//! [`metadata_choices`].

use std::cell::OnceCell;
use std::collections::BTreeSet;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, Div, Hsla, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{
    CheckRollup, CheckRollupState, MergeMethod, MergeableState, PullRequestDetail,
    PullRequestLabel, PullRequestState, ReviewDecision, Reviewer, ReviewerStatus,
};

use crate::app::ReviewDesk;
use crate::messages::{repo_and_number, sentence, short_repo};
use crate::metadata_write::{MetadataWrite, merge_words};
use crate::review_session::{Intent, LoadState, Notice, NoticeKind, ReviewTab, SessionView, Undo};
use crate::ui::check_rollup::rollup;
use crate::ui::common::{
    Desk, act, after_a_moment, avatar, copies_branch, header_bar, hovered, label_color, label_dot,
    label_pill, label_pill_with, muted, remove_button, section_title, send,
};
use crate::ui::files::shortened;
use crate::ui::picker::{Choice, FreeText, Lead, confirm_with, open_growing_picker, open_toggles};

pub(crate) const METADATA_WIDTH: Pixels = px(300.);

const MERGE_METHODS: [MergeMethod; 3] =
    [MergeMethod::Squash, MergeMethod::Merge, MergeMethod::Rebase];

fn write(write: MetadataWrite) -> Intent {
    Intent::MetadataWrite(write)
}

/// `hold_removals` hides the controls on an entry.
pub(super) fn render_metadata_panel(
    view: &SessionView,
    hold_removals: bool,
    cx: &mut Context<ReviewDesk>,
) -> Div {
    let desk = cx.entity().downgrade();
    let body = match view.ready_detail() {
        Some(detail) => render_body(view, detail, hold_removals, &desk, cx),
        None => after_a_moment("metadata-loading", muted("Loading…", cx).p_4()),
    };
    v_flex()
        .when(hold_removals, |panel| {
            panel.on_mouse_move(cx.listener(|desk, _, _, cx| {
                desk.hold_removals = false;
                cx.notify();
            }))
        })
        .w(METADATA_WIDTH)
        .h_full()
        .min_h_0()
        .flex_none()
        .border_l_1()
        .border_color(cx.theme().border)
        .child(header_bar(cx).child(div().flex_1().text_sm().font_medium().child("Metadata")))
        .child(
            div()
                .id("metadata-body")
                .flex_1()
                .min_h_0()
                .w_full()
                .overflow_y_scroll()
                .child(body),
        )
}

fn render_body(
    view: &SessionView,
    detail: &PullRequestDetail,
    hold_removals: bool,
    desk: &Desk,
    cx: &App,
) -> AnyElement {
    let can = &detail.write_capabilities;
    let open = detail.state == PullRequestState::Open;
    let reviewers: Vec<_> = detail
        .reviewers
        .iter()
        .map(|reviewer| {
            let is_viewer = view.viewer_login.as_ref() == Some(&reviewer.login);
            render_reviewer(
                reviewer,
                open,
                can.reviewers && open,
                hold_removals,
                is_viewer,
                desk,
                cx,
            )
        })
        .collect();
    let assignees: Vec<_> = detail
        .assignees
        .iter()
        .map(|assignee| {
            let login = &assignee.login;
            let next = MetadataWrite::SetAssignees(toggled(assignees(detail), login));
            person_row("assignee", login, cx)
                .when(can.assignees && !hold_removals, |row| {
                    row.child(remove_control("assignee", login, next, desk, cx))
                })
                .into_any_element()
        })
        .collect();
    // In the order the lists use.
    let mut labels: Vec<_> = detail.labels.iter().collect();
    labels.sort_by_key(|label| label.name.to_lowercase());
    let labels: Vec<_> = labels
        .into_iter()
        .map(|label| {
            let next = MetadataWrite::SetLabels(toggled(label_names(detail), &label.name));
            let dot = label_dot(label_color(&label.color), cx);
            if !can.labels || hold_removals {
                return label_pill(label, cx);
            }
            // The control takes the place of the dot, so the name stays readable.
            let group = row_group("label", &label.name);
            let lead = h_flex()
                .relative()
                .flex_none()
                .child(dot.group_hover(group.clone(), |dot| dot.opacity(0.)))
                .child(
                    h_flex()
                        .absolute()
                        .top(px(-6.5))
                        .left(px(-6.5))
                        .size(px(20.))
                        .justify_center()
                        .child(remove_control("label", &label.name, next, desk, cx)),
                );
            label_pill_with(label, lead, cx).group(group)
        })
        .collect();
    let has_labels = !labels.is_empty();
    let web_url = detail.web_url.clone();

    v_flex()
        .w_full()
        .p_4()
        .gap_5()
        .child(render_checks(view, desk, cx))
        .child(render_merging(view, detail, desk, cx))
        .child(section(
            "Reviewers",
            (can.reviewers && open).then_some(("Request a review", open_reviewers as Open)),
            or_none(reviewers, cx),
            desk,
            cx,
        ))
        .child(section(
            "Assignees",
            can.assignees
                .then_some(("Assign someone", open_assignees as Open)),
            or_none(assignees, cx),
            desk,
            cx,
        ))
        .child(section(
            "Labels",
            can.labels
                .then_some(("Add or remove labels", open_labels as Open)),
            if has_labels {
                vec![
                    h_flex()
                        .w_full()
                        .flex_wrap()
                        .gap_2()
                        .children(labels)
                        .into_any_element(),
                ]
            } else {
                vec![muted("None", cx).into_any_element()]
            },
            desk,
            cx,
        ))
        .child(section(
            "Branches",
            None,
            vec![
                branch("From", &detail.head_ref, px(214.), desk, cx).into_any_element(),
                branch("Into", &detail.base_ref, px(170.), desk, cx)
                    .when(can.base_ref && open, |row| {
                        row.child(
                            Button::new("change-base")
                                .ghost()
                                .xsmall()
                                .label("Change")
                                .tooltip("Change the base branch")
                                .on_click(act(desk, open_base)),
                        )
                    })
                    .into_any_element(),
            ],
            desk,
            cx,
        ))
        .child(
            h_flex().child(
                Button::new("open-on-github")
                    .outline()
                    .small()
                    .icon(IconName::ExternalLink)
                    .label("Open on GitHub")
                    .on_click(act(desk, move |desk, _, cx| desk.browse(&web_url, cx))),
            ),
        )
        .into_any_element()
}

fn row_group(what: &str, name: &str) -> SharedString {
    format!("metadata-{what}-{name}").into()
}

fn person_row(what: &str, login: &str, cx: &App) -> Div {
    h_flex()
        .group(row_group(what, login))
        .w_full()
        .h(px(26.))
        .pr_1()
        .gap_2()
        .items_center()
        .text_color(cx.theme().foreground)
        .child(avatar(login, px(18.)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(login.to_string()),
        )
}

/// Removes one entry. It shows on hover, and ignores the second half of a
/// double click, which would land on the entry that moved up.
fn remove_control(
    what: &str,
    name: &str,
    next: MetadataWrite,
    desk: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    let desk = desk.clone();
    div()
        .flex_none()
        .rounded_md()
        .bg(cx.theme().background)
        .opacity(0.)
        .group_hover(row_group(what, name), |el| el.opacity(1.))
        .child(
            remove_button(format!("remove-{what}-{name}"), format!("Remove {name}"))
                // The picker does the same from the keyboard.
                .tab_stop(false)
                .on_click(move |event, _, cx| {
                    if event.click_count() > 1 {
                        return;
                    }
                    let next = next.clone();
                    desk.update(cx, |desk, cx| {
                        desk.hold_removals = true;
                        desk.dispatch(write(next), cx);
                    })
                    .ok();
                }),
        )
}

fn reviewer_status(status: ReviewerStatus, cx: &App) -> (IconName, Hsla, &'static str) {
    let theme = cx.theme();
    match status {
        ReviewerStatus::Waiting => (IconName::Clock, theme.warning, "Has not reviewed yet"),
        ReviewerStatus::Approved => (IconName::UserCheck, theme.success, "Approved"),
        ReviewerStatus::ChangesRequested => (IconName::UserX, theme.danger, "Requested changes"),
        ReviewerStatus::Commented => (IconName::MessageSquare, theme.muted_foreground, "Commented"),
        ReviewerStatus::Dismissed => (
            IconName::Minus,
            theme.muted_foreground,
            "Review was dismissed",
        ),
    }
}

/// GitHub can only withdraw a request nobody answered, and only ask again
/// once somebody did.
fn render_reviewer(
    reviewer: &Reviewer,
    open: bool,
    editable: bool,
    hold_removals: bool,
    is_viewer: bool,
    desk: &Desk,
    cx: &App,
) -> AnyElement {
    let login = reviewer.login.clone();
    let waiting = reviewer.status == ReviewerStatus::Waiting;
    let (icon, color, words) = reviewer_status(reviewer.status, cx);
    // Nobody waits for a review once it is merged or closed.
    let color = if waiting && !open {
        cx.theme().muted_foreground
    } else {
        color
    };
    person_row("reviewer", &login, cx)
        .when(editable && waiting && !hold_removals, |row| {
            let remove = MetadataWrite::RemoveReviewer(login.clone());
            row.child(remove_control("reviewer", &login, remove, desk, cx))
        })
        .when(
            editable && !waiting && !is_viewer && !hold_removals,
            |row| {
                let login = login.clone();
                row.child(
                    Button::new(SharedString::from(format!("ask-again-{login}")))
                        .ghost()
                        .xsmall()
                        .label("Ask again")
                        .tooltip(format!("Ask {login} to review again"))
                        .on_click(send(desk, move || {
                            write(MetadataWrite::RerequestReviewer(login.clone()))
                        })),
                )
            },
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "review-status-{}",
                    reviewer.login
                )))
                .flex_none()
                .tooltip(move |window, cx| Tooltip::new(words).build(window, cx))
                .child(Icon::new(icon).xsmall().text_color(color)),
        )
        .into_any_element()
}

type Open = fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>);

fn section(
    title: &'static str,
    edit: Option<(&'static str, Open)>,
    rows: Vec<AnyElement>,
    desk: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    v_flex()
        .w_full()
        .gap_1()
        .child(
            h_flex()
                .w_full()
                .h(px(22.))
                .items_center()
                .child(section_title(title, cx).flex_1())
                .children(edit.map(|(hint, open)| {
                    Button::new(title)
                        .ghost()
                        .xsmall()
                        .label("Edit")
                        .tooltip(hint)
                        .on_click(act(desk, open))
                })),
        )
        .children(rows)
}

fn or_none(rows: Vec<AnyElement>, cx: &App) -> Vec<AnyElement> {
    if rows.is_empty() {
        vec![muted("None", cx).into_any_element()]
    } else {
        rows
    }
}

/// `room` is what the other things on the row leave.
fn branch(label: &'static str, name: &str, room: Pixels, desk: &Desk, cx: &App) -> Div {
    let name = if name.is_empty() { "Unknown" } else { name };
    h_flex()
        .w_full()
        .h(px(22.))
        .items_center()
        .gap_2()
        .child(muted(label, cx).flex_none().w(px(32.)))
        // Branches of one person start the same.
        .child(h_flex().flex_1().min_w_0().child(copies_branch(
            name,
            div().id(label).text_sm().child(shortened(name, room)),
            desk,
        )))
}

fn render_checks(view: &SessionView, desk: &Desk, cx: &App) -> impl IntoElement + use<> {
    let (icon, label) = rollup(&view.pipelines, cx);
    let has_checks = !matches!(
        &view.pipelines,
        LoadState::Ready(snapshot) if snapshot.pipelines.is_empty()
    );
    let hover = hovered(cx);
    v_flex()
        .w_full()
        .gap_1()
        .child(section_title("Checks", cx))
        .child(
            h_flex()
                .id("metadata-checks")
                .min_h(px(28.))
                .mx(px(-8.))
                .pl_2()
                // Ends where the text of the buttons does.
                .pr(px(12.))
                .gap_2()
                .items_center()
                .rounded_md()
                .child(first_line(icon).self_start().mt(px(4.)))
                .child(div().flex_1().min_w_0().py(px(4.)).text_sm().child(label))
                .when(has_checks, |row| {
                    row.cursor_pointer()
                        .hover(move |row| row.bg(hover))
                        .on_click(send(desk, || Intent::SetReviewTab(ReviewTab::Pipelines)))
                        .child(
                            Icon::new(IconName::ChevronRight)
                                .xsmall()
                                .text_color(cx.theme().muted_foreground),
                        )
                }),
        )
}

/// An icon beside the first line of the text next to it.
fn first_line(icon: impl IntoElement) -> Div {
    h_flex().flex_none().h(px(20.)).items_center().child(icon)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Ready,
    /// It can merge, but something should give pause.
    Caution,
    /// Checks, reviews, or GitHub still have to finish.
    Waiting,
    /// Somebody has to act first.
    Blocked,
    /// It is merged or closed.
    Over,
}

/// Everything that keeps GitHub from merging, as far as it tells.
fn blockers(detail: &PullRequestDetail, who: &str, checks: Option<&CheckRollup>) -> Vec<String> {
    let review = match detail.review_decision {
        ReviewDecision::ChangesRequested => Some(format!("{who} requested changes")),
        ReviewDecision::ReviewRequired => Some("nobody has approved it yet".into()),
        ReviewDecision::Approved | ReviewDecision::Unknown => None,
    };
    let checks = checks.filter(|checks| {
        !matches!(
            checks.state,
            CheckRollupState::Success | CheckRollupState::Absent
        )
    });
    // The label starts a sentence elsewhere.
    let checks = checks.map(|checks| {
        // What comes after the comma is in the line above.
        let label = checks.label.split(',').next().unwrap_or_default();
        let (first, rest) = label.split_at(1);
        first.to_lowercase() + rest
    });
    review.into_iter().chain(checks).collect()
}

/// Where merging stands, and why.
fn merge_status(view: &SessionView, detail: &PullRequestDetail) -> (Standing, String) {
    use Standing::{Blocked, Caution, Over, Ready, Waiting};
    let checks = match &view.pipelines {
        LoadState::Ready(snapshot) => Some(&snapshot.rollup),
        _ => None,
    };
    let who: Vec<_> = detail
        .reviewers
        .iter()
        .filter(|reviewer| reviewer.status == ReviewerStatus::ChangesRequested)
        .map(|reviewer| reviewer.login.as_str())
        .collect();
    let who = if who.is_empty() {
        // They were asked again, or left.
        "An earlier review".to_string()
    } else {
        who.join(" and ")
    };
    let base = &detail.base_ref;
    match (detail.state, detail.mergeable, detail.review_decision) {
        (PullRequestState::Merged, ..) => (Over, format!("Merged into {base}.")),
        (PullRequestState::Closed, ..) => (Over, "Closed without merging.".into()),
        _ if detail.is_draft && detail.auto_merge.is_some() => {
            (Waiting, "It is still a draft. Mark it ready first.".into())
        }
        (_, MergeableState::Conflicting, _) if detail.is_draft => (
            Blocked,
            format!("This is a draft, and it conflicts with {base}."),
        ),
        _ if detail.is_draft => (Waiting, "Drafts cannot merge. Mark it ready first.".into()),
        (_, MergeableState::Conflicting, _) => (
            Blocked,
            format!("Conflicts with {base}. It can merge once they are resolved."),
        ),
        (_, MergeableState::Unknown, _) => (
            Waiting,
            "GitHub is still checking whether it can merge.".into(),
        ),
        (_, MergeableState::Blocked, decision) => {
            let failed = checks.is_some_and(|checks| {
                matches!(
                    checks.state,
                    CheckRollupState::Failure | CheckRollupState::Error
                )
            });
            let standing = if failed || decision == ReviewDecision::ChangesRequested {
                Blocked
            } else {
                Waiting
            };
            let reasons = blockers(detail, &who, checks).join(", and ");
            let words = match decision {
                _ if reasons.is_empty() => "A branch rule is blocking it.".into(),
                // Starts with a login, which keeps its case.
                ReviewDecision::ChangesRequested => format!("{reasons}."),
                _ => format!("{}.", sentence(&reasons)),
            };
            (standing, words)
        }
        (_, MergeableState::Mergeable, ReviewDecision::ReviewRequired) => (
            Caution,
            "You can merge it, but nobody has approved it yet.".into(),
        ),
        (_, MergeableState::Mergeable, ReviewDecision::ChangesRequested) => (
            Caution,
            format!("You can merge it, but {who} requested changes."),
        ),
        (_, MergeableState::Mergeable, _) => (Ready, format!("Ready to merge into {base}.")),
    }
}

fn method_label(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Squash => "Squash and merge",
        MergeMethod::Merge => "Create a merge commit",
        MergeMethod::Rebase => "Rebase and merge",
    }
}

fn render_merging(
    view: &SessionView,
    detail: &PullRequestDetail,
    desk: &Desk,
    cx: &App,
) -> impl IntoElement + use<> {
    let can = &detail.write_capabilities;
    let open = detail.state == PullRequestState::Open;
    let (standing, status) = merge_status(view, detail);
    let can_merge = matches!(standing, Standing::Ready | Standing::Caution);
    let theme = cx.theme();
    let sign = match standing {
        Standing::Ready => Some((IconName::CircleCheck, theme.success)),
        Standing::Caution => Some((IconName::TriangleAlert, theme.warning)),
        Standing::Waiting => Some((IconName::Clock, theme.muted_foreground)),
        Standing::Blocked => Some((IconName::TriangleAlert, theme.danger)),
        Standing::Over => None,
    };
    let menu =
        |button: Button,
         suffix: &'static str,
         run: fn(&mut ReviewDesk, MergeMethod, &mut Window, &mut Context<ReviewDesk>)| {
            let desk = desk.clone();
            button.dropdown_menu(move |mut menu, _, _| {
                for method in MERGE_METHODS {
                    let label = format!("{}{suffix}", method_label(method));
                    menu = menu.item(
                        PopupMenuItem::new(label).on_click(act(&desk, move |desk, window, cx| {
                            run(desk, method, window, cx)
                        })),
                    );
                }
                menu
            })
        };
    v_flex()
        .w_full()
        .gap_2()
        .child(
            h_flex()
                .w_full()
                .h(px(22.))
                .items_center()
                .child(section_title("Merging", cx).flex_1())
                // Away from Merge, so one is never clicked for the other.
                .when(open && can.draft_ready && !detail.is_draft, |row| {
                    row.child(
                        Button::new("convert-to-draft")
                            .ghost()
                            .xsmall()
                            .label(draft_label(detail))
                            .disabled(view.merging)
                            .on_click(send(desk, || write(MetadataWrite::SetDraft(true)))),
                    )
                }),
        )
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .items_start()
                .children(
                    sign.map(|(icon, color)| {
                        first_line(Icon::new(icon).xsmall().text_color(color))
                    }),
                )
                .child(div().flex_1().min_w_0().text_sm().child(status)),
        )
        .when(open && can.merge && can_merge, |body| {
            body.child(
                h_flex().child(menu(
                    Button::new("merge")
                        // The next step once the review is over.
                        .map(|button| {
                            if review_is_over(view, detail) {
                                button.primary()
                            } else {
                                button.outline()
                            }
                        })
                        .small()
                        .label(if view.merging { "Merging…" } else { "Merge" })
                        .loading(view.merging)
                        .dropdown_caret(true),
                    "…",
                    confirm_merge,
                )),
            )
        })
        .when_some(detail.auto_merge.filter(|_| open), |body, method| {
            let when = if detail.is_draft {
                "once it is no longer a draft and checks pass"
            } else {
                "when ready"
            };
            let words = format!("Will {} {when}.", merge_words(method));
            body.child(
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .child(div().flex_1().min_w_0().text_sm().child(words))
                    .when(can.auto_merge, |row| {
                        row.child(
                            Button::new("auto-merge-off")
                                .ghost()
                                .xsmall()
                                .label("Turn off")
                                .on_click(send(desk, || write(auto_merge_off()))),
                        )
                    }),
            )
        })
        .when(can_merge_later(detail, standing), |body| {
            body.child(
                h_flex().child(menu(
                    Button::new("auto-merge-on")
                        .outline()
                        .small()
                        .label("Merge when ready")
                        .tooltip("Merges once checks and reviews pass")
                        .dropdown_caret(true),
                    WHEN_READY,
                    confirm_auto_merge,
                )),
            )
        })
        .when(open && can.draft_ready && detail.is_draft, |body| {
            body.child(
                h_flex().child(
                    Button::new("mark-ready")
                        .outline()
                        .small()
                        .label(draft_label(detail))
                        .on_click(send(desk, || write(MetadataWrite::SetDraft(false)))),
                ),
            )
        })
}

/// What the names of merge methods end in when they do not merge at once.
const WHEN_READY: &str = " when ready";

/// Whether a merge can wait for checks and reviews. Waiting does not clear a
/// conflict.
fn can_merge_later(detail: &PullRequestDetail, standing: Standing) -> bool {
    detail.state == PullRequestState::Open
        && detail.write_capabilities.auto_merge
        && !detail.is_draft
        && detail.auto_merge.is_none()
        && detail.mergeable != MergeableState::Conflicting
        && !matches!(standing, Standing::Ready | Standing::Caution)
}

fn draft_label(detail: &PullRequestDetail) -> &'static str {
    if detail.is_draft {
        "Mark as ready for review"
    } else {
        "Convert to draft"
    }
}

fn auto_merge_on(method: MergeMethod) -> MetadataWrite {
    MetadataWrite::SetAutoMerge {
        enabled: true,
        method,
    }
}

/// Whether nothing is left for the reviewer but to merge.
pub(super) fn review_is_over(view: &SessionView, detail: &PullRequestDetail) -> bool {
    detail.review_decision == ReviewDecision::Approved
        && detail.write_capabilities.merge
        && view.draft_count == 0
        && matches!(merge_status(view, detail).0, Standing::Ready)
}

fn auto_merge_off() -> MetadataWrite {
    MetadataWrite::SetAutoMerge {
        enabled: false,
        method: MergeMethod::Squash,
    }
}

fn confirm_merge(
    desk: &mut ReviewDesk,
    method: MergeMethod,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let Some(detail) = desk.view.ready_detail() else {
        return;
    };
    let (standing, status) = merge_status(&desk.view, detail);
    let (variant, caution) = match standing {
        // Red, and Enter cancels.
        Standing::Caution => (ButtonVariant::Danger, format!("{status} ")),
        _ => (ButtonVariant::Primary, String::new()),
    };
    let what = short_repo(detail.id.as_str());
    let drafts = match desk.not_sent(cx) {
        0 => String::new(),
        _ => " Your drafts have not been sent.".into(),
    };
    confirm_with(
        variant,
        format!("Merge {what}?"),
        format!(
            "{caution}“{}” goes into {}.{drafts} You cannot undo it here.",
            detail.title, detail.base_ref
        ),
        method_label(method),
        move |desk, _, cx| desk.dispatch(write(MetadataWrite::Merge(method)), cx),
        |_, _, _| {},
        window,
        cx,
    );
}

fn confirm_auto_merge(
    desk: &mut ReviewDesk,
    method: MergeMethod,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let Some(detail) = desk.view.ready_detail() else {
        return;
    };
    confirm_with(
        ButtonVariant::Primary,
        format!("Merge {} when ready?", short_repo(detail.id.as_str())),
        format!(
            "“{}” goes into {} by itself once the checks and reviews it needs pass. You can \
             turn this off until then.",
            detail.title, detail.base_ref
        ),
        format!("{}{WHEN_READY}", method_label(method)),
        move |desk, _, cx| desk.dispatch(write(auto_merge_on(method)), cx),
        |_, _, _| {},
        window,
        cx,
    );
}

fn assignees(detail: &PullRequestDetail) -> Vec<String> {
    detail.assignees.iter().map(|a| a.login.clone()).collect()
}

fn label_names(detail: &PullRequestDetail) -> Vec<String> {
    detail
        .labels
        .iter()
        .map(|label| label.name.clone())
        .collect()
}

/// `values` without `value`, or with it at the end.
fn toggled(mut values: Vec<String>, value: &str) -> Vec<String> {
    let count = values.len();
    values.retain(|other| other != value);
    if values.len() == count {
        values.push(value.to_string());
    }
    values
}

/// Everyone the cached pull requests mention, except the author of this one
/// when asking for reviews.
fn known_people(desk: &ReviewDesk) -> BTreeSet<String> {
    let cached = desk.session.cached_pull_requests().iter();
    let mut people: BTreeSet<_> = cached.map(|item| item.author_login.clone()).collect();
    people.extend(desk.view.viewer_login.clone());
    if let Some(detail) = desk.view.ready_detail() {
        people.insert(detail.author_login.clone());
        people.extend(assignees(detail));
        people.extend(detail.reviewers.iter().map(|r| r.login.clone()));
    }
    people
}

/// What a person already said about the open pull request.
fn review_note(detail: &PullRequestDetail, login: &str) -> Option<&'static str> {
    let reviewer = detail.reviewers.iter().find(|r| r.login == login)?;
    match reviewer.status {
        ReviewerStatus::Waiting => None,
        ReviewerStatus::Approved => Some("approved, ask again"),
        ReviewerStatus::ChangesRequested => Some("requested changes, ask again"),
        ReviewerStatus::Commented => Some("commented, ask again"),
        ReviewerStatus::Dismissed => Some("dismissed, ask again"),
    }
}

fn open_reviewers(_: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    let set = NameSet {
        placeholder: "Request a review from",
        verb: "Request a review from",
        place: String::new(),
        makes_labels: false,
        known: |desk| {
            let mut people = known_people(desk);
            if let Some(detail) = desk.view.ready_detail() {
                people.remove(&detail.author_login);
            }
            people
        },
        lead: |_, _| Lead::Person,
        // Someone who already answered can be asked again.
        current: |detail| {
            let waiting = detail.reviewers.iter();
            let waiting = waiting.filter(|r| r.status == ReviewerStatus::Waiting);
            waiting.map(|r| r.login.clone()).collect()
        },
        note: review_note,
        toggle: |detail, login| {
            let reviewer = detail.reviewers.iter().find(|r| r.login == login);
            match reviewer.map(|reviewer| reviewer.status) {
                None => MetadataWrite::RequestReviewer(login.into()),
                Some(ReviewerStatus::Waiting) => MetadataWrite::RemoveReviewer(login.into()),
                Some(_) => MetadataWrite::RerequestReviewer(login.into()),
            }
        },
    };
    set.open(window, cx);
}

fn open_assignees(_: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    let set = NameSet {
        placeholder: "Assign to",
        verb: "Assign",
        place: String::new(),
        makes_labels: false,
        known: known_people,
        lead: |_, _| Lead::Person,
        current: assignees,
        note: |_, _| None,
        toggle: |detail, login| MetadataWrite::SetAssignees(toggled(assignees(detail), login)),
    };
    set.open(window, cx);
}

fn open_labels(desk: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    // Labels belong to a repository, so offer only the ones used in this one.
    let Some(repo) = desk.view.selected_id.as_ref().map(repo_and_number) else {
        return;
    };
    let place = format!("in {}", short_repo(repo.0));
    desk.dispatch(Intent::LoadRepositoryLabels, cx);
    let set = NameSet {
        placeholder: "Add or remove a label",
        // GitHub adds a name it does not know to the whole repository.
        verb: "Create label",
        place,
        makes_labels: true,
        known: |desk| {
            let labels = known_labels(desk).map(|label| label.name.clone());
            labels.collect()
        },
        lead: |desk, name| {
            let label = known_labels(desk).find(|label| label.name == name);
            Lead::Label(label.and_then(|label| label_color(&label.color)))
        },
        current: label_names,
        note: |_, _| None,
        toggle: |detail, name| MetadataWrite::SetLabels(toggled(label_names(detail), name)),
    };
    set.open(window, cx);
}

fn known_labels(desk: &ReviewDesk) -> impl Iterator<Item = &PullRequestLabel> {
    let id = desk.view.selected_id.as_ref();
    let repo = id.map(|id| repo_and_number(id).0);
    repo.into_iter()
        .flat_map(|repo| desk.session.labels_of(repo))
}

/// Names that each are or are not on the open pull request.
struct NameSet {
    placeholder: &'static str,
    /// Reads before a typed name that is not known yet.
    verb: &'static str,
    /// Reads after it.
    place: String,
    /// Whether a typed name becomes a new label, which the reviewer should hear about.
    makes_labels: bool,
    known: fn(&ReviewDesk) -> BTreeSet<String>,
    lead: fn(&ReviewDesk, &str) -> Lead,
    current: fn(&PullRequestDetail) -> Vec<String>,
    note: fn(&PullRequestDetail, &str) -> Option<&'static str>,
    toggle: fn(&PullRequestDetail, &str) -> MetadataWrite,
}

impl NameSet {
    fn open(self, window: &mut Window, cx: &mut Context<ReviewDesk>) {
        let toggle = self.toggle;
        let makes_labels = self.makes_labels;
        let flip = move |desk: &mut ReviewDesk, name: &str, cx: &mut Context<ReviewDesk>| {
            if let Some(detail) = desk.view.ready_detail() {
                let next = toggle(detail, name);
                desk.dispatch(write(next), cx);
            }
        };
        // The names in use come first. Rows keep their place while the list is open.
        let first = OnceCell::new();
        let choices = move |desk: &ReviewDesk| {
            let Some(detail) = desk.view.ready_detail() else {
                return Vec::new();
            };
            let current: BTreeSet<_> = (self.current)(detail).into_iter().collect();
            let known = (self.known)(desk);
            let note = |name: &String| (self.note)(detail, name);
            let mut names: Vec<_> = known.union(&current).collect();
            let first: &BTreeSet<String> = first.get_or_init(|| {
                let used = names.iter();
                let used = used.filter(|name| current.contains(**name) || note(name).is_some());
                used.map(|name| (*name).clone()).collect()
            });
            names.sort_by_key(|name| !first.contains(*name));
            let choices = names.into_iter().map(|name| {
                let flipped = name.clone();
                let choice = Choice::new(name.clone(), move |desk, _, cx| flip(desk, &flipped, cx))
                    .lead((self.lead)(desk, name))
                    .checked(current.contains(name));
                match note(name) {
                    Some(note) => choice.detail(note),
                    None => choice,
                }
            });
            choices.collect()
        };
        let place = self.place.clone();
        let free_text = FreeText {
            verb: self.verb,
            place: self.place,
            only_unmatched: !makes_labels,
            run: Rc::new(move |desk, name, _, cx| {
                let before = desk.view.ready_detail().map(|detail| {
                    let labels = MetadataWrite::SetLabels(label_names(detail));
                    (detail.id.clone(), labels)
                });
                flip(desk, &name, cx);
                if makes_labels && let Some((id, write)) = before {
                    let notice = Notice {
                        message: format!("Created the label “{name}” {place}").into(),
                        kind: NoticeKind::Undo(Undo::Metadata { id, write }),
                    };
                    desk.notify(notice, cx);
                }
            }),
        };
        open_toggles(self.placeholder, choices, Some(free_text), window, cx);
    }
}

fn open_base(desk: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    desk.dispatch(Intent::LoadRepositoryBranches, cx);
    let change = |desk: &mut ReviewDesk, base: &str, cx: &mut Context<ReviewDesk>| {
        let Some(detail) = desk.view.ready_detail() else {
            return;
        };
        if base == detail.head_ref {
            desk.hint("A branch cannot merge into itself", cx);
        } else if base != detail.base_ref {
            desk.dispatch(write(MetadataWrite::SetBaseRef(base.into())), cx);
        }
    };
    let choices = move |desk: &ReviewDesk| {
        let (Some(id), Some(detail)) = (&desk.view.selected_id, desk.view.ready_detail()) else {
            return Vec::new();
        };
        let known = desk.session.branches_of(repo_and_number(id).0).iter();
        let known = known.filter(|name| **name != detail.base_ref && **name != detail.head_ref);
        // The one in use comes first.
        let names = std::iter::once(&detail.base_ref).chain(known);
        let choices = names.map(|name| {
            let base = name.clone();
            Choice::new(name.clone(), move |desk, _, cx| change(desk, &base, cx))
                .icon(IconName::GitBranch)
                .checked(*name == detail.base_ref)
        });
        choices.collect()
    };
    let free_text = FreeText {
        verb: "Merge into",
        place: String::new(),
        only_unmatched: false,
        run: Rc::new(move |desk, name, _, cx| change(desk, &name, cx)),
    };
    open_growing_picker("Merge into another branch", choices, free_text, window, cx);
}

/// Other words people type for a command.
fn aliases(words: &'static str) -> impl Iterator<Item = SharedString> {
    words.split(' ').map(SharedString::from)
}

/// What the command palette can change on the open pull request.
pub(super) fn metadata_choices(view: &SessionView) -> Vec<Choice> {
    let Some(detail) = view.ready_detail() else {
        return Vec::new();
    };
    let can = &detail.write_capabilities;
    let mut choices = Vec::new();
    let mut add = |enabled: bool, icon: IconName, choice: Choice| {
        if enabled {
            choices.push(choice.group("This pull request").icon(icon));
        }
    };
    let open = detail.state == PullRequestState::Open;
    let (standing, status) = merge_status(view, detail);
    let blocked = !matches!(standing, Standing::Ready | Standing::Caution);
    add(
        can.reviewers && open,
        IconName::Users,
        Choice::new("Request a review…", open_reviewers)
            .keywords(aliases("add remove reviewer ask")),
    );
    add(
        can.assignees,
        IconName::User,
        Choice::new("Change assignees…", open_assignees).keywords(aliases("add remove assign")),
    );
    add(
        can.labels,
        IconName::Tag,
        Choice::new("Change labels…", open_labels).keywords(aliases("add remove tag")),
    );
    add(
        can.base_ref && open,
        IconName::GitBranch,
        Choice::new("Change the base branch…", open_base),
    );
    let answered = |reviewer: &&Reviewer| reviewer.status != ReviewerStatus::Waiting;
    for reviewer in detail.reviewers.iter().filter(answered) {
        let login = reviewer.login.clone();
        add(
            can.reviewers && open,
            IconName::RefreshCw,
            Choice::new(
                format!("Ask {login} to review again"),
                move |desk, _, cx| {
                    let again = MetadataWrite::RerequestReviewer(login.clone());
                    desk.dispatch(write(again), cx);
                },
            ),
        );
    }
    let next = !detail.is_draft;
    add(
        open && can.draft_ready,
        IconName::GitPullRequestDraft,
        Choice::new(draft_label(detail), move |desk, _, cx| {
            desk.dispatch(write(MetadataWrite::SetDraft(next)), cx);
        }),
    );
    let words = status.clone();
    add(
        open && can.merge && blocked && !can_merge_later(detail, standing),
        IconName::GitMerge,
        Choice::new("Merge is not possible yet", move |desk, _, cx| {
            let (kind, message) = (NoticeKind::Hint, words.clone().into());
            desk.notify(Notice { kind, message }, cx);
        })
        .detail(status),
    );
    for method in MERGE_METHODS {
        add(
            open && can.merge && !blocked,
            IconName::GitMerge,
            Choice::new(
                format!("{}…", method_label(method)),
                move |desk, window, cx| confirm_merge(desk, method, window, cx),
            ),
        );
        add(
            can_merge_later(detail, standing),
            IconName::Clock,
            Choice::new(
                format!("{}{WHEN_READY}", method_label(method)),
                move |desk, window, cx| confirm_auto_merge(desk, method, window, cx),
            ),
        );
    }
    add(
        open && can.auto_merge && detail.auto_merge.is_some(),
        IconName::CircleX,
        Choice::new("Turn off auto-merge", |desk, _, cx| {
            desk.dispatch(write(auto_merge_off()), cx);
        }),
    );
    choices
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn toggling_removes_a_value_or_adds_it_last() {
        let names = || vec!["bug".to_string(), "ui".to_string()];
        assert_eq!(toggled(names(), "bug"), ["ui"]);
        assert_eq!(toggled(names(), "docs"), ["bug", "ui", "docs"]);
    }
}
