use async_trait::async_trait;

use crate::error::ProviderError;
use crate::id::PullRequestId;
use crate::metadata::MergeMethod;
use crate::notification::{NotificationListOptions, NotificationPage, NotificationThreadId};
use crate::patch::Patch;
use crate::pipelines::{PipelinesSnapshot, RerunTarget};
use crate::pull_request::PullRequestDetail;
use crate::pull_request_list::{PullRequestLabel, PullRequestListItem, PullRequestListOptions};
use crate::review_threads::{
    CommentKind, PendingDiffReviewComment, PullRequestThreads, ReviewCommentId, ReviewSubmitEvent,
    ThreadId, ThreadStatus, TimelineConversationComment,
};

/// Host that exposes pull requests, their patches, and the notification Inbox.
#[async_trait]
pub trait Provider: Send + Sync {
    /// Login of the single signed-in identity, used to bind "I am author / reviewer" Views.
    async fn current_user(&self) -> Result<String, ProviderError>;

    async fn list_pull_requests(
        &self,
        options: &PullRequestListOptions,
    ) -> Result<Vec<PullRequestListItem>, ProviderError>;

    async fn fetch_patch(&self, id: &PullRequestId) -> Result<Patch, ProviderError>;

    async fn fetch_pull_request(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestDetail, ProviderError>;

    /// Polls the notification Inbox, honoring conditional-request metadata.
    async fn list_notifications(
        &self,
        options: &NotificationListOptions,
    ) -> Result<NotificationPage, ProviderError>;

    /// Clears unread on a notification thread (Mark read).
    async fn mark_notification_read(&self, id: &NotificationThreadId) -> Result<(), ProviderError>;

    /// Removes a notification thread from the Inbox (Done).
    async fn mark_notification_done(&self, id: &NotificationThreadId) -> Result<(), ProviderError>;

    async fn fetch_pull_request_threads(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError>;

    async fn add_pending_diff_review_comment(
        &self,
        id: &PullRequestId,
        comment: PendingDiffReviewComment,
    ) -> Result<PullRequestThreads, ProviderError>;

    /// Replaces the body of a draft on the viewer's Pending review.
    async fn update_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        let _ = (id, comment_id, body);
        Err(ProviderError::other("draft edit not supported"))
    }

    /// Removes one draft from the viewer's Pending review.
    async fn delete_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
    ) -> Result<PullRequestThreads, ProviderError> {
        let _ = (id, comment_id);
        Err(ProviderError::other("draft delete not supported"))
    }

    /// Replaces the body of a comment that everyone sees already.
    async fn update_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        kind: CommentKind,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        let _ = (id, comment_id, kind, body);
        Err(ProviderError::other("comment edit not supported"))
    }

    /// Removes a comment that everyone sees already.
    async fn delete_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        kind: CommentKind,
    ) -> Result<PullRequestThreads, ProviderError> {
        let _ = (id, comment_id, kind);
        Err(ProviderError::other("comment delete not supported"))
    }

    /// Submits the Pending review, or publishes a review with no drafts when
    /// the viewer has none.
    async fn submit_pending_review(
        &self,
        id: &PullRequestId,
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    ) -> Result<PullRequestThreads, ProviderError>;

    async fn discard_pending_review(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError>;

    /// Every label of the repository that `id` is in.
    async fn repository_labels(
        &self,
        id: &PullRequestId,
    ) -> Result<Vec<PullRequestLabel>, ProviderError> {
        let _ = id;
        Err(ProviderError::other("label list not supported"))
    }

    /// The text of the file `path` with the changes of `id`.
    async fn file_text(&self, id: &PullRequestId, path: &str) -> Result<String, ProviderError> {
        let _ = (id, path);
        Err(ProviderError::other("file text not supported"))
    }

    /// Every branch of the repository that `id` is in.
    async fn repository_branches(&self, id: &PullRequestId) -> Result<Vec<String>, ProviderError> {
        let _ = id;
        Err(ProviderError::other("branch list not supported"))
    }

    async fn set_pull_request_labels(
        &self,
        id: &PullRequestId,
        labels: &[String],
    ) -> Result<(), ProviderError> {
        let _ = (id, labels);
        Err(ProviderError::other("labels write not supported"))
    }

    async fn set_pull_request_assignees(
        &self,
        id: &PullRequestId,
        assignees: &[String],
    ) -> Result<(), ProviderError> {
        let _ = (id, assignees);
        Err(ProviderError::other("assignees write not supported"))
    }

    async fn request_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        let _ = (id, login);
        Err(ProviderError::other("reviewer request not supported"))
    }

    async fn remove_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        let _ = (id, login);
        Err(ProviderError::other("reviewer remove not supported"))
    }

    async fn rerequest_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        let _ = (id, login);
        Err(ProviderError::other("reviewer re-request not supported"))
    }

    async fn set_pull_request_draft(
        &self,
        id: &PullRequestId,
        is_draft: bool,
    ) -> Result<(), ProviderError> {
        let _ = (id, is_draft);
        Err(ProviderError::other("draft toggle not supported"))
    }

    /// Replaces the description, unless it is no longer `before`.
    async fn set_pull_request_body(
        &self,
        id: &PullRequestId,
        before: &str,
        after: &str,
    ) -> Result<(), ProviderError> {
        let _ = (id, before, after);
        Err(ProviderError::other("description write not supported"))
    }

    async fn set_pull_request_base(
        &self,
        id: &PullRequestId,
        base_ref: &str,
    ) -> Result<(), ProviderError> {
        let _ = (id, base_ref);
        Err(ProviderError::other("base branch write not supported"))
    }

    async fn fetch_pipelines(&self, id: &PullRequestId)
    -> Result<PipelinesSnapshot, ProviderError>;

    async fn rerun_check(
        &self,
        id: &PullRequestId,
        target: &RerunTarget,
    ) -> Result<(), ProviderError>;

    /// Resolve or reopen a Thread when the Provider allows.
    async fn set_thread_status(
        &self,
        id: &PullRequestId,
        thread_id: &ThreadId,
        status: ThreadStatus,
    ) -> Result<PullRequestThreads, ProviderError>;

    /// Publish a timeline Conversation comment immediately (not Pending review).
    async fn publish_timeline_comment(
        &self,
        id: &PullRequestId,
        comment: TimelineConversationComment,
    ) -> Result<PullRequestThreads, ProviderError>;

    async fn merge_pull_request(
        &self,
        id: &PullRequestId,
        method: MergeMethod,
    ) -> Result<(), ProviderError> {
        let _ = (id, method);
        Err(ProviderError::other("merge not supported"))
    }

    async fn set_pull_request_auto_merge(
        &self,
        id: &PullRequestId,
        enabled: bool,
        method: MergeMethod,
    ) -> Result<(), ProviderError> {
        let _ = (id, enabled, method);
        Err(ProviderError::other("auto-merge not supported"))
    }
}
