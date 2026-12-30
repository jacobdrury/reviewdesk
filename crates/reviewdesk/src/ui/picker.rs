//! Dialogs: the command palette, searchable pickers, prompts, and confirmations.

use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::base::actions::Cancel;
use gpui_kit::component::{
    ActiveTheme as _, IndexPath, Sizable as _, WindowExt as _,
    button::ButtonVariant,
    command::{Command, CommandGroup, CommandItem, CommandState},
    dialog::{DialogButtonProps, DialogEntrance},
    h_flex,
    input::{Input, InputState, SelectAll},
    kbd::Kbd,
    v_flex,
};
use gpui_kit::{
    Action, App, AppContext as _, Context, Entity, Hsla, InteractiveElement as _, IntoElement,
    Keystroke, ParentElement as _, SharedString, Styled as _, Window, div,
    prelude::FluentBuilder as _, px,
};

use reviewdesk_core::{JobState, ReviewCommentId, ThreadStatus};

use crate::app::{ReviewDesk, Screen};
use crate::commands::{AcceptedBySendKeys, Back, KEY_CONTEXT, Now, ShowViews, available};
use crate::composers::ComposerTarget;
use crate::diff_cursor::anchor_for;
use crate::messages::short_repo;
use crate::review_session::{Intent, LoadState, ReviewTab};
use crate::ui::check_rollup::{can_rerun, can_rerun_all};
use crate::ui::common::{avatar, label_dot, muted};
use crate::ui::list_filters::filter_options;
use crate::ui::metadata::metadata_choices;
use crate::ui::pull_requests::view_choices;
use crate::ui::review_popover::verdict_choices;
use crate::ui::sidebar::show_repository;

type Run = Rc<dyn Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>)>;
type RunText = Rc<dyn Fn(&mut ReviewDesk, String, &mut Window, &mut Context<ReviewDesk>)>;

/// What a row shows before its text, when that is not an icon.
#[derive(Clone)]
pub(super) enum Lead {
    Person,
    Label(Option<Hsla>),
}

/// One row of a picker.
#[derive(Clone)]
pub(super) struct Choice {
    group: SharedString,
    pub label: SharedString,
    keywords: Vec<SharedString>,
    icon: Option<IconName>,
    lead: Option<Lead>,
    checked: bool,
    /// Where the cursor starts, for a list where a check means something else.
    current: bool,
    /// Shown at the end of the row, and searchable.
    detail: Option<SharedString>,
    /// Only for showing its shortcut.
    action: Option<Rc<dyn Action>>,
    pub run: Run,
}

impl Choice {
    pub fn new(
        label: impl Into<SharedString>,
        run: impl Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
    ) -> Self {
        Self {
            group: SharedString::default(),
            label: label.into(),
            keywords: Vec::new(),
            icon: None,
            lead: None,
            checked: false,
            current: false,
            detail: None,
            action: None,
            run: Rc::new(run),
        }
    }

    pub fn group(mut self, group: impl Into<SharedString>) -> Self {
        self.group = group.into();
        self
    }

    pub fn icon(mut self, icon: IconName) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn lead(mut self, lead: Lead) -> Self {
        self.lead = Some(lead);
        self
    }

    pub fn checked(mut self, checked: bool) -> Self {
        self.checked = checked;
        self
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail = detail.into();
        self.keywords.push(detail.clone());
        self.detail = Some(detail);
        self
    }

    pub fn keywords(mut self, keywords: impl IntoIterator<Item = SharedString>) -> Self {
        self.keywords.extend(keywords);
        self
    }

    /// How well the row answers `query`, which is in lower case. The best is 0.
    fn rank(&self, query: &str) -> Option<u8> {
        let label = self.label.to_lowercase();
        if label.starts_with(query) {
            Some(0)
        } else if label.contains(query) {
            Some(1)
        } else {
            // Words in any order, so `add label` finds `Change labels…`.
            let mut words = query.split_whitespace();
            if words.clone().all(|word| label.contains(word)) {
                return Some(2);
            }
            let keywords = self.keywords.iter().map(|word| word.to_lowercase());
            let keywords: Vec<_> = keywords.collect();
            let known = |word: &str| {
                label.contains(word) || keywords.iter().any(|keyword| keyword.contains(word))
            };
            words.all(known).then_some(3)
        }
    }

