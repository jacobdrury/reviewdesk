//! The open pull request: who and what it is, the tabs, and the Metadata dock.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Selectable as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    kbd::Kbd,
    tab::{Tab, TabBar},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::{
    Action, AnyElement, Context, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{PullRequestState, ReviewDecision, review_state_label};

use crate::app::ReviewDesk;
use crate::commands::{
    Back, KEY_CONTEXT, MarkDone, ShowChanges, ShowConversation, ShowOverview, ShowPipelines,
    ToggleMetadata,
};
use crate::messages::repo_and_number;
use crate::review_session::{Intent, LoadState, MetadataDock, ReviewTab, SessionView, SidebarTab};
use crate::ui::check_rollup::{ended_parts, rollup};
use crate::ui::common::{
    act, hint, muted, pill, review_state_color, review_state_symbol, send, title_line,
};
use crate::ui::conversation::render_conversation;
use crate::ui::files::render_files;
use crate::ui::metadata::render_metadata_panel;
use crate::ui::overview::render_overview;
use crate::ui::pipelines_tab::render_pipelines_tab;
use crate::ui::review_popover::render_review_button;

/// A narrower window shows the review state as an icon only.
const NAMED_STATE_WIDTH: Pixels = px(1080.);

const TABS: [ReviewTab; 4] = [
    ReviewTab::Overview,
    ReviewTab::Pipelines,
    ReviewTab::Conversation,
    ReviewTab::Changes,
];

fn tab_label(tab: ReviewTab) -> &'static str {
    match tab {
        ReviewTab::Overview => "Overview",
        ReviewTab::Pipelines => "Pipelines",
        ReviewTab::Conversation => "Conversation",
        ReviewTab::Changes => "Changes",
    }
}

/// What the tab counts, or an empty string until that is known.
fn tab_count(tab: ReviewTab, view: &SessionView) -> Option<String> {
    let counted = |loaded: bool, count: usize| match (loaded, count) {
        (true, count) => Some(count.to_string()),
        (false, _) => Some(String::new()),
    };
    match tab {
        ReviewTab::Overview | ReviewTab::Pipelines => None,
        ReviewTab::Conversation if matches!(view.threads, LoadState::Error(_)) => None,
        ReviewTab::Changes if matches!(view.patch_index, LoadState::Error(_)) => None,
        ReviewTab::Conversation => counted(
            matches!(view.threads, LoadState::Ready(())),
            view.shared_threads.len(),
        ),
        ReviewTab::Changes => counted(
            matches!(view.patch_index, LoadState::Ready(())),
            view.file_paths.len(),
        ),
    }
}

fn tab_action(tab: ReviewTab) -> &'static dyn Action {
    match tab {
        ReviewTab::Overview => &ShowOverview,
        ReviewTab::Pipelines => &ShowPipelines,
        ReviewTab::Conversation => &ShowConversation,
        ReviewTab::Changes => &ShowChanges,
    }
}

pub(crate) fn render_review_pane(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let content = match view.review_tab {
        ReviewTab::Overview => render_overview(desk, view, cx),
        ReviewTab::Pipelines => render_pipelines_tab(desk, view, window, cx),
        ReviewTab::Conversation => render_conversation(desk, view, window, cx),
        ReviewTab::Changes => render_files(desk, view, window, cx),
    };
    let show_metadata = view.metadata_dock == MetadataDock::Open;
    v_flex()
        .size_full()
        .min_h_0()
        .child(render_title_row(desk, view, window, cx))
        .child(render_tabs(view, cx))
        .child(
            h_flex()
                .relative()
                .flex_1()
                .min_h_0()
                .w_full()
                .items_start()
                .child(div().flex_1().min_w_0().h_full().child(content))
                .when(show_metadata, |row| {
                    row.child(render_metadata_panel(view, desk.hold_removals, cx))
                }),
        )
        .into_any_element()
}

