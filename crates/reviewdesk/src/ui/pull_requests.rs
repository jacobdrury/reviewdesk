//! Pull requests list: views across the top, filters below, then grouped rows.

use std::ops::Range;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, StyledExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
    tab::{Tab, TabBar},
    v_flex,
};
use gpui_kit::{
    AnyElement, App, Bounds, Context, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Point, ScrollStrategy, SharedString, StatefulInteractiveElement as _, Styled as _,
    UniformListDecoration, Window, div, prelude::FluentBuilder as _, px, uniform_list,
};
use reviewdesk_core::{
    PullRequestListItem, PullRequestListRow, PullRequestListSort, PullRequestsEmptyKind,
    SortDirection, ViewGroupBy, ViewId, review_state_label,
};

use crate::app::ReviewDesk;
use crate::commands::{KEY_CONTEXT, Refresh, ShowFilters, ShowViews};
use crate::messages::{repo_and_number, short_age, short_repo};
use crate::pull_requests_pane::PullRequestsPaneView;
use crate::review_session::{Intent, LineCounts, LoadState, SessionView};
use crate::ui::check_rollup::{checks_icon, conflicts_icon};
use crate::ui::common::{
    Desk, act, avatar, disclosure, drafts_pill, empty, failed, hint, hovered, label_pill, list_row,
    loading, muted, raised, remove_button, review_state_icon, scrolling, send, title_line,
};
use crate::ui::files::short_line_counts;
use crate::ui::list_filters::{GROUPINGS, filter_chips};
use crate::ui::picker::{Choice, confirm, open_filters, open_text_prompt};

pub(crate) fn render_pull_requests(
    desk: &mut ReviewDesk,
    view: &SessionView,
    window: &Window,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let pane = &view.pull_requests_pane;
    let wide = window.viewport_size().width >= px(1100.);
    v_flex()
        .size_full()
        .min_h_0()
        .child(render_views(desk, pane, window.viewport_size().width, cx))
        .child(render_filters(pane, cx))
        .child(
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .v_flex()
                .child(render_list(desk, pane, wide, cx)),
        )
        .into_any_element()
}

fn render_views(
    desk: &mut ReviewDesk,
    pane: &PullRequestsPaneView,
    width: Pixels,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let scroll = desk.views_scroll.clone();
    let active = pane
        .views
        .iter()
        .position(|view| pane.active_view_id.as_ref() == Some(&view.id));
    // Reset and Save take room from the tabs.
    let place = (active, pane.view_dirty, width);
    let moved = std::mem::replace(&mut desk.revealed_view, place) != place;
    let desk = cx.entity().downgrade();
    let views = pane.views.clone();
    let mut bar = TabBar::new("views")
        .underline()
        .small()
        .track_scroll(&scroll);
    if moved && let Some(ix) = active {
        scroll.scroll_to_item(ix);
    }
    if let Some(ix) = active {
        bar = bar.selected_index(ix);
    }
    for (ix, view) in views.iter().enumerate() {
        let count = pane.view_counts.get(ix);
        bar = bar.child(
            Tab::new().child(
                h_flex()
                    .gap_1()
                    .child(div().max_w(px(240.)).truncate().child(view.name.clone()))
                    .children(count.map(|count| muted(count.to_string(), cx))),
            ),
        );
    }
    let clicked = views.clone();
    bar = bar.on_click(cx.listener(move |desk, ix: &usize, window, cx| {
        // Enter opens the selected row again, not this tab.
        window.focus(&desk.focus, cx);
        if let Some(view) = clicked.get(*ix) {
            desk.dispatch(Intent::SelectView(view.id.clone()), cx);
        }
    }));

    let in_place = active.is_some_and(|ix| views[ix].can_save_in_place());
    // Inside the bar, so its line runs under them to the edge.
    let controls = h_flex()
        // The tabs stand on the line, a little below the middle.
        .pt(px(6.))
        .gap_1()
        .items_center()
        .when(pane.view_dirty, |row| {
            row.child(
                Button::new("view-reset")
                    .ghost()
                    .small()
                    .label("Reset view")
                    .tooltip("Go back to the saved view")
                    .on_click(send(&desk, || Intent::DiscardViewEdits)),
            )
            .child(
                Button::new("view-save")
                    .outline()
                    .small()
                    .label(if in_place {
                        "Save view"
                    } else {
                        "Save as view"
                    })
                    .on_click(act(&desk, move |desk, window, cx| {
                        if in_place {
                            desk.dispatch(Intent::SaveActiveView, cx);
                        } else {
                            save_view_as(desk, window, cx);
                        }
                    })),
            )
        })
        .child(render_view_menu(pane, &desk));
    div()
        .flex_none()
        .w_full()
        .child(bar.px_3().h(px(40.)).items_end().suffix(controls.h_full()))
        .into_any_element()
}

