//! Thin GPUI shell: chrome, Effect driver, and Render over [`ReviewSession`].

use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Sizable as _, TitleBar, WindowExt as _,
    button::{Button, ButtonVariants as _},
    diff::{DiffFile, DiffLinePosition, DiffLineRange, DiffMode, DiffSide, DiffState},
    h_flex, v_flex,
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, FocusHandle, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, ScrollHandle, ScrollStrategy, SharedString,
    Styled as _, Subscription, Task, UniformListScrollHandle, Window, WindowAppearance, div,
    prelude::FluentBuilder as _, px,
};
use reviewdesk_core::{
    DiffAnchor, DraftFilter, LocalStoreError, NotificationListOptions, NotificationQuery,
    NotificationThreadId, Provider, ProviderError, PullRequestId, PullRequestListOptions,
    PullRequestListQuery, PullRequestListRow, ReviewCommentId, ReviewSubmitEvent, ThreadId,
    ThreadStatus, find_suggestion,
};
use tokio::runtime::Runtime;

use crate::PULL_REQUESTS_REFRESH;
use crate::commands::{KEY_CONTEXT, ToggleSidebar, bind_actions, row_key};
use crate::composers::{ComposerTarget, Composers, composer_intent};
use crate::diff_cursor::{Painted, range_of};
use crate::diff_find::Find;
use crate::lists::next_in_group;
use crate::lists::{ListCursor, Memo, SyncedList};
use crate::messages::repo_and_number;
use crate::metadata_write::apply_metadata_write;
use crate::overview_body::OverviewRow;
use crate::patch_index::{LoadedPatch, load_patch};
use crate::review_session::{
    Effect, Intent, LoadState, MetadataDock, Notice, NoticeKind, ReviewSession, ReviewTab,
    SessionView, SidebarTab, ThreadView, Undo,
};
use crate::review_writeback::{ThreadsWrite, apply_threads_write};
use crate::sync::{
    AppLocalStore, mark_notification_done_via_provider, mark_notification_read_via_provider,
    rerun_check_via_store, sync_inbox_from_provider, sync_pull_requests_from_provider,
};
use crate::theme::{
    Appearance, ToastIntent, apply_sync_result, discover_macos, missing_theme_notification,
    should_sync_on_activation,
};
use crate::ui::{
    METADATA_WIDTH, SIDEBAR_WIDTH, VisibleTreeRow, position, render_inbox, render_pull_requests,
    render_review_pane, render_sidebar, render_toasts,
};

/// How long Undo stays available after Done.
const DONE_UNDO_WINDOW: Duration = Duration::from_secs(10);
/// A failure takes longer to read than good news.
const MESSAGE_WINDOW: Duration = Duration::from_secs(5);
const ERROR_WINDOW: Duration = Duration::from_secs(12);
/// Quitting waits at most this long for the last Done marks to reach the Provider.
const QUIT_FLUSH: Duration = Duration::from_secs(2);

fn appearance_from_window(window: &Window) -> Appearance {
    appearance_from_system(window.appearance())
}

pub(crate) fn appearance_from_system(appearance: WindowAppearance) -> Appearance {
    match appearance {
        WindowAppearance::Dark | WindowAppearance::VibrantDark => Appearance::Dark,
        WindowAppearance::Light | WindowAppearance::VibrantLight => Appearance::Light,
    }
}

fn map_store_error(error: LocalStoreError) -> ProviderError {
    ProviderError::other(error.to_string())
}

/// Below this, split columns break most lines of code in the middle.
const MIN_SPLIT_WIDTH: Pixels = px(700.);
/// The file tree makes room rather than leave split columns less than this.
pub(crate) const COMFORTABLE_SPLIT_WIDTH: Pixels = px(900.);
/// From here on, split columns hold most lines of code whole.
const ROOMY_SPLIT_WIDTH: Pixels = px(1100.);

/// How every message about too little room for Split begins.
const TOO_NARROW: &str = "Too narrow to split";

/// Folding fewer unchanged lines than this saves next to no room.
const MIN_FOLDED_LINES: usize = 6;

/// What fills the window beside the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Screen {
    Inbox,
    PullRequests,
    Review(ReviewTab),
}

/// Which edge of a card matters when it is taller than the room for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Reveal {
    Top,
    Bottom,
}

/// The Diff takes longer than a frame to take in more changed lines than this.
const HEAVY_LINES: usize = 5_000;
/// How long a composer that the Diff has yet to scroll to keeps the focus.
const FRAMES_TO_SCROLL: usize = 30;

/// Runs `then` once the next frame has been drawn.
pub(crate) fn after_next_frame(
    window: &mut Window,
    cx: &mut Context<ReviewDesk>,
    then: impl FnOnce(&mut ReviewDesk, &mut Window, &mut Context<ReviewDesk>) + 'static,
) {
    cx.on_next_frame(window, move |_, window, cx| {
        // This callback runs before the frame that draws the change.
        cx.on_next_frame(window, then);
        cx.notify();
    });
}

/// Background work that a newer request of the same kind replaces.
#[derive(Default)]
struct Tasks {
    inbox_query: Option<Task<()>>,
    pull_requests_query: Option<Task<()>>,
    inbox_poll: Option<Task<()>>,
    detail: Option<Task<()>>,
    patch: Option<Task<()>>,
    threads: Option<Task<()>>,
    pipelines: Option<Task<()>>,
}

type VisiblePullRequests = Arc<[PullRequestListRow]>;
type VisibleFiles = Arc<[VisibleTreeRow]>;

/// Window Entity: session kernel, GPUI-only state, and Effect execution.
pub struct ReviewDesk {
    pub(crate) session: ReviewSession,
    /// What the session looks like after the last intent.
    pub(crate) view: Arc<SessionView>,
    provider: Arc<dyn Provider>,
    store: Arc<AppLocalStore>,
    runtime: Arc<Runtime>,
    pub(crate) focus: FocusHandle,
    pub(crate) composers: Composers,
    pub(crate) review_open: bool,
    /// The keyboard moved the Diff cursor last. The Diff's `+` would cover the
    /// start of the line.
    pub(crate) hides_add_button: bool,
    pub(crate) review_event: ReviewSubmitEvent,
    /// Keeps Tab inside the review popover.
    pub(crate) review_focus: FocusHandle,
    /// Actions whose toast still offers Undo, newest last.
    pub(crate) toasts: Vec<Toast>,
    /// The composer that opened but is not on screen yet, and how many frames
    /// it still has.
    awaited_focus: Option<(FocusHandle, usize)>,
    /// Set after removing an entry in Metadata, until the pointer moves. The
    /// next entry takes the place under the pointer.
    pub(crate) hold_removals: bool,
    next_toast: u64,
    pub(crate) sidebar_open: bool,
    /// The width the Diff can have for Split.
    pub(crate) split_room: Pixels,
    /// Counts the times the reviewer paged through text.
    pub(crate) pages: u64,
    pub(crate) wraps_lines: bool,
    pub(crate) views_scroll: ScrollHandle,
    /// The view tab last scrolled to, and the room it had.
    pub(crate) revealed_view: (Option<usize>, bool, Pixels),
    /// The layout last drawn.
    pub(crate) diff_layout: DiffMode,
    pub(crate) file_tree_width: Pixels,

    pub(crate) inbox_scroll: UniformListScrollHandle,
    pub(crate) inbox_cursor: ListCursor<NotificationThreadId>,

    pub(crate) pull_requests_scroll: UniformListScrollHandle,
    pub(crate) pull_requests_cursor: ListCursor<String>,
    collapsed_groups: Arc<HashSet<String>>,
    visible_pull_requests: Memo<[PullRequestListRow], HashSet<String>, VisiblePullRequests>,

    pub(crate) overview: SyncedList<PullRequestId, OverviewRow>,

    pub(crate) conversation: SyncedList<PullRequestId, ThreadView>,
    pub(crate) conversation_cursor: ListCursor<ThreadId>,
    /// Resolved threads the reviewer opened. The others show one line.
    pub(crate) expanded_threads: HashSet<ThreadId>,
    /// Long comments that the reviewer opened in full.
    pub(crate) long_comments: HashSet<ReviewCommentId>,
    /// Show the newest comment the next time Conversation draws.
    pub(crate) reveal_last_thread: bool,
    /// Show the end of this thread the next time Conversation draws.
    pub(crate) grown_thread: Option<ThreadId>,
    /// The review goes out when the comments being saved are part of it.
    pub(crate) sends_review: bool,
    open_threads: Memo<[ThreadView], (), Arc<[ThreadView]>>,
    /// Never changes, so `open_threads` depends on the threads alone.
    unit: Arc<()>,