fn render_title_row(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    let list = match view.sidebar_tab {
        SidebarTab::Inbox => "Inbox",
        SidebarTab::PullRequests => "Pull requests",
    };
    let (repo, number) = view
        .selected_id
        .as_ref()
        .map(repo_and_number)
        .unwrap_or_default();
    let theme = cx.theme();
    // The list already knows the title and status while the rest loads.
    let state = match (view.ready_detail(), &view.list_item) {
        (Some(detail), _) => Some(match detail.state {
            PullRequestState::Merged | PullRequestState::Closed => ended_parts(detail.state, cx),
            PullRequestState::Open if detail.is_draft => (
                IconName::GitPullRequestDraft,
                "Draft",
                theme.muted_foreground,
            ),
            PullRequestState::Open => match detail.review_decision {
                ReviewDecision::Approved => (IconName::UserCheck, "Approved", theme.success),
                ReviewDecision::ChangesRequested => {
                    (IconName::UserX, "Changes requested", theme.danger)
                }
                ReviewDecision::ReviewRequired => (IconName::Eye, "Review required", theme.warning),
                ReviewDecision::Unknown => (IconName::GitPullRequest, "Open", theme.success),
            },
        }),
        (None, Some(item)) => Some((
            review_state_symbol(item.review_state, item.is_draft),
            review_state_label(item.review_state, item.is_draft),
            review_state_color(item.review_state, item.is_draft, cx),
        )),
        (None, None) => None,
    };
    let title = view.ready_detail().map(|detail| detail.title.clone());
    let title = title.or_else(|| Some(view.list_item.as_ref()?.title.clone()));
    let done = view.open_notification.clone();
    let dock_open = view.metadata_dock == MetadataDock::Open;
    let reviewing = desk.review_open;
    let top = desk.overview.state.logical_scroll_top();
    let heading_shows =
        view.review_tab == ReviewTab::Overview && top.item_ix == 0 && top.offset_in_item < px(56.);

    h_flex()
        .flex_none()
        .w_full()
        .h(px(44.))
        .pr_3()
        // The arrow lines up with the tabs below it.
        .pl_0p5()
        .gap_2()
        .items_center()
        .child(
            Button::new("review-back")
                .ghost()
                .small()
                .icon(IconName::ArrowLeft)
                .label(list)
                .tooltip_with_action(format!("Back to {list}"), &Back, Some(KEY_CONTEXT))
                .on_click(send(&entity, || Intent::BackToPullRequests)),
        )
        .child(muted(format!("{repo}{number}"), cx).flex_none().text_sm())
        .child(match title.filter(|_| !heading_shows) {
            Some(title) => title_line("title", title)
                .flex_1()
                .text_sm()
                .font_medium()
                .into_any_element(),
            // Overview shows it as a heading.
            None => div().flex_1().into_any_element(),
        })
        .children(state.map(|(icon, label, color)| {
            // Leaves the room to the title.
            if window.viewport_size().width < NAMED_STATE_WIDTH
                && view.review_tab != ReviewTab::Overview
            {
                let icon = Icon::new(icon).small().text_color(color);
                return hint("state", label, icon).into_any_element();
            }
            pill(label, color)
                .h_flex()
                .flex_row_reverse()
                .gap_1()
                .child(Icon::new(icon).xsmall().text_color(color))
                .into_any_element()
        }))
        .children(done.map(|id| {
            Button::new("review-done")
                .outline()
                .small()
                .icon(IconName::Check)
                .label("Done")
                // The open Review panel is where the tooltip would go.
                .when(!reviewing, |button| {
                    button.tooltip_with_action("Mark as done", &MarkDone, Some(KEY_CONTEXT))
                })
                .on_click(act(&entity, move |desk, _, cx| {
                    desk.finish_notification(id.clone(), cx);
                }))
        }))
        .children(render_review_button(desk, view, window, cx))
        .child(
            Button::new("metadata-toggle")
                .ghost()
                .small()
                .icon(IconName::PanelRight)
                .selected(dock_open)
                .when(!reviewing, |button| {
                    let words = if dock_open {
                        "Hide metadata"
                    } else {
                        "Show metadata"
                    };
                    button.tooltip_with_action(words, &ToggleMetadata, Some(KEY_CONTEXT))
                })
                .on_click(send(&entity, || Intent::ToggleMetadataDock)),
        )
        .into_any_element()
}

fn render_tabs(view: &SessionView, cx: &mut Context<ReviewDesk>) -> AnyElement {
    let selected = TABS
        .iter()
        .position(|tab| *tab == view.review_tab)
        .unwrap_or(0);
    let mut bar = TabBar::new("review-tabs")
        .underline()
        .px_3()
        .small()
        .selected_index(selected)
        .on_click(cx.listener(|desk, ix: &usize, window, cx| {
            // A number key next would leave the focus ring on this tab.
            window.focus(&desk.focus, cx);
            if let Some(tab) = TABS.get(*ix) {
                desk.dispatch(Intent::SetReviewTab(*tab), cx);
            }
        }));
    for tab in TABS {
        let title = SharedString::from(tab_label(tab));
        let checks = (tab == ReviewTab::Pipelines).then(|| rollup(&view.pipelines, cx));
        let hint = match &checks {
            Some((_, result)) => format!("{title}: {result}").into(),
            None => title.clone(),
        };
        let label = h_flex()
            .id(title.clone())
            .gap_1()
            .items_center()
            .child(title.clone())
            .when_some(checks.as_ref(), |label, (icon, _)| {
                label.child(div().flex_none().size(px(14.)).child(icon.clone()))
            })
            // Keeps its width while loading, so the tabs do not shift.
            .children(tab_count(tab, view).map(|count| muted(count, cx).min_w(px(14.))))
            // It would cover the content that a click on the tab just opened.
            .when(tab != view.review_tab, |label| {
                label.tooltip(move |window, cx| {
                    // Outlined, because these keys are digits and look like a count.
                    let key = Kbd::binding_for_action(tab_action(tab), Some(KEY_CONTEXT), window);
                    Tooltip::new(hint.clone())
                        .key_binding(key.map(Kbd::outline))
                        .build(window, cx)
                })
            });
        bar = bar.child(Tab::new().aria_label(tab_label(tab)).child(label));
    }
    div().flex_none().w_full().child(bar).into_any_element()
}
