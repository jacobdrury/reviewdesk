//! In-process session kernel for Review Desk window policy.
//!
//! Callers and tests use construction, [`ReviewSession::apply`], and
//! [`ReviewSession::view`] only. I/O is expressed as [`Effect`]s; the GPUI shell
//! runs them and feeds completions back as [`Intent`]s.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui_kit::SharedString;
use gpui_kit::component::diff::{DiffFile, DiffMode};
use reviewdesk_core::{
    CommentKind, DiffAnchor, JobState, NotificationReason, NotificationThread,
    NotificationThreadId, PendingDiffReviewComment, PipelinesSnapshot, ProviderError,
    PullRequestDetail, PullRequestFacts, PullRequestId, PullRequestLabel, PullRequestListItem,
    PullRequestListSort, PullRequestState, PullRequestThreads, RerunAction, RerunTarget,
    ReviewComment, ReviewCommentId, ReviewSubmitEvent, ReviewVerdict, ReviewerStatus, ThreadId,
    ThreadStatus, TimelineConversationComment, View, ViewFilter, ViewGroupBy, ViewId, ViewKind,
    ViewedFiles, compute_check_rollup, resolve_launch_view_id,
};

use crate::composers::ComposerTarget;
use crate::inbox_state::InboxState;
use crate::messages::{age, describe_error, line_words, repo_and_number, short_repo};
use crate::metadata_write::MetadataWrite;
use crate::overview_body::{
    BodySegment, DetailsBlock, OverviewRow, details_effective_open, open_details_ids,
    overview_rows, parse_body_segments, same_but_for_tasks, with_task,
};
use crate::patch_index::{CodeLine, FoundText, LoadedPatch, PatchIndex, PatchLine, Widened};
use crate::pull_requests_pane::{
    PullRequestsPaneInputs, PullRequestsPaneView, project_pull_requests_pane,
};
use crate::review_writeback::ThreadsWrite;
use crate::write_queue::WriteQueue;

/// Fallback Inbox poll cadence when the Provider sends no `X-Poll-Interval`.
pub const DEFAULT_INBOX_POLL: Duration = Duration::from_secs(60);

/// Shown when the Provider refuses Inbox sync because of the token's scopes.
pub const INBOX_AUTH_FIX_COPY: &str = "Inbox needs a classic token with the `notifications` or `repo` scope. See docs/auth-github.md.";

/// User gestures, boot, timer ticks, and async I/O completions.
#[derive(Debug)]
pub enum Intent {
    Boot,
    SelectSidebarTab(SidebarTab),
    RefreshPullRequests,
    RefreshInbox,
    /// Fetch the open pull request again, or the list on screen.
    Refresh,
    SelectNotification(NotificationThreadId),
    NotificationDone {
        id: NotificationThreadId,
        /// Texts on its pull request that are open and not saved as drafts.
        unsent: u32,
    },
    Undo(Undo),
    /// The Undo window closed, so tell the Provider.
    CommitNotificationDone(NotificationThreadId),
    SelectPullRequest(PullRequestId),
    BackToPullRequests,
    SetReviewTab(ReviewTab),
    /// Re-run a Pipeline or a single Job, by its id.
    Rerun {
        target_id: String,
    },
    ToggleMetadataDock,
    ToggleDetails {
        id: usize,
        currently_open: bool,
    },
    /// Plain click in the file list: highlight and scroll to that file in the multibuffer.
    SelectFile(SharedString),
    /// Cmd/Ctrl+click: open only that file's Diff (single-file focus).
    FocusFile(SharedString),
    /// Return from single-file focus to the multibuffer default.
    ShowAllFiles,
    RetryFile(SharedString),
    /// Mark a changed file as viewed, or take the mark away.
    SetFileViewed {
        path: SharedString,
        viewed: bool,
    },
    ViewedFilesFinished {
        id: PullRequestId,
        result: Result<ViewedFiles, ProviderError>,
    },
    /// The layout the reviewer wants, whatever the Diff's width suggests.
    SetDiffMode(DiffMode),
    /// Save a draft on the Pending review.
    AddDiffReviewComment {
        anchor: DiffAnchor,
        body: String,
    },
    /// Save a draft reply on the Pending review.
    ReplyToThread {
        thread_id: ThreadId,
        body: String,
    },
    /// A draft, or the viewer's own comment.
    EditComment {
        comment_id: ReviewCommentId,
        body: String,
    },
    DeleteComment(ReviewCommentId),
    /// Checks a task of the description, or clears it. See [`with_task`].
    SetTask {
        text: SharedString,
        marker: std::ops::Range<usize>,
        checked: bool,
    },
    SubmitPendingReview {
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    },
    DiscardPendingReview,
    ToggleHideResolvedThreads,
    SetThreadStatus {
        thread_id: String,
        status: ThreadStatus,
    },
    PublishTimelineComment {
        body: String,
    },
    RetryDetail,
    RetryPatch,
    PullRequestListQueryFinished {
        result: Result<Vec<PullRequestListItem>, ProviderError>,
    },
    PullRequestListSyncFinished {
        generation: u64,
        result: Result<(), ProviderError>,
    },
    PullRequestsViewsBootstrapFinished {
        views: Result<Vec<View>, ProviderError>,
        last_used: Result<Option<ViewId>, ProviderError>,
        scoped_repository: Result<Option<String>, ProviderError>,
    },
    ViewerLoginFinished {
        result: Result<String, ProviderError>,
    },
    SelectView(ViewId),
    SetRepoScope {
        repo: Option<String>,
    },
    /// Drop the current View's filters and the repository scope. The View
    /// itself stays as saved.
    ClearListFilters,
    SaveActiveView,
    SaveViewAsNew {
        name: String,
    },
    DiscardViewEdits,
    RenameActiveView {
        name: String,
    },
    DeleteActiveView,
    /// Move the active View by this many places among the tabs.
    MoveActiveView(i32),
    SetWorkingFilter(ViewFilter),
    SetGroupBy(ViewGroupBy),
    SetSort(PullRequestListSort),
    ViewsPersistFinished {
        views: Result<Vec<View>, ProviderError>,
    },
    InboxQueryFinished {
        result: Result<Vec<NotificationThread>, ProviderError>,
    },
    InboxSyncFinished {
        generation: u64,
        result: Result<InboxSyncOutcome, ProviderError>,
    },
    NotificationReadFinished {
        id: NotificationThreadId,
        result: Result<(), ProviderError>,
    },
    NotificationDoneFinished {
        id: NotificationThreadId,
        result: Result<(), ProviderError>,
    },
    DetailLocalFinished {
        id: PullRequestId,
        result: Result<Option<PullRequestDetail>, ProviderError>,
    },
    DetailNetworkFinished {
        id: PullRequestId,
        had_cache: bool,
        result: Result<PullRequestDetail, ProviderError>,
    },
    PatchLocalFinished {
        id: PullRequestId,
        result: Result<Option<LoadedPatch>, ProviderError>,
    },
    PatchNetworkFinished {
        id: PullRequestId,
        had_cache: bool,
        result: Result<LoadedPatch, ProviderError>,
    },
    MetadataWrite(MetadataWrite),
    MetadataWriteFinished {
        result: Result<PullRequestDetail, ProviderError>,
    },
    ThreadsLocalFinished {
        id: PullRequestId,
        result: Result<Option<PullRequestThreads>, ProviderError>,
    },
    ThreadsNetworkFinished {
        id: PullRequestId,
        had_cache: bool,
        result: Result<PullRequestThreads, ProviderError>,
    },
    ThreadsWriteFinished {
        result: Result<PullRequestThreads, ProviderError>,
    },
    PipelinesLocalFinished {
        id: PullRequestId,
        result: Result<Option<PipelinesSnapshot>, ProviderError>,
    },
    PipelinesNetworkFinished {
        id: PullRequestId,
        had_cache: bool,
        result: Result<PipelinesSnapshot, ProviderError>,
    },
    RerunPipelineFinished {
        /// What it was, for saying so.
        name: String,
        id: PullRequestId,
        result: Result<PipelinesSnapshot, ProviderError>,
    },
    /// The label picker opened.
    LoadRepositoryLabels,
    /// The picker for the base branch opened.
    LoadRepositoryBranches,
    /// Show every line of a file, or only its changes again.
    ToggleWholeFile(SharedString),
    FileTextFinished {
        id: PullRequestId,
        path: SharedString,
        result: Result<String, ProviderError>,
    },
    RepositoryBranchesFinished {
        repo: String,
        result: Result<Vec<String>, ProviderError>,
    },
    RepositoryLabelsFinished {
        repo: String,
        result: Result<Vec<PullRequestLabel>, ProviderError>,
    },
}

/// Work the shell must perform against LocalStore / Provider / timers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    QueryPullRequests,
    SyncPullRequests {
        generation: u64,
    },
    QueryInbox,
    SyncInbox {
        generation: u64,
        if_modified_since: Option<String>,
    },
    ArmInboxPollTimer {
        interval: Duration,
    },
    MarkNotificationRead {
        id: NotificationThreadId,
    },
    MarkNotificationDone {
        id: NotificationThreadId,
    },
    /// Wait out the Undo window, then send [`Intent::CommitNotificationDone`].
    ArmNotificationDone {
        id: NotificationThreadId,
    },
    FetchDetail {
        id: PullRequestId,
    },
    FetchPatch {
        id: PullRequestId,
    },
    FetchThreads {
        id: PullRequestId,
    },
    WriteThreads {
        id: PullRequestId,
        write: ThreadsWrite,
    },
    /// The write finished. The composer it came from closes if it was `saved`.
    ThreadsWriteSettled {
        id: PullRequestId,
        write: ThreadsWrite,
        saved: bool,
    },
    FetchPipelines {
        id: PullRequestId,
    },
    RerunPipeline {
        name: String,
        id: PullRequestId,
        target: RerunTarget,
    },
    /// Every label of the repository `id` is in.
    FetchRepositoryLabels {
        id: PullRequestId,
    },
    /// Every branch of the repository `id` is in.
    FetchFileText {
        id: PullRequestId,
        path: SharedString,
    },
    FetchRepositoryBranches {
        id: PullRequestId,
    },
    ArmPullRequestsRefreshTimer,
    BootstrapPullRequestsViews,
    FetchViewerLogin,
    PersistViews {
        views: Vec<View>,
        last_used: Option<ViewId>,
        scoped_repository: Option<String>,
    },
    LoadViewedFiles {
        id: PullRequestId,
    },
    SaveViewedFiles {
        id: PullRequestId,
        files: ViewedFiles,
    },
    RunMetadataWrite {
        id: PullRequestId,
        write: MetadataWrite,
    },
    Notify(Notice),
}

/// A short message to the reviewer about something they did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Notice {
    pub kind: NoticeKind,
    pub message: SharedString,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NoticeKind {
    Success,
    /// A review went out or a merge went through, and the Inbox thread it
    /// answers can be Done.
    Reviewed(NotificationThreadId),
    /// Every file is viewed, and what is left is the review.
    AllViewed,
    /// Why a command did nothing.
    Hint,
    Error,
    /// It already happened, and the toast offers to take it back.
    Undo(Undo),
}

/// How to take back something the reviewer just did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Undo {
    /// Bring back an Inbox thread marked Done.
    Done(NotificationThreadId),
    Metadata {
        id: PullRequestId,
        write: MetadataWrite,
    },
    /// Resolve or reopen a thread again.
    Thread {
        id: PullRequestId,
        write: ThreadsWrite,
    },
    /// The Views as they were before saving.
    Views(Vec<View>),
    /// Mark a file of the open pull request as not viewed.
    Viewed(SharedString),
    /// Open the text box of a discarded comment again.
    Discarded(ComposerTarget),
}

impl Notice {
    fn undo(message: impl Into<SharedString>, undo: Undo) -> Effect {
        Effect::Notify(Self {
            kind: NoticeKind::Undo(undo),
            message: message.into(),
        })
    }

    fn hint(message: &'static str) -> Effect {
        Effect::Notify(Self {
            kind: NoticeKind::Hint,
            message: message.into(),
        })
    }

    fn success(message: impl Into<SharedString>) -> Effect {
        Effect::Notify(Self {
            kind: NoticeKind::Success,
            message: message.into(),
        })
    }

    fn failure(what: &str, error: &ProviderError) -> Effect {
        Effect::Notify(Self {
            kind: NoticeKind::Error,
            message: format!("{what}. {}", describe_error(error)).into(),
        })
    }
}

/// Which list the sidebar has selected for the left pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarTab {
    Inbox,
    PullRequests,
}

/// Outcome of one Inbox poll, surfaced back into the kernel as an [`Intent`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InboxSyncOutcome {
    pub poll_interval: Option<Duration>,
    pub last_modified: Option<String>,
    pub not_modified: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ReviewTab {
    Overview,
    Pipelines,
    Conversation,
    Changes,
}

/// Right-dock visibility for the Metadata panel.
///
/// Open/Hidden only — no folded status strip. Tab changes auto-open on
/// Overview and hide elsewhere; the Review chrome toggle can still open
/// Metadata on any tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MetadataDock {
    Open,
    Hidden,
}