    pub(crate) pipelines_scroll: UniformListScrollHandle,
    pub(crate) jobs_scroll: UniformListScrollHandle,
    pub(crate) pipelines_cursor: ListCursor<String>,

    all_files: DiffPane,
    /// Shows one file. Separate, so going back to all files keeps their
    /// scroll position and highlighting.
    single_file: DiffPane,
    /// A commented line to scroll to once the Diff has its file.
    reveal: Option<DiffAnchor>,
    /// Index of the file at the top of the Diff, marked in the tree.
    pub(crate) reading_file: Option<usize>,
    pub(crate) painted: Painted,
    pub(crate) files_scroll: UniformListScrollHandle,
    collapsed_dirs: Arc<HashSet<String>>,
    visible_files: Memo<[gpui_kit::SharedString], HashSet<String>, VisibleFiles>,
    installed_scroll_request: u64,
    /// The search box in Changes, while it is open.
    pub(crate) find: Option<Find>,
    /// The selected lines of the last frame.
    pub(crate) last_cursor: Option<DiffLineRange>,
    /// Whether a dialog is open or was in the last frame.
    pub(crate) behind_dialog: bool,
    /// Whether the reviewer opened or closed the file tree. Until then it
    /// depends on the room.
    pub(crate) wants_file_tree: Option<bool>,
    /// Whether the last frame showed it.
    pub(crate) shows_file_tree: bool,
    /// The Diff gets its files after the frame that opens the tab.
    pub(crate) installing: bool,
    /// The line that the Diff last went back to.
    pub(crate) kept_line: Option<DiffLinePosition>,
    /// The file the Diff showed alone when it was last synced.
    focused_alone: Option<SharedString>,
    /// Viewed files as last folded in the Diff of all files.
    folded_files: Arc<HashSet<SharedString>>,
    /// The files that the Diff last showed every line of.
    whole_files: Arc<HashSet<SharedString>>,

    tasks: Tasks,
    _subscriptions: Vec<Subscription>,
    skip_next_activation_sync: bool,
}

impl ReviewDesk {
    pub fn new(
        provider: Arc<dyn Provider>,
        store: Arc<AppLocalStore>,
        runtime: Arc<Runtime>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        window.set_window_title("Review Desk");
        let mut session = ReviewSession::new();
        let view = session.view();
        let mut this = Self {
            session,
            view,
            provider,
            store,
            runtime,
            focus: cx.focus_handle(),
            composers: Composers::default(),
            review_open: false,
            hides_add_button: false,
            review_event: ReviewSubmitEvent::Comment,
            review_focus: cx.focus_handle(),
            toasts: Vec::new(),
            awaited_focus: None,
            hold_removals: false,
            next_toast: 0,
            sidebar_open: true,
            split_room: MIN_SPLIT_WIDTH,
            pages: 0,
            wraps_lines: true,
            views_scroll: ScrollHandle::new(),
            revealed_view: (None, false, px(0.)),
            diff_layout: DiffMode::Unified,
            file_tree_width: px(260.),
            inbox_scroll: UniformListScrollHandle::new(),
            inbox_cursor: ListCursor::default(),
            pull_requests_scroll: UniformListScrollHandle::new(),
            pull_requests_cursor: ListCursor::default(),
            collapsed_groups: Arc::default(),
            visible_pull_requests: Memo::default(),
            overview: SyncedList::default(),
            conversation: SyncedList::default(),
            conversation_cursor: ListCursor::default(),
            expanded_threads: HashSet::new(),
            long_comments: HashSet::new(),
            reveal_last_thread: false,
            grown_thread: None,
            sends_review: false,
            open_threads: Memo::default(),
            unit: Arc::new(()),
            pipelines_scroll: UniformListScrollHandle::new(),
            jobs_scroll: UniformListScrollHandle::new(),
            pipelines_cursor: ListCursor::default(),
            all_files: DiffPane::new(cx),
            single_file: DiffPane::new(cx),
            reveal: None,
            reading_file: None,
            painted: Painted::default(),
            files_scroll: UniformListScrollHandle::new(),
            collapsed_dirs: Arc::default(),
            visible_files: Memo::default(),
            installed_scroll_request: 0,
            find: None,
            last_cursor: None,
            behind_dialog: false,
            wants_file_tree: None,
            shows_file_tree: true,
            installing: false,
            kept_line: None,
            focused_alone: None,
            folded_files: Arc::default(),
            whole_files: Arc::default(),
            tasks: Tasks::default(),
            _subscriptions: Vec::new(),
            skip_next_activation_sync: false,
        };
        this.sync_theme(window, cx);
        this.skip_next_activation_sync = true;
        this._subscriptions = vec![
            cx.observe(&this.all_files.state, |this, _, cx| this.follow_diff(cx)),
            cx.observe_window_appearance(window, |this, window, cx| this.sync_theme(window, cx)),
            cx.observe_window_activation(window, |this, window, cx| {
                if window.is_window_active()
                    && should_sync_on_activation(&mut this.skip_next_activation_sync)
                {
                    this.sync_theme(window, cx);
                }
            }),
            cx.on_app_quit(|this, _| {
                this.flush_done();
                async {}
            }),
        ];
        every(Duration::from_secs(60), cx, |_, cx| cx.notify());
        window.focus(&this.focus, cx);
        this.dispatch(Intent::Boot, cx);
        this
    }

    pub(crate) fn dispatch(&mut self, intent: Intent, cx: &mut Context<Self>) {
        let effects = self.session.apply(intent);
        let previous = std::mem::replace(&mut self.view, self.session.view());
        if previous.selected_id != self.view.selected_id
            || previous.review_tab != self.view.review_tab
            || previous.sidebar_tab != self.view.sidebar_tab
        {
            self.forget_hints();
        }
        if previous.selected_id != self.view.selected_id {
            self.review_open = false;
            self.review_event = ReviewSubmitEvent::Comment;
            self.pipelines_cursor = ListCursor::default();
            self.conversation_cursor = ListCursor::default();
            self.collapsed_dirs = Arc::default();
            // The files of the last pull request can hold 100 MB.
            self.all_files.install(&Arc::from([]), self.diff_layout, cx);
            self.single_file
                .install(&Arc::from([]), self.diff_layout, cx);
            self.find = None;
            self.reveal = None;
            self.reading_file = None;
            self.focused_alone = None;
            self.installing = false;
            self.painted.forget_files();
            self.expanded_threads.clear();
            self.long_comments.clear();
            self.reveal_last_thread = false;
            self.grown_thread = None;
            self.sends_review = false;
            // Their buttons would act on the wrong pull request.
            self.toasts.retain(|toast| {
                !matches!(
                    toast.kind,
                    NoticeKind::AllViewed | NoticeKind::Undo(Undo::Viewed(_) | Undo::Discarded(_))
                )
            });
            self.follow_opened();
        }
        if !matches!(previous.patch_index, LoadState::Ready(()))
            && matches!(self.view.patch_index, LoadState::Ready(()))
        {
            // Threads show their code now, which makes them taller.
            self.conversation.state.remeasure();
        }
        let (old, new) = (&previous.pull_requests_pane, &self.view.pull_requests_pane);
        if old.active_view_id != new.active_view_id
            || old.working_filter != new.working_filter
            || old.repo_scope != new.repo_scope
        {
            self.pull_requests_cursor = ListCursor::default();
            self.pull_requests_scroll
                .scroll_to_item_strict(0, ScrollStrategy::Top);
        } else if !Arc::ptr_eq(&old.rows, &new.rows) {
            self.hold_place(&old.rows);
        }
        for effect in effects {
            self.run_effect(effect, cx);
        }
        self.sync_diff_widget(cx);
        if previous.selected_id != self.view.selected_id {
            // The last reference to the old files. Freeing them takes a while.
            cx.background_spawn(async move { drop(previous) }).detach();
        }
        cx.notify();
    }

    /// Puts both list cursors on the pull request that opened, however it was
    /// opened, so going back lands on it.
    fn follow_opened(&mut self) {
        let view = self.view.clone();
        let Some(id) = &view.selected_id else {
            return;
        };
        if let (Some(opened), LoadState::Ready(threads)) = (&view.open_notification, &view.inbox)
            && let Some(ix) = threads.iter().position(|thread| thread.id == *opened)
        {
            self.inbox_cursor.follow_to(ix, opened);
            self.inbox_scroll
                .scroll_to_item(ix, ScrollStrategy::Nearest);
        }
        // The list keeps its own place while the reviewer works in the Inbox.
        if view.sidebar_tab != SidebarTab::PullRequests {
            return;
        }
        let rows = self.pull_request_rows();
        let ix = rows
            .iter()
            .position(|row| matches!(row, PullRequestListRow::Item { item, .. } if item.id == *id));
        if let Some(ix) = ix {
            self.pull_requests_cursor
                .follow_to(ix, &id.as_str().to_string());
            self.reveal_pull_request_row(ix);
        }
    }

