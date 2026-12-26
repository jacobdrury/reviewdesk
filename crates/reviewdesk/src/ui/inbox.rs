//! Inbox: GitHub notifications about pull requests, newest first.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
    px, uniform_list,
};
use reviewdesk_core::{NotificationReason, NotificationThread};

use crate::app::ReviewDesk;
use crate::commands::{KEY_CONTEXT, MarkDone, Refresh};
use crate::messages::{repo_and_number, short_age};
use crate::review_session::{Intent, KnownPullRequest, LoadState, SessionView};
use crate::ui::check_rollup::{checks_icon, checks_words, conflicts_icon, ended_icon};
use crate::ui::common::{
    Desk, act, drafts_pill, empty, failed, header_bar, hovered, list_row, loading, muted,
    scrolling, send, title_line,
};

pub(crate) fn render_inbox(
    desk: &mut ReviewDesk,
    view: &SessionView,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    let content = match &view.inbox {
        LoadState::Idle | LoadState::Loading => loading("Loading inbox…", cx),
        LoadState::Error(error) => failed(
            "Could not load the inbox",
            error,
            send(&entity, || Intent::RefreshInbox),
            cx,
        ),
        LoadState::Ready(items) if items.is_empty() => {
            if view.inbox_sync.syncing && view.inbox_sync.last_success.is_none() {
                loading("Checking GitHub for notifications…", cx)
            } else {
                empty(
                    "All caught up",
                    "New review requests, mentions, and comments show up here.",
                    cx,
                )
                .into_any_element()
            }
        }
        LoadState::Ready(items) => {
            let items = items.clone();
            let known = desk.session.known_pull_requests();
            let unsent = desk.composers.unsent_counts(cx);
            let cursor = desk
                .inbox_cursor
                .resolve(items.len(), |ix| items[ix].id.clone());
            let entity = entity.clone();
            scrolling(
                uniform_list("inbox-list", items.len(), move |range, _, cx| {
                    range
                        .map(|ix| {
                            let id = &items[ix].pull_request_id;
                            let known = known.get(id);
                            let unsent = unsent.get(id).copied().unwrap_or(0);
                            let selected = cursor == Some(ix);
                            render_row(ix, &items[ix], known, unsent, selected, &entity, cx)
                        })
                        .collect()
                })
                .size_full()
                .track_scroll(&desk.inbox_scroll),
                &desk.inbox_scroll,
            )
            .into_any_element()
        }
    };
    v_flex()
        .size_full()
        .min_h_0()
        .child(
            header_bar(cx)
                .child(div().text_sm().font_medium().child("Inbox"))
                .child(div().flex_1())
                .child(
                    Button::new("inbox-refresh")
                        .ghost()
                        .small()
                        .icon(IconName::RefreshCw)
                        .tooltip_with_action("Refresh", &Refresh, Some(KEY_CONTEXT))
                        .on_click(send(&entity, || Intent::RefreshInbox)),
                ),
        )
        .children(view.inbox_auth_error.clone().map(|message| {
            div()
                .w_full()
                .px_4()
                .py_2()
                .border_b_1()
                .border_color(cx.theme().border)
                .bg(cx.theme().danger.opacity(0.1))
                .text_sm()
                .child(message)
        }))
        .child(div().flex_1().min_h_0().w_full().v_flex().child(content))
        .into_any_element()
}