    fn item(&self) -> CommandItem {
        let mut item = CommandItem::new()
            .label(self.label.clone())
            .keywords(self.keywords.iter().cloned())
            .checked(self.checked);
        if let Some(icon) = &self.icon {
            item = item.icon(*icon);
        }
        // The palette's own shortcut hints look in its focus context, where
        // these shortcuts do not exist, so draw the row here.
        // Its icons are also larger than those of the rows drawn here.
        if self.action.is_some()
            || self.detail.is_some()
            || self.lead.is_some()
            || self.icon.is_some()
        {
            let Self {
                label,
                icon,
                detail,
                action,
                lead,
                ..
            } = self.clone();
            item = item.child(move |window, cx| {
                let shortcut = action.as_ref().and_then(|action| {
                    Kbd::binding_for_action(action.as_ref(), Some(KEY_CONTEXT), window)
                });
                // The Mac's symbol for Escape looks like Undo.
                let is = |other: &dyn Action| {
                    let action = action.as_ref();
                    action.is_some_and(|action| action.partial_eq(other))
                };
                let shortcut = if is(&Back) {
                    Some(Kbd::label("esc"))
                } else if is(&ShowViews) {
                    // Another command has this key too, so the lookup finds none.
                    Keystroke::parse("v").ok().map(Kbd::new)
                } else {
                    shortcut
                };
                h_flex()
                    .w_full()
                    .gap_2()
                    .items_center()
                    .children(icon)
                    .children(lead.as_ref().map(|lead| match lead {
                        Lead::Person => avatar(&label, px(16.)),
                        Lead::Label(color) => label_dot(*color, cx),
                    }))
                    .child(div().flex_1().min_w_0().truncate().child(label.clone()))
                    .children(detail.clone().map(|detail| muted(detail, cx).flex_none()))
                    .children(shortcut)
            });
        }
        item
    }
}

/// What a picker does with text that is not one of its choices.
pub(super) struct FreeText {
    /// Reads before the typed text, such as `Add`.
    pub verb: &'static str,
    /// Reads after it, such as `in docs`.
    pub place: String,
    /// Offered only when no row matches. Part of a known name is not a new one.
    pub only_unmatched: bool,
    pub run: RunText,
}

/// Opens a searchable list. Choosing a row closes it.
pub(super) fn open_picker(
    placeholder: &'static str,
    choices: Vec<Choice>,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let choices: Rc<[Choice]> = choices.into();
    let start = start_row(&choices);
    let source = Rc::new(move |_: &ReviewDesk| choices.clone());
    show_picker(placeholder, source, false, None, start, window, cx);
}

/// Opens a searchable list that stays open, for turning several rows on and
/// off. `choices` runs again after each one.
pub(super) fn open_toggles(
    placeholder: &'static str,
    choices: impl Fn(&ReviewDesk) -> Vec<Choice> + 'static,
    free_text: Option<FreeText>,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let source = Rc::new(move |desk: &ReviewDesk| choices(desk).into());
    show_picker(
        placeholder,
        source,
        true,
        free_text,
        first_row(),
        window,
        cx,
    );
}

/// Opens a searchable list whose rows can still arrive, and that takes text that
/// is not in it. Choosing a row closes it.
pub(super) fn open_growing_picker(
    placeholder: &'static str,
    choices: impl Fn(&ReviewDesk) -> Vec<Choice> + 'static,
    free_text: FreeText,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let source = Rc::new(move |desk: &ReviewDesk| choices(desk).into());
    show_picker(
        placeholder,
        source,
        false,
        Some(free_text),
        first_row(),
        window,
        cx,
    );
}

/// Lists the rows, again on each paint.
type Source = Rc<dyn Fn(&ReviewDesk) -> Rc<[Choice]>>;

