//! The Review button and the popover that submits a review.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, FocusTrapElement as _, Icon, Sizable as _, StyledExt as _,
    WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::Textarea,
    kbd::Kbd,
    popover::Popover,
    v_flex,
};
use gpui_kit::{
    Action, Anchor, AnyElement, App, Context, InteractiveElement as _, IntoElement,
    ParentElement as _, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{CheckRollupState, MergeableState, PullRequestState, ReviewSubmitEvent};

use crate::app::ReviewDesk;
use crate::commands::{
    ChooseApprove, ChooseComment, ChooseRequestChanges, KEY_CONTEXT, StartReview,
};
use crate::composers::ComposerTarget;
use crate::messages::line_words;
use crate::review_session::{LoadState, SessionView};
use crate::review_writeback::ThreadsWrite;
use crate::ui::common::{Desk, act, hovered, muted, selected, send_key};
use crate::ui::metadata::review_is_over;
use crate::ui::picker::Choice;

const VERDICTS: [(ReviewSubmitEvent, &str, &str); 3] = [
    (
        ReviewSubmitEvent::Approve,
        "Approve",
        "The changes look good to you.",
    ),
    (
        ReviewSubmitEvent::Comment,
        "Comment",
        "Send feedback without a verdict.",
    ),
    (
        ReviewSubmitEvent::RequestChanges,
        "Request changes",
        "Something must change before this merges.",
    ),
];

fn verdict_action(event: ReviewSubmitEvent) -> &'static dyn Action {
    match event {
        ReviewSubmitEvent::Approve => &ChooseApprove,
        ReviewSubmitEvent::Comment => &ChooseComment,
        ReviewSubmitEvent::RequestChanges => &ChooseRequestChanges,
    }
}

pub(super) fn render_review_button(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) -> Option<AnyElement> {
    let id = view.selected_id.as_ref()?;
    let Some(detail) = view.ready_detail() else {
        // Holds the place until the pull request loads.
        let button = Button::new("review-open")
            .primary()
            .small()
            .label("Review")
            .min_w(px(88.))
            .disabled(true);
        return Some(button.into_any_element());
    };
    let input = desk
        .composers
        .ensure(id, &ComposerTarget::Summary, "", window, cx);
    let entity = cx.entity().downgrade();
    let content_desk = entity.clone();
    // The summary goes out with the review, so it only needs a mark.
    let added = view.threads_writes.iter();
    let added = added.filter(|write| matches!(write, ThreadsWrite::AddDraft(_)));
    // The file tree counts the same comments.
    let waiting = view.draft_count + added.count() + desk.unsent_paths(cx).len();
    let summary = desk.composer_text(&ComposerTarget::Summary, cx);
    let has_summary = summary.is_some_and(|text| !text.trim().is_empty());
    let is_over = detail.state != PullRequestState::Open || review_is_over(view, detail);
    let button = Popover::new("review")
        .anchor(Anchor::TopRight)
        .trigger(
            Button::new("review-open")
                .map(|button| {
                    if is_over {
                        button.outline()
                    } else {
                        button.primary()
                    }
                })
                .small()
                .label("Review")
                // Room for the count, so the header stays put while the
                // reviewer writes.
                .min_w(px(88.))
                .when(waiting > 0, |button| {
                    button.child(div().text_xs().opacity(0.7).child(waiting.to_string()))
                })
                .when(waiting == 0 && has_summary, |button| {
                    button.child(div().size(px(5.)).rounded_full().bg(cx.theme().warning))
                })
                .tooltip_with_action(
                    match waiting {
                        0 if has_summary => "Review changes, summary not sent".to_string(),
                        0 => "Review changes".into(),
                        1 => "Review changes, 1 comment not sent".into(),
                        count => format!("Review changes, {count} comments not sent"),
                    },
                    &StartReview,
                    Some(KEY_CONTEXT),
                ),
        )
        .open(desk.review_open)
        .track_focus(&gpui_kit::Focusable::focus_handle(input.read(cx), cx))
        .on_open_change(move |open, window, cx| {
            let open = *open;
            entity
                .update(cx, |desk, cx| {
                    if open {
                        desk.open_review(window, cx);
                    } else {
                        desk.review_open = false;
                        cx.notify();
                        // The popover gives focus back to what had it before,
                        // which may be gone by now.
                        let focus = desk.focus.clone();
                        window.on_next_frame(move |window, cx| {
                            if !window.has_focused_input(cx) && !window.has_active_dialog(cx) {
                                window.focus(&focus, cx);
                            }
                        });
                    }
                })
                .ok();
        })
        .content(move |_, window, cx| render_form(&content_desk, window, cx));
    Some(button.into_any_element())
}

