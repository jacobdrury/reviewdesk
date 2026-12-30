//! Keyboard commands. Every one is also in the command palette.

use gpui_kit::assets::IconName;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::dialog::Confirm;
use gpui_kit::component::diff::{DiffLineRange, DiffMode};
use gpui_kit::{
    Action, App, Bounds, ClipboardItem, Context, Div, Focusable as _, Global,
    InteractiveElement as _, KeyBinding, ListOffset, Pixels, PlatformInput, ScrollDelta,
    ScrollEvent, ScrollStrategy, SharedString, UniformListScrollHandle, Window, actions, point, px,
};
use reviewdesk_core::{
    Job, JobState, Pipeline, PullRequestListRow, ReviewSubmitEvent, ThreadId, ThreadStatus,
};

use crate::app::{COMFORTABLE_SPLIT_WIDTH, Reveal, ReviewDesk, Screen, after_next_frame};
use crate::composers::ComposerTarget;
use crate::diff_cursor::{Step, anchor_for};
use crate::review_session::{
    Intent, LoadState, MetadataDock, Notice, NoticeKind, ReviewTab, SessionView, SidebarTab,
    ThreadView, Undo,
};
use crate::ui::{confirm_with, open_commands, open_files, open_filters, open_views};

pub(crate) const KEY_CONTEXT: &str = "ReviewDesk";
/// Single letters must not fire while the reviewer types or uses a menu.
const LETTERS: &str = "ReviewDesk && !Input && !PopupMenu && !Dialog";

/// One wheel notch, for scrolling text with the keyboard.
const SCROLL_STEP: f32 = 90.;

actions!(
    review_desk,
    [
        Quit,
        SelectNext,
        PageDown,
        PageUp,
        SpaceDown,
        SpaceUp,
        GoToStart,
        GoToEnd,
        AcceptDialog,
        SelectPrevious,
        LineDown,
        LineUp,
        ExtendDown,
        ExtendUp,
        Open,
        Back,
        MarkDone,
        UndoLast,
        ShowInbox,
        ShowPullRequests,
        ShowOverview,
        ShowPipelines,
        ShowConversation,
        ShowChanges,
        ShowCommands,
        ShowFilters,
        ShowViews,
        ShowFiles,
        ToggleViewed,
        NextFile,
        PreviousFile,
        AddComment,
        StartReview,
        ChooseApprove,
        ChooseComment,
        ChooseRequestChanges,
        ToggleResolved,
        ToggleHideResolved,
        ToggleMetadata,
        ToggleSidebar,
        ToggleFileTree,
        FindInDiff,
        FindNext,
        FindPrevious,
        NextThread,
        PreviousThread,
        ToggleDiffLayout,
        ToggleWrap,
        ToggleSingleFile,
        ToggleWholeFile,
        OpenInBrowser,
        CopyLink,
        CopyBranch,
        CopyReference,
        Refresh,
    ]
);

pub fn init(cx: &mut App) {
    let app = Some(KEY_CONTEXT);
    let letters = Some(LETTERS);
    cx.bind_keys([
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-k", ShowCommands, app),
        KeyBinding::new("?", ShowCommands, letters),
        KeyBinding::new("cmd-r", Refresh, app),
        KeyBinding::new("cmd-1", ShowInbox, app),
        KeyBinding::new("cmd-2", ShowPullRequests, app),
        KeyBinding::new("cmd-b", ToggleSidebar, app),
        KeyBinding::new("escape", Back, app),
        KeyBinding::new("cmd-enter", AcceptDialog, Some("Dialog")),
        KeyBinding::new("down", LineDown, letters),
        KeyBinding::new("up", LineUp, letters),
        KeyBinding::new("shift-down", ExtendDown, letters),
        KeyBinding::new("shift-up", ExtendUp, letters),
        KeyBinding::new("pagedown", PageDown, letters),
        KeyBinding::new("pageup", PageUp, letters),
        KeyBinding::new("space", SpaceDown, letters),
        KeyBinding::new("shift-space", SpaceUp, letters),
        KeyBinding::new("end", GoToEnd, letters),
        KeyBinding::new("home", GoToStart, letters),
        KeyBinding::new("cmd-down", GoToEnd, letters),
        KeyBinding::new("cmd-up", GoToStart, letters),
        KeyBinding::new("j", SelectNext, letters),
        KeyBinding::new("k", SelectPrevious, letters),
        KeyBinding::new("enter", Open, letters),
        KeyBinding::new("e", MarkDone, letters),
        KeyBinding::new("cmd-z", UndoLast, letters),
        KeyBinding::new("1", ShowOverview, letters),
        KeyBinding::new("2", ShowPipelines, letters),
        KeyBinding::new("3", ShowConversation, letters),
        KeyBinding::new("4", ShowChanges, letters),
        KeyBinding::new("f", ShowFilters, letters),
        // One of these two applies on any screen. The other passes the key on.
        KeyBinding::new("v", ShowViews, letters),
        KeyBinding::new("v", ToggleViewed, letters),
        KeyBinding::new("cmd-p", ShowFiles, app),
        KeyBinding::new("cmd-f", FindInDiff, app),
        KeyBinding::new("cmd-g", FindNext, app),
        KeyBinding::new("cmd-shift-g", FindPrevious, app),
        KeyBinding::new("n", NextFile, letters),
        KeyBinding::new("p", PreviousFile, letters),
        KeyBinding::new("c", AddComment, letters),
        KeyBinding::new("r", StartReview, letters),
        KeyBinding::new("alt-1", ChooseApprove, app),
        KeyBinding::new("alt-2", ChooseComment, app),
        KeyBinding::new("alt-3", ChooseRequestChanges, app),
        KeyBinding::new("x", ToggleResolved, letters),
        KeyBinding::new("t", NextThread, letters),
        KeyBinding::new("shift-t", PreviousThread, letters),
        KeyBinding::new("b", ToggleFileTree, letters),
        KeyBinding::new("h", ToggleHideResolved, letters),
        KeyBinding::new("m", ToggleMetadata, letters),
        KeyBinding::new("d", ToggleDiffLayout, letters),
        KeyBinding::new("w", ToggleWrap, letters),
        KeyBinding::new("a", ToggleSingleFile, letters),
        KeyBinding::new("u", ToggleWholeFile, letters),
        KeyBinding::new("o", OpenInBrowser, letters),
        KeyBinding::new("y", CopyLink, letters),
        KeyBinding::new("shift-y", CopyBranch, letters),
    ]);
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(accept_dialog);
}