/// `stays` is set for a list that stays open.
fn show_picker(
    placeholder: &'static str,
    source: Source,
    stays: bool,
    free_text: Option<FreeText>,
    start: Option<IndexPath>,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let desk = cx.entity().downgrade();
    let state = cx.new(|cx| CommandState::new(window, cx));
    let focus = state.clone();
    window.open_dialog(cx, move |dialog, _, cx| {
        let choices = desk.upgrade().map(|desk| source(desk.read(cx)));
        let choices = choices.unwrap_or_else(|| Rc::from([]));
        let mut command = Command::new(&state)
            .bordered(false)
            .placeholder(placeholder)
            // It would keep the rows in their order.
            .filterable(false)
            // Cuts a row in half, which shows that there are more below.
            .max_h(px(366.))
            .empty(|_, _, cx| {
                div()
                    .w_full()
                    .py_6()
                    .text_center()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child("No matches")
            });
        // Rows in the order the palette reports them, by section and row.
        let mut sections: Vec<Vec<Run>> = Vec::new();
        let query = state.read(cx).query(cx).trim().to_string();
        for group in choices.chunk_by(|a, b| a.group == b.group) {
            let matches = best_first(group, &query);
            let Some(first) = matches.first() else {
                continue;
            };
            let mut section = CommandGroup::new().items(matches.iter().map(|choice| choice.item()));
            if !first.group.is_empty() {
                section = section.label(first.group.clone());
            }
            command = command.group(section);
            sections.push(matches.iter().map(|choice| choice.run.clone()).collect());
        }
        let known = choices.iter().any(|choice| choice.label.as_str() == query);
        if let Some(free_text) = &free_text
            && !query.is_empty()
            && !known
            && (sections.is_empty() || !free_text.only_unmatched)
        {
            let label = format!("{} “{query}” {}", free_text.verb, free_text.place);
            let label = label.trim_end().to_string();
            command = command.group(
                CommandGroup::new().items([CommandItem::new().label(label).icon(IconName::Plus)]),
            );
            let run = free_text.run.clone();
            sections.push(vec![Rc::new(move |desk, window, cx| {
                run(desk, query.clone(), window, cx);
            })]);
        }
        if stays {
            command = command.footer(|_, _, cx| {
                muted("Enter turns a row on or off. Escape closes the list.", cx)
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(cx.theme().border)
            });
        }
        let desk = desk.clone();
        dialog
            .w(px(560.))
            .p_0()
            // One that is still closing would take the focus from the next.
            .entrance(DialogEntrance::None)
            .close_button(false)
            .child(dismissed_by_escape(command.on_confirm(
                move |ix, window, cx| {
                    let Some(run) = sections.get(ix.section).and_then(|rows| rows.get(ix.row))
                    else {
                        return;
                    };
                    let run = run.clone();
                    if stays {
                        // The row stays under the cursor, and typing replaces the text.
                        window.dispatch_action(Box::new(SelectAll), cx);
                    } else {
                        window.close_dialog(cx);
                    }
                    desk.update(cx, |desk, cx| {
                        if !stays {
                            window.focus(&desk.focus, cx);
                            desk.restore_diff_cursor(cx);
                        }
                        run(desk, window, cx);
                    })
                    .ok();
                },
            )))
    });
    window.on_next_frame(move |window, cx| {
        focus.update(cx, |state, cx| state.focus(window, cx));
        // The palette selects the first row by itself.
        if start != first_row() {
            select_row(focus, start, SELECT_TRIES, window, cx);
        }
    });
}

/// How many frames the rows of a new list may take. A list opened from another
/// one has none in its first frame.
const SELECT_TRIES: u8 = 5;

fn select_row(
    state: Entity<CommandState>,
    row: Option<IndexPath>,
    tries: u8,
    window: &mut Window,
    cx: &mut App,
) {
    let selected = state.update(cx, |state, cx| {
        state.set_selected_index(row, window, cx);
        state.selected_index()
    });
    if selected != row && tries > 0 {
        window.refresh();
        window.on_next_frame(move |window, cx| select_row(state, row, tries - 1, window, cx));
    }
}

/// The rows that match `query`, the ones it names first.
fn best_first<'a>(choices: &'a [Choice], query: &str) -> Vec<&'a Choice> {
    if query.is_empty() {
        return choices.iter().collect();
    }
    let query = query.to_lowercase();
    let ranked = choices
        .iter()
        .filter_map(|choice| Some((choice.rank(&query)?, choice)));
    let mut ranked: Vec<_> = ranked.collect();
    ranked.sort_by_key(|(rank, _)| *rank);
    ranked.into_iter().map(|(_, choice)| choice).collect()
}

/// The first Escape closes the list. On its own a list with a query only clears it.
fn dismissed_by_escape(command: Command) -> impl IntoElement {
    div()
        .w_full()
        .capture_action(|_: &Cancel, window, cx| {
            cx.stop_propagation();
            window.close_dialog(cx);
        })
        .child(command)
}

fn first_row() -> Option<IndexPath> {
    Some(IndexPath::new(0))
}