fn render_row(
    ix: usize,
    thread: &NotificationThread,
    known: Option<&KnownPullRequest>,
    unsent: u32,
    is_selected: bool,
    desk: &Desk,
    cx: &mut App,
) -> AnyElement {
    // Notifications say little, so fill in what the pull request list knows.
    let facts = known.map(|item| item.facts).unwrap_or_default();
    let why = match thread.reason {
        NotificationReason::CiActivity => checks_words(facts.checks),
        reason => describe_reason(reason),
    };
    let ended = known.and_then(|item| item.ended);
    let needs_reviewer = ended.is_none()
        && matches!(
            thread.reason,
            NotificationReason::ReviewRequested
                | NotificationReason::Mention
                | NotificationReason::TeamMention
        );
    let author = known.map_or_else(String::new, |item| format!(", opened by {}", item.author));
    let group = SharedString::from(format!("inbox-{}", thread.id.as_str()));
    let (opened, done) = (thread.id.clone(), thread.id.clone());
    let (_, number) = repo_and_number(&thread.pull_request_id);
    let hover = hovered(cx);
    let dot = if thread.unread {
        cx.theme().link
    } else {
        cx.theme().link.opacity(0.)
    };
    list_row(is_selected, cx)
        .id(group.clone())
        .group(group.clone())
        .h_flex()
        .px_4()
        .py_2()
        .gap_3()
        .cursor_pointer()
        .when(!is_selected, |row| row.hover(move |row| row.bg(hover)))
        .on_click(act(desk, move |desk, _, cx| {
            desk.inbox_cursor.set(ix, opened.clone());
            desk.dispatch(Intent::SelectNotification(opened.clone()), cx);
        }))
        .child(div().flex_none().size(px(7.)).rounded_full().bg(dot))
        .child(
            Icon::new(reason_icon(thread.reason))
                .small()
                .flex_none()
                .text_color(if needs_reviewer {
                    cx.theme().warning
                } else {
                    cx.theme().muted_foreground
                }),
        )
        .child(
            v_flex()
                .flex_1()
                .min_w_0()
                .child(
                    title_line("title", thread.title.clone())
                        .text_sm()
                        .when(thread.unread, |title| title.font_medium())
                        .when(!thread.unread, |title| {
                            title.text_color(cx.theme().foreground.opacity(0.75))
                        }),
                )
                .child(
                    muted(
                        format!("{why} in {}{number}{author}", thread.repo_label),
                        cx,
                    )
                    .truncate(),
                ),
        )
        .children(drafts_pill(facts.drafts + unsent, cx))
        .children(conflicts_icon(facts.conflicts && ended.is_none(), cx))
        .child(match ended {
            Some(state) => ended_icon(state, cx).into_any_element(),
            None => checks_icon(facts.checks, cx).into_any_element(),
        })
        .child(
            muted(short_age(thread.updated_at), cx)
                .flex_none()
                .w(px(36.))
                .text_right(),
        )
        .child(
            div()
                .flex_none()
                .when(!is_selected, |el| {
                    el.opacity(0.).group_hover(group, |el| el.opacity(1.))
                })
                .child(
                    Button::new("done")
                        // Enter must not press what nobody can see.
                        .tab_stop(is_selected)
                        .ghost()
                        .xsmall()
                        .icon(IconName::Check)
                        .label("Done")
                        .tooltip_with_action("Mark as done", &MarkDone, Some(KEY_CONTEXT))
                        .on_click(act(desk, move |desk, _, cx| {
                            // The cursor takes this row's place, so the next one is selected.
                            desk.inbox_cursor.set(ix, done.clone());
                            desk.finish_notification(done.clone(), cx);
                        })),
                ),
        )
        .into_any_element()
}

fn reason_icon(reason: NotificationReason) -> IconName {
    match reason {
        NotificationReason::ReviewRequested => IconName::Eye,
        NotificationReason::Mention | NotificationReason::TeamMention => IconName::AtSign,
        NotificationReason::Comment => IconName::MessageSquare,
        NotificationReason::Author => IconName::GitPullRequest,
        NotificationReason::CiActivity => IconName::Play,
        NotificationReason::StateChange => IconName::GitMerge,
    }
}

/// Why GitHub sent the notification, as the reviewer would say it.
fn describe_reason(reason: NotificationReason) -> &'static str {
    match reason {
        NotificationReason::ReviewRequested => "Your review is requested",
        NotificationReason::Mention => "You were mentioned",
        NotificationReason::TeamMention => "Your team was mentioned",
        NotificationReason::Comment => "New comment",
        NotificationReason::Author => "Activity on your pull request",
        NotificationReason::CiActivity => "Checks finished",
        NotificationReason::StateChange => "Opened, closed, or merged",
    }
}