impl MetadataDock {
    fn for_tab(tab: ReviewTab) -> Self {
        match tab {
            ReviewTab::Overview => MetadataDock::Open,
            ReviewTab::Pipelines | ReviewTab::Conversation | ReviewTab::Changes => {
                MetadataDock::Hidden
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadState<T> {
    Idle,
    Loading,
    Ready(T),
    Error(ProviderError),
}

/// Progress of a background sync with the Provider.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncView {
    pub syncing: bool,
    pub last_success: Option<DateTime<Utc>>,
    pub error: Option<String>,
}

impl SyncView {
    pub fn status_label(&self) -> String {
        match (self.syncing, &self.error, self.last_success) {
            (true, _, _) => "Syncing…".into(),
            (_, Some(error), _) => format!("Sync failed. {error}"),
            (_, _, Some(at)) => format!("Synced {}", age(at)),
            _ => "Not synced yet".into(),
        }
    }

    fn start(&mut self) {
        self.syncing = true;
        self.error = None;
    }

    fn finish(&mut self, error: Option<&ProviderError>) {
        self.syncing = false;
        self.error = error.map(describe_error);
        if error.is_none() {
            self.last_success = Some(Utc::now());
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewCommentView {
    pub id: ReviewCommentId,
    pub author_login: SharedString,
    pub body: SharedString,
    pub is_pending: bool,
    pub created_at: Option<DateTime<Utc>>,
    pub can_edit: bool,
    pub can_delete: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThreadView {
    pub id: ThreadId,
    pub anchor: Option<DiffAnchor>,
    pub status: ThreadStatus,
    pub verdict: Option<ReviewVerdict>,
    pub comments: Arc<[ReviewCommentView]>,
}

/// Added and removed lines of one changed file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct LineCounts {
    pub added: usize,
    pub removed: usize,
}

/// Paint projection. No LocalStore / Provider access from here.
#[derive(Clone)]
pub struct SessionView {
    pub sidebar_tab: SidebarTab,
    pub inbox: LoadState<Arc<[NotificationThread]>>,
    pub inbox_sync: SyncView,
    pub inbox_auth_error: Option<String>,
    pub pull_requests_pane: PullRequestsPaneView,
    pub viewer_login: Option<String>,
    pub selected_id: Option<PullRequestId>,
    /// The Inbox thread the open pull request came from.
    pub open_notification: Option<NotificationThreadId>,
    /// Progress of fetching the open pull request.
    pub refresh: SyncView,
    pub review_tab: ReviewTab,
    pub metadata_dock: MetadataDock,
    pub detail: LoadState<Arc<PullRequestDetail>>,
    /// The open pull request's list row, to show while `detail` loads.
    pub list_item: Option<PullRequestListItem>,
    pub pipelines: LoadState<Arc<PipelinesSnapshot>>,
    /// The run or job that GitHub is asked to start again.
    pub rerunning: Option<SharedString>,
    pub overview_rows: Arc<[OverviewRow]>,
    pub patch_index: LoadState<()>,
    pub file_paths: Arc<[SharedString]>,
    pub line_counts: Arc<HashMap<SharedString, LineCounts>>,
    /// Files marked as viewed that have not changed since.
    pub viewed_files: Arc<HashSet<SharedString>>,
    /// Files with unchanged lines that the Patch leaves out.
    pub partial_files: Arc<HashSet<SharedString>>,
    /// Files that show those lines too.
    pub whole_files: Arc<HashSet<SharedString>>,
    /// Files whose unchanged lines are loading.
    pub widening: Arc<HashSet<SharedString>>,
    /// Unresolved threads on each file that has any.
    pub file_threads: Arc<HashMap<SharedString, FileThreads>>,
    /// List highlight; also the scroll target after [`Intent::SelectFile`].
    pub selected_file: Option<SharedString>,
    /// When set, Diff shows only this path; `None` is the multibuffer default.
    pub focused_file: Option<SharedString>,
    /// DiffFiles currently shown (all Patch files, or one when focused).
    pub diff_files: Arc<[DiffFile]>,
    /// Error for the focused file only (single-file focus with a bad slice).
    pub selected_file_error: Option<ProviderError>,
    /// `None` until the reviewer picks one, so the width decides.
    pub diff_mode: Option<DiffMode>,
    /// Bumps when the Diff pane should scroll to [`Self::scroll_to_path`].
    pub scroll_request: u64,
    pub scroll_to_path: Option<SharedString>,
    /// Shared Thread set for Conversation (#80) and the Diff.
    pub shared_threads: Arc<[ThreadView]>,
    pub has_pending_review: bool,
    pub draft_count: usize,
    pub threads: LoadState<()>,
    /// Writes to this pull request's review that have not finished.
    pub threads_writes: Arc<[ThreadsWrite]>,
    pub merging: bool,
    pub hide_resolved_threads: bool,
}

impl SessionView {
    /// Changed files whose Patch could not be parsed.
    pub fn unreadable_files(&self) -> usize {
        self.file_paths.len().saturating_sub(self.line_counts.len())
    }

    pub fn ready_detail(&self) -> Option<&Arc<PullRequestDetail>> {
        match &self.detail {
            LoadState::Ready(detail) => Some(detail),
            _ => None,
        }
    }

    /// Why this review cannot be submitted yet, in words for a tooltip.
    /// Why GitHub would refuse this verdict whatever the review says.
    pub fn verdict_barred(&self, event: ReviewSubmitEvent) -> Option<&'static str> {
        let own = self
            .ready_detail()
            .is_some_and(|detail| self.viewer_login.as_ref() == Some(&detail.author_login));
        let state = self.ready_detail().map(|detail| detail.state);
        match event {
            ReviewSubmitEvent::Comment => None,
            _ if state == Some(PullRequestState::Merged) => Some("This pull request is merged."),
            _ if state == Some(PullRequestState::Closed) => Some("This pull request is closed."),
            ReviewSubmitEvent::Approve if own => Some("You cannot approve your own pull request."),
            ReviewSubmitEvent::RequestChanges if own => {
                Some("You cannot request changes on your own pull request.")
            }
            _ => None,
        }
    }

    /// The first file after `path` that is not viewed, starting over at the top.
    pub fn next_unviewed(&self, path: &str) -> Option<SharedString> {
        let ix = self.file_paths.iter().position(|p| p.as_str() == path)?;
        let (before, after) = self.file_paths.split_at(ix + 1);
        let mut rest = after.iter().chain(before);
        rest.find(|path| !self.viewed_files.contains(*path))
            .cloned()
    }

    /// Whether the reviewer's own approval stands.
    pub fn has_approved(&self) -> bool {
        self.ready_detail().is_some_and(|detail| {
            let mut reviewers = detail.reviewers.iter();
            reviewers.any(|reviewer| {
                Some(&reviewer.login) == self.viewer_login.as_ref()
                    && reviewer.status == ReviewerStatus::Approved
            })
        })
    }

    /// Threads somebody still has to answer or resolve.
    pub fn unresolved_count(&self) -> usize {
        self.file_threads.values().map(|file| file.unresolved).sum()
    }

    /// A review sent now could miss a comment.
    pub fn is_saving_drafts(&self) -> bool {
        self.threads_writes.iter().any(|write| {
            matches!(
                write,
                ThreadsWrite::AddDraft(_) | ThreadsWrite::EditDraft { .. }
            )
        })
    }

    /// `open` counts comments that go out with the review and are not drafts yet.
    pub fn submit_blocked(
        &self,
        event: ReviewSubmitEvent,
        summary: &str,
        open: usize,
    ) -> Option<&'static str> {
        if let Some(reason) = self.verdict_barred(event) {
            return Some(reason);
        }
        if self.is_saving_drafts() {
            return Some("Saving your draft first.");
        }
        let empty = summary.trim().is_empty();
        match event {
            _ if matches!(self.threads, LoadState::Idle | LoadState::Loading) => {
                Some("The review is still loading.")
            }
            ReviewSubmitEvent::RequestChanges if empty => {
                Some("Say what needs to change in the summary.")
            }
            ReviewSubmitEvent::Comment if empty && self.draft_count + open == 0 => {
                Some("Write a summary or add a comment to the diff first.")
            }
            _ => None,
        }
    }
}

/// Comments on one changed file that still need something from the reviewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FileThreads {
    pub unresolved: usize,
    /// Comments in the pending review.
    pub drafts: usize,
}

/// What an Inbox row can say about its pull request. Notifications say little.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct KnownPullRequest {
    pub author: SharedString,
    pub facts: PullRequestFacts,
    /// Merged or closed, once its details said so.
    pub ended: Option<PullRequestState>,
}

struct OverviewCache {
    open_details: Vec<usize>,
    rows: Arc<[OverviewRow]>,
}

/// Sole external seam for window session policy.
pub struct ReviewSession {
    sidebar_tab: SidebarTab,
    /// Whether the store has answered. The rows are in `inbox_state`.
    inbox: LoadState<()>,
    inbox_state: InboxState,
    inbox_sync: SyncView,
    inbox_auth_error: Option<String>,
    inbox_sync_generation: u64,
    inbox_last_modified: Option<String>,
    pull_request_cache: LoadState<Arc<[PullRequestListItem]>>,
    /// Every pull request seen this session. Merged and closed ones leave the
    /// list, but their Inbox rows stay.
    known: Arc<HashMap<PullRequestId, KnownPullRequest>>,
    pull_requests_sync: SyncView,
    pull_requests_sync_generation: u64,
    views: LoadState<Arc<[View]>>,
    active_view_id: Option<ViewId>,
    working_filter: ViewFilter,
    working_group_by: ViewGroupBy,
    working_sort: PullRequestListSort,
    saved_snapshot: Option<(ViewFilter, ViewGroupBy, PullRequestListSort)>,
    viewer_login: Option<String>,
    repo_scope: Option<String>,
    selected_id: Option<PullRequestId>,
    open_notification: Option<NotificationThreadId>,
    refresh: SyncView,
    review_tab: ReviewTab,
    metadata_dock: MetadataDock,
    /// Last answer from the Provider or LocalStore.
    detail: LoadState<Arc<PullRequestDetail>>,
    /// `detail` with unfinished metadata writes applied. This is what shows.
    shown_detail: Option<Arc<PullRequestDetail>>,
    metadata_writes: WriteQueue<MetadataWrite>,
    pipelines: LoadState<Arc<PipelinesSnapshot>>,
    rerunning: Option<SharedString>,
    patch_index: LoadState<PatchIndex>,
    files: HashMap<SharedString, Result<DiffFile, ProviderError>>,
    line_counts: Arc<HashMap<SharedString, LineCounts>>,
    /// As stored, including files that changed since they were marked.
    viewed: ViewedFiles,
    /// Lines of the file last asked for.
    /// Two files, because the cursor can be in another one than the reviewer reads.
    patch_lines: [Option<(SharedString, Arc<[PatchLine]>)>; 2],
    /// Code already looked up for the threads that show it.
    thread_code: RefCell<HashMap<DiffAnchor, Arc<[CodeLine]>>>,
    viewed_files: Arc<HashSet<SharedString>>,
    partial_files: Arc<HashSet<SharedString>>,
    whole_files: Arc<HashSet<SharedString>>,
    widening: Arc<HashSet<SharedString>>,
    file_threads: Arc<HashMap<SharedString, FileThreads>>,
    selected_file: Option<SharedString>,
    focused_file: Option<SharedString>,
    /// Every readable file, kept so leaving a single file costs nothing.
    all_files: Arc<[DiffFile]>,
    diff_files: Arc<[DiffFile]>,
    diff_mode: Option<DiffMode>,
    scroll_request: u64,
    scroll_to_path: Option<SharedString>,
    /// Last answer from the Provider or LocalStore.
    threads: LoadState<PullRequestThreads>,
    /// `threads` with unfinished writes applied. This is what shows.
    shown_threads: Arc<[ThreadView]>,
    threads_writes: WriteQueue<ThreadsWrite>,
    hide_resolved_threads: bool,
    overview_segments: Vec<BodySegment>,
    /// The description that `overview_segments` is from.
    overview_body: Option<String>,
    details_open: HashMap<usize, bool>,
    overview_cache: Option<OverviewCache>,
    /// Labels fetched for the label picker, by repository.
    repository_labels: HashMap<String, Vec<PullRequestLabel>>,
    repository_branches: HashMap<String, Vec<String>>,
    file_list_paths: Arc<[SharedString]>,
    /// Built on demand and dropped whenever an intent is applied.
    view: Option<Arc<SessionView>>,
    /// Kept across intents that only touch the open pull request.
    pane: Option<PullRequestsPaneView>,
}

impl ReviewSession {
    pub fn new() -> Self {
        Self {
            sidebar_tab: SidebarTab::Inbox,
            inbox: LoadState::Loading,
            inbox_state: InboxState::default(),
            inbox_sync: SyncView::default(),
            inbox_auth_error: None,
            inbox_sync_generation: 0,
            inbox_last_modified: None,
            pull_request_cache: LoadState::Loading,
            known: Arc::default(),
            pull_requests_sync: SyncView::default(),
            pull_requests_sync_generation: 0,
            views: LoadState::Loading,
            active_view_id: None,
            working_filter: ViewFilter::default(),
            working_group_by: ViewGroupBy::default(),
            working_sort: PullRequestListSort::default(),
            saved_snapshot: None,
            viewer_login: None,
            repo_scope: None,
            selected_id: None,
            open_notification: None,
            refresh: SyncView::default(),
            review_tab: ReviewTab::Overview,
            metadata_dock: MetadataDock::Open,
            detail: LoadState::Idle,
            shown_detail: None,
            metadata_writes: WriteQueue::default(),
            pipelines: LoadState::Idle,
            rerunning: None,
            patch_index: LoadState::Idle,
            files: HashMap::new(),
            line_counts: Arc::default(),
            viewed: ViewedFiles::new(),
            patch_lines: [None, None],
            thread_code: RefCell::default(),
            viewed_files: Arc::default(),
            partial_files: Arc::default(),
            whole_files: Arc::default(),
            widening: Arc::default(),
            file_threads: Arc::default(),
            selected_file: None,
            focused_file: None,
            all_files: Arc::from([]),
            diff_files: Arc::from([]),
            diff_mode: None,
            scroll_request: 0,
            scroll_to_path: None,
            threads: LoadState::Idle,
            shown_threads: Arc::from([]),
            threads_writes: WriteQueue::default(),
            hide_resolved_threads: false,
            overview_segments: Vec::new(),
            overview_body: None,
            details_open: HashMap::new(),
            overview_cache: None,
            repository_labels: HashMap::new(),
            repository_branches: HashMap::new(),
            file_list_paths: Arc::from([]),
            view: None,
            pane: None,
        }
    }

    pub fn apply(&mut self, intent: Intent) -> Vec<Effect> {
        self.view = None;
        if !intent.touches_open_pull_request_only() {
            self.pane = None;
        }
        match intent {
            Intent::Boot => self.boot(),
            Intent::SelectSidebarTab(tab) => {
                self.sidebar_tab = tab;
                self.clear_selection();
                Vec::new()
            }
            Intent::RefreshPullRequests => self.begin_pull_requests_sync(),
            Intent::RefreshInbox => self.begin_inbox_sync(),
            Intent::SelectNotification(id) => self.select_notification(id),
            Intent::Refresh => self.begin_refresh(),
            Intent::NotificationDone { id, unsent } => self.begin_notification_done(id, unsent),
            Intent::Undo(undo) => self.undo(undo),
            Intent::CommitNotificationDone(id) => {
                if self.inbox_state.commit_done(&id) {
                    vec![Effect::MarkNotificationDone { id }]
                } else {
                    Vec::new()
                }
            }
            Intent::SelectPullRequest(id) => self.select_pull_request(id),
            Intent::BackToPullRequests => {
                self.clear_selection();
                Vec::new()
            }
            Intent::SetReviewTab(tab) => {
                self.review_tab = tab;
                self.metadata_dock = MetadataDock::for_tab(tab);
                Vec::new()
            }
            Intent::Rerun { target_id } => self.begin_rerun(&target_id),
            Intent::ToggleMetadataDock => {
                self.metadata_dock = match self.metadata_dock {
                    MetadataDock::Open => MetadataDock::Hidden,
                    MetadataDock::Hidden => MetadataDock::Open,
                };
                Vec::new()
            }
            Intent::ToggleDetails { id, currently_open } => {
                self.details_open.insert(id, !currently_open);
                Vec::new()
            }
            Intent::SelectFile(path) => {
                self.select_file(path);
                Vec::new()
            }
            Intent::FocusFile(path) => {
                self.focus_file(path);
                Vec::new()
            }
            Intent::ShowAllFiles => {
                self.show_all_files();
                Vec::new()
            }
            Intent::RetryFile(path) => {
                self.retry_file(path);
                Vec::new()
            }
            Intent::SetFileViewed { path, viewed } => self.set_file_viewed(&path, viewed),
            Intent::ViewedFilesFinished { id, result } => {
                if self.selected_id.as_ref() == Some(&id)
                    && let Ok(stored) = result
                {
                    // Marks made while it loaded win.
                    let marked = std::mem::replace(&mut self.viewed, stored);
                    self.viewed.extend(marked);
                    self.project_viewed();
                }
                Vec::new()
            }
            Intent::SetDiffMode(mode) => {
                self.diff_mode = Some(mode);
                Vec::new()
            }
            Intent::AddDiffReviewComment { anchor, body } => {
                self.begin_add_draft(None, anchor, body)
            }
            Intent::ReplyToThread { thread_id, body } => self.begin_reply(thread_id, body),
            Intent::EditComment { comment_id, body } => {
                let write = non_empty(&body).and_then(|body| {
                    let comment = self.comment(&comment_id)?;
                    Some(if comment.is_pending {
                        ThreadsWrite::EditDraft { comment_id, body }
                    } else {
                        ThreadsWrite::EditPosted {
                            kind: comment.kind?,
                            comment_id,
                            body,
                        }
                    })
                });
                write.map_or_else(Vec::new, |write| self.begin_threads_write(write))
            }
            Intent::DeleteComment(comment_id) => {
                let write = self.comment(&comment_id).and_then(|comment| {
                    Some(if comment.is_pending {
                        ThreadsWrite::DeleteDraft(comment_id)
                    } else {
                        ThreadsWrite::DeletePosted {
                            kind: comment.kind?,
                            comment_id,
                        }
                    })
                });
                write.map_or_else(Vec::new, |write| self.begin_threads_write(write))
            }
            Intent::SetTask {
                text,
                marker,
                checked,
            } => {
                let before = self.shown_detail.as_ref().map(|detail| detail.body.clone());
                let write = before.and_then(|before| {
                    let after = with_task(&before, &text, marker, checked)?;
                    Some(MetadataWrite::SetBody { before, after })
                });
                match write {
                    Some(write) => self.begin_metadata_write(write),
                    None => vec![Notice::hint("Change this task on GitHub")],
                }
            }
            Intent::SubmitPendingReview {
                event,
                summary_body,
            } => self.begin_submit_review(event, summary_body),
            Intent::DiscardPendingReview if self.has_pending_review() => {
                self.begin_threads_write(ThreadsWrite::DiscardReview)
            }
            Intent::DiscardPendingReview => Vec::new(),
            Intent::ToggleHideResolvedThreads => {
                self.hide_resolved_threads = !self.hide_resolved_threads;
                Vec::new()
            }
            Intent::SetThreadStatus { thread_id, status } => {
                self.begin_set_thread_status(thread_id, status)
            }
            Intent::PublishTimelineComment { body } => match non_empty(&body) {
                Some(body) => self.begin_threads_write(ThreadsWrite::TimelineComment(
                    TimelineConversationComment { body },
                )),
                None => Vec::new(),
            },
            Intent::RetryDetail => self.retry_detail(),
            Intent::RetryPatch => self.retry_patch(),
            Intent::PullRequestListQueryFinished { result } => {
                self.on_pull_request_list_query_finished(result);
                Vec::new()
            }
            Intent::PullRequestListSyncFinished { generation, result } => {
                self.on_pull_requests_sync_finished(generation, result)
            }
            Intent::PullRequestsViewsBootstrapFinished {
                views,
                last_used,
                scoped_repository,
            } => self.on_views_bootstrap_finished(views, last_used, scoped_repository),
            Intent::ViewerLoginFinished { result } => {
                if let Ok(login) = result {
                    self.viewer_login = Some(login);
                }
                Vec::new()
            }
            Intent::SelectView(id) => self.select_view(id),
            Intent::SetRepoScope { repo } => self.set_repo_scope(repo),
            Intent::ClearListFilters => self.clear_list_filters(),
            Intent::SaveActiveView => self.save_active_view(),
            Intent::SaveViewAsNew { name } => self.save_view_as_new(name),
            Intent::DiscardViewEdits => {
                self.discard_view_edits();
                Vec::new()
            }
            Intent::RenameActiveView { name } => self.rename_active_view(name),
            Intent::DeleteActiveView => self.delete_active_view(),
            Intent::MoveActiveView(places) => self.move_active_view(places),
            Intent::SetWorkingFilter(filter) => {
                self.working_filter = filter;
                Vec::new()
            }
            Intent::SetGroupBy(group_by) => {
                self.working_group_by = group_by;
                Vec::new()
            }
            Intent::SetSort(sort) => {
                self.working_sort = sort;
                Vec::new()
            }
            Intent::ViewsPersistFinished { views } => self.on_views_persist_finished(views),
            Intent::InboxQueryFinished { result } => {
                self.on_inbox_query_finished(result);
                Vec::new()
            }
            Intent::InboxSyncFinished { generation, result } => {
                self.on_inbox_sync_finished(generation, result)
            }
            Intent::NotificationReadFinished { id, result } => {
                self.on_notification_read_finished(id, result)
            }
            Intent::NotificationDoneFinished { id, result } => {
                self.on_notification_done_finished(id, result)
            }
            Intent::DetailLocalFinished { id, result } => {
                self.on_detail_local(id, result);
                Vec::new()
            }
            Intent::DetailNetworkFinished {
                id,
                had_cache,
                result,
            } => {
                self.on_detail_network(id, had_cache, result);
                Vec::new()
            }
            Intent::PatchLocalFinished { id, result } => {
                self.on_patch_local(id, result);
                Vec::new()
            }
            Intent::PatchNetworkFinished {
                id,
                had_cache,
                result,
            } => {
                self.on_patch_network(id, had_cache, result);
                Vec::new()
            }
            Intent::MetadataWrite(write) => self.begin_metadata_write(write),
            Intent::MetadataWriteFinished { result } => self.on_metadata_write_finished(result),
            Intent::ThreadsLocalFinished { id, result } => {
                self.on_threads_local(id, result);
                Vec::new()
            }
            Intent::ThreadsNetworkFinished {
                id,
                had_cache,
                result,
            } => {
                self.on_threads_network(id, had_cache, result);
                Vec::new()
            }
            Intent::ThreadsWriteFinished { result } => self.on_threads_write_finished(result),
            Intent::PipelinesLocalFinished { id, result } => {
                self.on_pipelines_local(id, result);
                Vec::new()
            }
            Intent::PipelinesNetworkFinished {
                id,
                had_cache,
                result,
            } => {
                self.on_pipelines_network(id, had_cache, result);
                Vec::new()
            }
            Intent::RerunPipelineFinished { id, name, result } => {
                self.on_rerun_pipeline_finished(id, &name, result)
            }
            Intent::LoadRepositoryLabels => {
                let id = self.selected_id.clone();
                id.map(|id| Effect::FetchRepositoryLabels { id })
                    .into_iter()
                    .collect()
            }
            Intent::ToggleWholeFile(path) => self.toggle_whole_file(path),
            Intent::FileTextFinished { id, path, result } => self.on_file_text(&id, &path, result),
            Intent::LoadRepositoryBranches => {
                let id = self.selected_id.clone();
                id.map(|id| Effect::FetchRepositoryBranches { id })
                    .into_iter()
                    .collect()
            }
            Intent::RepositoryBranchesFinished { repo, result } => {
                // Without the list the reviewer can still type a name.
                if let Ok(branches) = result {
                    self.repository_branches.insert(repo, branches);
                }
                Vec::new()
            }
            Intent::RepositoryLabelsFinished { repo, result } => {
                // The picker still has the labels that the cached list knows.
                if let Ok(labels) = result {
                    self.repository_labels.insert(repo, labels);
                }
                Vec::new()
            }
        }
    }

    /// What Inbox rows show besides their notification.
    pub fn known_pull_requests(&self) -> Arc<HashMap<PullRequestId, KnownPullRequest>> {
        self.known.clone()
    }

    /// The branches of `repo`, once a picker asked for them.
    pub fn branches_of(&self, repo: &str) -> &[String] {
        self.repository_branches
            .get(repo)
            .map_or(&[], Vec::as_slice)
    }

    /// The labels of `repo` as far as they are known.
    pub fn labels_of<'a>(&'a self, repo: &'a str) -> impl Iterator<Item = &'a PullRequestLabel> {
        let cached = self.cached_pull_requests().iter();
        let cached = cached.filter(move |item| item.repo_label == repo);
        let fetched = self.repository_labels.get(repo).into_iter().flatten();
        fetched.chain(cached.flat_map(|item| &item.labels))
    }

    pub fn cached_pull_requests(&self) -> &[PullRequestListItem] {
        match &self.pull_request_cache {
            LoadState::Ready(items) => items,
            _ => &[],
        }
    }

    /// The code a comment is about and a few lines before it, or nothing when
    /// the Patch does not have it.
    pub fn commented_code(&self, anchor: &DiffAnchor) -> Arc<[CodeLine]> {
        /// Enough to follow a comment on one line.
        const BEFORE: usize = 3;
        let LoadState::Ready(index) = &self.patch_index else {
            return Arc::from([]);
        };
        let mut looked_up = self.thread_code.borrow_mut();
        if let Some(code) = looked_up.get(anchor) {
            return code.clone();
        }
        let code: Arc<[CodeLine]> = index.code(anchor, BEFORE).into();
        looked_up.insert(anchor.clone(), code.clone());
        code
    }

    /// A search for `query` in the files that the Diff shows, to run in the
    /// background.
    pub fn search(
        &self,
        query: String,
        first: usize,
    ) -> impl FnOnce() -> Vec<FoundText> + Send + 'static {
        let index = match &self.patch_index {
            LoadState::Ready(index) => Some(index.clone()),
            _ => None,
        };
        let shown = |path: &SharedString| match &self.focused_file {
            Some(focused) => focused == path,
            None => matches!(self.files.get(path), Some(Ok(_))),
        };
        let paths = self.file_list_paths.iter().cloned().enumerate();
        let paths: Vec<_> = paths.filter(|(_, path)| shown(path)).collect();
        move || index.map_or_else(Vec::new, |index| index.find(&query, &paths, first))
    }

    /// The syntax language of `path`, or `None` when its file could not be read.
    pub fn language(&self, path: &str) -> Option<SharedString> {
        Some(self.files.get(path)?.as_ref().ok()?.language())
    }

    /// The lines of `path` that the Patch carries, for the keyboard cursor.
    /// The keyboard cursor asks for the same file on every step.
    pub fn patch_lines(&mut self, path: &str) -> Arc<[PatchLine]> {
        let mut cached = self.patch_lines.iter().flatten();
        if let Some((_, lines)) = cached.find(|(cached, _)| cached.as_str() == path) {
            return lines.clone();
        }
        let LoadState::Ready(index) = &self.patch_index else {
            return Arc::from([]);
        };
        let lines: Arc<[PatchLine]> = index.lines(path).into();
        self.patch_lines.swap(0, 1);
        self.patch_lines[0] = Some((path.to_string().into(), lines.clone()));
        lines
    }

    pub fn view(&mut self) -> Arc<SessionView> {
        if let Some(view) = &self.view {
            return view.clone();
        }
        let view = Arc::new(self.project());
        self.view = Some(view.clone());
        view
    }

    fn project(&mut self) -> SessionView {
        let overview_rows = self.cached_overview_rows();
        let selected_file_error = self
            .focused_file
            .as_ref()
            .and_then(|path| self.files.get(path))
            .and_then(|file| file.as_ref().err().cloned());
        let detail = match (&self.shown_detail, &self.detail) {
            (Some(shown), LoadState::Ready(_)) => LoadState::Ready(shown.clone()),
            (_, detail) => detail.clone(),
        };
        let selected = self.selected_id.as_ref();
        let list_item = selected
            .and_then(|id| {
                self.cached_pull_requests()
                    .iter()
                    .find(|item| item.id == *id)
            })
            .cloned();
        let threads_writes = selected
            .into_iter()
            .flat_map(|id| self.threads_writes.for_pull_request(id))
            .cloned()
            .collect();
        let metadata_writes: Vec<_> = selected
            .into_iter()
            .flat_map(|id| self.metadata_writes.for_pull_request(id))
            .collect();
        let merging = metadata_writes
            .iter()
            .any(|write| matches!(write, MetadataWrite::Merge(_)));
        let pull_requests_pane = self
            .pane
            .get_or_insert_with(|| {
                project_pull_requests_pane(&PullRequestsPaneInputs {
                    sync: self.pull_requests_sync.clone(),
                    cache: &self.pull_request_cache,
                    views: &self.views,
                    active_view_id: &self.active_view_id,
                    working_filter: &self.working_filter,
                    working_group_by: self.working_group_by,
                    working_sort: &self.working_sort,
                    saved_snapshot: &self.saved_snapshot,
                    viewer_login: &self.viewer_login,
                    repo_scope: &self.repo_scope,
                })
            })
            .clone();

        SessionView {
            sidebar_tab: self.sidebar_tab,
            inbox: self.inbox.with(|()| self.inbox_state.rows().clone()),
            inbox_sync: self.inbox_sync.clone(),
            inbox_auth_error: self.inbox_auth_error.clone(),
            pull_requests_pane,
            viewer_login: self.viewer_login.clone(),
            selected_id: self.selected_id.clone(),
            open_notification: self.open_notification.clone(),
            refresh: self.refresh.clone(),
            review_tab: self.review_tab,
            metadata_dock: self.metadata_dock,
            detail,
            list_item,
            pipelines: self.pipelines.clone(),
            rerunning: self.rerunning.clone(),
            overview_rows,
            patch_index: self.patch_index.with(|_| ()),
            file_paths: self.file_list_paths.clone(),
            line_counts: self.line_counts.clone(),
            viewed_files: self.viewed_files.clone(),
            partial_files: self.partial_files.clone(),
            whole_files: self.whole_files.clone(),
            widening: self.widening.clone(),
            file_threads: self.file_threads.clone(),
            selected_file: self.selected_file.clone(),
            focused_file: self.focused_file.clone(),
            diff_files: self.diff_files.clone(),
            selected_file_error,
            diff_mode: self.diff_mode,
            scroll_request: self.scroll_request,
            scroll_to_path: self.scroll_to_path.clone(),
            shared_threads: self.shown_threads.clone(),
            has_pending_review: self.has_pending_review(),
            draft_count: self.draft_count(),
            threads: self.threads.with(|_| ()),
            threads_writes,
            merging,
            hide_resolved_threads: self.hide_resolved_threads,
        }
    }

    fn begin_metadata_write(&mut self, write: MetadataWrite) -> Vec<Effect> {
        let Some(id) = self.selected_id.clone() else {
            return Vec::new();
        };
        let shown = self.shown_detail.as_ref();
        let undo = shown.and_then(|detail| write.inverse(detail));
        let started = write.started_message().map(Notice::success);
        let mut effects = self.push_metadata_write(id.clone(), write);
        effects.extend(started);
        if let Some((message, write)) = undo {
            effects.push(Notice::undo(message, Undo::Metadata { id, write }));
        }
        effects
    }

    fn push_metadata_write(&mut self, id: PullRequestId, write: MetadataWrite) -> Vec<Effect> {
        let start = self.metadata_writes.push(id, write);
        self.refresh_shown_detail();
        start_metadata_write(start)
    }

    /// Reapplies unfinished writes on top of the last answer.
    fn refresh_shown_detail(&mut self) {
        let (Some(id), LoadState::Ready(detail)) = (&self.selected_id, &self.detail) else {
            self.shown_detail = None;
            return;
        };
        let mut shown = detail.clone();
        for write in self.metadata_writes.for_pull_request(id) {
            let (repo, _) = repo_and_number(id);
            let known_labels: Vec<_> = self.labels_of(repo).cloned().collect();
            write.apply_optimistically(Arc::make_mut(&mut shown), &known_labels);
        }
        let body = &shown.body;
        if self.overview_body.as_ref() != Some(body) {
            // Checking a task keeps the sections the reviewer opened.
            let before = self.overview_body.as_deref();
            if !before.is_some_and(|before| same_but_for_tasks(before, body)) {
                self.details_open.clear();
            }
            self.overview_segments = parse_body_segments(body);
            self.overview_body = Some(body.clone());
            self.overview_cache = None;
        }
        self.shown_detail = Some(shown);
    }

    fn on_metadata_write_finished(
        &mut self,
        result: Result<PullRequestDetail, ProviderError>,
    ) -> Vec<Effect> {
        let Some((id, write)) = self.metadata_writes.finish() else {
            return Vec::new();
        };
        let mut effects = start_metadata_write(self.metadata_writes.next());
        match result {
            Ok(detail) => {
                self.note_ended(&detail);
                if self.selected_id.as_ref() == Some(&id) {
                    self.apply_detail(detail);
                }
                let is_merge = matches!(write, MetadataWrite::Merge(_));
                let message = write.success_message(&id);
                effects.extend(message.map(|message| self.settled(&id, is_merge, message)));
                if is_merge {
                    effects.extend(self.begin_pull_requests_sync());
                } else {
                    effects.push(Effect::QueryPullRequests);
                }
            }
            Err(error) => effects.push(Notice::failure(write.failure_message(), &error)),
        }
        self.refresh_shown_detail();
        effects
    }

    /// Says that a write went through. `answers` is whether it may be all that
    /// the Inbox thread asked for.
    fn settled(&self, id: &PullRequestId, answers: bool, message: String) -> Effect {
        let is_open = self.selected_id.as_ref() == Some(id);
        let thread = self.open_notification.clone();
        match thread.filter(|_| answers && is_open) {
            Some(thread) => Effect::Notify(Notice {
                kind: NoticeKind::Reviewed(thread),
                message: message.into(),
            }),
            None => Notice::success(message),
        }
    }

    fn request_scroll_to_file(&mut self, path: SharedString) {
        self.scroll_to_path = Some(path);
        self.scroll_request = self.scroll_request.wrapping_add(1);
    }

    fn boot(&mut self) -> Vec<Effect> {
        self.pull_request_cache = LoadState::Loading;
        self.inbox = LoadState::Loading;
        self.sidebar_tab = SidebarTab::Inbox;
        let mut effects = vec![
            Effect::BootstrapPullRequestsViews,
            Effect::FetchViewerLogin,
            Effect::QueryPullRequests,
            Effect::QueryInbox,
        ];
        effects.extend(self.begin_pull_requests_sync());
        effects.push(Effect::ArmPullRequestsRefreshTimer);
        effects.extend(self.begin_inbox_sync());
        effects
    }

    fn begin_inbox_sync(&mut self) -> Vec<Effect> {
        self.inbox_sync_generation += 1;
        let generation = self.inbox_sync_generation;
        self.inbox_sync.start();
        vec![Effect::SyncInbox {
            generation,
            if_modified_since: self.inbox_last_modified.clone(),
        }]
    }

    fn begin_refresh(&mut self) -> Vec<Effect> {
        match (&self.selected_id, self.sidebar_tab) {
            (Some(id), _) => {
                let id = id.clone();
                self.fetch_pull_request(id)
            }
            (None, SidebarTab::Inbox) => self.begin_inbox_sync(),
            (None, SidebarTab::PullRequests) => self.begin_pull_requests_sync(),
        }
    }

    fn on_inbox_query_finished(&mut self, result: Result<Vec<NotificationThread>, ProviderError>) {
        match result {
            Ok(threads) => {
                self.inbox_state.load(threads);
                self.inbox = LoadState::Ready(());
            }
            Err(error) => {
                self.inbox = LoadState::Error(error);
            }
        }
    }

    fn on_inbox_sync_finished(
        &mut self,
        generation: u64,
        result: Result<InboxSyncOutcome, ProviderError>,
    ) -> Vec<Effect> {
        if self.inbox_sync_generation != generation {
            return Vec::new();
        }
        match result {
            Ok(outcome) => {
                self.inbox_sync.finish(None);
                self.inbox_auth_error = None;
                if let Some(last_modified) = outcome.last_modified {
                    self.inbox_last_modified = Some(last_modified);
                }
                let interval = outcome.poll_interval.unwrap_or(DEFAULT_INBOX_POLL);
                vec![Effect::QueryInbox, Effect::ArmInboxPollTimer { interval }]
            }
            Err(ProviderError::Auth) => {
                self.inbox_sync.syncing = false;
                self.inbox_auth_error = Some(INBOX_AUTH_FIX_COPY.to_string());
                vec![Effect::QueryInbox]
            }
            Err(error) => {
                self.inbox_sync.finish(Some(&error));
                // Keep polling, or one dropped connection would stop the Inbox.
                vec![
                    Effect::QueryInbox,
                    Effect::ArmInboxPollTimer {
                        interval: DEFAULT_INBOX_POLL,
                    },
                ]
            }
        }
    }

    fn on_notification_read_finished(
        &mut self,
        _id: NotificationThreadId,
        result: Result<(), ProviderError>,
    ) -> Vec<Effect> {
        match result {
            Ok(()) => vec![Effect::QueryInbox],
            Err(error) => {
                self.inbox_sync.finish(Some(&error));
                vec![Effect::QueryInbox]
            }
        }
    }

    /// Hides the row at once. The Provider hears about it after the Undo window.
    fn begin_notification_done(&mut self, id: NotificationThreadId, unsent: u32) -> Vec<Effect> {
        let Some(thread) = self.inbox_state.find(&id) else {
            return Vec::new();
        };
        let id_text = short_repo(thread.pull_request_id.as_str());
        let mut cached = self.cached_pull_requests().iter();
        let item = cached.find(|item| item.id == thread.pull_request_id);
        let done = match unsent + item.map_or(0, |item| item.facts.drafts) {
            0 => format!("{id_text} is done"),
            1 => format!("{id_text} is done, with 1 unsent comment"),
            count => format!("{id_text} is done, with {count} unsent comments"),
        };
        self.inbox_state.mark_done(&id);
        if self.open_notification.as_ref() == Some(&id) {
            self.clear_selection();
        }
        vec![
            Notice::undo(done, Undo::Done(id.clone())),
            Effect::ArmNotificationDone { id },
        ]
    }

    /// Done threads the Provider has not heard about, for when the app quits.
    pub fn uncommitted_done(&self) -> Vec<NotificationThreadId> {
        self.inbox_state.uncommitted()
    }

    fn on_notification_done_finished(
        &mut self,
        id: NotificationThreadId,
        result: Result<(), ProviderError>,
    ) -> Vec<Effect> {
        match result {
            Ok(()) => vec![Effect::QueryInbox],
            Err(error) => {
                self.inbox_state.restore(&id);
                vec![Notice::failure("Could not mark it as done", &error)]
            }
        }
    }

    fn select_notification(&mut self, id: NotificationThreadId) -> Vec<Effect> {
        let Some(thread) = self.inbox_state.find(&id) else {
            return Vec::new();
        };
        let pr_id = thread.pull_request_id.clone();
        let review_tab = review_tab_for_reason(thread.reason);
        let mut effects = Vec::new();
        if thread.unread {
            self.inbox_state.mark_read(&id);
            effects.push(Effect::MarkNotificationRead { id: id.clone() });
        }
        if self.selected_id.as_ref() == Some(&pr_id) {
            self.review_tab = review_tab;
        } else {
            effects.extend(self.open_pull_request(pr_id, review_tab));
        }
        self.open_notification = Some(id);
        effects
    }

    fn begin_pull_requests_sync(&mut self) -> Vec<Effect> {
        self.pull_requests_sync_generation += 1;
        let generation = self.pull_requests_sync_generation;
        self.pull_requests_sync.start();
        vec![Effect::SyncPullRequests { generation }]
    }

    /// An open pull request stays open when the list no longer has it. Merged
    /// pull requests and many Inbox subjects are never in the list.
    fn on_pull_request_list_query_finished(
        &mut self,
        result: Result<Vec<PullRequestListItem>, ProviderError>,
    ) {
        self.pull_request_cache = match result {
            Ok(items) => LoadState::Ready(Arc::from(items)),
            Err(error) => LoadState::Error(error),
        };
        self.note_drafts();
        if let LoadState::Ready(items) = &self.pull_request_cache {
            let known = Arc::make_mut(&mut self.known);
            for item in items.iter() {
                let known = known.entry(item.id.clone()).or_default();
                known.author = item.author_login.clone().into();
                known.facts = item.facts;
            }
        }
    }

    /// Remembers whether a pull request is over, for its Inbox row.
    fn note_ended(&mut self, detail: &PullRequestDetail) {
        let ended = Some(detail.state).filter(|state| *state != PullRequestState::Open);
        let author = &detail.author_login;
        let known = self.known.get(&detail.id);
        if known.is_some_and(|known| known.ended == ended && known.author == author.as_str()) {
            return;
        }
        let known = Arc::make_mut(&mut self.known);
        let known = known.entry(detail.id.clone()).or_default();
        known.author = author.clone().into();
        known.ended = ended;
    }

    fn on_pull_requests_sync_finished(
        &mut self,
        generation: u64,
        result: Result<(), ProviderError>,
    ) -> Vec<Effect> {
        if self.pull_requests_sync_generation != generation {
            return Vec::new();
        }
        self.pull_requests_sync.finish(result.as_ref().err());
        vec![Effect::QueryPullRequests]
    }

    fn select_pull_request(&mut self, id: PullRequestId) -> Vec<Effect> {
        if self.selected_id.as_ref() == Some(&id) {
            return Vec::new();
        }
        self.open_pull_request(id, ReviewTab::Overview)
    }

    fn open_pull_request(&mut self, id: PullRequestId, tab: ReviewTab) -> Vec<Effect> {
        self.reset_subordinate_state();
        self.selected_id = Some(id.clone());
        self.review_tab = tab;
        self.metadata_dock = MetadataDock::for_tab(tab);
        let mut effects = self.fetch_pull_request(id.clone());
        effects.extend(self.attach_notification(&id));
        effects.push(Effect::LoadViewedFiles { id });
        effects
    }

    /// Links the open pull request to its Inbox thread and marks that read,
    /// however the reviewer got here.
    fn attach_notification(&mut self, id: &PullRequestId) -> Option<Effect> {
        let mut rows = self.inbox_state.rows().iter();
        let thread = rows.find(|thread| thread.pull_request_id == *id)?;
        let (id, unread) = (thread.id.clone(), thread.unread);
        self.open_notification = Some(id.clone());
        unread.then(|| {
            self.inbox_state.mark_read(&id);
            Effect::MarkNotificationRead { id }
        })
    }

    fn fetch_pull_request(&mut self, id: PullRequestId) -> Vec<Effect> {
        self.refresh.start();
        vec![
            Effect::FetchDetail { id: id.clone() },
            Effect::FetchPatch { id: id.clone() },
            Effect::FetchThreads { id: id.clone() },
            Effect::FetchPipelines { id },
        ]
    }

    fn clear_selection(&mut self) {
        self.selected_id = None;
        self.reset_subordinate_state();
    }

    fn reset_subordinate_state(&mut self) {
        self.open_notification = None;
        self.refresh = SyncView::default();
        self.detail = LoadState::Idle;
        self.shown_detail = None;
        self.pipelines = LoadState::Idle;
        self.rerunning = None;
        self.patch_index = LoadState::Idle;
        self.clear_files();
        self.overview_segments.clear();
        self.overview_body = None;
        self.details_open.clear();
        self.overview_cache = None;
        self.threads = LoadState::Idle;
        self.shown_threads = Arc::from([]);
        self.file_threads = Arc::default();
        self.viewed.clear();
        self.hide_resolved_threads = false;
    }

    fn clear_files(&mut self) {
        self.files.clear();
        self.line_counts = Arc::default();
        self.viewed_files = Arc::default();
        self.partial_files = Arc::default();
        self.whole_files = Arc::default();
        self.widening = Arc::default();
        self.patch_lines = [None, None];
        self.thread_code.take();
        self.selected_file = None;
        self.focused_file = None;
        self.all_files = Arc::from([]);
        self.diff_files = Arc::from([]);
        self.scroll_to_path = None;
        self.file_list_paths = Arc::from([]);
    }

    fn retry_detail(&mut self) -> Vec<Effect> {
        let Some(id) = self.selected_id.clone() else {
            return Vec::new();
        };
        self.detail = LoadState::Loading;
        self.refresh.start();
        vec![Effect::FetchDetail { id }]
    }

    fn retry_patch(&mut self) -> Vec<Effect> {
        let Some(id) = self.selected_id.clone() else {
            return Vec::new();
        };
        self.patch_index = LoadState::Loading;
        self.clear_files();
        vec![Effect::FetchPatch { id }]
    }

    fn on_detail_local(
        &mut self,
        id: PullRequestId,
        result: Result<Option<PullRequestDetail>, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(Some(detail)) => self.apply_detail(detail),
            Ok(None) => {
                self.detail = LoadState::Loading;
            }
            Err(_) => {
                self.detail = LoadState::Loading;
            }
        }
    }