/// The row already in use, or the first one.
fn start_row(choices: &[Choice]) -> Option<IndexPath> {
    let mut groups = choices.chunk_by(|a, b| a.group == b.group).enumerate();
    let checked = groups.find_map(|(section, group)| {
        let row = group
            .iter()
            .position(|choice| choice.current || choice.checked)?;
        Some(IndexPath::new(row).section(section))
    });
    checked.or_else(first_row)
}

pub(crate) fn open_commands(
    desk: &mut ReviewDesk,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let thread = desk.selected_thread(cx);
    let thread = thread
        .map(|(_, thread)| thread)
        .filter(|thread| thread.anchor.is_some());
    let file = desk.current_file(cx);
    let file = file.and_then(|ix| desk.view.file_paths.get(ix));
    let selected = desk.diff().read(cx).selected_lines();
    let selected =
        selected.map(|range| anchor_for(&range, &desk.session.patch_lines(range.path())));
    let now = Now {
        on_thread: thread.is_some(),
        is_resolved: thread.is_some_and(|thread| thread.status == ThreadStatus::Resolved),
        has_rows: match desk.screen() {
            Screen::Inbox => {
                matches!(&desk.view.inbox, LoadState::Ready(items) if !items.is_empty())
            }
            _ => !desk.view.pull_requests_pane.rows.is_empty(),
        },
        has_range: selected.is_some_and(|anchor| anchor.start_line != anchor.end_line),
        is_viewed: file.is_some_and(|path| desk.view.viewed_files.contains(path)),
        is_whole: file.is_some_and(|path| desk.view.whole_files.contains(path)),
        wraps_lines: desk.wraps_lines,
        shows_file_tree: desk.shows_file_tree,
        sidebar_open: desk.sidebar_open,
    };
    let mut choices: Vec<_> = available(desk.screen(), &desk.view, now)
        .into_iter()
        .map(|command| {
            let action: Rc<dyn Action> = Rc::from(command.action);
            let run = action.clone();
            Choice {
                action: Some(action),
                ..Choice::new(command.label, move |desk, window, cx| {
                    desk.run_command(run.boxed_clone(), window, cx);
                })
                .group("Commands")
                .icon(command.icon)
            }
        })
        .collect();
    if desk.screen() == Screen::PullRequests {
        choices.extend(view_choices(&desk.view.pull_requests_pane));
    }
    if matches!(desk.screen(), Screen::Review(_)) {
        choices.extend(verdict_choices(&desk.view));
        choices.extend(metadata_choices(&desk.view));
        choices.extend(desk.selection_choices(cx));
    }
    let repositories = desk.view.pull_requests_pane.repo_counts.clone();
    choices.extend(repositories.iter().map(|(repo, _)| {
        let scope = repo.clone();
        Choice::new(format!("Go to {repo}"), move |desk, _, cx| {
            show_repository(desk, Some(scope.clone()), cx);
        })
        .group("Repositories")
        .icon(IconName::Folder)
    }));
    let pull_requests = desk.session.cached_pull_requests();
    choices.extend(pull_requests.iter().map(|item| {
        let id = item.id.clone();
        Choice::new(item.title.clone(), move |desk, _, cx| {
            desk.dispatch(Intent::SelectPullRequest(id.clone()), cx);
        })
        .group("Pull requests")
        .icon(IconName::GitPullRequest)
        .detail(short_repo(item.id.as_str()).to_string())
        .keywords([item.author_login.clone().into()])
    }));
    open_picker("Search commands and pull requests", choices, window, cx);
}

/// Every changed file, for jumping to one by name.
pub(crate) fn open_files(desk: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    let viewed = &desk.view.viewed_files;
    let current = desk.current_file(cx);
    let choices = desk.view.file_paths.iter().enumerate().map(|(ix, path)| {
        let (folder, name) = path.rsplit_once('/').unwrap_or(("", path));
        let target = path.clone();
        let detail = if viewed.contains(path) {
            format!("{folder}, viewed")
        } else {
            folder.to_string()
        };
        let choice = Choice::new(name.to_string(), move |desk, _, cx| {
            desk.dispatch(Intent::SetReviewTab(ReviewTab::Changes), cx);
            desk.dispatch(Intent::SelectFile(target.clone()), cx);
        })
        .detail(detail)
        .keywords([path.clone()])
        .group("Files");
        Choice {
            current: current == Some(ix),
            ..choice
        }
    });
    let choices: Vec<_> = choices.collect();
    open_picker("Go to file", choices, window, cx);
}