/// What the reviewer can do to the active view. The menu and the view picker
/// both list these.
pub(super) fn view_choices(pane: &PullRequestsPaneView) -> Vec<Choice> {
    let position = pane
        .views
        .iter()
        .position(|view| pane.active_view_id.as_ref() == Some(&view.id));
    let mut choices = vec![Choice::new("Save as new view…", save_view_as)];
    if let Some(ix) = position {
        let view = &pane.views[ix];
        if pane.view_dirty && view.can_save_in_place() {
            choices.push(Choice::new("Save changes to this view", |desk, _, cx| {
                desk.dispatch(Intent::SaveActiveView, cx);
            }));
        }
        if view.can_rename() {
            let name = view.name.clone();
            choices.push(Choice::new(
                "Rename this view…",
                move |desk, window, cx| {
                    rename_view(desk, &name, window, cx);
                },
            ));
        }
        if ix > 0 {
            choices.push(Choice::new("Move this view left", |desk, _, cx| {
                desk.dispatch(Intent::MoveActiveView(-1), cx);
            }));
        }
        if ix + 1 < pane.views.len() {
            choices.push(Choice::new("Move this view right", |desk, _, cx| {
                desk.dispatch(Intent::MoveActiveView(1), cx);
            }));
        }
        if view.can_delete() {
            let name = view.name.clone();
            choices.push(Choice::new("Delete this view…", move |_, window, cx| {
                confirm(
                    "Delete this view?",
                    format!("This deletes “{name}”. Your pull requests stay as they are."),
                    "Delete",
                    |desk, _, cx| desk.dispatch(Intent::DeleteActiveView, cx),
                    window,
                    cx,
                );
            }));
        }
    }
    let choices = choices.into_iter();
    choices.map(|choice| choice.group("Manage")).collect()
}

fn render_view_menu(pane: &PullRequestsPaneView, desk: &Desk) -> impl IntoElement + use<> {
    let desk = desk.clone();
    let choices = view_choices(pane);
    Button::new("view-menu")
        .ghost()
        .small()
        .icon(IconName::Ellipsis)
        .tooltip_with_action("Manage views", &ShowViews, Some(KEY_CONTEXT))
        .dropdown_menu(move |mut menu, _, _| {
            for choice in &choices {
                let run = choice.run.clone();
                menu = menu.item(
                    PopupMenuItem::new(choice.label.clone())
                        .on_click(act(&desk, move |desk, window, cx| run(desk, window, cx))),
                );
            }
            menu
        })
}

fn rename_view(
    desk: &mut ReviewDesk,
    name: &str,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    open_text_prompt(
        desk,
        "Rename view",
        "",
        name,
        "Rename",
        |desk, text, _, cx| {
            let active = desk.view.pull_requests_pane.active_view_id.clone();
            let name = view_name(desk, text, active.as_ref())?;
            desk.dispatch(Intent::RenameActiveView { name }, cx);
            Ok(())
        },
        window,
        cx,
    );
}

pub(super) fn save_view_as(
    desk: &mut ReviewDesk,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    open_text_prompt(
        desk,
        "Save as new view",
        "Keeps the current filters, grouping, and order.",
        "",
        "Save",
        |desk, text, _, cx| {
            let name = view_name(desk, text, None)?;
            desk.dispatch(Intent::SaveViewAsNew { name }, cx);
            Ok(())
        },
        window,
        cx,
    );
}

/// The name to give a view, unless a view other than `renamed` has it.
fn view_name(
    desk: &ReviewDesk,
    text: &str,
    renamed: Option<&ViewId>,
) -> Result<String, SharedString> {
    let name = text.trim();
    if name.is_empty() {
        return Err("Enter a name for the view.".into());
    }
    let mut views = desk.view.pull_requests_pane.views.iter();
    let taken = views
        .find(|view| Some(&view.id) != renamed && view.name.to_lowercase() == name.to_lowercase());
    match taken {
        Some(view) => Err(format!("You already have a view named {}.", view.name).into()),
        None => Ok(name.to_string()),
    }
}