    /// Keeps the Pull requests cursor where it was when its pull request leaves
    /// the group, as one does once it is reviewed. The next one takes over.
    fn hold_place(&mut self, old: &[PullRequestListRow]) {
        let new = self.view.pull_requests_pane.rows.clone();
        let Some(next) = self
            .pull_requests_cursor
            .key()
            .and_then(|key| next_in_group(old, &new, key))
        else {
            return;
        };
        let rows = self.pull_request_rows();
        if let Some(ix) = rows.iter().position(|row| row_key(row) == next) {
            self.pull_requests_cursor.set(ix, next);
            if self.view.selected_id.is_some() {
                self.reveal_pull_request_row(ix);
            }
        }
    }

    /// Leaves room for the heading pinned over the first row.
    pub(crate) fn reveal_pull_request_row(&self, ix: usize) {
        self.pull_requests_scroll
            .scroll_to_item_with_offset(ix, ScrollStrategy::Nearest, 1);
    }

    pub(crate) fn screen(&self) -> Screen {
        match (&self.view.selected_id, self.view.sidebar_tab) {
            (Some(_), _) => Screen::Review(self.view.review_tab),
            (None, SidebarTab::Inbox) => Screen::Inbox,
            (None, SidebarTab::PullRequests) => Screen::PullRequests,
        }
    }

    pub(crate) fn toggle_collapsed_group(&mut self, key: &str, cx: &mut Context<Self>) {
        toggle(&mut self.collapsed_groups, key);
        cx.notify();
    }

    pub(crate) fn toggle_collapsed_dir(&mut self, path: &str, cx: &mut Context<Self>) {
        toggle(&mut self.collapsed_dirs, path);
        cx.notify();
    }

    pub(crate) fn is_group_collapsed(&self, key: &str) -> bool {
        self.collapsed_groups.contains(key)
    }

    /// Pull requests list rows outside collapsed groups.
    pub(crate) fn pull_request_rows(&mut self) -> VisiblePullRequests {
        self.visible_pull_requests.get(
            &self.view.pull_requests_pane.rows,
            &self.collapsed_groups,
            |rows, collapsed| reviewdesk_core::visible_list_rows(rows.to_vec(), collapsed).into(),
        )
    }

    /// Changes tree rows outside collapsed directories.
    pub(crate) fn file_rows(&mut self) -> VisibleFiles {
        self.visible_files.get(
            &self.view.file_paths,
            &self.collapsed_dirs,
            |paths, collapsed| crate::ui::visible_file_tree_rows(paths, collapsed).into(),
        )
    }

    /// Threads shown in Conversation, without resolved ones when those are hidden.
    pub(crate) fn conversation_threads(&mut self) -> Arc<[ThreadView]> {
        if !self.view.hide_resolved_threads {
            return self.view.shared_threads.clone();
        }
        self.open_threads
            .get(&self.view.shared_threads, &self.unit, |threads, ()| {
                threads
                    .iter()
                    .filter(|thread| thread.status != ThreadStatus::Resolved)
                    .cloned()
                    .collect()
            })
    }

    /// Opens the composer for `target` and puts the cursor in it.
    pub(crate) fn open_composer(
        &mut self,
        target: &ComposerTarget,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(id) = self.view.selected_id.clone() else {
            return;
        };
        if let ComposerTarget::Line(anchor) = target
            && !self.session.takes_comment(anchor)
        {
            self.hint("GitHub only takes comments on or near a change", cx);
            return;
        }
        let input = self.composers.ensure(&id, target, text, window, cx);
        if let ComposerTarget::Line(anchor) = target {
            self.place_diff_cursor(range_of(anchor), self.composer_room(), window, cx);
        }
        if let ComposerTarget::Reply(thread) = target {
            self.conversation_cursor.follow(thread);
            self.reveal_card(thread, Reveal::Bottom, window, cx);
        }
        if let ComposerTarget::Edit(comment) = target {
            let mut threads = self.view.shared_threads.iter();
            let holds = |thread: &&ThreadView| thread.comments.iter().any(|c| c.id == *comment);
            if let Some(thread) = threads.find(holds).map(|thread| thread.id.clone()) {
                self.reveal_card(&thread, Reveal::Bottom, window, cx);
            }
        }
        cx.notify();
        if *target == ComposerTarget::Summary {
            // The popover has to open first.
            window.on_next_frame(move |window, cx| {
                input.update(cx, |input, cx| input.focus(window, cx));
            });
            return;
        }
        input.update(cx, |input, cx| input.focus(window, cx));
        self.awaited_focus = Some((input.read(cx).focus_handle(cx), FRAMES_TO_SCROLL));
    }

    /// Adds the lines of a new comment to its box as a suggested change, with
    /// the cursor at the end of them.
    pub(crate) fn suggest_change(
        &mut self,
        anchor: &DiffAnchor,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let target = ComposerTarget::Line(anchor.clone());
        let input = self.view.selected_id.as_ref();
        let Some(input) = input
            .and_then(|id| self.composers.get(id, &target))
            .cloned()
        else {
            return;
        };
        let code = self.code_to_replace(anchor);
        input.update(cx, |input, cx| {
            let before = input.value();
            let before = before.trim_end();
            if before.contains("```suggestion") {
                input.focus(window, cx);
                return;
            }
            let gap = if before.is_empty() { "" } else { "\n\n" };
            let text = format!("{before}{gap}```suggestion\n{code}");
            input.set_value(format!("{text}\n```"), window, cx);
            input.set_selected_range(text.len()..text.len(), cx);
            input.focus(window, cx);
        });
        // The click takes the highlight off the lines after this.
        let anchor = anchor.clone();
        after_next_frame(window, cx, move |this, _, cx| {
            let range = range_of(&anchor);
            this.diff()
                .update(cx, |diff, cx| diff.set_selected_lines(Some(range), cx));
        });
        cx.notify();
    }

    /// Scrolls to a thread's card after it grew. Its new height is known once
    /// the next frame has drawn it.
    pub(crate) fn reveal_card(
        &mut self,
        id: &ThreadId,
        edge: Reveal,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let screen = self.screen();
        if screen == Screen::Review(ReviewTab::Conversation) {
            let threads = self.conversation_threads();
            if let Some(ix) = threads.iter().position(|thread| thread.id == *id) {
                self.conversation.reveal(ix);
            }
        }
        self.painted.composer.set(None);
        self.painted.card.set(None);
        let id = id.clone();
        after_next_frame(window, cx, move |this, _, cx| match screen {
            Screen::Review(ReviewTab::Conversation) => this.scroll_conversation_to(&id, edge, cx),
            Screen::Review(ReviewTab::Changes) => {
                let mut threads = this.view.shared_threads.iter();
                let anchor = threads.find(|thread| thread.id == id);
                if let Some(anchor) = anchor.and_then(|thread| thread.anchor.clone()) {
                    this.scroll_diff_to_composer(&anchor, cx);
                }
            }
            _ => {}
        });
    }

    /// Keeps the end of a text box in view while it grows with its text.
    pub(crate) fn follow_composer(&mut self, target: &ComposerTarget, cx: &mut Context<Self>) {
        let thread = self.thread_of(target);
        match (self.screen(), target, thread) {
            (Screen::Review(ReviewTab::Changes), ComposerTarget::Line(anchor), _) => {
                self.scroll_diff_to_composer(anchor, cx);
            }
            (Screen::Review(ReviewTab::Changes), _, Some(thread)) => {
                if let Some(anchor) = thread.anchor.clone() {
                    self.scroll_diff_to_composer(&anchor, cx);
                }
            }
            (Screen::Review(ReviewTab::Conversation), _, Some(thread)) => {
                let id = thread.id.clone();
                self.scroll_conversation_to(&id, Reveal::Bottom, cx);
            }
            _ => {}
        }
    }

    fn scroll_conversation_to(&mut self, id: &ThreadId, edge: Reveal, cx: &mut Context<Self>) {
        let Some(card) = self.painted.card.get() else {
            return;
        };
        if !self.conversation_cursor.is_on(id) {
            return;
        }
        let state = &self.conversation.state;
        let pane = state.viewport_bounds();
        let above = card.top() - pane.top();
        // As far from the edge as the cards are from each other.
        let hidden = card.bottom() + px(12.) - pane.bottom();
        let hidden = match edge {
            Reveal::Bottom => hidden,
            Reveal::Top if above < px(0.) => above,
            Reveal::Top => hidden.min(above),
        };
        if hidden > px(0.) || above < px(0.) && edge == Reveal::Top {
            state.scroll_by(hidden);
            cx.notify();
        }
    }