pub(crate) fn open_filters(_: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    let choices = |desk: &ReviewDesk| {
        let options = filter_options(
            &desk.view.pull_requests_pane,
            desk.session.cached_pull_requests(),
        );
        let choices = options.into_iter().map(|option| {
            let toggle = option.toggle;
            let choice = Choice::new(option.label, move |desk, _, cx| desk.dispatch(toggle(), cx))
                .group(option.group)
                .checked(option.checked)
                .keywords([option.group.into()]);
            match option.lead {
                Some(lead) => choice.lead(lead),
                None => choice,
            }
        });
        choices.collect()
    };
    open_toggles("Filter by", choices, None, window, cx);
}

pub(crate) fn open_views(desk: &mut ReviewDesk, window: &mut Window, cx: &mut Context<ReviewDesk>) {
    let pane = &desk.view.pull_requests_pane;
    let mut choices: Vec<_> = pane
        .views
        .iter()
        .map(|view| {
            let id = view.id.clone();
            Choice::new(view.name.clone(), move |desk, _, cx| {
                desk.dispatch(Intent::SelectView(id.clone()), cx);
            })
            .group("Views")
            .checked(pane.active_view_id.as_ref() == Some(&view.id))
        })
        .collect();
    choices.extend(view_choices(pane));
    open_picker("Switch view", choices, window, cx);
}

impl ReviewDesk {
    /// Palette rows for the run or the reviewer's comments under the keyboard cursor.
    fn selection_choices(&mut self, cx: &App) -> Vec<Choice> {
        let mut choices = Vec::new();
        if let Some((_, thread)) = self.selected_thread(cx) {
            for comment in thread.comments.iter().filter(|comment| comment.can_edit) {
                let (text, deleted) = (comment.body.clone(), comment.id.clone());
                let edit = ComposerTarget::Edit(comment.id.clone());
                let is_draft = comment.is_pending;
                let what = if is_draft { "draft" } else { "comment" };
                choices.push(Choice::new(
                    format!("Edit your {what} in this thread"),
                    move |desk, window, cx| desk.open_composer(&edit, &text, window, cx),
                ));
                if comment.can_delete {
                    choices.push(Choice::new(
                        format!("Delete your {what} in this thread…"),
                        move |_, window, cx| {
                            confirm_delete_comment(deleted.clone(), is_draft, window, cx);
                        },
                    ));
                }
            }
        }
        let choices = choices.into_iter();
        let mut choices: Vec<_> = choices.map(|choice| choice.group("Selected")).collect();
        if let Some(run) = self.selected_run() {
            let rerun = |name: &str, id: &str| {
                let id = id.to_string();
                let choice = Choice::new(format!("Re-run {name}"), move |desk, _, cx| {
                    let target_id = id.clone();
                    desk.dispatch(Intent::Rerun { target_id }, cx);
                });
                choice.group(run.name.clone()).icon(IconName::RefreshCw)
            };
            let jobs = run.jobs.iter();
            let jobs = jobs.filter(|job| can_rerun(job.state, &job.rerun));
            let (failed, rest): (Vec<_>, Vec<_>) =
                jobs.partition(|job| matches!(job.state, JobState::Failure | JobState::Error));
            choices.extend(failed.iter().map(|job| rerun(&job.name, &job.id)));
            if can_rerun_all(&run) {
                choices.push(rerun(&format!("all of {}", run.name), &run.id));
            }
            let rest = rest.iter().filter(|job| job.state != JobState::Skipped);
            choices.extend(rest.map(|job| rerun(&job.name, &job.id)));
        }
        choices
    }
}

pub(super) fn confirm_delete_comment(
    id: ReviewCommentId,
    is_draft: bool,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let (title, detail) = if is_draft {
        ("Delete this draft?", "You cannot undo it.")
    } else {
        (
            "Delete this comment?",
            "It disappears for everyone, and you cannot undo it.",
        )
    };
    confirm(
        title,
        detail,
        "Delete",
        move |desk, _, cx| desk.dispatch(Intent::DeleteComment(id.clone()), cx),
        window,
        cx,
    );
}

/// Asks before deleting something that cannot be brought back.
pub(crate) fn confirm(
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    ok: impl Into<SharedString>,
    run: impl Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    confirm_with(
        ButtonVariant::Danger,
        title,
        detail,
        ok,
        run,
        |_, _, _| {},
        window,
        cx,
    );
}