/// Whether the dialog on screen is being accepted with the keys that send a
/// comment. They must not delete one.
pub(crate) struct AcceptedBySendKeys(pub bool);

impl Global for AcceptedBySendKeys {}

/// Presses the button that Enter would, even when Tab moved the focus.
fn accept_dialog(_: &AcceptDialog, cx: &mut App) {
    let Some(window) = cx.windows().first().copied() else {
        return;
    };
    cx.defer(move |cx| {
        cx.set_global(AcceptedBySendKeys(true));
        window
            .update(cx, |_, window, cx| {
                window.dispatch_action(Box::new(Confirm { secondary: false }), cx);
            })
            .ok();
        cx.defer(|cx| cx.set_global(AcceptedBySendKeys(false)));
    });
}

pub(crate) const BRANCH_COPIED: &str = "Branch name copied";
pub(crate) const NO_THREADS: &str = "No threads on these changes";

/// A command the palette offers on the current screen.
pub(crate) struct Command {
    pub label: SharedString,
    pub icon: IconName,
    pub action: Box<dyn Action>,
}

/// What the words of some commands depend on.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Now {
    /// Whether the keyboard is on a thread, which takes replies, and not on a
    /// plain comment.
    pub on_thread: bool,
    /// Whether that thread is resolved.
    pub is_resolved: bool,
    /// Whether the list on screen has any rows.
    pub has_rows: bool,
    /// Whether more than one line is selected in the Diff.
    pub has_range: bool,
    pub is_viewed: bool,
    /// Whether the current file shows its unchanged lines too.
    pub is_whole: bool,
    pub wraps_lines: bool,
    pub shows_file_tree: bool,
    pub sidebar_open: bool,
}

/// Commands that do something on this screen, most specific first.
pub(crate) fn available(screen: Screen, view: &SessionView, now: Now) -> Vec<Command> {
    let on_thread = now.on_thread;
    let resolve = if now.is_resolved {
        "Reopen the selected thread"
    } else {
        "Resolve the selected thread"
    };
    let mut commands = Vec::new();
    let mut add = |label: &'static str, icon: IconName, action: Box<dyn Action>| {
        commands.push(Command {
            label: label.into(),
            icon,
            action,
        });
    };
    match screen {
        Screen::Inbox | Screen::PullRequests if !now.has_rows => {}
        Screen::Inbox => {
            add("Open", IconName::ArrowRight, Box::new(Open));
            add("Mark as done", IconName::Check, Box::new(MarkDone));
        }
        Screen::PullRequests => {
            add("Open", IconName::ArrowRight, Box::new(Open));
            add(
                "Filter the list",
                IconName::ListFilter,
                Box::new(ShowFilters),
            );
            add("Switch view", IconName::Layers, Box::new(ShowViews));
            add("Copy link", IconName::Copy, Box::new(CopyLink));
            add(
                "Open on GitHub",
                IconName::ExternalLink,
                Box::new(OpenInBrowser),
            );
        }
        Screen::Review(tab) => {
            match tab {
                ReviewTab::Conversation => {
                    add(
                        "Write a comment",
                        IconName::MessageSquarePlus,
                        Box::new(AddComment),
                    );
                    if on_thread {
                        add(
                            "Reply to the selected thread",
                            IconName::Reply,
                            Box::new(Open),
                        );
                        add(resolve, IconName::Check, Box::new(ToggleResolved));
                    } else if !view.shared_threads.is_empty() {
                        add(
                            "Quote the selected comment",
                            IconName::Reply,
                            Box::new(Open),
                        );
                    }
                    let mut threads = view.shared_threads.iter();
                    if threads.any(|thread| thread.status == ThreadStatus::Resolved) {
                        add(
                            if view.hide_resolved_threads {
                                "Show resolved threads"
                            } else {
                                "Hide resolved threads"
                            },
                            IconName::Eye,
                            Box::new(ToggleHideResolved),
                        );
                    }
                }
                ReviewTab::Changes if view.file_paths.is_empty() => {
                    if matches!(view.patch_index, LoadState::Error(_)) {
                        add("Try again", IconName::RefreshCw, Box::new(Refresh));
                    }
                }
                ReviewTab::Changes => {
                    if on_thread {
                        add(
                            "Reply to the selected thread",
                            IconName::Reply,
                            Box::new(Open),
                        );
                        add(resolve, IconName::Check, Box::new(ToggleResolved));
                    }
                    if !on_thread || now.has_range {
                        add(
                            if now.has_range {
                                "Comment on these lines"
                            } else {
                                "Comment on this line"
                            },
                            IconName::MessageSquarePlus,
                            Box::new(AddComment),
                        );
                    }
                    add("Next change", IconName::ArrowDown, Box::new(SelectNext));
                    add(
                        "Previous change",
                        IconName::ArrowUp,
                        Box::new(SelectPrevious),
                    );
                    add(
                        if now.is_viewed {
                            "Mark this file as not viewed"
                        } else {
                            "Mark this file as viewed"
                        },
                        IconName::Check,
                        Box::new(ToggleViewed),
                    );
                    add("Find in changes", IconName::Search, Box::new(FindInDiff));
                    add(
                        "Next unresolved thread",
                        IconName::MessageSquare,
                        Box::new(NextThread),
                    );
                    add(
                        "Previous unresolved thread",
                        IconName::MessageSquare,
                        Box::new(PreviousThread),
                    );
                    add("Next file", IconName::ArrowDown, Box::new(NextFile));
                    add("Previous file", IconName::ArrowUp, Box::new(PreviousFile));
                    add(
                        "Switch between split and unified",
                        IconName::Columns2,
                        Box::new(ToggleDiffLayout),
                    );
                    add(
                        if now.wraps_lines {
                            "Stop wrapping long lines"
                        } else {
                            "Wrap long lines"
                        },
                        IconName::TextWrap,
                        Box::new(ToggleWrap),
                    );
                    add(
                        if now.shows_file_tree {
                            "Hide the file tree"
                        } else {
                            "Show the file tree"
                        },
                        IconName::FolderTree,
                        Box::new(ToggleFileTree),
                    );
                    let words = match view.focused_file {
                        Some(_) => "Show all files",
                        None => "Show only this file",
                    };
                    add(words, IconName::FileDiff, Box::new(ToggleSingleFile));
                    let words = if now.is_whole {
                        "Hide the unchanged lines of this file"
                    } else {
                        "Show every line of this file"
                    };
                    add(words, IconName::FileText, Box::new(ToggleWholeFile));
                }
                ReviewTab::Pipelines => {
                    add(
                        "Open the job's page",
                        IconName::ExternalLink,
                        Box::new(Open),
                    );
                }
                ReviewTab::Overview => {}
            }
            add(
                "Review changes",
                IconName::CircleCheck,
                Box::new(StartReview),
            );
            if view.open_notification.is_some() {
                add("Mark as done", IconName::Check, Box::new(MarkDone));
            }
            if !view.file_paths.is_empty() {
                add("Go to file", IconName::FileSearch, Box::new(ShowFiles));
            }
            add("Go to Overview", IconName::FileText, Box::new(ShowOverview));
            add("Go to Pipelines", IconName::Play, Box::new(ShowPipelines));
            add(
                "Go to Conversation",
                IconName::MessagesSquare,
                Box::new(ShowConversation),
            );
            add("Go to Changes", IconName::FileDiff, Box::new(ShowChanges));
            add(
                match view.metadata_dock {
                    MetadataDock::Open => "Hide metadata",
                    MetadataDock::Hidden => "Show metadata",
                },
                IconName::PanelRight,
                Box::new(ToggleMetadata),
            );
            add(
                "Open on GitHub",
                IconName::ExternalLink,
                Box::new(OpenInBrowser),
            );
            add("Copy link", IconName::Copy, Box::new(CopyLink));
            if view.ready_detail().is_some() {
                add(
                    "Copy branch name",
                    IconName::GitBranch,
                    Box::new(CopyBranch),
                );
            }
            add(
                "Copy repository and number",
                IconName::Copy,
                Box::new(CopyReference),
            );
            add("Back to the list", IconName::ArrowLeft, Box::new(Back));
        }
    }
    add(
        if now.sidebar_open {
            "Hide the sidebar"
        } else {
            "Show the sidebar"
        },
        IconName::PanelLeft,
        Box::new(ToggleSidebar),
    );
    add("Go to Inbox", IconName::Inbox, Box::new(ShowInbox));
    add(
        "Go to Pull requests",
        IconName::GitPullRequest,
        Box::new(ShowPullRequests),
    );
    add("Refresh", IconName::RefreshCw, Box::new(Refresh));
    commands
}

