//! Sidebar: Inbox, Pull requests, and one row for each repository.

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Icon, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex, v_flex,
};
use gpui_kit::{
    Action, AnyElement, App, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Role, SharedString, StatefulInteractiveElement as _, Styled as _, div,
    prelude::FluentBuilder as _, px,
};

use reviewdesk_core::{VIEW_ID_ALL_PRS, ViewId};

use crate::app::ReviewDesk;
use crate::commands::{KEY_CONTEXT, ShowCommands, ShowInbox, ShowPullRequests};
use crate::messages::short_repo;
use crate::review_session::{Intent, LoadState, SessionView, SidebarTab};
use crate::ui::common::{Desk, act, hovered, section_title, selected};
use crate::ui::picker::open_commands;

pub(crate) const SIDEBAR_WIDTH: Pixels = px(232.);

pub(crate) fn render_sidebar(
    view: &SessionView,
    cx: &mut Context<ReviewDesk>,
) -> impl IntoElement + use<> {
    let desk = cx.entity().downgrade();
    let pane = &view.pull_requests_pane;
    let on_pull_requests = view.sidebar_tab == SidebarTab::PullRequests;
    let unread = match &view.inbox {
        LoadState::Ready(threads) => threads.iter().filter(|thread| thread.unread).count(),
        _ => 0,
    };
    let repositories = pane.repo_counts.iter().map(|(repo, count)| {
        let scope = repo.clone();
        nav_row(
            NavRow {
                id: format!("repo-{repo}").into(),
                icon: IconName::Folder,
                label: short_repo(repo).to_string().into(),
                hint: repo.clone().into(),
                action: None,
                selected: on_pull_requests && pane.repo_scope.as_ref() == Some(repo),
                count: *count,
            },
            &desk,
            move |desk, cx| show_repository(desk, Some(scope.clone()), cx),
            cx,
        )
    });
    v_flex()
        .w(SIDEBAR_WIDTH)
        .flex_none()
        .h_full()
        .min_h_0()
        .px_2()
        .pt_2()
        .gap_0p5()
        .border_r_1()
        .border_color(cx.theme().border)
        .bg(cx.theme().sidebar)
        .text_color(cx.theme().sidebar_foreground)
        .child(render_brand(&desk, cx))
        .child(nav_row(
            NavRow {
                id: "nav-inbox".into(),
                icon: IconName::Inbox,
                label: "Inbox".into(),
                hint: "Inbox".into(),
                action: Some(&ShowInbox),
                selected: view.sidebar_tab == SidebarTab::Inbox,
                count: unread,
            },
            &desk,
            |desk, cx| desk.dispatch(Intent::SelectSidebarTab(SidebarTab::Inbox), cx),
            cx,
        ))
        .child(nav_row(
            NavRow {
                id: "nav-pull-requests".into(),
                icon: IconName::GitPullRequest,
                label: "Pull requests".into(),
                hint: "Pull requests".into(),
                action: Some(&ShowPullRequests),
                selected: on_pull_requests && pane.repo_scope.is_none(),
                count: pane.cache_count,
            },
            &desk,
            |desk, cx| show_repository(desk, None, cx),
            cx,
        ))
        .when(!pane.repo_counts.is_empty(), |side| {
            side.child(
                section_title("Repositories", cx)
                    .flex_none()
                    .px_2()
                    .pt_4()
                    .pb_1(),
            )
            .child(
                v_flex()
                    .id("repositories")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .gap_0p5()
                    .pb_2()
                    .overflow_y_scroll()
                    .children(repositories),
            )
        })
}

pub(super) fn show_repository(
    desk: &mut ReviewDesk,
    repo: Option<String>,
    cx: &mut Context<ReviewDesk>,
) {
    desk.dispatch(Intent::SelectSidebarTab(SidebarTab::PullRequests), cx);
    if repo.is_some() {
        // The count beside the name is of every pull request in it.
        desk.dispatch(Intent::SelectView(ViewId::new(VIEW_ID_ALL_PRS)), cx);
    }
    desk.dispatch(Intent::SetRepoScope { repo }, cx);
}

fn render_brand(desk: &Desk, cx: &App) -> impl IntoElement + use<> {
    h_flex()
        .flex_none()
        .w_full()
        .h(px(32.))
        .mb_1()
        .pl_2()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_none()
                .size(px(18.))
                .rounded_md()
                .bg(cx.theme().foreground)
                .text_color(cx.theme().background)
                .flex()
                .items_center()
                .justify_center()
                .text_xs()
                .font_bold()
                .child("R"),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .font_medium()
                .truncate()
                .child("Review Desk"),
        )
        .child(
            Button::new("open-commands")
                .ghost()
                .small()
                .icon(IconName::Search)
                .tooltip_with_action("Search and run commands", &ShowCommands, Some(KEY_CONTEXT))
                .on_click(act(desk, open_commands)),
        )
}

struct NavRow {
    id: SharedString,
    icon: IconName,
    label: SharedString,
    hint: SharedString,
    action: Option<&'static dyn Action>,
    selected: bool,
    count: usize,
}

fn nav_row(
    row: NavRow,
    desk: &Desk,
    open: impl Fn(&mut ReviewDesk, &mut Context<ReviewDesk>) + 'static,
    cx: &App,
) -> AnyElement {
    let hover = hovered(cx);
    let muted = cx.theme().muted_foreground;
    h_flex()
        .id(row.id)
        .role(Role::Button)
        .aria_label(row.label.clone())
        .flex_none()
        .w_full()
        .h(px(28.))
        .px_2()
        .gap_2()
        .items_center()
        .rounded_md()
        .cursor_pointer()
        .when(row.selected, |el| el.bg(selected(cx)))
        .when(!row.selected, |el| el.hover(move |el| el.bg(hover)))
        // It would cover the next row right after a click.
        .when(!row.selected, |el| {
            el.tooltip({
                use gpui_kit::component::tooltip::Tooltip;
                let (hint, action) = (row.hint, row.action);
                move |window, cx| {
                    let tooltip = Tooltip::new(hint.clone());
                    match action {
                        Some(action) => tooltip.action(action, Some(KEY_CONTEXT)),
                        None => tooltip,
                    }
                    .build(window, cx)
                }
            })
        })
        .on_click(act(desk, move |desk, _, cx| open(desk, cx)))
        .child(
            Icon::new(row.icon)
                .xsmall()
                .when(!row.selected, |icon| icon.text_color(muted)),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_sm()
                .truncate()
                .child(row.label),
        )
        .when(row.count > 0, |el| {
            el.child(
                div()
                    .flex_none()
                    .text_xs()
                    .text_color(muted)
                    .child(row.count.to_string()),
            )
        })
        .into_any_element()
}