    /// Scrolls down to the text box under the line `anchor`, but never past that
    /// line.
    fn scroll_diff_to_composer(&mut self, anchor: &DiffAnchor, cx: &mut Context<Self>) {
        let (pane, composer) = (self.painted.pane.get(), self.painted.composer.get());
        // The edge of the card shows too.
        let hidden = composer.zip(pane);
        let hidden = hidden.map(|(composer, pane)| composer.bottom() + px(20.) - pane.bottom());
        if hidden.is_some_and(|hidden| hidden <= px(0.)) {
            return;
        }
        self.scroll_diff_by(&position(anchor), hidden, cx);
    }

    pub(crate) fn close_composer(
        &mut self,
        target: &ComposerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(id) = &self.view.selected_id {
            let id = id.clone();
            if self.composers.cancel(&id, target, cx) {
                let what = match target {
                    ComposerTarget::Edit(_) => "Edit discarded",
                    ComposerTarget::Reply(_) => "Reply discarded",
                    _ => "Comment discarded",
                };
                let (kind, message) = (
                    NoticeKind::Undo(Undo::Discarded(target.clone())),
                    what.into(),
                );
                self.notify(Notice { kind, message }, cx);
            }
        }
        if let Some(anchor) = self.composer_anchor(target) {
            self.select_commented(&anchor, cx);
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    pub(crate) fn submit_composer(
        &mut self,
        target: &ComposerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if target.is_saving(&self.view.threads_writes) {
            return;
        }
        let Some(body) = self.composer_text(target, cx) else {
            return;
        };
        match composer_intent(target, body.clone()) {
            Some(_) if body.trim().is_empty() || self.suggests_nothing(target, &body) => return,
            Some(intent) => self.dispatch(intent, cx),
            None => {
                let unsent = self.unsent_comments(cx);
                if self.review_blocked(&body, cx).is_some() {
                    return;
                }
                if unsent.is_empty() {
                    self.send_review(cx);
                } else {
                    // The review goes out once they are part of it.
                    self.sends_review = true;
                    for (target, body) in unsent {
                        if let Some(intent) = composer_intent(&target, body) {
                            self.dispatch(intent, cx);
                        }
                    }
                    self.sends_review = self.view.is_saving_drafts();
                }
            }
        }
        window.focus(&self.focus, cx);
    }

    /// Why the review cannot go out now. Comments in open boxes go with it.
    pub(crate) fn review_blocked(&self, summary: &str, cx: &App) -> Option<&'static str> {
        let unsent = self.unsent_comments(cx);
        let blocked = self
            .view
            .submit_blocked(self.review_event, summary, unsent.len());
        blocked.or_else(|| {
            let mut unsent = unsent.iter();
            unsent
                .any(|(target, text)| self.suggests_nothing(target, text))
                .then_some("Edit the code in your suggested change first.")
        })
    }

    fn send_review(&mut self, cx: &mut Context<Self>) {
        let Some(body) = self.composer_text(&ComposerTarget::Summary, cx) else {
            return;
        };
        if self.review_blocked(&body, cx).is_some() {
            return;
        }
        self.dispatch(
            Intent::SubmitPendingReview {
                event: self.review_event,
                summary_body: Some(body),
            },
            cx,
        );
    }

    /// Comments on the open pull request that are written but not drafts yet.
    /// One that is being saved does not count, and neither does an edit that
    /// changes nothing or a suggestion nobody has touched.
    pub(crate) fn unsent_comments(&self, cx: &App) -> Vec<(ComposerTarget, String)> {
        let mut written = self.written_comments(cx);
        written.retain(|(target, _)| !target.is_saving(&self.view.threads_writes));
        written
    }

    /// The same with those that are being saved.
    fn written_comments(&self, cx: &App) -> Vec<(ComposerTarget, String)> {
        let Some(id) = &self.view.selected_id else {
            return Vec::new();
        };
        let mut unsent = self.composers.unsent_comments(id, cx);
        // Sending a review leaves comments that everyone sees already alone.
        let threads = &self.view.shared_threads;
        let comments = || threads.iter().flat_map(|thread| thread.comments.iter());
        let is_posted = |target: &ComposerTarget| match target {
            ComposerTarget::Edit(id) => comments().any(|c| c.id == *id && !c.is_pending),
            _ => false,
        };
        unsent.retain(|(target, text)| {
            let is_untouched = find_suggestion(text).is_some_and(|found| {
                found.before.trim().is_empty() && found.after.trim().is_empty()
            }) && self.suggests_nothing(target, text);
            !is_posted(target) && !is_untouched
        });
        unsent
    }

    /// The files that comments in open boxes are on, once for each new comment.
    pub(crate) fn unsent_paths(&self, cx: &App) -> Vec<String> {
        let threads = &self.view.shared_threads;
        let unsent = self.written_comments(cx).into_iter();
        let paths = unsent.filter_map(|(target, _)| match target {
            ComposerTarget::Line(anchor) => Some(anchor.path),
            ComposerTarget::Reply(id) => {
                let thread = threads.iter().find(|thread| thread.id == id)?;
                Some(thread.anchor.as_ref()?.path.clone())
            }
            // It changes a draft that counts already.
            _ => None,
        });
        paths.collect()
    }

    /// Whether `text` suggests the code that is there already.
    pub(crate) fn suggests_nothing(&self, target: &ComposerTarget, text: &str) -> bool {
        let ComposerTarget::Line(anchor) = target else {
            return false;
        };
        find_suggestion(text).is_some_and(|found| found.code == self.code_to_replace(anchor))
    }

    /// The code a suggestion on `anchor` starts from.
    fn code_to_replace(&self, anchor: &DiffAnchor) -> String {
        let lines = anchor.start_line as usize..=anchor.end_line as usize;
        let code = self.session.commented_code(anchor);
        let code = code.iter().filter(|line| {
            line.place.side == DiffSide::Modified && lines.contains(&line.place.line)
        });
        let code: Vec<_> = code.map(|line| line.text.as_ref()).collect();
        code.join("\n")
    }

    /// Everything on the open pull request that nobody else can see yet, drafts
    /// and open composers alike. The lists show the same number.
    pub(crate) fn not_sent(&self, cx: &App) -> u32 {
        let unsent = self.view.selected_id.as_ref().map(|id| {
            let counts = self.composers.unsent_counts(cx);
            counts.get(id).copied().unwrap_or(0)
        });
        self.view.draft_count as u32 + unsent.unwrap_or(0)
    }

    pub(crate) fn finish_notification(&mut self, id: NotificationThreadId, cx: &mut Context<Self>) {
        let thread = match &self.view.inbox {
            LoadState::Ready(items) => items.iter().find(|item| item.id == id),
            _ => None,
        };
        let pull_request = thread.map(|thread| &thread.pull_request_id);
        let unsent = pull_request.and_then(|id| {
            let counts = self.composers.unsent_counts(cx);
            counts.get(id).copied()
        });
        let unsent = unsent.unwrap_or(0);
        self.dispatch(Intent::NotificationDone { id, unsent }, cx);
    }

    fn thread_of(&self, target: &ComposerTarget) -> Option<ThreadView> {
        let mut threads = self.view.shared_threads.iter();
        let thread = threads.find(|thread| match target {
            ComposerTarget::Reply(id) => thread.id == *id,
            ComposerTarget::Edit(id) => thread.comments.iter().any(|comment| comment.id == *id),
            _ => false,
        });
        thread.cloned()
    }

    /// The lines that a composer is about.
    pub(crate) fn composer_anchor(&self, target: &ComposerTarget) -> Option<DiffAnchor> {
        match target {
            ComposerTarget::Line(anchor) => Some(anchor.clone()),
            _ => self.thread_of(target)?.anchor,
        }
    }

    /// Whether a box in this thread has text that is not a draft yet.
    pub(crate) fn has_unsent_in(&self, thread: &ThreadView, cx: &App) -> bool {
        let mut unsent = self.unsent_comments(cx).into_iter();
        unsent.any(|(target, _)| {
            self.thread_of(&target)
                .is_some_and(|other| other.id == thread.id)
        })
    }

    /// Puts the keyboard cursor on the lines that a card or a box is about,
    /// once the Diff is done with the click that asked for it.
    pub(crate) fn select_commented(&mut self, anchor: &DiffAnchor, cx: &mut Context<Self>) {
        if self.screen() != Screen::Review(ReviewTab::Changes) {
            return;
        }
        let (range, desk) = (range_of(anchor), cx.entity());
        cx.defer(move |cx| desk.update(cx, |desk, cx| desk.select_clicked(range, cx)));
    }

    /// Goes to a composer that is open somewhere on this pull request.
    pub(crate) fn show_composer(
        &mut self,
        target: &ComposerTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.review_open = false;
        let thread = self.thread_of(target);
        if let Some(thread) = &thread
            && self.is_folded(thread)
        {
            self.expanded_threads.insert(thread.id.clone());
        }
        let anchor = self.composer_anchor(target);
        // The Diff may have the box right there.
        let on_diff = self.screen() == Screen::Review(ReviewTab::Changes)
            && anchor.as_ref().is_some_and(|anchor| {
                let mut files = self.view.file_paths.iter();
                files.any(|path| path == anchor.path.as_str())
                    && !self.session.patch_lines(&anchor.path).is_empty()
            });
        if let Some(anchor) = anchor.filter(|_| on_diff) {
            if self
                .view
                .focused_file
                .as_ref()
                .is_some_and(|path| path != anchor.path.as_str())
            {
                self.dispatch(Intent::ShowAllFiles, cx);
            }
            let room = self.composer_room();
            self.place_diff_cursor(range_of(&anchor), room, window, cx);
            self.open_composer(target, "", window, cx);
            return;
        }
        let tab = match target {
            ComposerTarget::Line(_) => ReviewTab::Changes,
            _ => ReviewTab::Conversation,
        };
        self.dispatch(Intent::SetReviewTab(tab), cx);
        if let Some(ix) = self.conversation_row(target) {
            self.conversation.reveal(ix);
        }
        self.open_composer(target, "", window, cx);
    }

    /// The Conversation row that holds `target`.
    fn conversation_row(&mut self, target: &ComposerTarget) -> Option<usize> {
        let threads = self.conversation_threads();
        threads.iter().position(|thread| match target {
            ComposerTarget::Reply(id) => thread.id == *id,
            ComposerTarget::Edit(id) => thread.comments.iter().any(|comment| comment.id == *id),
            _ => false,
        })
    }

    pub(crate) fn composer_text(&self, target: &ComposerTarget, cx: &App) -> Option<String> {
        let id = self.view.selected_id.as_ref()?;
        let input = self.composers.get(id, target)?;
        Some(input.read(cx).value().to_string())
    }

    fn run_effect(&mut self, effect: Effect, cx: &mut Context<Self>) {
        let provider = self.provider.clone();
        let store = self.store.clone();
        match effect {
            Effect::QueryPullRequests => {
                let task = self.run(
                    async move {
                        let query = PullRequestListQuery::default();
                        store
                            .query_pull_requests(&query)
                            .await
                            .map_err(map_store_error)
                    },
                    |result| Intent::PullRequestListQueryFinished { result },
                    cx,
                );
                self.tasks.pull_requests_query = Some(task);
            }
            Effect::SyncPullRequests { generation } => self
                .run(
                    async move {
                        let options = PullRequestListOptions {
                            include_authored: true,
                            include_reviewed: true,
                            drafts: DraftFilter::All,
                        };
                        sync_pull_requests_from_provider(provider.as_ref(), &store, &options).await
                    },
                    move |result| Intent::PullRequestListSyncFinished { generation, result },
                    cx,
                )
                .detach(),
            Effect::ArmPullRequestsRefreshTimer => every(PULL_REQUESTS_REFRESH, cx, |this, cx| {
                this.dispatch(Intent::RefreshPullRequests, cx);
            }),
            Effect::BootstrapPullRequestsViews => self.bootstrap_views(cx),
            Effect::PersistViews {
                views,
                last_used,
                scoped_repository,
            } => self
                .run(
                    async move {
                        store
                            .persist_views_preferences(
                                &views,
                                last_used.as_ref(),
                                scoped_repository.as_deref(),
                            )
                            .await
                            .map_err(map_store_error)
                    },
                    |views| Intent::ViewsPersistFinished { views },
                    cx,
                )
                .detach(),
            Effect::FetchViewerLogin => self
                .run(
                    async move { provider.current_user().await },
                    |result| Intent::ViewerLoginFinished { result },
                    cx,
                )
                .detach(),
            Effect::QueryInbox => {
                let task = self.run(
                    async move {
                        store
                            .query_notifications(&NotificationQuery::default())
                            .await
                            .map_err(map_store_error)
                    },
                    |result| Intent::InboxQueryFinished { result },
                    cx,
                );
                self.tasks.inbox_query = Some(task);
            }
            Effect::SyncInbox {
                generation,
                if_modified_since,
            } => self
                .run(
                    async move {
                        let options = NotificationListOptions {
                            all: false,
                            if_modified_since,
                        };
                        sync_inbox_from_provider(provider.as_ref(), &store, &options).await
                    },
                    move |result| Intent::InboxSyncFinished { generation, result },
                    cx,
                )
                .detach(),
            Effect::ArmInboxPollTimer { interval } => {
                self.tasks.inbox_poll = Some(after(interval, Intent::RefreshInbox, cx));
            }
            Effect::MarkNotificationRead { id } => {
                let finished = id.clone();
                self.run(
                    async move {
                        mark_notification_read_via_provider(provider.as_ref(), &store, &id).await
                    },
                    |result| Intent::NotificationReadFinished {
                        id: finished,
                        result,
                    },
                    cx,
                )
                .detach();
            }
            Effect::ArmNotificationDone { id } => {
                after(DONE_UNDO_WINDOW, Intent::CommitNotificationDone(id), cx).detach();
            }
            Effect::MarkNotificationDone { id } => {
                let finished = id.clone();
                self.run(
                    async move {
                        mark_notification_done_via_provider(provider.as_ref(), &store, &id).await
                    },
                    |result| Intent::NotificationDoneFinished {
                        id: finished,
                        result,
                    },
                    cx,
                )
                .detach();
            }
            Effect::FetchDetail { id } => self.fetch_detail(id, cx),
            Effect::FetchPatch { id } => self.fetch_patch(id, cx),
            Effect::FetchThreads { id } => self.fetch_threads(id, cx),
            Effect::FetchPipelines { id } => self.fetch_pipelines(id, cx),
            Effect::RerunPipeline { id, target, name } => {
                let finished = id.clone();
                self.run(
                    async move {
                        rerun_check_via_store(provider.as_ref(), &store, &id, &target).await
                    },
                    |result| Intent::RerunPipelineFinished {
                        name,
                        id: finished,
                        result,
                    },
                    cx,
                )
                .detach();
            }
            Effect::FetchFileText { id, path } => {
                let (of, wanted) = (id.clone(), path.clone());
                self.run(
                    async move { provider.file_text(&of, &wanted).await },
                    |result| Intent::FileTextFinished { id, path, result },
                    cx,
                )
                .detach();
            }
            Effect::FetchRepositoryBranches { id } => {
                let repo = repo_and_number(&id).0.to_string();
                self.run(
                    async move { provider.repository_branches(&id).await },
                    |result| Intent::RepositoryBranchesFinished { repo, result },
                    cx,
                )
                .detach();
            }
            Effect::FetchRepositoryLabels { id } => {
                let repo = repo_and_number(&id).0.to_string();
                self.run(
                    async move { provider.repository_labels(&id).await },
                    |result| Intent::RepositoryLabelsFinished { repo, result },
                    cx,
                )
                .detach();
            }
            Effect::WriteThreads { id, write } => {
                // A fetch that started before this write would show the old state.
                self.tasks.threads = None;
                self.run(
                    async move { apply_threads_write(provider.as_ref(), &store, &id, write).await },
                    |result| Intent::ThreadsWriteFinished { result },
                    cx,
                )
                .detach();
            }
            Effect::ThreadsWriteSettled { id, write, saved } => {
                if saved && let Some(target) = ComposerTarget::of_write(&write) {
                    self.composers.remove(&id, &target);
                }
                if saved && matches!(write, ThreadsWrite::SubmitReview { .. }) {
                    self.review_open = false;
                }
                if saved
                    && let ThreadsWrite::AddDraft(comment) = &write
                    && let Some(thread) = &comment.reply_to_thread
                {
                    self.grown_thread = Some(thread.clone());
                }
                let adds_card = match &write {
                    ThreadsWrite::TimelineComment(_) => true,
                    ThreadsWrite::SubmitReview {
                        event,
                        summary_body,
                    } => {
                        let has_body = summary_body.as_ref().is_some_and(|t| !t.trim().is_empty());
                        has_body || *event != ReviewSubmitEvent::Comment
                    }
                    _ => false,
                };
                if saved
                    && adds_card
                    && self.screen() == Screen::Review(ReviewTab::Conversation)
                {
                    self.reveal_last_thread = true;
                }
                if matches!(write, ThreadsWrite::AddDraft(_) | ThreadsWrite::EditDraft { .. }) {
                    // A draft that failed is still in its box, so the review waits.
                    self.sends_review &= saved;
                    if self.sends_review && !self.view.is_saving_drafts() {
                        self.sends_review = false;
                        let desk = cx.entity();
                        cx.defer(move |cx| desk.update(cx, |desk, cx| desk.send_review(cx)));
                    }
                }
            }
            Effect::LoadViewedFiles { id } => {
                let loaded = id.clone();
                self.run(
                    async move { store.get_viewed_files(&id).await.map_err(map_store_error) },
                    |result| Intent::ViewedFilesFinished { id: loaded, result },
                    cx,
                )
                .detach();
            }
            Effect::SaveViewedFiles { id, files } => {
                self.runtime.spawn(async move {
                    if let Err(error) = store.put_viewed_files(&id, &files).await {
                        eprintln!("Could not save the viewed files: {error}");
                    }
                });
            }
            Effect::RunMetadataWrite { id, write } => self
                .run(
                    async move {
                        apply_metadata_write(provider.as_ref(), &store, &id, write).await
                    },
                    |result| Intent::MetadataWriteFinished { result },
                    cx,
                )
                .detach(),
            Effect::Notify(notice) => self.notify(notice, cx),
        }
    }

    /// Runs `work` on the tokio runtime, then dispatches what `finish` returns.
    fn run<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T, ProviderError>> + Send + 'static,
        finish: impl FnOnce(Result<T, ProviderError>) -> Intent + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()> {
        let work = self.runtime.spawn(work);
        cx.spawn(async move |this, cx| {
            let result = work
                .await
                .unwrap_or_else(|error| Err(ProviderError::other(error.to_string())));
            // The window may have closed while the work ran.
            this.update(cx, |this, cx| this.dispatch(finish(result), cx))
                .ok();
        })
    }

    /// Shows what LocalStore has, then what the Provider answers.
    ///
    /// The answer shows before `save` stores it, so a slow disk never delays it.
    fn fetch_cached<T, S>(
        &self,
        cached: impl Future<Output = Result<Option<T>, ProviderError>> + Send + 'static,
        fetch: impl Future<Output = Result<(T, S), ProviderError>> + Send + 'static,
        on_local: impl FnOnce(Result<Option<T>, ProviderError>) -> Intent + 'static,
        on_network: impl FnOnce(bool, Result<T, ProviderError>) -> Intent + 'static,
        cx: &mut Context<Self>,
    ) -> Task<()>
    where
        T: Send + 'static,
        S: Future<Output = Result<(), LocalStoreError>> + Send + 'static,
    {
        let runtime = self.runtime.handle().clone();
        let cached = runtime.spawn(cached);
        cx.spawn(async move |this, cx| {
            let failed = |error: tokio::task::JoinError| ProviderError::other(error.to_string());
            let local = cached.await.unwrap_or_else(|error| Err(failed(error)));
            let had_cache = matches!(local, Ok(Some(_)));
            if this
                .update(cx, |this, cx| this.dispatch(on_local(local), cx))
                .is_err()
            {
                return;
            }
            let network = runtime
                .spawn(fetch)
                .await
                .unwrap_or_else(|error| Err(failed(error)))
                .map(|(value, save)| {
                    runtime.spawn(async move {
                        if let Err(error) = save.await {
                            eprintln!("Could not save the pull request for offline use: {error}");
                        }
                    });
                    value
                });
            this.update(cx, |this, cx| {
                this.dispatch(on_network(had_cache, network), cx);
            })
            .ok();
        })
    }

    fn fetch_detail(&mut self, id: PullRequestId, cx: &mut Context<Self>) {
        let (cache, store) = (self.store.clone(), self.store.clone());
        let provider = self.provider.clone();
        let (cache_id, fetch_id, local_id) = (id.clone(), id.clone(), id.clone());
        self.tasks.detail = Some(self.fetch_cached(
            async move {
                cache
                    .get_pull_request_detail(&cache_id)
                    .await
                    .map_err(map_store_error)
            },
            async move {
                let detail = provider.fetch_pull_request(&fetch_id).await?;
                let saved = detail.clone();
                Ok((detail, async move {
                    store.put_pull_request_detail(&saved).await
                }))
            },
            |result| Intent::DetailLocalFinished {
                id: local_id,
                result,
            },
            |had_cache, result| Intent::DetailNetworkFinished {
                id,
                had_cache,
                result,
            },
            cx,
        ));
    }

    fn fetch_patch(&mut self, id: PullRequestId, cx: &mut Context<Self>) {
        let (cache, store) = (self.store.clone(), self.store.clone());
        let provider = self.provider.clone();
        let (cache_id, fetch_id, local_id) = (id.clone(), id.clone(), id.clone());
        // Usually nothing changed since the last visit. Then the parsed copy
        // is reused and there is nothing to save.
        let parsed: Arc<OnceLock<LoadedPatch>> = Arc::default();
        let known = parsed.clone();
        self.tasks.patch = Some(self.fetch_cached(
            async move {
                let patch = cache.get_patch(&cache_id).await.map_err(map_store_error)?;
                let loaded = patch.map(load_patch).transpose()?;
                if let Some(loaded) = &loaded {
                    parsed.set(loaded.clone()).ok();
                }
                Ok(loaded)
            },
            async move {
                let patch = provider.fetch_patch(&fetch_id).await?;
                let same = known
                    .get()
                    .filter(|known| known.index.is_same_patch(&patch));
                let (loaded, changed) = match same {
                    Some(known) => (known.clone(), None),
                    None => (load_patch(patch.clone())?, Some(patch)),
                };
                Ok((loaded, async move {
                    match changed {
                        Some(patch) => store.put_patch(&fetch_id, &patch).await,
                        None => Ok(()),
                    }
                }))
            },
            |result| Intent::PatchLocalFinished {
                id: local_id,
                result,
            },
            |had_cache, result| Intent::PatchNetworkFinished {
                id,
                had_cache,
                result,
            },
            cx,
        ));
    }

    fn fetch_threads(&mut self, id: PullRequestId, cx: &mut Context<Self>) {
        let (cache, store) = (self.store.clone(), self.store.clone());
        let provider = self.provider.clone();
        let (cache_id, fetch_id, local_id) = (id.clone(), id.clone(), id.clone());
        self.tasks.threads = Some(self.fetch_cached(
            async move {
                cache
                    .get_pull_request_threads(&cache_id)
                    .await
                    .map_err(map_store_error)
            },
            async move {
                let threads = provider.fetch_pull_request_threads(&fetch_id).await?;
                let saved = threads.clone();
                Ok((threads, async move {
                    store.put_pull_request_threads(&fetch_id, &saved).await
                }))
            },
            |result| Intent::ThreadsLocalFinished {
                id: local_id,
                result,
            },
            |had_cache, result| Intent::ThreadsNetworkFinished {
                id,
                had_cache,
                result,
            },
            cx,
        ));
    }

    fn fetch_pipelines(&mut self, id: PullRequestId, cx: &mut Context<Self>) {
        let (cache, store) = (self.store.clone(), self.store.clone());
        let provider = self.provider.clone();
        let (cache_id, fetch_id, local_id) = (id.clone(), id.clone(), id.clone());
        self.tasks.pipelines = Some(self.fetch_cached(
            async move {
                cache
                    .get_pipelines(&cache_id)
                    .await
                    .map_err(map_store_error)
            },
            async move {
                let pipelines = provider.fetch_pipelines(&fetch_id).await?;
                let saved = pipelines.clone();
                Ok((pipelines, async move {
                    store.put_pipelines(&fetch_id, &saved).await
                }))
            },
            |result| Intent::PipelinesLocalFinished {
                id: local_id,
                result,
            },
            |had_cache, result| Intent::PipelinesNetworkFinished {
                id,
                had_cache,
                result,
            },
            cx,
        ));
    }

    fn bootstrap_views(&mut self, cx: &mut Context<Self>) {
        let store = self.store.clone();
        self.run(
            async move {
                Ok((
                    store.list_views().await,
                    store.get_last_used_view().await,
                    store.get_scoped_repository().await,
                ))
            },
            |result| match result {
                Ok((views, last_used, scoped_repository)) => {
                    Intent::PullRequestsViewsBootstrapFinished {
                        views: views.map_err(map_store_error),
                        last_used: last_used.map_err(map_store_error),
                        scoped_repository: scoped_repository.map_err(map_store_error),
                    }
                }
                Err(error) => Intent::PullRequestsViewsBootstrapFinished {
                    views: Err(error.clone()),
                    last_used: Err(error.clone()),
                    scoped_repository: Err(error),
                },
            },
            cx,
        )
        .detach();
    }

    /// Tells the Provider about Done marks still inside their Undo window.
    fn flush_done(&mut self) {
        let ids = self.session.uncommitted_done();
        if ids.is_empty() {
            return;
        }
        let (provider, store) = (self.provider.clone(), self.store.clone());
        let flush = async move {
            for id in ids {
                if let Err(error) =
                    mark_notification_done_via_provider(provider.as_ref(), &store, &id).await
                {
                    eprintln!("Could not mark {} as done: {error}", id.as_str());
                }
            }
        };
        // Quitting drops unfinished tasks, so wait here.
        let finished = self
            .runtime
            .block_on(async { tokio::time::timeout(QUIT_FLUSH, flush).await });
        if finished.is_err() {
            eprintln!("Quit before every Done mark reached the Provider.");
        }
    }

    pub(crate) fn notify(&mut self, notice: Notice, cx: &mut Context<Self>) {
        self.next_toast += 1;
        let key = self.next_toast;
        self.forget_hints();
        let shown = match notice.kind {
            NoticeKind::Error => ERROR_WINDOW,
            NoticeKind::Undo(_) | NoticeKind::Reviewed(_) | NoticeKind::AllViewed => {
                DONE_UNDO_WINDOW
            }
            NoticeKind::Success | NoticeKind::Hint => MESSAGE_WINDOW,
        };
        if notice.kind != NoticeKind::Hint {
            // An older success would read as news when this one goes away.
            let old = |toast: &&mut Toast| {
                matches!(
                    toast.kind,
                    NoticeKind::Success | NoticeKind::Reviewed(_) | NoticeKind::AllViewed
                )
            };
            for toast in self.toasts.iter_mut().filter(old) {
                toast.quiet = true;
            }
        }
        self.toasts.push(Toast {
            key,
            message: notice.message,
            kind: notice.kind,
            quiet: false,
        });
        cx.notify();
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(shown).await;
            this.update(cx, |this, cx| this.dismiss_toast(key, cx)).ok();
        })
        .detach();
    }

    pub(crate) fn hint(&mut self, message: impl Into<SharedString>, cx: &mut Context<Self>) {
        let (kind, message) = (NoticeKind::Hint, message.into());
        self.notify(Notice { kind, message }, cx);
    }

    /// A hint is about the key just pressed, so whatever comes next replaces it.
    fn forget_hints(&mut self) {
        self.toasts.retain(|toast| toast.kind != NoticeKind::Hint);
    }

    pub(crate) fn dismiss_toast(&mut self, key: u64, cx: &mut Context<Self>) {
        self.toasts.retain(|toast| toast.key != key);
        cx.notify();
    }

    /// Takes back the action behind the toast `key`, or the newest one.
    pub(crate) fn undo(&mut self, key: Option<u64>, window: &mut Window, cx: &mut Context<Self>) {
        let ix = self.toasts.iter().rposition(|toast| {
            matches!(toast.kind, NoticeKind::Undo(_)) && key.is_none_or(|key| toast.key == key)
        });
        let Some(ix) = ix else {
            self.hint("Nothing to undo", cx);
            return;
        };
        if let NoticeKind::Undo(undo) = self.toasts.remove(ix).kind {
            // Showing an older one now would read as if it happened again.
            for toast in &mut self.toasts {
                toast.quiet = true;
            }
            if let Undo::Done(id) = &undo {
                self.inbox_cursor.follow(id);
            }
            if let (Undo::Discarded(target), Some(id)) = (&undo, &self.view.selected_id) {
                self.composers.restore(id, target);
                if matches!(target, ComposerTarget::Line(_)) {
                    self.dispatch(Intent::SetReviewTab(ReviewTab::Changes), cx);
                }
                self.open_composer(target, "", window, cx);
                return;
            }
            let file = match &undo {
                Undo::Viewed(path) => Some(path.clone()),
                _ => None,
            };
            self.dispatch(Intent::Undo(undo), cx);
            if let Some(path) = file.filter(|_| self.screen() == Screen::Review(ReviewTab::Changes))
            {
                self.go_to_file(path, cx);
            }
        }
    }

    /// The Diff on screen.
    pub(crate) fn diff(&self) -> &Entity<DiffState> {
        &self.pane().state
    }

    fn pane(&self) -> &DiffPane {
        match self.view.focused_file {
            Some(_) => &self.single_file,
            None => &self.all_files,
        }
    }

    /// Opens Changes at the lines a thread is about.
    pub(crate) fn show_in_changes(&mut self, anchor: DiffAnchor, cx: &mut Context<Self>) {
        self.dispatch(Intent::SetReviewTab(ReviewTab::Changes), cx);
        // Showing the tab takes what is set here, and selecting the file would
        // then drop the line again.
        self.reveal = Some(anchor.clone());
        self.dispatch(Intent::SelectFile(anchor.path.into()), cx);
    }

    /// Hands the Patch to the Diff once Changes is on screen. Highlighting it
    /// takes a while, and many reviews never open the tab.
    fn sync_diff_widget(&mut self, cx: &mut Context<Self>) {
        if self.screen() != Screen::Review(ReviewTab::Changes) {
            return;
        }
        let view = self.view.clone();
        let layout = self.diff_layout;
        let lines = view.line_counts.values();
        let lines: usize = lines.map(|counts| counts.added + counts.removed).sum();
        // One file is quick, and an empty frame would lose the selected line.
        let is_heavy = lines > HEAVY_LINES && view.focused_file.is_none();
        if is_heavy && !self.pane().has(&view.diff_files) && !self.installing {
            // Shows the tab first. The next frame calls `install_diff`.
            self.installing = true;
            return;
        }
        self.installing = false;
        let alone = std::mem::replace(&mut self.focused_alone, view.focused_file.clone());
        let shown = std::mem::replace(&mut self.whole_files, view.whole_files.clone());
        let widened = !Arc::ptr_eq(&shown, &view.whole_files);
        let reading = self.current_file(cx).filter(|_| widened);
        let reading = reading.and_then(|ix| view.file_paths.get(ix).cloned());
        // Opening a file alone, or with all its lines, keeps the reviewer's place.
        let kept = match (&alone, &view.focused_file) {
            (Some(path), None) if view.scroll_to_path.as_ref() == Some(path) => {
                let state = self.single_file.state.clone();
                Some((path.clone(), self.place_in(&state, path, cx)))
            }
            (None, Some(path)) if self.reads(path) || self.shows_cursor_in(path, cx) => {
                let state = self.all_files.state.clone();
                Some((path.clone(), self.place_in(&state, path, cx)))
            }
            _ if alone == view.focused_file => reading.map(|path| {
                let state = self.diff().clone();
                let place = self.place_in(&state, &path, cx);
                (path, place)
            }),
            _ => None,
        };
        let pane = match view.focused_file {
            Some(_) => &mut self.single_file,
            None => &mut self.all_files,
        };
        let is_new = pane.install(&view.diff_files, layout, cx);
        if is_new && !view.whole_files.is_empty() {
            pane.state
                .update(cx, |state, cx| state.expand_unchanged(cx));
        }
        if is_new || !Arc::ptr_eq(&self.folded_files, &view.viewed_files) {
            let (old, new) = (&self.folded_files, &view.viewed_files);
            // A file read alone stays open.
            if view.focused_file.is_none() {
                pane.state.update(cx, |state, cx| {
                    let folded = new.iter().filter(|path| is_new || !old.contains(*path));
                    state.set_files_collapsed(folded.cloned(), true, cx);
                    let opened = old.iter().filter(|path| !new.contains(*path));
                    state.set_files_collapsed(opened.cloned(), false, cx);
                });
                self.folded_files = view.viewed_files.clone();
            }
        }
        if view.scroll_request != self.installed_scroll_request {
            self.installed_scroll_request = view.scroll_request;
            if let Some(path) = &view.scroll_to_path {
                self.painted.cursor.set(None);
                self.painted.choose_file();
                self.last_cursor = None;
                self.diff().update(cx, |state, cx| {
                    // The next step starts from this file, not the old line.
                    state.set_selected_lines(None, cx);
                    state.scroll_to_file(path, cx);
                });
            }
        }
        if let Some((path, place)) = kept {
            self.go_to_place(&path, place, cx);
        }
        if !view.file_paths.is_empty()
            && let Some(anchor) = self.reveal.take()
        {
            self.scroll_diff_to(&position(&anchor), cx);
            self.diff().update(cx, |state, cx| {
                state.set_selected_lines(Some(range_of(&anchor)), cx);
            });
        }
        self.follow_diff(cx);
    }

    pub(crate) fn install_diff(&mut self, cx: &mut Context<Self>) {
        if self.installing {
            self.sync_diff_widget(cx);
            cx.notify();
        }
    }

    /// Two columns that break most lines are harder to read than one, so Split
    /// needs a wide pane. The reviewer can ask for it in a narrower one.
    /// `widest` is its width when the file tree makes room.
    pub(crate) fn sync_diff_mode(&mut self, width: Pixels, widest: Pixels, cx: &mut Context<Self>) {
        self.split_room = widest;
        let split = match self.view.diff_mode {
            Some(mode) => mode == DiffMode::Split && width >= MIN_SPLIT_WIDTH,
            None => width >= ROOMY_SPLIT_WIDTH,
        };
        if split && self.diff_layout != DiffMode::Split {
            // It said that there was no room.
            self.toasts.retain(|toast| {
                toast.kind != NoticeKind::Hint || !toast.message.starts_with(TOO_NARROW)
            });
        }
        let mode = if split {
            DiffMode::Split
        } else {
            DiffMode::Unified
        };
        self.diff_layout = mode;
        let diff = self.diff().clone();
        if diff.read(cx).mode() == mode {
            return;
        }
        let path = self.current_file(cx);
        let path = path.and_then(|ix| self.view.file_paths.get(ix).cloned());
        let kept = path.map(|path| (self.place_in(&diff, &path, cx), path));
        diff.update(cx, |state, cx| state.set_mode(mode, cx));
        if let Some((place, path)) = kept {
            self.go_to_place(&path, place, cx);
        }
    }

    /// Why the Diff cannot split now, with what makes enough room for it.
    pub(crate) fn too_narrow_to_split(&self) -> Option<&'static str> {
        let missing = MIN_SPLIT_WIDTH - self.split_room;
        if missing <= px(0.) {
            return None;
        }
        let metadata = match self.view.metadata_dock {
            MetadataDock::Open => METADATA_WIDTH,
            MetadataDock::Hidden => px(0.),
        };
        let sidebar = if self.sidebar_open {
            SIDEBAR_WIDTH
        } else {
            px(0.)
        };
        Some(if metadata >= missing {
            "Too narrow to split. Hide metadata with M."
        } else if sidebar >= missing {
            "Too narrow to split. Hide the sidebar with ⌘B."
        } else if metadata + sidebar >= missing {
            "Too narrow to split. Hide metadata with M and the sidebar with ⌘B."
        } else {
            "Too narrow to split. Widen the window."
        })
    }

    /// Whether the file being read is `path`.
    /// Whether the selected lines are on screen and in `path`.
    fn shows_cursor_in(&self, path: &str, cx: &App) -> bool {
        let selected = self.all_files.state.read(cx).selected_lines();
        self.painted.cursor_is_visible(px(0.)) && selected.is_some_and(|range| range.path() == path)
    }

    fn reads(&self, path: &str) -> bool {
        let reading = self
            .reading_file
            .and_then(|ix| self.view.file_paths.get(ix));
        reading.is_some_and(|reading| reading == path)
    }

    fn sync_theme(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let appearance = appearance_from_window(window);
        let result = discover_macos().sync(appearance);
        // Shows the light theme without changing the Mac's own appearance.
        #[cfg(feature = "demo")]
        let result = match std::env::var("REVIEWDESK_DEMO_APPEARANCE").as_deref() {
            Ok("light") => crate::theme::sync::sync_theme(crate::theme::sync::SyncInputs {
                system_appearance: Appearance::Light,
                ..crate::theme::sync::SyncInputs::absent_zed()
            }),
            _ => result,
        };
        apply_sync_result(cx, &result);
        if let ToastIntent::MissingTheme { name } = &result.toast {
            window.push_notification(missing_theme_notification(name, &result.theme_name), cx);
        }
        cx.notify();
    }

    /// Keeps keyboard commands working after the focused element goes away.
    fn restore_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.focus.contains_focused(window, cx) || window.has_active_dialog(cx) {
            self.awaited_focus = None;
            return;
        }
        // Until the Diff has scrolled to a new composer, keys must not reach the
        // commands, or the comment would run as shortcuts.
        if let Some((composer, frames)) = &mut self.awaited_focus
            && composer.is_focused(window)
            && *frames > 0
        {
            *frames -= 1;
            cx.on_next_frame(window, |_, _, cx| cx.notify());
            return;
        }
        self.awaited_focus = None;
        let focus = self.focus.clone();
        window.on_next_frame(move |window, cx| {
            if !focus.contains_focused(window, cx) && !window.has_active_dialog(cx) {
                window.focus(&focus, cx);
            }
        });
    }
}