fn render_filters(pane: &PullRequestsPaneView, cx: &mut Context<ReviewDesk>) -> AnyElement {
    let desk = cx.entity().downgrade();
    let chips = filter_chips(pane);
    let has_chips = !chips.is_empty();
    let chips = chips.into_iter().enumerate().map(|(ix, chip)| {
        let remove = chip.remove;
        h_flex()
            .flex_none()
            .h(px(24.))
            .pl_2()
            .pr_0p5()
            .gap_0p5()
            .items_center()
            .rounded_md()
            .border_1()
            .border_color(cx.theme().border)
            .bg(raised(cx))
            .child(div().text_xs().child(chip.label.clone()))
            .child(
                remove_button(format!("chip-{ix}"), format!("Remove “{}”", chip.label))
                    .on_click(send(&desk, move || remove())),
            )
    });
    let grouping = GROUPINGS
        .iter()
        .find(|(group_by, _)| *group_by == pane.group_by)
        .map_or("No grouping", |(_, label)| label);

    h_flex()
        .flex_none()
        .w_full()
        .px_3()
        .py_1p5()
        .gap_2()
        .items_start()
        .border_b_1()
        .border_color(cx.theme().border)
        .child(control(render_filter_button(&desk)))
        .child(
            h_flex()
                .flex_1()
                .min_w_0()
                .min_h(px(24.))
                .gap_1p5()
                .items_center()
                .flex_wrap()
                .children(chips)
                .when(has_chips, |row| {
                    row.child(
                        Button::new("clear-filters")
                            .ghost()
                            .xsmall()
                            .label("Clear all")
                            .on_click(send(&desk, || Intent::ClearListFilters)),
                    )
                }),
        )
        .child(control(render_display_menu(pane, grouping, &desk)))
        .child(control(
            Button::new("pull-requests-refresh")
                .ghost()
                .xsmall()
                .icon(IconName::RefreshCw)
                .loading(pane.sync.syncing)
                .tooltip_with_action("Refresh", &Refresh, Some(KEY_CONTEXT))
                .on_click(send(&desk, || Intent::RefreshPullRequests)),
        ))
        .into_any_element()
}

/// Lines a small button up with the chips beside it.
fn control(button: impl IntoElement) -> impl IntoElement {
    h_flex().flex_none().h(px(24.)).items_center().child(button)
}

fn render_filter_button(desk: &Desk) -> impl IntoElement + use<> {
    Button::new("filter-menu")
        .ghost()
        .xsmall()
        .icon(IconName::ListFilter)
        .label("Filter")
        .tooltip_with_action("Filter the list", &ShowFilters, Some(KEY_CONTEXT))
        .on_click(act(desk, open_filters))
}

fn render_display_menu(
    pane: &PullRequestsPaneView,
    grouping: &str,
    desk: &Desk,
) -> impl IntoElement + use<> {
    let desk = desk.clone();
    let current = pane.group_by;
    let direction = pane.sort.direction;
    Button::new("display-menu")
        .ghost()
        .xsmall()
        .icon(IconName::Settings2)
        .label("Display")
        .tooltip(format!("Grouped by: {grouping}"))
        .dropdown_menu(move |mut menu, _, _| {
            menu = menu.label("Group by");
            for (group_by, label) in GROUPINGS {
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(group_by == current)
                        .on_click(send(&desk, move || Intent::SetGroupBy(group_by))),
                );
            }
            menu = menu.separator().label("Order");
            for (order, label) in [
                (SortDirection::Desc, "Recently updated first"),
                (SortDirection::Asc, "Least recently updated first"),
            ] {
                menu = menu.item(
                    PopupMenuItem::new(label)
                        .checked(order == direction)
                        .on_click(send(&desk, move || {
                            Intent::SetSort(PullRequestListSort {
                                direction: order,
                                ..PullRequestListSort::default()
                            })
                        })),
                );
            }
            menu
        })
}