pub(crate) fn bind_actions(root: Div, cx: &mut Context<ReviewDesk>) -> Div {
    root.on_action(cx.listener(|this, _: &SelectNext, window, cx| {
        this.step(1, Step::Change, window, cx);
    }))
    .on_action(cx.listener(|this, _: &SelectPrevious, window, cx| {
        this.step(-1, Step::Change, window, cx);
    }))
    .on_action(cx.listener(|this, _: &PageDown, window, cx| this.page(Page::By(1), window, cx)))
    .on_action(cx.listener(|this, _: &PageUp, window, cx| this.page(Page::By(-1), window, cx)))
    .on_action(cx.listener(|this, _: &SpaceDown, window, cx| {
        this.page_with_space(Page::By(1), window, cx);
    }))
    .on_action(cx.listener(|this, _: &SpaceUp, window, cx| {
        this.page_with_space(Page::By(-1), window, cx);
    }))
    .on_action(cx.listener(|this, _: &GoToStart, window, cx| this.page(Page::Start, window, cx)))
    .on_action(cx.listener(|this, _: &GoToEnd, window, cx| this.page(Page::End, window, cx)))
    .on_action(cx.listener(|this, _: &LineDown, window, cx| {
        this.step(1, Step::Line { extend: false }, window, cx);
    }))
    .on_action(cx.listener(|this, _: &LineUp, window, cx| {
        this.step(-1, Step::Line { extend: false }, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ExtendDown, window, cx| {
        this.step(1, Step::Line { extend: true }, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ExtendUp, window, cx| {
        this.step(-1, Step::Line { extend: true }, window, cx);
    }))
    .on_action(cx.listener(|this, _: &Open, window, cx| this.open_selected(window, cx)))
    .on_action(cx.listener(|this, _: &Back, window, cx| this.go_back(window, cx)))
    .on_action(cx.listener(|this, _: &MarkDone, _, cx| this.mark_done(cx)))
    .on_action(cx.listener(|this, _: &UndoLast, window, cx| this.undo(None, window, cx)))
    .on_action(cx.listener(|this, _: &ShowInbox, _, cx| {
        this.dispatch(Intent::SelectSidebarTab(SidebarTab::Inbox), cx);
    }))
    .on_action(cx.listener(|this, _: &ShowPullRequests, _, cx| {
        // The second press leaves the repository, like a click in the sidebar.
        let next = match this.screen() {
            Screen::PullRequests => Intent::SetRepoScope { repo: None },
            _ => Intent::SelectSidebarTab(SidebarTab::PullRequests),
        };
        this.dispatch(next, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowOverview, window, cx| {
        this.show_tab(ReviewTab::Overview, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowPipelines, window, cx| {
        this.show_tab(ReviewTab::Pipelines, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowConversation, window, cx| {
        this.show_tab(ReviewTab::Conversation, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowChanges, window, cx| {
        this.show_tab(ReviewTab::Changes, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowCommands, window, cx| {
        open_commands(this, window, cx);
    }))
    .on_action(cx.listener(|this, _: &ShowFilters, window, cx| {
        if this.screen() == Screen::PullRequests {
            open_filters(this, window, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &ShowViews, window, cx| {
        if this.screen() == Screen::PullRequests {
            open_views(this, window, cx);
        } else {
            cx.propagate();
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleViewed, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Changes) {
            this.toggle_viewed(cx);
        } else {
            cx.propagate();
        }
    }))
    .on_action(cx.listener(|this, _: &ShowFiles, window, cx| {
        if matches!(this.screen(), Screen::Review(_)) {
            open_files(this, window, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &NextFile, _, cx| this.step_file(1, cx)))
    .on_action(cx.listener(|this, _: &PreviousFile, _, cx| this.step_file(-1, cx)))
    .on_action(cx.listener(|this, _: &AddComment, window, cx| this.add_comment(window, cx)))
    .on_action(cx.listener(|this, _: &StartReview, window, cx| this.open_review(window, cx)))
    .on_action(cx.listener(|this, _: &ChooseApprove, _, cx| {
        this.choose_verdict(ReviewSubmitEvent::Approve, cx);
    }))
    .on_action(cx.listener(|this, _: &ChooseComment, _, cx| {
        this.choose_verdict(ReviewSubmitEvent::Comment, cx);
    }))
    .on_action(cx.listener(|this, _: &ChooseRequestChanges, _, cx| {
        this.choose_verdict(ReviewSubmitEvent::RequestChanges, cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleResolved, window, cx| {
        if let Some((_, thread)) = this.selected_thread(cx) {
            this.toggle_resolved(&thread, window, cx);
        } else if this.screen() == Screen::Review(ReviewTab::Changes) {
            let has_threads = this.view.shared_threads.iter().any(|t| t.anchor.is_some());
            this.hint(
                if has_threads {
                    "Press T to go to a thread first"
                } else {
                    NO_THREADS
                },
                cx,
            );
        }
    }))
    .on_action(cx.listener(|this, _: &NextThread, window, cx| this.step_thread(1, window, cx)))
    .on_action(cx.listener(|this, _: &PreviousThread, window, cx| {
        this.step_thread(-1, window, cx);
    }))
    .on_action(cx.listener(|this, _: &FindInDiff, window, cx| {
        if matches!(this.screen(), Screen::Review(_)) {
            this.show_tab(ReviewTab::Changes, window, cx);
            this.open_find(window, cx);
        } else {
            // The palette finds pull requests.
            open_commands(this, window, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &FindNext, window, cx| this.step_find(1, window, cx)))
    .on_action(cx.listener(|this, _: &FindPrevious, window, cx| this.step_find(-1, window, cx)))
    .on_action(cx.listener(|this, _: &ToggleFileTree, _, cx| this.toggle_file_tree(cx)))
    .on_action(cx.listener(|this, _: &ToggleHideResolved, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Conversation) {
            this.dispatch(Intent::ToggleHideResolvedThreads, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleMetadata, _, cx| {
        if matches!(this.screen(), Screen::Review(_)) {
            this.dispatch(Intent::ToggleMetadataDock, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleSidebar, _, cx| {
        this.toggle_sidebar(cx);
    }))
    .on_action(cx.listener(|this, _: &ToggleDiffLayout, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Changes) {
            if this.diff_layout == DiffMode::Split {
                this.choose_layout(DiffMode::Unified, cx);
            } else {
                // Without room now, it splits as soon as there is some.
                this.choose_layout(DiffMode::Split, cx);
                if let Some(why) = this.too_narrow_to_split() {
                    this.hint(why, cx);
                }
            }
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleWrap, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Changes) {
            this.wraps_lines = !this.wraps_lines;
            this.hint(
                if this.wraps_lines {
                    "Line wrap is on"
                } else {
                    "Line wrap is off"
                },
                cx,
            );
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleWholeFile, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Changes) {
            this.toggle_whole_file(cx);
        }
    }))
    .on_action(cx.listener(|this, _: &ToggleSingleFile, _, cx| {
        if this.screen() == Screen::Review(ReviewTab::Changes) {
            this.toggle_single_file(cx);
        }
    }))
    .on_action(cx.listener(|this, _: &OpenInBrowser, _, cx| this.open_in_browser(cx)))
    .on_action(cx.listener(|this, _: &CopyLink, _, cx| {
        if let Some(url) = this.web_url() {
            this.copy(url, "Link copied", cx);
        }
    }))
    .on_action(cx.listener(|this, _: &CopyBranch, _, cx| {
        let detail = this.view.ready_detail();
        if let Some(branch) = detail.map(|detail| detail.head_ref.clone()) {
            this.copy(branch, BRANCH_COPIED, cx);
        }
    }))
    .on_action(cx.listener(|this, _: &CopyReference, _, cx| {
        if let Some(id) = &this.view.selected_id {
            this.copy(id.as_str().to_string(), "Repository and number copied", cx);
        }
    }))
    .on_action(cx.listener(|this, _: &Refresh, _, cx| this.dispatch(Intent::Refresh, cx)))
}

/// How far Page Down, End, and their opposites go.
#[derive(Debug, Clone, Copy)]
enum Page {
    By(isize),
    Start,
    End,
}

/// What stays in view of the last screenful of text.
const PAGE_OVERLAP: Pixels = px(60.);
/// Farther than any text goes.
const WHOLE_TEXT: Pixels = px(100_000_000.);

/// Scrolls what is at the center of `pane` as a wheel does.
fn scroll_at(pane: Bounds<Pixels>, distance: Pixels, window: &mut Window, cx: &mut App) {
    let pointer = window.mouse_position();
    let mut scroll = |position, y| {
        let event = ScrollEvent {
            position,
            delta: ScrollDelta::Pixels(point(px(0.), y)),
            ..Default::default()
        };
        window.dispatch_event(PlatformInput::Scroll(event), cx);
    };
    scroll(pane.center(), -distance);
    // The event moved the pointer as far as the window knows.
    scroll(pointer, px(0.));
}

/// How many of a list's `count` rows fit on screen.
fn rows_shown(list: &UniformListScrollHandle, count: usize) -> usize {
    let size = list.0.borrow().last_item_size.unwrap_or_default();
    let part = size.item.height / size.contents.height.max(px(1.));
    (count as f32 * part) as usize
}

/// Identifies a Pull requests row for the keyboard cursor.
pub(crate) fn row_key(row: &PullRequestListRow) -> String {
    match row {
        PullRequestListRow::Group { key, .. } => format!("group:{key}"),
        PullRequestListRow::Item { item, .. } => item.id.as_str().to_string(),
    }
}

impl ReviewDesk {
    /// Takes the keyboard back from a button, which would keep Enter. The Diff
    /// keeps it for its own keys.
    fn leave_button(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.diff().focus_handle(cx).is_focused(window) {
            window.focus(&self.focus, cx);
        }
    }

    fn show_tab(&mut self, tab: ReviewTab, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_button(window, cx);
        if matches!(self.screen(), Screen::Review(_)) {
            self.dispatch(Intent::SetReviewTab(tab), cx);
        }
    }

    /// Moves the cursor in a list or the Diff, or scrolls text. Lists move by
    /// one row whatever the `step`.
    fn step(&mut self, delta: isize, step: Step, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_button(window, cx);
        let view = self.view.clone();
        match self.screen() {
            Screen::Inbox => {
                if let LoadState::Ready(items) = &view.inbox
                    && let Some(ix) = self
                        .inbox_cursor
                        .step(delta, items.len(), |ix| items[ix].id.clone())
                {
                    self.inbox_scroll
                        .scroll_to_item(ix, ScrollStrategy::Nearest);
                }
            }
            Screen::PullRequests => {
                let rows = self.pull_request_rows();
                if let Some(ix) = self
                    .pull_requests_cursor
                    .step(delta, rows.len(), |ix| row_key(&rows[ix]))
                {
                    self.reveal_pull_request_row(ix);
                }
            }
            Screen::Review(ReviewTab::Overview) => {
                self.overview
                    .state
                    .scroll_by(px(SCROLL_STEP * delta as f32));
            }
            Screen::Review(ReviewTab::Conversation) => {
                let threads = self.conversation_threads();
                let key_at = |ix: usize| threads[ix].id.clone();
                let cursor = &mut self.conversation_cursor;
                let from = cursor.resolve(threads.len(), key_at);
                let near = from.and_then(|ix| self.conversation.step_from_view(ix, delta));
                let next = match near {
                    Some(ix) => {
                        cursor.set(ix, key_at(ix));
                        Some(ix)
                    }
                    None => cursor.step(delta, threads.len(), key_at),
                };
                if let Some(ix) = next {
                    self.conversation.reveal(ix);
                }
            }
            Screen::Review(ReviewTab::Pipelines) => {
                if let LoadState::Ready(snapshot) = &view.pipelines
                    && let Some(ix) =
                        self.pipelines_cursor
                            .step(delta, snapshot.pipelines.len(), |ix| {
                                snapshot.pipelines[ix].id.clone()
                            })
                {
                    self.pipelines_scroll
                        .scroll_to_item(ix, ScrollStrategy::Nearest);
                }
            }
            Screen::Review(ReviewTab::Changes) => self.move_diff_cursor(step, delta, window, cx),
        }
        cx.notify();
    }

    /// A focused button takes Space itself.
    fn page_with_space(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let diff = self.diff().focus_handle(cx);
        if self.focus.is_focused(window) || diff.is_focused(window) {
            self.page(page, window, cx);
        } else {
            cx.propagate();
        }
    }

    /// Moves the cursor of a list, or scrolls text, by a screenful or all the way.
    fn page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        let screen = self.screen();
        let rows = match screen {
            Screen::Inbox => match &self.view.inbox {
                LoadState::Ready(items) => Some((&self.inbox_scroll, items.len())),
                _ => return,
            },
            Screen::PullRequests => {
                let count = self.pull_request_rows().len();
                Some((&self.pull_requests_scroll, count))
            }
            Screen::Review(ReviewTab::Pipelines) => match &self.view.pipelines {
                LoadState::Ready(snapshot) => {
                    Some((&self.pipelines_scroll, snapshot.pipelines.len()))
                }
                _ => return,
            },
            Screen::Review(_) => None,
        };
        if let Some((list, count)) = rows {
            let shown = rows_shown(list, count);
            let delta = match page {
                Page::By(pages) => pages * shown.saturating_sub(1).max(1) as isize,
                Page::Start => -(count as isize),
                Page::End => count as isize,
            };
            self.step(delta, Step::Change, window, cx);
            return;
        }
        let list = match screen {
            Screen::Review(ReviewTab::Conversation) => Some(&self.conversation.state),
            Screen::Review(ReviewTab::Overview) => Some(&self.overview.state),
            _ => None,
        };
        if let (Some(list), Page::Start | Page::End) = (list, page) {
            // Rows that were never drawn have no height yet, so a distance
            // would fall short.
            let item_ix = match page {
                Page::Start => 0,
                _ => list.item_count(),
            };
            list.scroll_to(ListOffset {
                item_ix,
                offset_in_item: px(0.),
            });
            if screen == Screen::Review(ReviewTab::Conversation) {
                let threads = self.conversation_threads();
                let ix = item_ix.min(threads.len().saturating_sub(1));
                if let Some(thread) = threads.get(ix) {
                    self.conversation_cursor.set(ix, thread.id.clone());
                }
            }
            cx.notify();
            return;
        }
        let pane = match list {
            Some(list) => Some(list.viewport_bounds()),
            None => self.painted.pane.get(),
        };
        let Some(pane) = pane else {
            return;
        };
        let distance = match page {
            Page::By(pages) => (pane.size.height - PAGE_OVERLAP) * pages as f32,
            Page::Start => -WHOLE_TEXT,
            Page::End => WHOLE_TEXT,
        };
        // The Diff has no call for this. A wheel event moves exactly as far as it
        // says, past wrapped lines and threads too.
        window.defer(cx, move |window, cx| scroll_at(pane, distance, window, cx));
        self.pages += 1;
        let asked = self.pages;
        if matches!(page, Page::End) {
            // The last rows get their real heights once they are drawn.
            after_next_frame(window, cx, move |this, window, cx| {
                if this.pages != asked {
                    return;
                }
                window.defer(cx, move |window, cx| scroll_at(pane, distance, window, cx));
            });
        }
    }

    fn open_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.focus.is_focused(window) {
            // A focused button handles Enter itself.
            cx.propagate();
            return;
        }
        let view = self.view.clone();
        match self.screen() {
            Screen::Inbox => {
                if let LoadState::Ready(items) = &view.inbox
                    && let Some(ix) = self
                        .inbox_cursor
                        .resolve(items.len(), |ix| items[ix].id.clone())
                {
                    self.inbox_cursor.set(ix, items[ix].id.clone());
                    self.dispatch(Intent::SelectNotification(items[ix].id.clone()), cx);
                }
            }
            Screen::PullRequests => {
                let rows = self.pull_request_rows();
                if let Some(ix) = self.place_pull_requests_cursor(&rows) {
                    self.open_pull_request_row(ix, &rows[ix], cx);
                }
            }
            Screen::Review(ReviewTab::Conversation) => {
                if let Some((_, thread)) = self.selected_thread(cx) {
                    self.answer(&thread, window, cx);
                }
            }
            Screen::Review(ReviewTab::Pipelines) => {
                let run = self.selected_run();
                if let Some(url) = run.and_then(|run| job_to_read(&run)?.web_url.clone()) {
                    self.browse(&url, cx);
                }
            }
            Screen::Review(ReviewTab::Changes) => match self.selected_thread(cx) {
                Some((_, thread)) => self.answer(&thread, window, cx),
                None => self.add_comment(window, cx),
            },
            Screen::Review(ReviewTab::Overview) => {}
        }
    }

    /// Opens a reply to a thread, and the thread too when it is folded.
    fn answer(&mut self, thread: &ThreadView, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_folded(thread) {
            self.expanded_threads.insert(thread.id.clone());
        }
        if thread.anchor.is_some() {
            let reply = ComposerTarget::Reply(thread.id.clone());
            self.open_composer(&reply, "", window, cx);
        } else {
            self.quote(thread, window, cx);
        }
    }

    /// Answers a plain comment, which GitHub cannot thread, by quoting it.
    fn quote(&mut self, thread: &ThreadView, window: &mut Window, cx: &mut Context<Self>) {
        self.open_composer(&ComposerTarget::Timeline, "", window, cx);
        let written = self.composer_text(&ComposerTarget::Timeline, cx);
        let (Some(id), Some(comment)) = (&self.view.selected_id, thread.comments.first()) else {
            return;
        };
        // Text that is already there may be a half-written answer.
        if written.is_none_or(|text| text.trim().is_empty())
            && let Some(input) = self.composers.get(id, &ComposerTarget::Timeline)
        {
            let text = quoted(&comment.body);
            input.clone().update(cx, |input, cx| {
                let end = text.len();
                input.set_value(text, window, cx);
                input.set_selected_range(end..end, cx);
            });
        }
    }

    /// The run under the Pipelines cursor.
    pub(crate) fn selected_run(&self) -> Option<Pipeline> {
        if self.screen() != Screen::Review(ReviewTab::Pipelines) {
            return None;
        }
        let LoadState::Ready(snapshot) = &self.view.pipelines else {
            return None;
        };
        let runs = &snapshot.pipelines;
        let ix = self
            .pipelines_cursor
            .resolve(runs.len(), |ix| runs[ix].id.clone())?;
        Some(runs[ix].clone())
    }

    /// The Pull requests row under the keyboard cursor. It starts on the first
    /// pull request, not on the group heading above it.
    pub(crate) fn place_pull_requests_cursor(
        &mut self,
        rows: &[PullRequestListRow],
    ) -> Option<usize> {
        let first = || {
            rows.iter()
                .position(|row| matches!(row, PullRequestListRow::Item { .. }))
        };
        if self.pull_requests_cursor.is_unset()
            && let Some(ix) = first()
        {
            self.pull_requests_cursor.set(ix, row_key(&rows[ix]));
        }
        let ix = self
            .pull_requests_cursor
            .resolve(rows.len(), |ix| row_key(&rows[ix]))?;
        let is_item = |ix: &usize| matches!(rows[*ix], PullRequestListRow::Item { .. });
        if self.pull_requests_cursor.is_on(&row_key(&rows[ix])) || is_item(&ix) {
            return Some(ix);
        }
        // Its row is gone and a heading took the place.
        let near = (ix..rows.len()).find(is_item);
        near.or_else(|| (0..ix).rev().find(is_item)).or(Some(ix))
    }

    pub(crate) fn open_pull_request_row(
        &mut self,
        ix: usize,
        row: &PullRequestListRow,
        cx: &mut Context<Self>,
    ) {
        self.pull_requests_cursor.set(ix, row_key(row));
        match row {
            PullRequestListRow::Group { key, .. } => self.toggle_collapsed_group(key, cx),
            PullRequestListRow::Item { item, .. } => {
                self.dispatch(Intent::SelectPullRequest(item.id.clone()), cx);
            }
        }
    }

    fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.is_finding(window, cx) {
            self.close_find(window, cx);
        } else if self.review_open {
            self.review_open = false;
            window.focus(&self.focus, cx);
            cx.notify();
        } else if let Some(target) = self.unused_composer(window, cx) {
            self.close_composer(&target, window, cx);
        } else if !self.focus.is_focused(window) {
            window.focus(&self.focus, cx);
        } else if self.close_find(window, cx) {
            // It stays open while the reviewer reads.
        } else if self.clear_diff_cursor(cx) {
            cx.notify();
        } else if self.view.focused_file.is_some() {
            self.dispatch(Intent::ShowAllFiles, cx);
        } else if matches!(self.screen(), Screen::Review(_)) {
            self.dispatch(Intent::BackToPullRequests, cx);
        } else {
            cx.propagate();
        }
    }

    fn unused_composer(&self, window: &Window, cx: &App) -> Option<ComposerTarget> {
        let id = self.view.selected_id.as_ref()?;
        self.composers.focused_unused(id, window, cx)
    }

    fn mark_done(&mut self, cx: &mut Context<Self>) {
        let view = self.view.clone();
        let id = match (self.screen(), &view.inbox) {
            (Screen::Review(_), _) => view.open_notification.clone(),
            (Screen::Inbox, LoadState::Ready(items)) => self
                .inbox_cursor
                .resolve(items.len(), |ix| items[ix].id.clone())
                .map(|ix| {
                    // Remember the place, so the cursor lands on the next row.
                    self.inbox_cursor.set(ix, items[ix].id.clone());
                    items[ix].id.clone()
                }),
            _ => None,
        };
        if let Some(id) = id {
            self.finish_notification(id, cx);
        }
    }

    /// The thread that the keyboard acts on: the one under the Conversation
    /// cursor, or the one below the selected line in Changes.
    pub(crate) fn selected_thread(&mut self, cx: &App) -> Option<(usize, ThreadView)> {
        match self.screen() {
            Screen::Review(ReviewTab::Conversation) => {}
            Screen::Review(ReviewTab::Changes) => return self.thread_at_diff_cursor(cx),
            _ => return None,
        }
        let threads = self.conversation_threads();
        let ix = self
            .conversation_cursor
            .resolve(threads.len(), |ix| threads[ix].id.clone())?;
        Some((ix, threads[ix].clone()))
    }

    /// Whether Conversation shows only one line of this thread.
    pub(crate) fn is_folded(&self, thread: &ThreadView) -> bool {
        thread.status == ThreadStatus::Resolved && !self.expanded_threads.contains(&thread.id)
    }

    /// Opens or closes a resolved thread.
    pub(crate) fn toggle_folded(
        &mut self,
        id: &ThreadId,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.expanded_threads.remove(id) {
            self.expanded_threads.insert(id.clone());
            self.reveal_card(id, Reveal::Top, window, cx);
        }
        cx.notify();
    }

    pub(crate) fn toggle_resolved(
        &mut self,
        thread: &ThreadView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if thread.anchor.is_none() {
            // GitHub only resolves threads on lines.
            return;
        }
        let status = match thread.status {
            ThreadStatus::Open => ThreadStatus::Resolved,
            ThreadStatus::Resolved => ThreadStatus::Open,
            ThreadStatus::Outdated => return,
        };
        self.dispatch(
            Intent::SetThreadStatus {
                thread_id: thread.id.as_str().to_string(),
                status,
            },
            cx,
        );
        if self.screen() == Screen::Review(ReviewTab::Conversation) {
            // It folds to one line or opens again.
            self.reveal_card(&thread.id, Reveal::Top, window, cx);
        }
    }

    pub(crate) fn toggle_sidebar(&mut self, cx: &mut Context<Self>) {
        self.sidebar_open = !self.sidebar_open;
        cx.notify();
    }

    pub(crate) fn toggle_file_tree(&mut self, cx: &mut Context<Self>) {
        if self.screen() == Screen::Review(ReviewTab::Changes) {
            self.wants_file_tree = Some(!self.shows_file_tree);
            cx.notify();
        }
    }

    pub(crate) fn choose_layout(&mut self, mode: DiffMode, cx: &mut Context<Self>) {
        if mode == DiffMode::Split && self.wants_file_tree == Some(true) {
            // Split goes before the tree when there is no room for both.
            self.wants_file_tree = None;
        }
        if mode == DiffMode::Split
            && self.shows_file_tree
            && self.split_room - self.file_tree_width < COMFORTABLE_SPLIT_WIDTH
        {
            self.hint("File tree hidden to make room. Press B to show it.", cx);
        }
        self.dispatch(Intent::SetDiffMode(mode), cx);
    }

    /// Shows only the file being read, or every file again.
    pub(crate) fn toggle_single_file(&mut self, cx: &mut Context<Self>) {
        if self.view.focused_file.is_some() {
            self.dispatch(Intent::ShowAllFiles, cx);
            return;
        }
        let current = self.current_file(cx);
        if let Some(path) = current.and_then(|ix| self.view.file_paths.get(ix).cloned()) {
            self.dispatch(Intent::FocusFile(path), cx);
        }
    }

    /// Shows every line of the file being read, or only its changes again.
    fn toggle_whole_file(&mut self, cx: &mut Context<Self>) {
        let current = self.current_file(cx);
        if let Some(path) = current.and_then(|ix| self.view.file_paths.get(ix).cloned()) {
            self.dispatch(Intent::ToggleWholeFile(path), cx);
        }
    }

    fn step_file(&mut self, delta: isize, cx: &mut Context<Self>) {
        let paths = &self.view.file_paths;
        if self.screen() != Screen::Review(ReviewTab::Changes) || paths.is_empty() {
            return;
        }
        let next = match self.current_file(cx) {
            Some(ix) => ix.saturating_add_signed(delta).min(paths.len() - 1),
            None => 0,
        };
        self.go_to_file(paths[next].clone(), cx);
    }

    /// Marks the current file as viewed and goes to the next one that is not.
    fn toggle_viewed(&mut self, cx: &mut Context<Self>) {
        let current = self.current_file(cx);
        let Some(path) = current.and_then(|ix| self.view.file_paths.get(ix).cloned()) else {
            return;
        };
        let viewed = !self.view.viewed_files.contains(&path);
        self.set_viewed(&path, viewed, cx);
    }

    pub(crate) fn set_viewed(&mut self, path: &SharedString, viewed: bool, cx: &mut Context<Self>) {
        let marked = path.clone();
        self.dispatch(
            Intent::SetFileViewed {
                path: marked,
                viewed,
            },
            cx,
        );
        if !viewed {
            return;
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        self.notify(
            Notice {
                kind: NoticeKind::Undo(Undo::Viewed(path.clone())),
                message: format!("{name} viewed").into(),
            },
            cx,
        );
        match self.view.next_unviewed(path) {
            Some(next) => self.go_to_file(next, cx),
            None => {
                let (kind, message) = (NoticeKind::AllViewed, "You have viewed every file".into());
                self.notify(Notice { kind, message }, cx);
            }
        }
    }

    /// Scrolls to `path`, or shows only it when the Diff shows one file.
    pub(crate) fn go_to_file(&mut self, path: SharedString, cx: &mut Context<Self>) {
        self.reveal_tree_row(&path);
        // The next line or change step starts from the new file.
        self.clear_diff_cursor(cx);
        let intent = if self.view.focused_file.is_some() {
            Intent::FocusFile(path)
        } else {
            Intent::SelectFile(path)
        };
        self.dispatch(intent, cx);
    }

    /// Returns whether there was a cursor on screen.
    fn clear_diff_cursor(&mut self, cx: &mut Context<Self>) -> bool {
        if self.screen() != Screen::Review(ReviewTab::Changes) {
            return false;
        }
        self.last_cursor = None;
        self.diff().update(cx, |diff, cx| {
            let had_cursor = diff.selected_lines().is_some();
            diff.set_selected_lines(None, cx);
            had_cursor
        })
    }

    fn add_comment(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.screen() {
            Screen::Review(ReviewTab::Changes) => {
                if self.painted.left_cursor() {
                    self.clear_diff_cursor(cx);
                }
                if self.diff().read(cx).selected_lines().is_none() {
                    self.select_line_in_view(window, cx);
                }
                let Some(range) = self.diff().read(cx).selected_lines() else {
                    return;
                };
                // The thread it marks as selected gets the comment, unless the
                // reviewer chose other lines.
                let anchor = anchor_for(&range, &self.session.patch_lines(range.path()));
                let is_line = anchor.start_line == anchor.end_line;
                match self.thread_at_diff_cursor(cx) {
                    Some((_, thread))
                        if thread.status == ThreadStatus::Open
                            && (is_line || thread.anchor.as_ref() == Some(&anchor)) =>
                    {
                        self.open_composer(&ComposerTarget::Reply(thread.id), "", window, cx);
                    }
                    _ => self.open_composer(&ComposerTarget::Line(anchor), "", window, cx),
                }
            }
            Screen::Review(_) => {
                self.show_tab(ReviewTab::Conversation, window, cx);
                self.open_composer(&ComposerTarget::Timeline, "", window, cx);
            }
            Screen::Inbox | Screen::PullRequests => {}
        }
    }

    pub(crate) fn comment_on_lines(
        &mut self,
        range: &DiffLineRange,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let anchor = anchor_for(range, &self.session.patch_lines(range.path()));
        self.open_composer(&ComposerTarget::Line(anchor), "", window, cx);
    }

    pub(crate) fn open_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.view.ready_detail().is_none() {
            return;
        }
        if self.view.verdict_barred(self.review_event).is_some()
            || self.review_event == ReviewSubmitEvent::Approve && self.view.has_approved()
        {
            self.review_event = ReviewSubmitEvent::Comment;
        }
        self.review_open = true;
        self.toasts
            .retain(|toast| toast.kind != NoticeKind::AllViewed);
        self.open_composer(&ComposerTarget::Summary, "", window, cx);
    }

    pub(crate) fn choose_verdict(&mut self, event: ReviewSubmitEvent, cx: &mut Context<Self>) {
        if !self.review_open {
            cx.propagate();
            return;
        }
        if self.view.verdict_barred(event).is_some() {
            return;
        }
        self.review_event = event;
        cx.notify();
    }

    pub(crate) fn confirm_discard_review(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let drafts = match self.view.draft_count {
            0 => "the pending review".into(),
            1 => "1 draft comment".into(),
            count => format!("{count} draft comments"),
        };
        let summary = self.composer_text(&ComposerTarget::Summary, cx);
        let kept = match summary {
            Some(text) if !text.trim().is_empty() => " and keeps your summary",
            _ => "",
        };
        // Two layers of text on top of each other are hard to read.
        self.review_open = false;
        cx.notify();
        confirm_with(
            ButtonVariant::Danger,
            "Discard your drafts?",
            format!("This deletes {drafts}{kept}. You cannot undo it."),
            "Discard",
            |desk, _, cx| {
                desk.dispatch(Intent::DiscardPendingReview, cx);
            },
            |desk, window, cx| desk.open_review(window, cx),
            window,
            cx,
        );
    }

    fn open_in_browser(&mut self, cx: &mut Context<Self>) {
        if let Some(url) = self.web_url() {
            self.browse(&url, cx);
        }
    }

    pub(crate) fn browse(&mut self, url: &str, cx: &mut Context<Self>) {
        // The demo's addresses lead nowhere.
        if cfg!(feature = "demo") {
            self.hint("This would open in your browser", cx);
        } else {
            cx.open_url(url);
        }
    }

    pub(crate) fn copy(&mut self, text: String, done: &'static str, cx: &mut Context<Self>) {
        // The demo leaves the clipboard of whoever runs it alone.
        if !cfg!(feature = "demo") {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
        let (kind, message) = (NoticeKind::Success, done.into());
        self.notify(Notice { kind, message }, cx);
    }

    /// The address of the pull request that is open or under the cursor.
    fn web_url(&mut self) -> Option<String> {
        match self.screen() {
            Screen::Review(_) => self
                .view
                .ready_detail()
                .map(|detail| &detail.web_url)
                .or_else(|| Some(&self.view.list_item.as_ref()?.web_url))
                .cloned(),
            Screen::PullRequests => {
                let rows = self.pull_request_rows();
                self.place_pull_requests_cursor(&rows)
                    .and_then(|ix| match &rows[ix] {
                        PullRequestListRow::Item { item, .. } => Some(item.web_url.clone()),
                        PullRequestListRow::Group { .. } => None,
                    })
            }
            Screen::Inbox => None,
        }
    }

    /// Runs a palette command as if its key had been pressed. The palette is
    /// already closed, and focus is back on the desk.
    pub(crate) fn run_command(
        &mut self,
        action: Box<dyn Action>,
        window: &mut Window,
        _: &mut Context<Self>,
    ) {
        window.on_next_frame(move |window, cx| window.dispatch_action(action, cx));
    }
}

/// The job a reviewer most likely wants to read: a failed one, else the first.
fn job_to_read(run: &Pipeline) -> Option<&Job> {
    let failed = |job: &&Job| matches!(job.state, JobState::Failure | JobState::Error);
    run.jobs.iter().find(failed).or(run.jobs.first())
}

/// Markdown that quotes `body`, with room to answer below it.
fn quoted(body: &str) -> String {
    let quote: String = body.lines().map(|line| format!("> {line}\n")).collect();
    format!("{quote}\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quoting_marks_every_line_and_leaves_room_to_answer() {
        assert_eq!(quoted("one\n\ntwo"), "> one\n> \n> two\n\n");
    }
}