fn render_form(entity: &Desk, window: &Window, cx: &App) -> AnyElement {
    let Some(desk) = entity.upgrade() else {
        return div().into_any_element();
    };
    let desk = desk.read(cx);
    let view = &desk.view;
    let Some(input) = view
        .selected_id
        .as_ref()
        .and_then(|id| desk.composers.get(id, &ComposerTarget::Summary))
    else {
        return div().into_any_element();
    };
    let chosen = desk.review_event;
    let summary = input.read(cx).value();
    let blocked = desk.review_blocked(&summary, cx);
    let saving = desk.sends_review || ComposerTarget::Summary.is_saving(&view.threads_writes);
    let hover = hovered(cx);

    let checks = match &view.pipelines {
        LoadState::Ready(snapshot) => snapshot.rollup.state,
        _ => CheckRollupState::Absent,
    };
    let checks = match checks {
        CheckRollupState::Failure | CheckRollupState::Error => Some("Required checks are failing."),
        CheckRollupState::Pending => Some("Checks are still running."),
        CheckRollupState::Success | CheckRollupState::Absent => None,
    };
    let conflicts = view.ready_detail().and_then(|detail| {
        let has_conflicts = detail.mergeable == MergeableState::Conflicting;
        has_conflicts.then(|| format!("Conflicts with {}.", detail.base_ref))
    });
    let warning = conflicts.or(checks.map(str::to_string));
    let approved = view.has_approved();
    let verdicts = VERDICTS.map(|(event, title, detail)| {
        let detail = match event {
            ReviewSubmitEvent::Approve if approved => "You approved this already.",
            _ => detail,
        };
        let barred = view.verdict_barred(event);
        let warning = warning
            .clone()
            .filter(|_| event == ReviewSubmitEvent::Approve);
        let is_chosen = event == chosen;
        h_flex()
            .id(title)
            .when(barred.is_none(), |row| {
                let ring = cx.theme().ring;
                row.tab_index(0)
                    .focus_visible(move |row| row.border_color(ring))
            })
            .border_1()
            .border_color(gpui_kit::transparent_black())
            .w_full()
            .px_2()
            .py_1p5()
            .gap_2()
            .items_center()
            .rounded_md()
            .when(is_chosen, |row| row.bg(selected(cx)))
            .when(barred.is_some(), |row| row.opacity(0.55))
            .when(barred.is_none(), |row| row.cursor_pointer())
            .when(barred.is_none() && !is_chosen, |row| {
                row.hover(move |row| row.bg(hover))
            })
            .on_click(act(entity, move |desk, _, cx| {
                desk.choose_verdict(event, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(14.))
                    .rounded_full()
                    .border_1()
                    .border_color(cx.theme().foreground.opacity(0.6))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(is_chosen, |ring| {
                        ring.child(div().size(px(8.)).rounded_full().bg(cx.theme().foreground))
                    }),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .child(div().text_sm().font_medium().child(title))
                    .child(if let Some(reason) = barred {
                        muted(reason, cx)
                    } else if let Some(warning) = warning {
                        muted(warning, cx).text_color(cx.theme().warning)
                    } else {
                        muted(detail, cx)
                    }),
            )
            .children(Kbd::binding_for_action(
                verdict_action(event),
                Some(KEY_CONTEXT),
                window,
            ))
    });

    let unsent = desk.unsent_comments(cx);
    let unadded = unsent.first().map(|(target, _)| {
        let words = match unsent.len() {
            1 => {
                let what = match target {
                    ComposerTarget::Reply(_) => "reply",
                    ComposerTarget::Edit(_) => "edit",
                    _ => "comment",
                };
                match desk.composer_anchor(target) {
                    Some(anchor) => {
                        let name = anchor.path.rsplit('/').next().unwrap_or_default();
                        let lines = line_words(&anchor);
                        format!("Also sends your open {what} on {name}, {lines}.")
                    }
                    None => format!("Also sends your open {what}."),
                }
            }
            count => format!("Also sends the text in {count} open boxes."),
        };
        let target = target.clone();
        h_flex()
            .w_full()
            .gap_2()
            .items_center()
            .child(
                Icon::new(IconName::TriangleAlert)
                    .xsmall()
                    .text_color(cx.theme().warning),
            )
            .child(div().flex_1().text_sm().child(words))
            .child(
                Button::new("review-show-unsent")
                    .outline()
                    .xsmall()
                    .label("Show")
                    .on_click(act(entity, move |desk, window, cx| {
                        desk.show_composer(&target, window, cx);
                    })),
            )
    });
    let label = match chosen {
        _ if view.is_saving_drafts() => "Saving…",
        ReviewSubmitEvent::Approve => "Approve",
        ReviewSubmitEvent::Comment => "Send comments",
        ReviewSubmitEvent::RequestChanges => "Request changes",
    };

    let conversation = desk.composer_text(&ComposerTarget::Timeline, cx);
    let conversation = conversation.filter(|text| !text.trim().is_empty());
    let has_summary = !summary.trim().is_empty();
    let only_open = !unsent.is_empty() && view.draft_count == 0 && !has_summary;
    let drafts = match (view.draft_count, has_summary) {
        (0, false) => "No draft comments.".to_string(),
        (0, true) => "Sends your summary.".to_string(),
        (1, false) => "Sends 1 draft comment.".to_string(),
        (1, true) => "Sends 1 draft comment and your summary.".to_string(),
        (count, false) => format!("Sends {count} draft comments."),
        (count, true) => format!("Sends {count} draft comments and your summary."),
    };
    v_flex()
        .w(px(400.))
        .gap_3()
        .child(v_flex().gap_0p5().children(verdicts))
        .child(Textarea::new(input).disabled(saving))
        .children(unadded)
        .when(!only_open || blocked.is_some(), |form| {
            form.child(muted(blocked.map_or(drafts, str::to_string), cx))
        })
        .children(conversation.map(|_| {
            muted(
                "The comment in Conversation is separate. Send it from there.",
                cx,
            )
        }))
        .child(
            h_flex()
                .w_full()
                .gap_2()
                .justify_end()
                .when(view.has_pending_review, |row| {
                    row.child(
                        Button::new("review-discard")
                            .ghost()
                            .small()
                            .label("Discard drafts")
                            .disabled(saving)
                            .on_click(act(entity, |desk, window, cx| {
                                desk.confirm_discard_review(window, cx);
                            })),
                    )
                    .child(div().flex_1())
                })
                .child(
                    Button::new("review-submit")
                        .primary()
                        .small()
                        .label(label)
                        .child(send_key())
                        .loading(saving)
                        .disabled(saving || blocked.is_some())
                        .on_click(act(entity, |desk, window, cx| {
                            desk.submit_composer(&ComposerTarget::Summary, window, cx);
                        })),
                ),
        )
        .focus_trap("review-form", &desk.review_focus)
        .into_any_element()
}

/// The verdicts as palette rows. Each opens the popover with it chosen.
pub(super) fn verdict_choices(view: &SessionView) -> Vec<Choice> {
    let is_loaded = view.ready_detail().is_some();
    let verdicts = VERDICTS
        .iter()
        .filter(|(event, ..)| is_loaded && view.verdict_barred(*event).is_none());
    let choices = verdicts.map(|&(event, title, _)| {
        let words = match event {
            ReviewSubmitEvent::Comment => "Submit review as comments…".to_string(),
            _ => format!("{title}…"),
        };
        Choice::new(words, move |desk, window, cx| {
            desk.open_review(window, cx);
            desk.choose_verdict(event, cx);
        })
        .group("This pull request")
        .icon(match event {
            ReviewSubmitEvent::Approve => IconName::UserCheck,
            ReviewSubmitEvent::Comment => IconName::MessageSquare,
            ReviewSubmitEvent::RequestChanges => IconName::UserX,
        })
        .keywords(["review".into(), "submit".into()])
    });
    choices.collect()
}