fn render_list(
    desk: &mut ReviewDesk,
    pane: &PullRequestsPaneView,
    wide: bool,
    cx: &mut Context<ReviewDesk>,
) -> AnyElement {
    let entity = cx.entity().downgrade();
    match &pane.cache {
        LoadState::Idle | LoadState::Loading => return loading("Loading pull requests…", cx),
        LoadState::Error(error) => {
            return failed(
                "Could not load pull requests",
                error,
                send(&entity, || Intent::RefreshPullRequests),
                cx,
            );
        }
        LoadState::Ready(()) => {}
    }
    match pane.empty {
        Some(PullRequestsEmptyKind::EmptyStore) if pane.sync.syncing => {
            return loading("Fetching pull requests from GitHub…", cx);
        }
        Some(PullRequestsEmptyKind::EmptyStore) => {
            return empty(
                "No open pull requests",
                "Pull requests you opened, or were asked to review, show up here.",
                cx,
            )
            .child(
                Button::new("sync-now")
                    .outline()
                    .small()
                    .icon(IconName::RefreshCw)
                    .label("Check again")
                    .on_click(send(&entity, || Intent::RefreshPullRequests)),
            )
            .into_any_element();
        }
        Some(PullRequestsEmptyKind::ZeroMatch) => {
            let mut repos = pane.repo_counts.iter();
            let here = repos.find(|(repo, _)| pane.repo_scope.as_ref() == Some(repo));
            let hidden = match here.map_or(pane.cache_count, |(_, count)| *count) {
                1 => "1 pull request is hidden.".to_string(),
                count => format!("{count} pull requests are hidden."),
            };
            return empty("Nothing matches these filters", hidden, cx)
                .child(
                    Button::new("show-all")
                        .outline()
                        .small()
                        .label("Show all pull requests")
                        .on_click(send(&entity, || Intent::ClearListFilters)),
                )
                .into_any_element();
        }
        None => {}
    }
    let rows = desk.pull_request_rows();
    let cursor = desk.place_pull_requests_cursor(&rows);
    let collapsed: Arc<[bool]> = rows
        .iter()
        .map(|row| match row {
            PullRequestListRow::Group { key, .. } => desk.is_group_collapsed(key),
            PullRequestListRow::Item { .. } => false,
        })
        .collect();
    let pinned = PinnedGroup {
        rows: rows.clone(),
        collapsed: collapsed.clone(),
        desk: entity.clone(),
    };
    let grouped = matches!(
        pane.group_by,
        ViewGroupBy::Repo | ViewGroupBy::RepoThenReviewState
    );
    let unsent = desk.composers.unsent_counts(cx);
    let columns = Columns {
        repo: (pane.repo_scope.is_none() && !grouped).then(|| {
            let items = rows.iter().filter_map(|row| match row {
                PullRequestListRow::Item { item, .. } => Some(item),
                PullRequestListRow::Group { .. } => None,
            });
            let names = items.map(|item| short_repo(&item.repo_label).chars().count());
            let longest = names.max().unwrap_or(0) as f32;
            px(REPO_LETTER * longest).min(MAX_REPO_WIDTH)
        }),
        labels: wide,
    };
    scrolling(
        uniform_list("pull-requests", rows.len(), move |range, _, cx| {
            range
                .map(|ix| {
                    let content = match &rows[ix] {
                        PullRequestListRow::Group { label, count, .. } => {
                            render_group(label, *count, collapsed[ix], cx)
                        }
                        PullRequestListRow::Item { item, .. } => {
                            let unsent = unsent.get(&item.id).copied().unwrap_or(0);
                            render_item(item, unsent, columns, cx)
                        }
                    };
                    let depth = match &rows[ix] {
                        PullRequestListRow::Group { depth, .. }
                        | PullRequestListRow::Item { depth, .. } => f32::from(*depth),
                    };
                    let is_selected = cursor == Some(ix);
                    let (hover, clicked) = (hovered(cx), rows.clone());
                    list_row(is_selected, cx)
                        .id(ix)
                        .h(px(36.))
                        .pl(px(16. + 14. * depth))
                        .pr_4()
                        .cursor_pointer()
                        .when(!is_selected, |row| row.hover(move |row| row.bg(hover)))
                        .on_click(act(&entity, move |desk, _, cx| {
                            desk.open_pull_request_row(ix, &clicked[ix], cx);
                        }))
                        .child(content)
                        .into_any_element()
                })
                .collect()
        })
        .size_full()
        .with_decoration(pinned)
        .track_scroll(&desk.pull_requests_scroll),
        &desk.pull_requests_scroll,
    )
    .into_any_element()
}

/// Keeps the heading of the first visible row at the top of the list.
struct PinnedGroup {
    rows: Arc<[PullRequestListRow]>,
    /// For each row, whether it is a heading with its rows hidden.
    collapsed: Arc<[bool]>,
    desk: Desk,
}

impl PinnedGroup {
    fn heading_above(&self, ix: usize, below_depth: u8) -> Option<(usize, &str, usize, u8)> {
        let rows = self.rows.iter().enumerate().take(ix + 1).rev();
        rows.into_iter().find_map(|(ix, row)| match row {
            PullRequestListRow::Group {
                label,
                count,
                depth,
                ..
            } if *depth < below_depth => Some((ix, label.as_str(), *count, *depth)),
            _ => None,
        })
    }
}