/// A message at the bottom of the sidebar.
pub(crate) struct Toast {
    pub key: u64,
    pub message: SharedString,
    pub kind: NoticeKind,
    /// Only ⌘Z still finds it.
    pub quiet: bool,
}

/// A Diff and the files it was last given, compared by pointer.
struct DiffPane {
    state: Entity<DiffState>,
    installed: Arc<[DiffFile]>,
}

impl DiffPane {
    fn new(cx: &mut Context<ReviewDesk>) -> Self {
        Self {
            state: cx.new(|cx| {
                DiffState::new([], cx)
                    .with_mode(DiffMode::Split)
                    .with_min_collapsed_lines(MIN_FOLDED_LINES)
            }),
            installed: Arc::from([]),
        }
    }

    fn has(&self, files: &Arc<[DiffFile]>) -> bool {
        Arc::ptr_eq(&self.installed, files) || (self.installed.is_empty() && files.is_empty())
    }

    /// Shows `files`, and returns whether they were new. New files reset the
    /// scroll position.
    fn install(
        &mut self,
        files: &Arc<[DiffFile]>,
        layout: DiffMode,
        cx: &mut Context<ReviewDesk>,
    ) -> bool {
        // First, because new files build every row again.
        self.state.update(cx, |state, cx| {
            if state.mode() != layout {
                state.set_mode(layout, cx);
            }
        });
        if self.has(files) {
            return false;
        }
        self.installed = files.clone();
        self.state
            .update(cx, |state, cx| state.set_files(files.iter().cloned(), cx));
        true
    }
}

