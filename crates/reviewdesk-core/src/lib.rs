//! Domain types and Provider trait for Review Desk.
//!
//! This crate has no HTTP client and no UI dependencies.

mod codeowners;
mod credentials;
mod error;
mod id;
mod local_store;
mod metadata;
mod notification;
mod patch;
mod pipelines;
mod provider;
mod pull_request;
mod pull_request_list;
mod review_threads;
mod view_list;
mod views;

pub use codeowners::{codeowners_breakdown, parse_codeowners};
pub use credentials::Credentials;
pub use error::ProviderError;
pub use id::PullRequestId;
pub use local_store::{LocalStore, LocalStoreError, ViewedFiles};
pub use metadata::{
    Assignee, CodeownersRule, MergeMethod, MergeableState, MetadataWriteCapabilities,
    PullRequestState, ReviewDecision,
};
pub use notification::{
    NotificationListOptions, NotificationPage, NotificationQuery, NotificationReason,
    NotificationThread, NotificationThreadId, NotificationThreadIdError,
};
pub use patch::Patch;
pub use pipelines::{
    CheckRollup, CheckRollupState, Job, JobState, Pipeline, PipelineKind, PipelinesSnapshot,
    RerunAction, RerunTarget, aggregate_pipeline_state, compute_check_rollup,
};
pub use provider::Provider;
pub use pull_request::{PullRequestDetail, Reviewer, ReviewerStatus, empty_metadata_fields};
pub use pull_request_list::{
    DraftFilter, PullRequestFacts, PullRequestLabel, PullRequestListFilter, PullRequestListItem,
    PullRequestListOptions, PullRequestListQuery, PullRequestListSort, PullRequestListSortField,
    ReviewState, SortDirection,
};
pub use review_threads::{
    CommentKind, DiffAnchor, DiffLineSide, PendingDiffReviewComment, PendingReview,
    PullRequestThreads, ReviewComment, ReviewCommentId, ReviewSubmitEvent, ReviewVerdict,
    Suggestion, Thread, ThreadId, ThreadStatus, TimelineConversationComment, find_suggestion,
    suggestion_from_body,
};
pub use view_list::{
    PullRequestListRow, PullRequestsEmptyKind, build_pull_request_list_rows, distinct_repo_labels,
    group_by_display_label, resolve_launch_view_id, review_state_label, visible_list_rows,
};
pub use views::{
    CiStatusFilter, UpdatedWithin, VIEW_ID_ALL_PRS, VIEW_ID_BY_PROJECT, VIEW_ID_DRAFTS,
    VIEW_ID_MINE, VIEW_ID_NEEDS_MY_REVIEW, View, ViewFilter, ViewGroupBy, ViewId, ViewKind,
};