impl UniformListDecoration for PinnedGroup {
    fn compute(
        &self,
        visible: Range<usize>,
        _: Bounds<Pixels>,
        scrolled: Point<Pixels>,
        row_height: Pixels,
        _: usize,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let layer = div().size_full();
        let first = visible.start;
        let Some((ix, label, count, depth)) = self
            .heading_above(first, u8::MAX)
            .filter(|_| scrolled.y < px(0.))
        else {
            return layer.into_any_element();
        };
        let label = match self.heading_above(ix, depth) {
            Some((_, outer, ..)) => format!("{outer}, {label}"),
            None => label.to_string(),
        };
        // The next heading pushes this one out.
        let next_is_heading = matches!(
            self.rows.get(first + 1),
            Some(PullRequestListRow::Group { .. })
        );
        let pushed = if next_is_heading {
            (row_height * first + scrolled.y).min(px(0.))
        } else {
            px(0.)
        };
        let rows = self.rows.clone();
        layer
            .child(
                div()
                    .id("pinned-group")
                    .absolute()
                    .top(pushed - scrolled.y)
                    .left_0()
                    .w_full()
                    .h(row_height)
                    .px_4()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .bg(cx.theme().background)
                    .occlude()
                    .cursor_pointer()
                    .on_click(act(&self.desk, move |desk, _, cx| {
                        desk.open_pull_request_row(ix, &rows[ix], cx);
                        desk.pull_requests_scroll
                            .scroll_to_item_strict(ix, ScrollStrategy::Top);
                    }))
                    .child(render_group(&label, count, self.collapsed[ix], cx)),
            )
            .into_any_element()
    }
}

fn render_group(label: &str, count: usize, collapsed: bool, cx: &App) -> gpui_kit::Div {
    h_flex()
        .size_full()
        .gap_2()
        .items_center()
        .child(disclosure(!collapsed, cx))
        .child(div().text_sm().font_medium().child(label.to_string()))
        .child(muted(count.to_string(), cx))
}

/// More than the average letter of a small name.
const REPO_LETTER: f32 = 7.;
const MAX_REPO_WIDTH: Pixels = px(120.);

/// Which columns a row has room and reason for.
#[derive(Clone, Copy)]
struct Columns {
    /// As wide as the longest name, so titles get the rest. `None` when the list
    /// or the group already names the repository.
    repo: Option<Pixels>,
    labels: bool,
}

/// `unsent` counts text in open composers, which are not drafts yet.
fn render_item(
    item: &PullRequestListItem,
    unsent: u32,
    columns: Columns,
    cx: &App,
) -> gpui_kit::Div {
    let facts = item.facts;
    let (_, number) = repo_and_number(&item.id);
    h_flex()
        .size_full()
        .gap_2()
        .items_center()
        .child(hint(
            "review-state",
            review_state_label(item.review_state, item.is_draft),
            review_state_icon(item.review_state, item.is_draft, cx),
        ))
        .child(
            muted(number.to_string(), cx)
                .flex_none()
                .w(px(52.))
                .truncate(),
        )
        .child(title_line("title", item.title.clone()).flex_1().text_sm())
        .children(drafts_pill(facts.drafts + unsent, cx))
        .children(conflicts_icon(facts.conflicts, cx))
        .when(columns.labels, |row| {
            row.children(
                item.labels
                    .iter()
                    .take(2)
                    .map(|label| label_pill(label, cx)),
            )
            .when(item.labels.len() > 2, |row| {
                let rest = item.labels[2..].iter();
                let rest: Vec<_> = rest.map(|label| label.name.as_str()).collect();
                row.child(hint(
                    "more-labels",
                    rest.join(", "),
                    muted(format!("+{}", rest.len()), cx),
                ))
            })
        })
        .when_some(columns.repo, |row, width| {
            row.child(
                muted(short_repo(&item.repo_label).to_string(), cx)
                    .flex_none()
                    .w(width)
                    .truncate(),
            )
        })
        .child(
            h_flex()
                .flex_none()
                .w(px(84.))
                .justify_end()
                .child(short_line_counts(
                    LineCounts {
                        added: facts.additions as usize,
                        removed: facts.deletions as usize,
                    },
                    cx,
                )),
        )
        .child(checks_icon(facts.checks, cx))
        .child(hint(
            "author",
            item.author_login.clone(),
            avatar(&item.author_login, px(18.)),
        ))
        .child(
            muted(short_age(item.updated_at), cx)
                .flex_none()
                .w(px(32.))
                .text_right(),
        )
}