fn toggle(set: &mut Arc<HashSet<String>>, key: &str) {
    let set = Arc::make_mut(set);
    if !set.remove(key) {
        set.insert(key.to_string());
    }
}

fn after(delay: Duration, intent: Intent, cx: &mut Context<ReviewDesk>) -> Task<()> {
    cx.spawn(async move |this, cx| {
        cx.background_executor().timer(delay).await;
        this.update(cx, |this, cx| this.dispatch(intent, cx)).ok();
    })
}

fn every(
    interval: Duration,
    cx: &mut Context<ReviewDesk>,
    tick: impl Fn(&mut ReviewDesk, &mut Context<ReviewDesk>) + 'static,
) {
    cx.spawn(async move |this, cx| {
        loop {
            cx.background_executor().timer(interval).await;
            if this.update(cx, &tick).is_err() {
                break;
            }
        }
    })
    .detach();
}

impl Render for ReviewDesk {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.restore_focus(window, cx);
        self.keep_cursor_behind_dialogs(window, cx);
        let view = self.view.clone();
        // An open pull request fills the pane. Back returns to the list.
        let (main, sync) = match self.screen() {
            Screen::Review(_) => (render_review_pane(self, &view, window, cx), &view.refresh),
            Screen::Inbox => (render_inbox(self, &view, cx), &view.inbox_sync),
            Screen::PullRequests => (
                render_pull_requests(self, &view, window, cx),
                &view.pull_requests_pane.sync,
            ),
        };

        let root = v_flex()
            .size_full()
            .relative()
            .track_focus(&self.focus)
            .key_context(KEY_CONTEXT);
        bind_actions(root, cx)
            .child(
                TitleBar::new().child(
                    h_flex()
                        .w_full()
                        .gap_3()
                        .items_center()
                        .pr_3()
                        .child(
                            Button::new("sidebar-toggle")
                                .ghost()
                                .xsmall()
                                .icon(IconName::PanelLeft)
                                .tooltip_with_action(
                                    if self.sidebar_open {
                                        "Hide the sidebar"
                                    } else {
                                        "Show the sidebar"
                                    },
                                    &ToggleSidebar,
                                    Some(KEY_CONTEXT),
                                )
                                .on_click(cx.listener(|desk, _, _, cx| desk.toggle_sidebar(cx))),
                        )
                        .child(div().flex_1())
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(sync.status_label()),
                        ),
                ),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .items_start()
                    .when(self.sidebar_open, |row| {
                        row.child(render_sidebar(&view, cx))
                    })
                    .child(div().flex_1().min_w_0().h_full().child(main)),
            )
            .children(render_toasts(self, cx))
    }
}