    fn on_detail_network(
        &mut self,
        id: PullRequestId,
        had_cache: bool,
        result: Result<PullRequestDetail, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        self.refresh.finish(result.as_ref().err());
        match result {
            Ok(detail) => self.apply_detail(detail),
            Err(_) if had_cache => {}
            Err(error) => self.detail = LoadState::Error(error),
        }
    }

    fn apply_detail(&mut self, detail: PullRequestDetail) {
        self.note_ended(&detail);
        let current = match &self.detail {
            LoadState::Ready(current) => Some(current.clone()),
            _ => None,
        };
        // The Provider usually returns what LocalStore already showed.
        if current.as_deref() == Some(&detail) {
            return;
        }
        self.overview_cache = None;
        self.detail = LoadState::Ready(Arc::new(detail));
        self.refresh_shown_detail();
    }

    fn on_patch_local(
        &mut self,
        id: PullRequestId,
        result: Result<Option<LoadedPatch>, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(Some(patch)) => self.apply_patch(patch),
            Ok(None) | Err(_) => {
                if !matches!(self.patch_index, LoadState::Ready(_)) {
                    self.patch_index = LoadState::Loading;
                }
            }
        }
    }

    fn on_patch_network(
        &mut self,
        id: PullRequestId,
        had_cache: bool,
        result: Result<LoadedPatch, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(patch) => self.apply_patch(patch),
            Err(_) if had_cache => {}
            Err(error) => {
                self.clear_files();
                self.patch_index = LoadState::Error(error);
            }
        }
    }

    fn on_pipelines_local(
        &mut self,
        id: PullRequestId,
        result: Result<Option<PipelinesSnapshot>, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(Some(snapshot)) => {
                self.pipelines = LoadState::Ready(Arc::new(snapshot));
            }
            Ok(None) => {
                self.pipelines = LoadState::Loading;
            }
            Err(_) => {
                self.pipelines = LoadState::Loading;
            }
        }
    }

    fn on_pipelines_network(
        &mut self,
        id: PullRequestId,
        had_cache: bool,
        result: Result<PipelinesSnapshot, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        if had_cache {
            if let Ok(snapshot) = result {
                self.pipelines = LoadState::Ready(Arc::new(snapshot));
            }
            return;
        }
        match result {
            Ok(snapshot) => {
                self.pipelines = LoadState::Ready(Arc::new(snapshot));
            }
            Err(error) => {
                self.pipelines = LoadState::Error(error);
            }
        }
    }

    fn begin_rerun(&mut self, target_id: &str) -> Vec<Effect> {
        let (Some(id), LoadState::Ready(snapshot)) = (&self.selected_id, &mut self.pipelines)
        else {
            return Vec::new();
        };
        if self.rerunning.is_some() {
            return Vec::new();
        }
        let mut target = None;
        let mut shown = PipelinesSnapshot::clone(snapshot);
        for pipeline in &mut shown.pipelines {
            let whole_run = pipeline.id == target_id;
            if let (true, RerunAction::Allowed(run)) = (whole_run, &pipeline.rerun) {
                target = Some((run.clone(), pipeline.name.clone()));
            }
            if whole_run {
                pipeline.created_at = Utc::now();
            }
            for job in &mut pipeline.jobs {
                if let (true, RerunAction::Allowed(run)) = (job.id == target_id, &job.rerun) {
                    target = Some((run.clone(), job.name.clone()));
                }
                if whole_run || job.id == target_id {
                    job.state = JobState::Pending;
                    // Those of the run before.
                    job.started_at = None;
                    job.completed_at = None;
                    job.summary = None;
                }
            }
        }
        let Some((target, name)) = target else {
            return Vec::new();
        };
        let jobs: Vec<_> = shown.pipelines.iter().flat_map(|run| &run.jobs).collect();
        shown.rollup = compute_check_rollup(&jobs);
        *snapshot = Arc::new(shown);
        self.rerunning = Some(target_id.to_string().into());
        vec![Effect::RerunPipeline {
            id: id.clone(),
            target,
            name,
        }]
    }

    fn on_rerun_pipeline_finished(
        &mut self,
        id: PullRequestId,
        name: &str,
        result: Result<PipelinesSnapshot, ProviderError>,
    ) -> Vec<Effect> {
        let selected = self.selected_id.as_ref() == Some(&id);
        if selected {
            self.rerunning = None;
        }
        match result {
            Ok(snapshot) => {
                if selected {
                    self.pipelines = LoadState::Ready(Arc::new(snapshot));
                }
                let what = short_repo(id.as_str());
                vec![Notice::success(format!("Re-running {name} in {what}"))]
            }
            Err(error) => {
                let mut effects = vec![Notice::failure("Could not start the re-run", &error)];
                if selected {
                    // Put the states from before the re-run back.
                    effects.push(Effect::FetchPipelines { id });
                }
                effects
            }
        }
    }

    fn apply_patch(&mut self, patch: LoadedPatch) {
        // The Provider usually returns the Patch LocalStore already painted.
        // Rebuilding would drop the reviewer's scroll position and file focus.
        if let LoadState::Ready(index) = &self.patch_index
            && *index == patch.index
        {
            return;
        }
        let focused = self.focused_file.take();
        self.clear_files();
        self.file_list_paths = patch.index.paths().cloned().collect();
        self.focused_file = focused.filter(|path| self.file_list_paths.contains(path));
        self.selected_file = self.focused_file.clone();
        self.partial_files = Arc::new(patch.index.partial_files().cloned().collect());
        self.patch_index = LoadState::Ready(patch.index);
        self.files = patch.files.into_iter().collect();
        self.line_counts = Arc::new(
            self.files
                .iter()
                .filter_map(|(path, file)| {
                    let file = file.as_ref().ok()?;
                    Some((
                        path.clone(),
                        LineCounts {
                            added: file.additions(),
                            removed: file.deletions(),
                        },
                    ))
                })
                .collect(),
        );
        self.project_viewed();
        self.rebuild_diff_files();
    }

    fn set_file_viewed(&mut self, path: &str, viewed: bool) -> Vec<Effect> {
        let (Some(id), LoadState::Ready(index)) = (&self.selected_id, &self.patch_index) else {
            return Vec::new();
        };
        match index.fingerprint(path).filter(|_| viewed) {
            Some(fingerprint) => self.viewed.insert(path.to_string(), fingerprint),
            None => self.viewed.remove(path),
        };
        let (id, files) = (id.clone(), self.viewed.clone());
        self.project_viewed();
        vec![Effect::SaveViewedFiles { id, files }]
    }

    fn project_viewed(&mut self) {
        let LoadState::Ready(index) = &self.patch_index else {
            return;
        };
        let same = |path: &&SharedString| {
            let stored = self.viewed.get(path.as_str());
            stored.is_some() && stored == index.fingerprint(path).as_ref()
        };
        self.viewed_files = Arc::new(index.paths().filter(same).cloned().collect());
    }

    fn toggle_whole_file(&mut self, path: SharedString) -> Vec<Effect> {
        let (Some(id), LoadState::Ready(index)) = (&self.selected_id, &mut self.patch_index) else {
            return Vec::new();
        };
        if self.whole_files.contains(&path) {
            index.narrow(&path);
            Arc::make_mut(&mut self.whole_files).remove(&path);
            self.reread_file(path);
            return Vec::new();
        }
        if !self.partial_files.contains(&path) {
            return vec![Notice::hint("This file already shows every line")];
        }
        if !Arc::make_mut(&mut self.widening).insert(path.clone()) {
            return Vec::new();
        }
        let id = id.clone();
        vec![Effect::FetchFileText { id, path }]
    }

    fn on_file_text(
        &mut self,
        id: &PullRequestId,
        path: &SharedString,
        result: Result<String, ProviderError>,
    ) -> Vec<Effect> {
        // Another pull request, or a newer Patch, forgot the request.
        if self.selected_id.as_ref() != Some(id) || !self.widening.contains(path) {
            return Vec::new();
        }
        Arc::make_mut(&mut self.widening).remove(path);
        let LoadState::Ready(index) = &mut self.patch_index else {
            return Vec::new();
        };
        let text = match result {
            Ok(text) => text,
            Err(error) => return vec![Notice::failure("Could not load the whole file", &error)],
        };
        match index.widen(path, &text) {
            Widened::Yes => {
                Arc::make_mut(&mut self.whole_files).insert(path.clone());
                self.reread_file(path.clone());
                Vec::new()
            }
            Widened::NothingToAdd => {
                Arc::make_mut(&mut self.partial_files).remove(path);
                vec![Notice::hint("This file already shows every line")]
            }
            Widened::Mismatch => vec![Notice::hint("This file has new changes. Refresh with ⌘R.")],
        }
    }

    pub fn takes_comment(&self, anchor: &DiffAnchor) -> bool {
        match &self.patch_index {
            LoadState::Ready(index) => index.takes_comment(anchor),
            _ => false,
        }
    }

    /// Parses a file again after its part of the Patch changed.
    fn reread_file(&mut self, path: SharedString) {
        self.patch_lines = [None, None];
        self.thread_code.take();
        self.retry_file(path);
    }

    fn retry_file(&mut self, path: SharedString) {
        if let LoadState::Ready(index) = &self.patch_index {
            let file = index.materialize(&path);
            self.files.insert(path, file);
            self.all_files = Arc::from([]);
            self.rebuild_diff_files();
        }
    }

    /// Plain click: highlight + scroll in the multibuffer (leaves single-file focus).
    fn select_file(&mut self, path: SharedString) {
        let LoadState::Ready(index) = &self.patch_index else {
            return;
        };
        if !index.paths().any(|entry| *entry == path) {
            return;
        }
        // An unreadable file has no place in the Diff to scroll to, so open it
        // alone, where its error shows.
        if matches!(self.files.get(&path), Some(Err(_))) {
            self.focus_file(path);
            return;
        }
        self.selected_file = Some(path.clone());
        let left_focus = self.focused_file.take().is_some();
        if left_focus {
            self.rebuild_diff_files();
        }
        self.request_scroll_to_file(path);
    }

    /// Cmd/Ctrl+click: Diff shows only this file.
    fn focus_file(&mut self, path: SharedString) {
        let LoadState::Ready(index) = &self.patch_index else {
            return;
        };
        if !index.paths().any(|entry| *entry == path) {
            return;
        }
        self.selected_file = Some(path.clone());
        self.focused_file = Some(path);
        self.scroll_to_path = None;
        self.rebuild_diff_files();
    }

    fn show_all_files(&mut self) {
        let Some(path) = self.focused_file.take() else {
            return;
        };
        self.rebuild_diff_files();
        self.request_scroll_to_file(path);
    }

    fn rebuild_diff_files(&mut self) {
        let readable = |path: &SharedString| self.files.get(path)?.as_ref().ok().cloned();
        if self.all_files.is_empty() {
            self.all_files = self.file_list_paths.iter().filter_map(readable).collect();
        }
        self.diff_files = match &self.focused_file {
            Some(path) => readable(path).into_iter().collect(),
            None => self.all_files.clone(),
        };
    }

    fn on_views_bootstrap_finished(
        &mut self,
        views: Result<Vec<View>, ProviderError>,
        last_used: Result<Option<ViewId>, ProviderError>,
        scoped_repository: Result<Option<String>, ProviderError>,
    ) -> Vec<Effect> {
        let views = views.unwrap_or_default();
        let last_used = last_used.ok().flatten();
        self.repo_scope = scoped_repository.ok().flatten();

        let seeded = views.is_empty();
        let views = if seeded { View::seed_set() } else { views };

        // Ready before load_working so seed filters (Needs my review, etc.) apply immediately.
        self.views = LoadState::Ready(Arc::from(views.clone()));
        let launch = resolve_launch_view_id(&views, last_used.as_ref());
        self.activate_view(launch.clone());

        if !seeded {
            return Vec::new();
        }
        vec![Effect::PersistViews {
            views,
            last_used: Some(launch),
            scoped_repository: self.repo_scope.clone(),
        }]
    }

    fn on_views_persist_finished(
        &mut self,
        views: Result<Vec<View>, ProviderError>,
    ) -> Vec<Effect> {
        match views {
            Ok(list) => {
                self.views = LoadState::Ready(Arc::from(list));
                if self.saved_snapshot.is_none() {
                    self.load_working_from_active_view();
                }
                Vec::new()
            }
            Err(error) => vec![Notice::failure("Could not save your views", &error)],
        }
    }

    /// Shows the changed Views at once and saves them.
    fn persist_views(&mut self, views: Vec<View>) -> Vec<Effect> {
        self.views = LoadState::Ready(Arc::from(views.clone()));
        vec![Effect::PersistViews {
            views,
            last_used: self.active_view_id.clone(),
            scoped_repository: self.repo_scope.clone(),
        }]
    }

    fn select_view(&mut self, id: ViewId) -> Vec<Effect> {
        if self.active_view_id.as_ref() == Some(&id) {
            return Vec::new();
        }
        self.activate_view(id.clone());
        vec![Effect::PersistViews {
            views: self.current_views_vec(),
            last_used: Some(id),
            scoped_repository: self.repo_scope.clone(),
        }]
    }

    fn set_repo_scope(&mut self, repo: Option<String>) -> Vec<Effect> {
        self.repo_scope = repo;
        vec![Effect::PersistViews {
            views: self.current_views_vec(),
            last_used: self.active_view_id.clone(),
            scoped_repository: self.repo_scope.clone(),
        }]
    }

    fn clear_list_filters(&mut self) -> Vec<Effect> {
        self.working_filter = ViewFilter::default();
        self.set_repo_scope(None)
    }

    fn save_active_view(&mut self) -> Vec<Effect> {
        let Some(active) = self.active_view_id.clone() else {
            return Vec::new();
        };
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        let Some(mut view) = views.iter().find(|v| v.id == active).cloned() else {
            return Vec::new();
        };
        if !view.can_save_in_place() {
            return Vec::new();
        }
        view.filter = self.working_filter.clone();
        view.group_by = self.working_group_by;
        view.sort = self.working_sort.clone();
        let before: Vec<View> = views.to_vec();
        let mut updated = before.clone();
        let saved = format!("Saved “{}”", view.name);
        if let Some(slot) = updated.iter_mut().find(|v| v.id == active) {
            *slot = view;
        }
        self.saved_snapshot = Some((
            self.working_filter.clone(),
            self.working_group_by,
            self.working_sort.clone(),
        ));
        let mut effects = self.persist_views(updated);
        effects.push(Notice::undo(saved, Undo::Views(before)));
        effects
    }

    fn undo(&mut self, undo: Undo) -> Vec<Effect> {
        match undo {
            Undo::Done(id) => {
                self.inbox_state.undo_done(&id);
                let thread = self.inbox_state.find(&id);
                let back = thread.map(|thread| short_repo(thread.pull_request_id.as_str()));
                back.map(|what| Notice::success(format!("{what} is back in the Inbox")))
                    .into_iter()
                    .collect()
            }
            Undo::Metadata { id, write } => {
                let mut effects = self.push_metadata_write(id, write);
                effects.push(Notice::success("Undone"));
                effects
            }
            Undo::Thread { id, write } => {
                let mut effects = self.push_threads_write(id, write);
                effects.push(Notice::success("Undone"));
                effects
            }
            Undo::Views(views) => {
                let active = views
                    .iter()
                    .find(|view| Some(&view.id) == self.active_view_id.as_ref());
                if let Some(view) = active {
                    self.saved_snapshot =
                        Some((view.filter.clone(), view.group_by, view.sort.clone()));
                }
                self.persist_views(views)
            }
            Undo::Viewed(path) => self.set_file_viewed(&path, false),
            // The text never left the shell.
            Undo::Discarded(_) => Vec::new(),
        }
    }

    fn save_view_as_new(&mut self, name: String) -> Vec<Effect> {
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        let name = name.trim();
        if name.is_empty() {
            return Vec::new();
        }
        let highest = views
            .iter()
            .filter_map(|view| view.id.as_str().strip_prefix("user-")?.parse::<u64>().ok())
            .max();
        let id = ViewId::new(format!("user-{}", highest.unwrap_or(0) + 1));
        let position = views.len() as i64;
        let view = View {
            id: id.clone(),
            name: name.to_string(),
            kind: ViewKind::User,
            position,
            filter: self.working_filter.clone(),
            group_by: self.working_group_by,
            sort: self.working_sort.clone(),
        };
        let mut updated = views.to_vec();
        updated.push(view);
        self.active_view_id = Some(id);
        self.saved_snapshot = Some((
            self.working_filter.clone(),
            self.working_group_by,
            self.working_sort.clone(),
        ));
        self.persist_views(updated)
    }

    fn discard_view_edits(&mut self) {
        self.load_working_from_active_view();
    }

    fn move_active_view(&mut self, delta: i32) -> Vec<Effect> {
        let Some(active) = self.active_view_id.clone() else {
            return Vec::new();
        };
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        let mut ordered: Vec<ViewId> = views.iter().map(|v| v.id.clone()).collect();
        let Some(index) = ordered.iter().position(|id| *id == active) else {
            return Vec::new();
        };
        let next = index as i32 + delta;
        if next < 0 || next as usize >= ordered.len() {
            return Vec::new();
        }
        ordered.swap(index, next as usize);
        self.reorder_views(ordered)
    }

    fn rename_active_view(&mut self, name: String) -> Vec<Effect> {
        let Some(active) = self.active_view_id.clone() else {
            return Vec::new();
        };
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        let name = name.trim();
        if name.is_empty() {
            return Vec::new();
        }
        let mut updated: Vec<View> = views.to_vec();
        let Some(slot) = updated.iter_mut().find(|v| v.id == active) else {
            return Vec::new();
        };
        if !slot.can_rename() {
            return Vec::new();
        }
        slot.name = name.to_string();
        self.persist_views(updated)
    }

    fn delete_active_view(&mut self) -> Vec<Effect> {
        let Some(active) = self.active_view_id.clone() else {
            return Vec::new();
        };
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        let Some(view) = views.iter().find(|v| v.id == active) else {
            return Vec::new();
        };
        if !view.can_delete() {
            return Vec::new();
        }
        let mut updated: Vec<View> = views.iter().filter(|v| v.id != active).cloned().collect();
        for (ix, view) in updated.iter_mut().enumerate() {
            view.position = ix as i64;
        }
        let fallback = resolve_launch_view_id(&updated, None);
        self.views = LoadState::Ready(Arc::from(updated.clone()));
        self.activate_view(fallback);
        self.persist_views(updated)
    }

    fn reorder_views(&mut self, order: Vec<ViewId>) -> Vec<Effect> {
        let LoadState::Ready(views) = &self.views else {
            return Vec::new();
        };
        if order.len() != views.len() {
            return Vec::new();
        }
        let mut by_id: std::collections::HashMap<&ViewId, &View> =
            views.iter().map(|v| (&v.id, v)).collect();
        let mut reordered = Vec::with_capacity(order.len());
        for (position, id) in order.iter().enumerate() {
            let Some(view) = by_id.remove(id) else {
                return Vec::new();
            };
            let mut copy = (*view).clone();
            copy.position = position as i64;
            reordered.push(copy);
        }
        if !by_id.is_empty() {
            return Vec::new();
        }
        self.persist_views(reordered)
    }

    fn activate_view(&mut self, id: ViewId) {
        self.active_view_id = Some(id);
        self.load_working_from_active_view();
    }

    fn current_views_vec(&self) -> Vec<View> {
        match &self.views {
            LoadState::Ready(views) => views.to_vec(),
            _ => Vec::new(),
        }
    }

    fn load_working_from_active_view(&mut self) {
        let Some(active) = &self.active_view_id else {
            self.working_filter = ViewFilter::default();
            self.working_group_by = ViewGroupBy::default();
            self.working_sort = PullRequestListSort::default();
            self.saved_snapshot = None;
            return;
        };
        let LoadState::Ready(views) = &self.views else {
            return;
        };
        let Some(view) = views.iter().find(|v| &v.id == active) else {
            return;
        };
        self.working_filter = view.filter.clone();
        self.working_group_by = view.group_by;
        self.working_sort = view.sort.clone();
        self.saved_snapshot = Some((view.filter.clone(), view.group_by, view.sort.clone()));
    }

    fn begin_threads_write(&mut self, write: ThreadsWrite) -> Vec<Effect> {
        let Some(id) = self.selected_id.clone() else {
            return Vec::new();
        };
        self.push_threads_write(id, write)
    }

    fn push_threads_write(&mut self, id: PullRequestId, write: ThreadsWrite) -> Vec<Effect> {
        let start = self.threads_writes.push(id, write);
        self.refresh_shown_threads();
        start_threads_write(start)
    }

    /// Resolves or reopens a thread and says which one, because a key press can
    /// act on one that is scrolled out of view.
    fn begin_set_thread_status(&mut self, thread_id: String, status: ThreadStatus) -> Vec<Effect> {
        let mut threads = self.shown_threads.iter();
        let before = threads.find(|thread| thread.id.as_str() == thread_id);
        let (Some(id), Some(before)) = (self.selected_id.clone(), before.cloned()) else {
            return Vec::new();
        };
        if before.status == ThreadStatus::Outdated || before.status == status {
            return Vec::new();
        }
        let set_status = |status| ThreadsWrite::SetStatus {
            thread_id: before.id.clone(),
            status,
        };
        let mut effects = self.begin_threads_write(set_status(status));
        if let Some(anchor) = &before.anchor {
            let what = match status {
                ThreadStatus::Resolved => "Resolved",
                ThreadStatus::Open | ThreadStatus::Outdated => "Reopened",
            };
            let file = anchor.path.rsplit('/').next().unwrap_or(&anchor.path);
            let write = set_status(before.status);
            effects.push(Notice::undo(
                format!(
                    "{what} {file}, {} in {}",
                    line_words(anchor),
                    short_repo(id.as_str())
                ),
                Undo::Thread { id, write },
            ));
        }
        effects
    }

    fn begin_add_draft(
        &mut self,
        reply_to_thread: Option<ThreadId>,
        anchor: DiffAnchor,
        body: String,
    ) -> Vec<Effect> {
        let Some(body) = non_empty(&body) else {
            return Vec::new();
        };
        self.begin_threads_write(ThreadsWrite::AddDraft(PendingDiffReviewComment {
            reply_to_thread,
            anchor,
            body,
        }))
    }

    fn begin_reply(&mut self, thread_id: ThreadId, body: String) -> Vec<Effect> {
        let anchor = self
            .shown_threads
            .iter()
            .find(|thread| thread.id == thread_id)
            .and_then(|thread| thread.anchor.clone());
        match anchor {
            Some(anchor) => self.begin_add_draft(Some(thread_id), anchor, body),
            None => Vec::new(),
        }
    }

    fn begin_submit_review(
        &mut self,
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    ) -> Vec<Effect> {
        let summary_body = summary_body.as_deref().and_then(non_empty);
        let summary = summary_body.as_deref().unwrap_or_default();
        if self.view().submit_blocked(event, summary, 0).is_some() {
            return Vec::new();
        }
        self.view = None;
        self.begin_threads_write(ThreadsWrite::SubmitReview {
            event,
            summary_body,
        })
    }

    fn has_pending_review(&self) -> bool {
        matches!(
            &self.threads,
            LoadState::Ready(snapshot) if snapshot.pending_review.is_some()
        )
    }

    fn apply_threads_snapshot(&mut self, snapshot: PullRequestThreads) {
        if matches!(&self.threads, LoadState::Ready(current) if *current == snapshot) {
            return;
        }
        self.threads = LoadState::Ready(snapshot);
        self.refresh_shown_threads();
    }

    /// Reapplies unfinished writes on top of the last answer.
    fn refresh_shown_threads(&mut self) {
        self.project_threads();
        self.note_drafts();
    }

    /// Keeps the list's count of unsent comments in step with the threads.
    fn note_drafts(&mut self) {
        let (Some(id), LoadState::Ready(_)) = (&self.selected_id, &self.threads) else {
            return;
        };
        let drafts = u32::try_from(self.draft_count()).unwrap_or(u32::MAX);
        let LoadState::Ready(items) = &mut self.pull_request_cache else {
            return;
        };
        let Some(ix) = items
            .iter()
            .position(|item| item.id == *id && item.facts.drafts != drafts)
        else {
            return;
        };
        Arc::make_mut(items)[ix].facts.drafts = drafts;
        if let Some(known) = Arc::make_mut(&mut self.known).get_mut(id) {
            known.facts.drafts = drafts;
        }
        self.pane = None;
    }

    fn comment(&self, id: &ReviewCommentId) -> Option<&ReviewComment> {
        let LoadState::Ready(snapshot) = &self.threads else {
            return None;
        };
        let mut comments = snapshot.threads.iter().flat_map(|t| &t.comments);
        comments.find(|comment| comment.id == *id)
    }

    fn draft_count(&self) -> usize {
        self.shown_threads
            .iter()
            .flat_map(|thread| thread.comments.iter())
            .filter(|comment| comment.is_pending)
            .count()
    }

    fn project_threads(&mut self) {
        let (Some(id), LoadState::Ready(snapshot)) = (&self.selected_id, &self.threads) else {
            self.shown_threads = Arc::from([]);
            return;
        };
        let mut shown = snapshot.clone();
        for write in self.threads_writes.for_pull_request(id) {
            write.apply_optimistically(&mut shown);
        }
        let viewer = self.viewer_login.as_deref();
        let threads = shown.threads.into_iter();
        self.shown_threads = threads.map(|thread| thread_view(thread, viewer)).collect();
        let mut files: HashMap<SharedString, FileThreads> = HashMap::new();
        for thread in self.shown_threads.iter() {
            let Some(anchor) = &thread.anchor else {
                continue;
            };
            let drafts = thread.comments.iter().filter(|comment| comment.is_pending);
            let drafts = drafts.count();
            let is_draft = drafts == thread.comments.len();
            let file = files.entry(anchor.path.clone().into()).or_default();
            file.drafts += drafts;
            file.unresolved += usize::from(thread.status == ThreadStatus::Open && !is_draft);
        }
        self.file_threads = Arc::new(files);
    }

    fn on_threads_local(
        &mut self,
        id: PullRequestId,
        result: Result<Option<PullRequestThreads>, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(Some(snapshot)) => self.apply_threads_snapshot(snapshot),
            Ok(None) | Err(_) => {
                if !matches!(self.threads, LoadState::Ready(_)) {
                    self.threads = LoadState::Loading;
                }
            }
        }
    }

    fn on_threads_network(
        &mut self,
        id: PullRequestId,
        had_cache: bool,
        result: Result<PullRequestThreads, ProviderError>,
    ) {
        if self.selected_id.as_ref() != Some(&id) {
            return;
        }
        match result {
            Ok(snapshot) => self.apply_threads_snapshot(snapshot),
            Err(_) if had_cache => {}
            Err(error) => self.threads = LoadState::Error(error),
        }
    }

    fn on_threads_write_finished(
        &mut self,
        result: Result<PullRequestThreads, ProviderError>,
    ) -> Vec<Effect> {
        let Some((id, write)) = self.threads_writes.finish() else {
            return Vec::new();
        };
        let mut effects = start_threads_write(self.threads_writes.next());
        let saved = result.is_ok();
        match result {
            Ok(snapshot) => {
                if self.selected_id.as_ref() == Some(&id) {
                    self.threads = LoadState::Ready(snapshot);
                }
                let is_review = matches!(write, ThreadsWrite::SubmitReview { .. });
                let message = write.success_message(&id);
                effects.extend(message.map(|message| self.settled(&id, is_review, message)));
                if matches!(write, ThreadsWrite::SubmitReview { .. }) {
                    // The review decision and the list's status changed too.
                    if self.selected_id.as_ref() == Some(&id) {
                        effects.push(Effect::FetchDetail { id: id.clone() });
                    }
                    effects.extend(self.begin_pull_requests_sync());
                }
            }
            Err(error) => effects.push(Notice::failure(write.failure_message(), &error)),
        }
        self.refresh_shown_threads();
        effects.push(Effect::ThreadsWriteSettled { id, write, saved });
        effects
    }

    fn details_is_open(&self, block: &DetailsBlock) -> bool {
        details_effective_open(block, self.details_open.get(&block.id).copied())
    }

    fn cached_overview_rows(&mut self) -> Arc<[OverviewRow]> {
        let LoadState::Ready(detail) = &self.detail else {
            return Arc::from([]);
        };
        let is_open = |block: &DetailsBlock| self.details_is_open(block);
        let open_details = open_details_ids(&self.overview_segments, &is_open);
        if let Some(cache) = &self.overview_cache
            && cache.open_details == open_details
        {
            return cache.rows.clone();
        }
        let rows: Arc<[OverviewRow]> = overview_rows(
            &self.overview_segments,
            &is_open,
            detail.codeowners_rules.len(),
        )
        .into();
        self.overview_cache = Some(OverviewCache {
            open_details,
            rows: rows.clone(),
        });
        rows
    }
}