/// `back` runs when the reviewer decides against it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn confirm_with(
    variant: ButtonVariant,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    ok: impl Into<SharedString>,
    run: impl Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
    back: impl Fn(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let desk = cx.entity().downgrade();
    let (title, detail, ok) = (title.into(), detail.into(), ok.into());
    let (run, back) = (Rc::new(run), Rc::new(back));
    // The button that Enter presses is the one that stands out.
    let cancel = if variant == ButtonVariant::Danger {
        ButtonVariant::Primary
    } else {
        ButtonVariant::default()
    };
    window.open_alert_dialog(cx, move |dialog, _, _| {
        let (desk, run) = (desk.clone(), run.clone());
        let (back_desk, back) = (desk.clone(), back.clone());
        dialog
            .title(title.clone())
            .description(detail.clone())
            .entrance(DialogEntrance::None)
            .show_cancel(true)
            .button_props(
                DialogButtonProps::default()
                    .ok_text(ok.clone())
                    .ok_variant(variant)
                    .cancel_variant(cancel),
            )
            .on_ok(move |_, window, cx| {
                // The keys that send a comment must not delete one.
                if variant == ButtonVariant::Danger
                    && cx
                        .try_global::<AcceptedBySendKeys>()
                        .is_some_and(|keys| keys.0)
                {
                    return false;
                }
                desk.update(cx, |desk, cx| run(desk, window, cx)).ok();
                true
            })
            .on_cancel(move |_, window, cx| {
                back_desk.update(cx, |desk, cx| back(desk, window, cx)).ok();
                true
            })
    });
    // A dialog focuses Cancel. That suits deleting, but Enter must not quietly
    // drop something the reviewer just asked for.
    if variant != ButtonVariant::Danger {
        window.on_next_frame(|window, _| {
            window.on_next_frame(|window, cx| window.focus_next(cx));
        });
    }
}

/// Asks for one line of text. The dialog stays open while `accept` refuses it.
#[allow(clippy::too_many_arguments)]
pub(crate) fn open_text_prompt(
    _: &mut ReviewDesk,
    title: impl Into<SharedString>,
    detail: impl Into<SharedString>,
    initial: &str,
    ok: &'static str,
    accept: impl Fn(
        &mut ReviewDesk,
        &str,
        &mut Window,
        &mut Context<ReviewDesk>,
    ) -> Result<(), SharedString>
    + 'static,
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
) {
    let desk = cx.entity().downgrade();
    let (title, detail) = (title.into(), detail.into());
    let initial = initial.to_string();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("Name")
            .default_value(initial)
    });
    let refused: Rc<RefCell<Option<SharedString>>> = Rc::default();
    let accept = Rc::new(accept);
    let focus = input.clone();
    window.open_alert_dialog(cx, move |dialog, _, cx: &mut App| {
        let (desk, accept) = (desk.clone(), accept.clone());
        let (value, refusal) = (input.clone(), refused.clone());
        let message = refused.borrow().clone();
        dialog
            .title(title.clone())
            .when(!detail.is_empty(), |dialog| {
                dialog.description(detail.clone())
            })
            .entrance(DialogEntrance::None)
            .show_cancel(true)
            .button_props(DialogButtonProps::default().ok_text(ok))
            .child(
                v_flex()
                    .w_full()
                    .gap_1()
                    .child(Input::new(&input).small())
                    .children(message.map(|message| {
                        div().text_xs().text_color(cx.theme().danger).child(message)
                    })),
            )
            .on_ok(move |_, window, cx| {
                let text = value.read(cx).value().to_string();
                let result = desk.update(cx, |desk, cx| accept(desk, &text, window, cx));
                match result {
                    Ok(Err(message)) => {
                        *refusal.borrow_mut() = Some(message);
                        window.refresh();
                        false
                    }
                    _ => true,
                }
            })
    });
    window.on_next_frame(move |window, cx| {
        focus.update(cx, |input, cx| {
            input.focus(window, cx);
        });
        // Typing replaces the text that was there.
        window.dispatch_action(Box::new(SelectAll), cx);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn words_match_in_any_order_and_the_label_wins() {
        let labels = Choice::new("Change labels…", |_, _, _| {});
        let labels = labels.keywords(["add".into(), "tag".into()]);
        assert_eq!(labels.rank("change"), Some(0));
        assert_eq!(labels.rank("label"), Some(1));
        assert_eq!(labels.rank("labels change"), Some(2));
        assert_eq!(labels.rank("add label"), Some(3));
        assert_eq!(labels.rank("add milestone"), None);
    }
}