impl Default for ReviewSession {
    fn default() -> Self {
        Self::new()
    }
}

fn start_threads_write(start: Option<(PullRequestId, ThreadsWrite)>) -> Vec<Effect> {
    start
        .map(|(id, write)| Effect::WriteThreads { id, write })
        .into_iter()
        .collect()
}

fn start_metadata_write(start: Option<(PullRequestId, MetadataWrite)>) -> Vec<Effect> {
    start
        .map(|(id, write)| Effect::RunMetadataWrite { id, write })
        .into_iter()
        .collect()
}

fn non_empty(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

fn thread_view(thread: reviewdesk_core::Thread, viewer: Option<&str>) -> ThreadView {
    ThreadView {
        id: thread.id,
        anchor: thread.anchor,
        status: thread.status,
        verdict: thread.verdict,
        comments: thread
            .comments
            .into_iter()
            .map(|comment| {
                let is_posted = viewer == Some(comment.author_login.as_str())
                    && comment.kind.is_some()
                    && !comment.body.is_empty();
                ReviewCommentView {
                    can_edit: comment.is_pending || is_posted,
                    can_delete: comment.is_pending
                        || (is_posted && comment.kind != Some(CommentKind::Review)),
                    id: comment.id,
                    author_login: comment.author_login.into(),
                    body: comment.body.into(),
                    is_pending: comment.is_pending,
                    created_at: comment.created_at,
                }
            })
            .collect(),
    }
}

impl<T> LoadState<T> {
    /// The same state with its loaded value replaced.
    fn with<U>(&self, map: impl FnOnce(&T) -> U) -> LoadState<U> {
        match self {
            LoadState::Idle => LoadState::Idle,
            LoadState::Loading => LoadState::Loading,
            LoadState::Ready(value) => LoadState::Ready(map(value)),
            LoadState::Error(error) => LoadState::Error(error.clone()),
        }
    }
}

impl Intent {
    /// Whether the Pull requests list looks the same after this intent.
    fn touches_open_pull_request_only(&self) -> bool {
        matches!(
            self,
            Self::SetReviewTab(_)
                | Self::ToggleMetadataDock
                | Self::ToggleDetails { .. }
                | Self::SelectFile(_)
                | Self::FocusFile(_)
                | Self::ShowAllFiles
                | Self::RetryFile(_)
                | Self::SetFileViewed { .. }
                | Self::ViewedFilesFinished { .. }
                | Self::SetDiffMode(_)
                | Self::ToggleHideResolvedThreads
                | Self::DetailLocalFinished { .. }
                | Self::DetailNetworkFinished { .. }
                | Self::PatchLocalFinished { .. }
                | Self::PatchNetworkFinished { .. }
                | Self::ThreadsLocalFinished { .. }
                | Self::ThreadsNetworkFinished { .. }
                | Self::PipelinesLocalFinished { .. }
                | Self::PipelinesNetworkFinished { .. }
        )
    }
}

/// Initial Review pane tab when opening a pull request from an Inbox row.
pub fn review_tab_for_reason(reason: NotificationReason) -> ReviewTab {
    match reason {
        NotificationReason::Mention
        | NotificationReason::TeamMention
        | NotificationReason::Comment => ReviewTab::Conversation,
        NotificationReason::CiActivity => ReviewTab::Pipelines,
        NotificationReason::ReviewRequested
        | NotificationReason::Author
        | NotificationReason::StateChange => ReviewTab::Overview,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::TimeZone;
    use reviewdesk_core::{
        DiffLineSide, DraftFilter, Patch, PendingReview, ReviewComment, ReviewState, Thread,
    };

    use crate::patch_index::load_patch;

    const MULTI_FILE: &str = "diff --git a/new b/new\nnew file mode 100644\n--- /dev/null\n+++ b/new\n@@ -0,0 +1 @@\n+added\ndiff --git a/old b/old\ndeleted file mode 100644\n--- a/old\n+++ /dev/null\n@@ -1 +0,0 @@\n-deleted\n";

    fn loaded(text: &str) -> LoadedPatch {
        load_patch(Patch::new(text)).expect("patch")
    }

    fn pr_id(raw: &str) -> PullRequestId {
        PullRequestId::new(raw).unwrap()
    }

    fn sample_item(id: &str) -> PullRequestListItem {
        PullRequestListItem {
            facts: Default::default(),
            id: pr_id(id),
            title: format!("Title {id}"),
            web_url: format!("https://example.test/{id}"),
            updated_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
            author_login: "alice".into(),
            author_avatar_url: None,
            repo_label: "acme/widgets".into(),
            labels: Vec::new(),
            review_state: ReviewState::Pending,
            is_draft: false,
        }
    }

    fn sample_detail(id: &str, body: &str) -> PullRequestDetail {
        let (
            assignees,
            head_ref,
            base_ref,
            review_decision,
            mergeable,
            state,
            auto_merge,
            codeowners_rules,
            write_capabilities,
        ) = reviewdesk_core::empty_metadata_fields();
        PullRequestDetail {
            id: pr_id(id),
            title: format!("Title {id}"),
            body: body.into(),
            author_login: "alice".into(),
            author_avatar_url: None,
            is_draft: false,
            labels: Vec::new(),
            web_url: format!("https://example.test/{id}"),
            created_at: None,
            reviewers: Vec::new(),
            assignees,
            head_ref,
            base_ref,
            review_decision,
            mergeable,
            state,
            auto_merge,
            codeowners_rules,
            write_capabilities,
        }
    }

    fn sample_notification(id: &str, pr: &str, reason: NotificationReason) -> NotificationThread {
        NotificationThread {
            id: NotificationThreadId::new(id).expect("id"),
            pull_request_id: pr_id(pr),
            title: format!("Notify {id}"),
            repo_label: "acme/widgets".into(),
            reason,
            unread: true,
            updated_at: Utc.with_ymd_and_hms(2026, 1, 1, 0, 0, 0).unwrap(),
        }
    }

    #[test]
    fn boot_emits_query_sync_and_timer() {
        let mut session = ReviewSession::new();
        let effects = session.apply(Intent::Boot);
        assert_eq!(
            effects,
            vec![
                Effect::BootstrapPullRequestsViews,
                Effect::FetchViewerLogin,
                Effect::QueryPullRequests,
                Effect::QueryInbox,
                Effect::SyncPullRequests { generation: 1 },
                Effect::ArmPullRequestsRefreshTimer,
                Effect::SyncInbox {
                    generation: 1,
                    if_modified_since: None,
                },
            ]
        );
        assert!(matches!(
            session.view().pull_requests_pane.cache,
            LoadState::Loading
        ));
        assert!(session.view().pull_requests_pane.sync.syncing);
        assert!(matches!(session.view().inbox, LoadState::Loading));
        assert!(session.view().inbox_sync.syncing);
        assert_eq!(session.view().sidebar_tab, SidebarTab::Inbox);
    }

    #[test]
    fn mention_notification_opens_conversation_tab() {
        let mut session = ReviewSession::new();
        let thread = sample_notification("n-2", "pr-2", NotificationReason::Mention);
        let _ = session.apply(Intent::InboxQueryFinished {
            result: Ok(vec![thread]),
        });
        let _ = session.apply(Intent::SelectNotification(
            NotificationThreadId::new("n-2").expect("id"),
        ));
        assert_eq!(session.view().review_tab, ReviewTab::Conversation);
    }

    #[test]
    fn select_unread_notification_marks_read_and_opens_pull_request() {
        let mut session = ReviewSession::new();
        let thread = sample_notification("n-1", "pr-1", NotificationReason::ReviewRequested);
        let _ = session.apply(Intent::InboxQueryFinished {
            result: Ok(vec![thread]),
        });
        let effects = session.apply(Intent::SelectNotification(
            NotificationThreadId::new("n-1").expect("id"),
        ));
        assert!(effects.contains(&Effect::MarkNotificationRead {
            id: NotificationThreadId::new("n-1").expect("id"),
        }));
        assert!(
            effects
                .iter()
                .any(|e| matches!(e, Effect::FetchDetail { .. }))
        );
        assert!(effects.contains(&Effect::FetchThreads { id: pr_id("pr-1") }));
        assert_eq!(session.view().selected_id, Some(pr_id("pr-1")));
        assert_eq!(session.view().review_tab, ReviewTab::Overview);
    }

    #[test]
    fn sidebar_tab_leaves_an_open_pull_request() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::SelectSidebarTab(SidebarTab::PullRequests));
        assert!(session.view().selected_id.is_none());
        assert_eq!(session.view().sidebar_tab, SidebarTab::PullRequests);
    }

    #[test]
    fn inbox_auth_failure_sets_fix_copy_and_keeps_local_query() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::Boot);
        let _ = session.apply(Intent::InboxQueryFinished {
            result: Ok(vec![sample_notification(
                "n-1",
                "pr-1",
                NotificationReason::Comment,
            )]),
        });
        let effects = session.apply(Intent::InboxSyncFinished {
            generation: 1,
            result: Err(ProviderError::Auth),
        });
        assert_eq!(effects, vec![Effect::QueryInbox]);
        assert_eq!(
            session.view().inbox_auth_error.as_deref(),
            Some(INBOX_AUTH_FIX_COPY)
        );
        assert!(matches!(session.view().inbox, LoadState::Ready(_)));
    }

    #[test]
    fn transient_inbox_sync_failure_surfaces_non_blocking_error() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::Boot);
        let _ = session.apply(Intent::InboxSyncFinished {
            generation: 1,
            result: Err(ProviderError::other("network blip")),
        });
        assert_eq!(
            session.view().inbox_sync.error.as_deref(),
            Some("Network blip")
        );
    }

    #[test]
    fn selection_emits_parallel_fetches_and_resets_review_state() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::Boot);
        let _ = session.apply(Intent::PullRequestListQueryFinished {
            result: Ok(vec![sample_item("pr-1"), sample_item("pr-2")]),
        });
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", "hello"))),
        });
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        assert!(matches!(session.view().detail, LoadState::Ready(_)));
        assert_eq!(session.view().file_paths.len(), 2);

        let effects = session.apply(Intent::SelectPullRequest(pr_id("pr-2")));
        assert_eq!(
            effects,
            vec![
                Effect::FetchDetail { id: pr_id("pr-2") },
                Effect::FetchPatch { id: pr_id("pr-2") },
                Effect::FetchThreads { id: pr_id("pr-2") },
                Effect::FetchPipelines { id: pr_id("pr-2") },
                Effect::LoadViewedFiles { id: pr_id("pr-2") },
            ]
        );
        let view = session.view();
        assert_eq!(view.selected_id, Some(pr_id("pr-2")));
        assert_eq!(view.review_tab, ReviewTab::Overview);
        assert!(matches!(view.detail, LoadState::Idle));
        assert!(matches!(view.patch_index, LoadState::Idle));
        assert!(view.file_paths.is_empty());
        assert!(view.selected_file.is_none());
        assert!(view.overview_rows.is_empty());
    }

    #[test]
    fn open_pull_request_stays_open_when_it_leaves_the_list() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::PullRequestListQueryFinished {
            result: Ok(vec![sample_item("pr-other")]),
        });
        assert_eq!(session.view().selected_id, Some(pr_id("pr-1")));
    }

    #[test]
    fn stale_pull_requests_sync_finish_is_ignored() {
        let mut session = ReviewSession::new();
        let first = session.apply(Intent::RefreshPullRequests);
        assert_eq!(first, vec![Effect::SyncPullRequests { generation: 1 }]);
        let second = session.apply(Intent::RefreshPullRequests);
        assert_eq!(second, vec![Effect::SyncPullRequests { generation: 2 }]);

        let stale = session.apply(Intent::PullRequestListSyncFinished {
            generation: 1,
            result: Ok(()),
        });
        assert!(stale.is_empty());
        assert!(session.view().pull_requests_pane.sync.syncing);

        let fresh = session.apply(Intent::PullRequestListSyncFinished {
            generation: 2,
            result: Ok(()),
        });
        assert_eq!(fresh, vec![Effect::QueryPullRequests]);
        assert!(!session.view().pull_requests_pane.sync.syncing);
        assert!(
            session
                .view()
                .pull_requests_pane
                .sync
                .last_success
                .is_some()
        );
    }

    #[test]
    fn detail_cache_then_refresh_keeps_ready_on_network_failure() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", "cached"))),
        });
        assert!(matches!(session.view().detail, LoadState::Ready(_)));

        let _ = session.apply(Intent::DetailNetworkFinished {
            id: pr_id("pr-1"),
            had_cache: true,
            result: Err(ProviderError::other("network blip")),
        });
        let LoadState::Ready(detail) = session.view().detail.clone() else {
            panic!("expected cached detail to remain");
        };
        assert_eq!(detail.body, "cached");
    }

    #[test]
    fn detail_cache_miss_shows_loading_then_error_without_cache() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(None),
        });
        assert!(matches!(session.view().detail, LoadState::Loading));

        let _ = session.apply(Intent::DetailNetworkFinished {
            id: pr_id("pr-1"),
            had_cache: false,
            result: Err(ProviderError::NotFound),
        });
        assert!(matches!(
            session.view().detail,
            LoadState::Error(ProviderError::NotFound)
        ));
    }

    #[test]
    fn stale_detail_completion_after_reselection_is_ignored() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-2")));
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", "stale"))),
        });
        assert!(matches!(session.view().detail, LoadState::Idle));
        assert_eq!(session.view().selected_id, Some(pr_id("pr-2")));
    }

    #[test]
    fn stale_patch_completion_after_reselection_is_ignored() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-2")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        assert!(matches!(session.view().patch_index, LoadState::Idle));
        assert!(session.view().file_paths.is_empty());
    }

    #[test]
    fn overview_rows_change_when_details_toggle() {
        let body = "<details><summary>Notes</summary>\n\nsecret\n\n</details>\n";
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", body))),
        });
        let rows = |session: &mut ReviewSession| format!("{:?}", session.view().overview_rows);
        let closed = rows(&mut session);
        assert!(closed.contains("Notes"));
        assert!(!closed.contains("secret"));

        let _ = session.apply(Intent::ToggleDetails {
            id: 0,
            currently_open: false,
        });
        assert!(rows(&mut session).contains("secret"));
    }

    #[test]
    fn successful_patch_index_opens_multibuffer_by_default() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let view = session.view();
        assert!(matches!(view.patch_index, LoadState::Ready(())));
        assert!(view.selected_file.is_none());
        assert!(view.focused_file.is_none());
        assert_eq!(view.diff_files.len(), 2);
        assert!(view.selected_file_error.is_none());
    }

    /// Opens [`MULTI_FILE`] from cache, then receives `network` from the Provider.
    fn session_after_refresh(network: &str) -> (ReviewSession, Arc<SessionView>) {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let _ = session.apply(Intent::SelectFile("old".into()));
        let before = session.view();
        let _ = session.apply(Intent::PatchNetworkFinished {
            id: pr_id("pr-1"),
            had_cache: true,
            result: Ok(loaded(network)),
        });
        (session, before)
    }

    #[test]
    fn identical_network_patch_keeps_diff_and_selection() {
        let (mut session, before) = session_after_refresh(MULTI_FILE);
        let after = session.view();
        assert!(Arc::ptr_eq(&after.diff_files, &before.diff_files));
        assert_eq!(after.selected_file.as_deref(), Some("old"));
    }

    #[test]
    fn changed_network_patch_replaces_diff_even_with_equal_line_counts() {
        let changed = MULTI_FILE.replace("+added", "+edited");
        assert_ne!(changed, MULTI_FILE);
        let (mut session, before) = session_after_refresh(&changed);
        let after = session.view();
        assert!(!Arc::ptr_eq(&after.diff_files, &before.diff_files));
    }

    #[test]
    fn select_file_scrolls_in_multibuffer_without_focusing() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let before = session.view().scroll_request;
        let _ = session.apply(Intent::SelectFile("old".into()));
        let view = session.view();
        assert_eq!(view.selected_file.as_deref(), Some("old"));
        assert!(view.focused_file.is_none());
        assert_eq!(view.diff_files.len(), 2);
        assert_eq!(view.scroll_to_path.as_deref(), Some("old"));
        assert_eq!(view.scroll_request, before.wrapping_add(1));
    }

    #[test]
    fn focus_file_opens_single_file_and_show_all_returns() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let _ = session.apply(Intent::FocusFile("old".into()));
        let focused = session.view();
        assert_eq!(focused.focused_file.as_deref(), Some("old"));
        assert_eq!(focused.selected_file.as_deref(), Some("old"));
        assert_eq!(focused.diff_files.len(), 1);
        assert_eq!(focused.diff_files[0].path().as_str(), "old");

        let _ = session.apply(Intent::ShowAllFiles);
        let all = session.view();
        assert!(all.focused_file.is_none());
        assert_eq!(all.diff_files.len(), 2);
        // It stays at the file that was open alone.
        assert_eq!(all.selected_file.as_deref(), Some("old"));
        assert_eq!(all.scroll_to_path.as_deref(), Some("old"));
        let _ = session.apply(Intent::ShowAllFiles);
        assert_eq!(session.view().scroll_request, all.scroll_request);
    }

    #[test]
    fn select_file_from_focus_returns_to_multibuffer() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let _ = session.apply(Intent::FocusFile("new".into()));
        assert_eq!(session.view().diff_files.len(), 1);
        let _ = session.apply(Intent::SelectFile("old".into()));
        let view = session.view();
        assert!(view.focused_file.is_none());
        assert_eq!(view.diff_files.len(), 2);
        assert_eq!(view.scroll_to_path.as_deref(), Some("old"));
    }

    #[test]
    fn focus_file_and_retry_surface_materialize_errors() {
        let mut broken = MULTI_FILE.to_owned();
        broken.push_str("diff --git a/bad b/bad\n--- a/bad\n+++ b/bad\n@@ not a hunk @@\n");
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(&broken))),
        });
        // Multibuffer still shows the good files; bad is counted, not shown.
        assert_eq!(session.view().diff_files.len(), 2);
        assert_eq!(session.view().unreadable_files(), 1);

        let _ = session.apply(Intent::SelectFile("bad".into()));
        assert!(session.view().selected_file_error.is_some());
        assert!(session.view().diff_files.is_empty());

        // Retry clears error slot then re-materializes; bad file stays an error.
        let _ = session.apply(Intent::RetryFile("bad".into()));
        assert!(session.view().selected_file_error.is_some());
    }

    #[test]
    fn patch_refresh_failure_with_cache_keeps_ready() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let _ = session.apply(Intent::PatchLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(loaded(MULTI_FILE))),
        });
        let _ = session.apply(Intent::PatchNetworkFinished {
            id: pr_id("pr-1"),
            had_cache: true,
            result: Err(ProviderError::other("blip")),
        });
        assert!(matches!(session.view().patch_index, LoadState::Ready(())));
        assert!(session.view().focused_file.is_none());
        assert_eq!(session.view().diff_files.len(), 2);
    }

    #[test]
    fn views_bootstrap_seeds_when_store_empty() {
        let mut session = ReviewSession::new();
        let effects = session.apply(Intent::PullRequestsViewsBootstrapFinished {
            views: Ok(Vec::new()),
            last_used: Ok(None),
            scoped_repository: Ok(None),
        });
        assert_eq!(effects.len(), 1);
        assert!(matches!(effects[0], Effect::PersistViews { .. }));
        assert_eq!(
            session.active_view_id.as_ref().map(|id| id.as_str()),
            Some(reviewdesk_core::VIEW_ID_NEEDS_MY_REVIEW)
        );
        let pane = session.view().pull_requests_pane.clone();
        assert!(pane.working_filter.i_am_reviewer);
        assert!(!pane.working_filter.i_am_author);
        assert_eq!(pane.working_filter.drafts, DraftFilter::ReadyOnly);
    }

    #[test]
    fn clear_list_filters_keeps_the_view_and_clears_the_scope() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::PullRequestsViewsBootstrapFinished {
            views: Ok(View::seed_set()),
            last_used: Ok(None),
            scoped_repository: Ok(None),
        });
        let _ = session.apply(Intent::SetRepoScope {
            repo: Some("acme/widgets".into()),
        });
        let _ = session.apply(Intent::SelectView(ViewId::new(
            reviewdesk_core::VIEW_ID_NEEDS_MY_REVIEW,
        )));
        let _ = session.apply(Intent::ClearListFilters);
        assert_eq!(
            session.active_view_id.as_ref().map(|id| id.as_str()),
            Some(reviewdesk_core::VIEW_ID_NEEDS_MY_REVIEW)
        );
        let pane = session.view().pull_requests_pane.clone();
        assert_eq!(pane.repo_scope, None);
        assert!(pane.working_filter.is_empty());
        assert!(pane.view_dirty);
    }

    #[test]
    fn repo_scope_keeps_active_view_and_working_filters() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::PullRequestsViewsBootstrapFinished {
            views: Ok(View::seed_set()),
            last_used: Ok(None),
            scoped_repository: Ok(None),
        });
        let before = session.view().pull_requests_pane.working_filter.clone();
        let active = session.active_view_id.clone();
        let _ = session.apply(Intent::SetRepoScope {
            repo: Some("acme/widgets".into()),
        });
        assert_eq!(session.active_view_id, active);
        assert_eq!(session.view().pull_requests_pane.working_filter, before);
        assert_eq!(
            session.view().pull_requests_pane.repo_scope.as_deref(),
            Some("acme/widgets")
        );
        let _ = session.apply(Intent::SetRepoScope { repo: None });
        assert_eq!(session.active_view_id, active);
        assert_eq!(session.view().pull_requests_pane.working_filter, before);
        assert_eq!(session.view().pull_requests_pane.repo_scope, None);
    }

    #[test]
    fn moving_the_active_view_saves_the_new_order() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::PullRequestsViewsBootstrapFinished {
            views: Ok(View::seed_set()),
            last_used: Ok(None),
            scoped_repository: Ok(None),
        });
        let position = |session: &mut ReviewSession| {
            let pane = session.view().pull_requests_pane.clone();
            pane.views
                .iter()
                .position(|view| pane.active_view_id.as_ref() == Some(&view.id))
        };
        let before = position(&mut session).expect("active view");
        let effects = session.apply(Intent::MoveActiveView(1));
        assert!(matches!(effects[..], [Effect::PersistViews { .. }]));
        assert_eq!(position(&mut session), Some(before + 1));
    }

    #[test]
    fn empty_store_vs_zero_match_in_pane() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::PullRequestsViewsBootstrapFinished {
            views: Ok(View::seed_set()),
            last_used: Ok(None),
            scoped_repository: Ok(None),
        });
        let _ = session.apply(Intent::PullRequestListQueryFinished {
            result: Ok(Vec::new()),
        });
        assert_eq!(
            session.view().pull_requests_pane.empty,
            Some(reviewdesk_core::PullRequestsEmptyKind::EmptyStore)
        );

        let _ = session.apply(Intent::PullRequestListQueryFinished {
            result: Ok(vec![sample_item("acme/widgets#1")]),
        });
        let _ = session.apply(Intent::SelectView(ViewId::new(
            reviewdesk_core::VIEW_ID_MINE,
        )));
        let _ = session.apply(Intent::ViewerLoginFinished {
            result: Ok("not-author".into()),
        });
        assert_eq!(
            session.view().pull_requests_pane.empty,
            Some(reviewdesk_core::PullRequestsEmptyKind::ZeroMatch)
        );
    }

    #[test]
    fn drafts_belong_to_the_open_pull_request() {
        let mut session = session_with_threads(vec![thread("t-1", true)]);
        let view = session.view();
        assert!(view.has_pending_review);
        assert_eq!(view.draft_count, 1);
        assert!(view.shared_threads[0].comments[0].is_pending);

        let _ = session.apply(Intent::SelectPullRequest(pr_id("pr-2")));
        assert!(!session.view().has_pending_review);
        assert!(session.view().shared_threads.is_empty());
    }

    #[test]
    fn resolving_shows_at_once_and_a_failure_puts_the_thread_back() {
        let mut session = session_with_threads(vec![thread("t-1", false)]);
        let effects = session.apply(Intent::SetThreadStatus {
            thread_id: "t-1".into(),
            status: ThreadStatus::Resolved,
        });
        let set_status = |status| ThreadsWrite::SetStatus {
            thread_id: ThreadId::new("t-1"),
            status,
        };
        let [Effect::WriteThreads { id, write }, Effect::Notify(notice)] = effects.as_slice()
        else {
            panic!("expected a write and a notice, got {effects:?}");
        };
        assert_eq!(id, &pr_id("pr-1"));
        assert_eq!(write, &set_status(ThreadStatus::Resolved));
        assert_eq!(
            notice.kind,
            NoticeKind::Undo(Undo::Thread {
                id: pr_id("pr-1"),
                write: set_status(ThreadStatus::Open),
            })
        );
        assert_eq!(
            session.view().shared_threads[0].status,
            ThreadStatus::Resolved
        );

        let effects = session.apply(Intent::ThreadsWriteFinished {
            result: Err(ProviderError::NotFound),
        });
        assert_eq!(session.view().shared_threads[0].status, ThreadStatus::Open);
        assert!(failed_notice(&effects));
    }

    #[test]
    fn writes_run_in_order_and_later_ones_survive_an_earlier_answer() {
        let mut session = session_with_threads(vec![thread("t-1", false), thread("t-2", false)]);
        let resolve = |id: &str| Intent::SetThreadStatus {
            thread_id: id.into(),
            status: ThreadStatus::Resolved,
        };
        let sends = |effects: &[Effect]| {
            let mut effects = effects.iter();
            effects.any(|effect| matches!(effect, Effect::WriteThreads { .. }))
        };
        assert!(sends(&session.apply(resolve("t-1"))));
        assert!(!sends(&session.apply(resolve("t-2"))));

        let mut first = thread("t-1", false);
        first.status = ThreadStatus::Resolved;
        let effects = session.apply(Intent::ThreadsWriteFinished {
            result: Ok(PullRequestThreads {
                threads: vec![first, thread("t-2", false)],
                pending_review: None,
            }),
        });
        assert!(sends(&effects));
        let view = session.view();
        assert!(
            view.shared_threads
                .iter()
                .all(|thread| thread.status == ThreadStatus::Resolved)
        );
    }

    #[test]
    fn publishing_a_comment_writes_right_away() {
        let mut session = session_with_threads(Vec::new());
        let effects = session.apply(Intent::PublishTimelineComment {
            body: "Hello".into(),
        });
        assert_eq!(
            effects,
            [Effect::WriteThreads {
                id: pr_id("pr-1"),
                write: ThreadsWrite::TimelineComment(TimelineConversationComment {
                    body: "Hello".into(),
                }),
            }]
        );
    }

    #[test]
    fn metadata_changes_show_at_once_and_a_failure_puts_them_back() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", "body"))),
        });
        let is_draft = |session: &mut ReviewSession| {
            let view = session.view();
            view.ready_detail().expect("detail").is_draft
        };
        let _ = session.apply(Intent::MetadataWrite(MetadataWrite::SetDraft(true)));
        assert!(is_draft(&mut session));

        let effects = session.apply(Intent::MetadataWriteFinished {
            result: Err(ProviderError::RateLimit),
        });
        assert!(!is_draft(&mut session));
        assert!(failed_notice(&effects));
    }

    #[test]
    fn done_reaches_the_provider_only_after_the_undo_window() {
        let id = NotificationThreadId::new("n-1").expect("id");
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::InboxQueryFinished {
            result: Ok(vec![sample_notification(
                "n-1",
                "pr-1",
                NotificationReason::Mention,
            )]),
        });
        let listed = |session: &mut ReviewSession| match &session.view().inbox {
            LoadState::Ready(rows) => rows.len(),
            _ => 0,
        };
        let sent = |effects: &[Effect]| {
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::MarkNotificationDone { .. }))
        };

        let effects = session.apply(Intent::NotificationDone {
            id: id.clone(),
            unsent: 0,
        });
        assert!(!sent(&effects));
        assert_eq!(listed(&mut session), 0);
        let _ = session.apply(Intent::Undo(Undo::Done(id.clone())));
        assert_eq!(listed(&mut session), 1);
        assert!(!sent(
            &session.apply(Intent::CommitNotificationDone(id.clone()))
        ));

        let _ = session.apply(Intent::NotificationDone {
            id: id.clone(),
            unsent: 0,
        });
        assert!(sent(&session.apply(Intent::CommitNotificationDone(id))));
    }

    #[test]
    fn submitting_needs_something_to_say_except_when_approving() {
        let mut session = session_with_threads(Vec::new());
        let view = session.view();
        let blocked = |event, summary| view.submit_blocked(event, summary, 0).is_some();
        assert!(!blocked(ReviewSubmitEvent::Approve, ""));
        assert!(blocked(ReviewSubmitEvent::Comment, " "));
        assert!(!blocked(ReviewSubmitEvent::Comment, "Nice"));
        assert!(blocked(ReviewSubmitEvent::RequestChanges, ""));
        assert!(!blocked(ReviewSubmitEvent::RequestChanges, "Add a test"));
    }

    #[test]
    fn a_viewed_file_stops_being_viewed_when_it_changes() {
        let mut session = selected_session("pr-1");
        let load = |session: &mut ReviewSession, text: &str| {
            let _ = session.apply(Intent::PatchNetworkFinished {
                id: pr_id("pr-1"),
                had_cache: false,
                result: Ok(loaded(text)),
            });
        };
        load(&mut session, MULTI_FILE);
        let paths = session.view().file_paths.clone();
        let effects = session.apply(Intent::SetFileViewed {
            path: paths[0].clone(),
            viewed: true,
        });
        assert!(
            matches!(&effects[..], [Effect::SaveViewedFiles { files, .. }] if files.len() == 1)
        );
        let view = session.view();
        assert!(view.viewed_files.contains(&paths[0]));
        assert_eq!(view.next_unviewed(&paths[0]), Some(paths[1].clone()));

        // The same file with one more line in its hunk text.
        load(&mut session, &MULTI_FILE.replace("+", "+x"));
        assert!(session.view().viewed_files.is_empty());
        load(&mut session, MULTI_FILE);
        assert_eq!(session.view().viewed_files.len(), 1);
    }

    #[test]
    fn opening_from_the_list_links_the_inbox_thread() {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::InboxQueryFinished {
            result: Ok(vec![sample_notification(
                "n-1",
                "pr-1",
                NotificationReason::Mention,
            )]),
        });
        let effects = session.apply(Intent::SelectPullRequest(pr_id("pr-1")));
        let id = NotificationThreadId::new("n-1").unwrap();
        assert!(effects.contains(&Effect::MarkNotificationRead { id: id.clone() }));
        assert_eq!(session.view().open_notification, Some(id));
    }

    #[test]
    fn your_own_pull_request_only_takes_comments() {
        let mut session = selected_session("pr-1");
        session.viewer_login = Some("alice".into());
        let detail = PullRequestDetail {
            author_login: "alice".into(),
            ..sample_detail("pr-1", "")
        };
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(detail)),
        });
        let view = session.view();
        assert!(view.verdict_barred(ReviewSubmitEvent::Approve).is_some());
        assert!(
            view.verdict_barred(ReviewSubmitEvent::RequestChanges)
                .is_some()
        );
        assert!(view.verdict_barred(ReviewSubmitEvent::Comment).is_none());
    }

    #[test]
    fn the_list_counts_drafts_of_the_open_pull_request() {
        let mut session = session_with_threads(vec![thread("a", false)]);
        let _ = session.apply(Intent::PullRequestListQueryFinished {
            result: Ok(vec![sample_item("pr-1")]),
        });
        let _ = session.apply(Intent::ThreadsLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(PullRequestThreads {
                threads: vec![thread("a", false), thread("b", true)],
                pending_review: None,
            })),
        });
        assert_eq!(session.cached_pull_requests()[0].facts.drafts, 1);
    }

    fn failed_notice(effects: &[Effect]) -> bool {
        effects.iter().any(|effect| {
            matches!(
                effect,
                Effect::Notify(Notice {
                    kind: NoticeKind::Error,
                    ..
                })
            )
        })
    }

    fn thread(id: &str, is_pending: bool) -> Thread {
        Thread {
            verdict: None,
            id: ThreadId::new(id),
            anchor: Some(DiffAnchor {
                path: "new".into(),
                side: DiffLineSide::Right,
                start_line: 1,
                end_line: 1,
            }),
            status: ThreadStatus::Open,
            comments: vec![ReviewComment {
                id: ReviewCommentId::new(format!("comment-{id}")),
                author_login: "alice".into(),
                body: "Fix".into(),
                is_pending,
                suggestion: None,
                created_at: None,
                kind: None,
            }],
        }
    }

    /// `pr-1` open with these threads, and a Pending review when one is a draft.
    fn session_with_threads(threads: Vec<Thread>) -> ReviewSession {
        let pending = threads
            .iter()
            .flat_map(|thread| &thread.comments)
            .any(|comment| comment.is_pending);
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::ThreadsLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(PullRequestThreads {
                threads,
                pending_review: pending.then(|| PendingReview {
                    pull_request_id: pr_id("pr-1"),
                    provider_review_id: None,
                    summary_body: None,
                }),
            })),
        });
        session
    }

    #[test]
    fn a_merged_pull_request_keeps_what_its_inbox_row_shows() {
        let mut session = selected_session("acme/widgets#1");
        let mut detail = sample_detail("acme/widgets#1", "");
        detail.state = PullRequestState::Merged;
        let author = detail.author_login.clone();
        let _ = session.apply(Intent::DetailNetworkFinished {
            id: pr_id("acme/widgets#1"),
            had_cache: false,
            result: Ok(detail),
        });
        let _ = session.apply(Intent::PullRequestListQueryFinished { result: Ok(vec![]) });
        let known = session.known_pull_requests();
        let known = &known[&pr_id("acme/widgets#1")];
        assert_eq!(known.ended, Some(PullRequestState::Merged));
        assert_eq!(known.author, author);
    }

    #[test]
    fn toggling_diff_mode_keeps_drafts() {
        let mut session = session_with_threads(vec![thread("t-1", true)]);
        let _ = session.apply(Intent::SetDiffMode(DiffMode::Unified));
        assert!(session.view().has_pending_review);
    }

    fn selected_session(id: &str) -> ReviewSession {
        let mut session = ReviewSession::new();
        let _ = session.apply(Intent::SelectPullRequest(pr_id(id)));
        session
    }

    #[test]
    fn selecting_pull_request_opens_metadata_on_overview() {
        let mut session = selected_session("pr-1");
        let view = session.view();
        assert_eq!(view.review_tab, ReviewTab::Overview);
        assert_eq!(view.metadata_dock, MetadataDock::Open);
    }

    #[test]
    fn set_review_tab_switches_tab_without_effects() {
        let cases = [
            ReviewTab::Overview,
            ReviewTab::Pipelines,
            ReviewTab::Conversation,
            ReviewTab::Changes,
        ];
        for tab in cases {
            let mut session = selected_session("pr-1");
            let effects = session.apply(Intent::SetReviewTab(tab));
            assert!(effects.is_empty(), "SetReviewTab should emit no effects");
            assert_eq!(session.view().review_tab, tab);
        }
    }

    #[test]
    fn metadata_hides_off_overview_and_reopens_on_return() {
        let non_overview = [
            ReviewTab::Pipelines,
            ReviewTab::Conversation,
            ReviewTab::Changes,
        ];
        for tab in non_overview {
            let mut session = selected_session("pr-1");
            let _ = session.apply(Intent::SetReviewTab(tab));
            assert_eq!(
                session.view().metadata_dock,
                MetadataDock::Hidden,
                "leaving Overview for {tab:?} should hide Metadata"
            );

            let _ = session.apply(Intent::SetReviewTab(ReviewTab::Overview));
            assert_eq!(
                session.view().metadata_dock,
                MetadataDock::Open,
                "returning to Overview should reopen Metadata"
            );
        }
    }

    #[test]
    fn chrome_toggle_opens_metadata_on_non_overview_tabs() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::SetReviewTab(ReviewTab::Changes));
        assert_eq!(session.view().metadata_dock, MetadataDock::Hidden);

        let _ = session.apply(Intent::ToggleMetadataDock);
        assert_eq!(session.view().metadata_dock, MetadataDock::Open);
    }

    #[test]
    fn a_reviewed_pull_request_hands_its_place_to_the_next_one() {
        use reviewdesk_core::PullRequestListRow;
        let group = |key: &str| PullRequestListRow::Group {
            key: key.into(),
            label: key.into(),
            count: 1,
            depth: 0,
        };
        let item = |id: &str| PullRequestListRow::Item {
            item: sample_item(id),
            depth: 1,
        };
        let next = |new: &[_], id: &str| {
            let old = [
                group("todo"),
                item("a"),
                item("b"),
                item("c"),
                group("ok"),
                item("d"),
            ];
            crate::lists::next_in_group(&old, new, id)
        };
        let moved = [
            group("todo"),
            item("a"),
            item("c"),
            group("ok"),
            item("b"),
            item("d"),
        ];
        assert_eq!(next(&moved, "b"), Some("c".into()));
        assert_eq!(next(&moved, "a"), None);
        let gone = [group("todo"), item("a"), item("b"), group("ok"), item("d")];
        assert_eq!(next(&gone, "c"), Some("b".into()));
        assert_eq!(next(&[group("ok"), item("d")], "a"), None);
    }

    #[test]
    fn chrome_toggle_restores_metadata_after_hide() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::ToggleMetadataDock);
        assert_eq!(session.view().metadata_dock, MetadataDock::Hidden);

        let _ = session.apply(Intent::ToggleMetadataDock);
        assert_eq!(session.view().metadata_dock, MetadataDock::Open);
    }

    #[test]
    fn chrome_toggle_hides_open_metadata() {
        let mut session = selected_session("pr-1");
        assert_eq!(session.view().metadata_dock, MetadataDock::Open);

        let _ = session.apply(Intent::ToggleMetadataDock);
        assert_eq!(session.view().metadata_dock, MetadataDock::Hidden);
    }

    #[test]
    fn returning_to_overview_reopens_even_if_hidden_elsewhere() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::SetReviewTab(ReviewTab::Pipelines));
        assert_eq!(session.view().metadata_dock, MetadataDock::Hidden);

        let _ = session.apply(Intent::SetReviewTab(ReviewTab::Overview));
        assert_eq!(session.view().metadata_dock, MetadataDock::Open);
    }

    #[test]
    fn back_to_pull_requests_clears_selection() {
        let mut session = selected_session("pr-1");
        let _ = session.apply(Intent::DetailLocalFinished {
            id: pr_id("pr-1"),
            result: Ok(Some(sample_detail("pr-1", "body"))),
        });
        assert!(session.view().selected_id.is_some());

        let effects = session.apply(Intent::BackToPullRequests);
        assert!(effects.is_empty());
        let view = session.view();
        assert!(view.selected_id.is_none());
        assert!(matches!(view.detail, LoadState::Idle));
    }
}
