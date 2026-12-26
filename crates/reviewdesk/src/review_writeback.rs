//! Pending review and Thread write-through orchestration (ADR-0004).

use reviewdesk_core::{
    CommentKind, PendingDiffReviewComment, Provider, ProviderError, PullRequestId,
    PullRequestThreads, ReviewCommentId, ReviewSubmitEvent, ThreadId, ThreadStatus,
    TimelineConversationComment, suggestion_from_body,
};

use crate::messages::short_repo;
use crate::sync::AppLocalStore;

/// One change to the review of a pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThreadsWrite {
    /// A new draft on the Pending review, or a draft reply to a Thread.
    AddDraft(PendingDiffReviewComment),
    EditDraft {
        comment_id: ReviewCommentId,
        body: String,
    },
    DeleteDraft(ReviewCommentId),
    /// The viewer's own comment, which everyone sees already.
    EditPosted {
        comment_id: ReviewCommentId,
        kind: CommentKind,
        body: String,
    },
    DeletePosted {
        comment_id: ReviewCommentId,
        kind: CommentKind,
    },
    SubmitReview {
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    },
    DiscardReview,
    SetStatus {
        thread_id: ThreadId,
        status: ThreadStatus,
    },
    TimelineComment(TimelineConversationComment),
}

impl ThreadsWrite {
    /// Shows the result before the Provider answers, where it is certain.
    ///
    /// New comments wait for the Provider because it assigns their ids.
    pub fn apply_optimistically(&self, snapshot: &mut PullRequestThreads) {
        match self {
            Self::EditDraft { comment_id, body }
            | Self::EditPosted {
                comment_id, body, ..
            } => {
                for comment in snapshot.threads.iter_mut().flat_map(|t| &mut t.comments) {
                    if comment.id == *comment_id {
                        comment.body.clone_from(body);
                        comment.suggestion = suggestion_from_body(body);
                    }
                }
            }
            Self::DeleteDraft(comment_id) | Self::DeletePosted { comment_id, .. } => {
                for thread in &mut snapshot.threads {
                    thread.comments.retain(|comment| comment.id != *comment_id);
                }
                snapshot.threads.retain(|t| !t.comments.is_empty());
            }
            Self::SetStatus { thread_id, status } => {
                for thread in snapshot.threads.iter_mut().filter(|t| t.id == *thread_id) {
                    thread.status = *status;
                }
            }
            Self::AddDraft(_)
            | Self::SubmitReview { .. }
            | Self::DiscardReview
            | Self::TimelineComment(_) => {}
        }
    }

    /// Confirmation for changes the reviewer cannot see in place.
    pub fn success_message(&self, id: &PullRequestId) -> Option<String> {
        let what = short_repo(id.as_str());
        match self {
            Self::SubmitReview { event, .. } => Some(match event {
                ReviewSubmitEvent::Approve => format!("Approved {what}"),
                ReviewSubmitEvent::RequestChanges => format!("Requested changes on {what}"),
                ReviewSubmitEvent::Comment => format!("Sent your review of {what}"),
            }),
            Self::DiscardReview => Some(format!("Discarded your drafts on {what}")),
            Self::TimelineComment(_) => Some(format!("Commented on {what}")),
            Self::AddDraft(_)
            | Self::EditDraft { .. }
            | Self::DeleteDraft(_)
            | Self::EditPosted { .. }
            | Self::DeletePosted { .. }
            | Self::SetStatus { .. } => None,
        }
    }

    pub fn failure_message(&self) -> &'static str {
        match self {
            Self::AddDraft(_) => "Could not save the draft",
            Self::EditDraft { .. } => "Could not update the draft",
            Self::DeleteDraft(_) => "Could not delete the draft",
            Self::EditPosted { .. } => "Could not change the comment",
            Self::DeletePosted { .. } => "Could not delete the comment",
            Self::SubmitReview { .. } => "Could not submit the review",
            Self::DiscardReview => "Could not discard the drafts",
            Self::SetStatus {
                status: ThreadStatus::Resolved,
                ..
            } => "Could not resolve the thread",
            Self::SetStatus { .. } => "Could not reopen the thread",
            Self::TimelineComment(_) => "Could not post the comment",
        }
    }
}

/// Runs `write` at the Provider, then saves the Provider's answer.
pub async fn apply_threads_write(
    provider: &dyn Provider,
    store: &AppLocalStore,
    id: &PullRequestId,
    write: ThreadsWrite,
) -> Result<PullRequestThreads, ProviderError> {
    let snapshot = match write {
        ThreadsWrite::AddDraft(comment) => {
            provider
                .add_pending_diff_review_comment(id, comment)
                .await?
        }
        ThreadsWrite::EditDraft { comment_id, body } => {
            provider
                .update_pending_review_comment(id, &comment_id, &body)
                .await?
        }
        ThreadsWrite::DeleteDraft(comment_id) => {
            provider
                .delete_pending_review_comment(id, &comment_id)
                .await?
        }
        ThreadsWrite::EditPosted {
            comment_id,
            kind,
            body,
        } => {
            provider
                .update_posted_comment(id, &comment_id, kind, &body)
                .await?
        }
        ThreadsWrite::DeletePosted { comment_id, kind } => {
            provider
                .delete_posted_comment(id, &comment_id, kind)
                .await?
        }
        ThreadsWrite::SubmitReview {
            event,
            summary_body,
        } => {
            provider
                .submit_pending_review(id, event, summary_body)
                .await?
        }
        ThreadsWrite::DiscardReview => provider.discard_pending_review(id).await?,
        ThreadsWrite::SetStatus { thread_id, status } => {
            provider.set_thread_status(id, &thread_id, status).await?
        }
        ThreadsWrite::TimelineComment(comment) => {
            provider.publish_timeline_comment(id, comment).await?
        }
    };
    store
        .put_pull_request_threads(id, &snapshot)
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    Ok(snapshot)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    use async_trait::async_trait;
    use reviewdesk_core::{
        DiffAnchor, DiffLineSide, NotificationListOptions, NotificationPage, NotificationThreadId,
        Patch, PendingReview, PipelinesSnapshot, PullRequestDetail, PullRequestId,
        PullRequestListItem, PullRequestListOptions, RerunTarget, ReviewComment, ReviewCommentId,
        Thread, ThreadId, ThreadStatus,
    };
    use reviewdesk_localstore::TursoLocalStore;
    use tempfile::tempdir;

    use super::*;

    struct MemoryProvider {
        threads: Mutex<HashMap<String, PullRequestThreads>>,
        fail_writes: Mutex<bool>,
    }

    impl MemoryProvider {
        fn new() -> Self {
            Self {
                threads: Mutex::new(HashMap::new()),
                fail_writes: Mutex::new(false),
            }
        }

        fn set_fail_writes(&self, fail: bool) {
            *self.fail_writes.lock().expect("lock") = fail;
        }
    }

    fn pr_id(raw: &str) -> PullRequestId {
        PullRequestId::new(raw).expect("id")
    }

    #[async_trait]
    impl Provider for MemoryProvider {
        async fn current_user(&self) -> Result<String, ProviderError> {
            Ok("test-user".into())
        }

        async fn list_pull_requests(
            &self,
            _options: &PullRequestListOptions,
        ) -> Result<Vec<PullRequestListItem>, ProviderError> {
            Ok(Vec::new())
        }

        async fn fetch_patch(&self, _id: &PullRequestId) -> Result<Patch, ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn fetch_pull_request(
            &self,
            _id: &PullRequestId,
        ) -> Result<PullRequestDetail, ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn list_notifications(
            &self,
            _options: &NotificationListOptions,
        ) -> Result<NotificationPage, ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn mark_notification_read(
            &self,
            _id: &NotificationThreadId,
        ) -> Result<(), ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn mark_notification_done(
            &self,
            _id: &NotificationThreadId,
        ) -> Result<(), ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn fetch_pull_request_threads(
            &self,
            id: &PullRequestId,
        ) -> Result<PullRequestThreads, ProviderError> {
            Ok(self
                .threads
                .lock()
                .expect("lock")
                .get(id.as_str())
                .cloned()
                .unwrap_or_else(|| PullRequestThreads {
                    threads: Vec::new(),
                    pending_review: None,
                }))
        }

        async fn add_pending_diff_review_comment(
            &self,
            id: &PullRequestId,
            comment: PendingDiffReviewComment,
        ) -> Result<PullRequestThreads, ProviderError> {
            if *self.fail_writes.lock().expect("lock") {
                return Err(ProviderError::other("provider write failed"));
            }

            let mut map = self.threads.lock().expect("lock");
            let mut snapshot =
                map.get(id.as_str())
                    .cloned()
                    .unwrap_or_else(|| PullRequestThreads {
                        threads: Vec::new(),
                        pending_review: None,
                    });

            if snapshot.pending_review.is_none() {
                snapshot.pending_review = Some(PendingReview {
                    pull_request_id: id.clone(),
                    provider_review_id: Some("pending-1".into()),
                    summary_body: None,
                });
            }

            let suggestion = suggestion_from_body(&comment.body);
            let new_comment = ReviewComment {
                id: ReviewCommentId::new(format!(
                    "c-{}",
                    snapshot
                        .threads
                        .iter()
                        .map(|t| t.comments.len())
                        .sum::<usize>()
                        + 1
                )),
                author_login: "viewer".into(),
                body: comment.body,
                is_pending: true,
                suggestion,
                created_at: None,
                kind: None,
            };

            if let Some(thread_id) = comment.reply_to_thread {
                let thread = snapshot
                    .threads
                    .iter_mut()
                    .find(|t| t.id.as_str() == thread_id.as_str())
                    .ok_or(ProviderError::NotFound)?;
                thread.comments.push(new_comment);
            } else {
                let thread_id = ThreadId::new(format!("t-{}", snapshot.threads.len() + 1));
                snapshot.threads.push(Thread {
                    verdict: None,
                    id: thread_id,
                    anchor: Some(comment.anchor),
                    status: ThreadStatus::Open,
                    comments: vec![new_comment],
                });
            }

            map.insert(id.as_str().to_string(), snapshot.clone());
            Ok(snapshot)
        }

        async fn submit_pending_review(
            &self,
            id: &PullRequestId,
            _event: ReviewSubmitEvent,
            _summary_body: Option<String>,
        ) -> Result<PullRequestThreads, ProviderError> {
            if *self.fail_writes.lock().expect("lock") {
                return Err(ProviderError::other("provider write failed"));
            }
            let mut map = self.threads.lock().expect("lock");
            let Some(mut snapshot) = map.get(id.as_str()).cloned() else {
                return Ok(PullRequestThreads {
                    threads: Vec::new(),
                    pending_review: None,
                });
            };
            for thread in &mut snapshot.threads {
                for comment in &mut thread.comments {
                    comment.is_pending = false;
                }
            }
            snapshot.pending_review = None;
            map.insert(id.as_str().to_string(), snapshot.clone());
            Ok(snapshot)
        }

        async fn discard_pending_review(
            &self,
            id: &PullRequestId,
        ) -> Result<PullRequestThreads, ProviderError> {
            if *self.fail_writes.lock().expect("lock") {
                return Err(ProviderError::other("provider write failed"));
            }
            let mut map = self.threads.lock().expect("lock");
            let Some(mut snapshot) = map.get(id.as_str()).cloned() else {
                return Ok(PullRequestThreads {
                    threads: Vec::new(),
                    pending_review: None,
                });
            };
            for thread in &mut snapshot.threads {
                thread.comments.retain(|comment| !comment.is_pending);
            }
            snapshot
                .threads
                .retain(|thread| !thread.comments.is_empty());
            snapshot.pending_review = None;
            map.insert(id.as_str().to_string(), snapshot.clone());
            Ok(snapshot)
        }

        async fn fetch_pipelines(
            &self,
            _id: &PullRequestId,
        ) -> Result<PipelinesSnapshot, ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn rerun_check(
            &self,
            _id: &PullRequestId,
            _target: &RerunTarget,
        ) -> Result<(), ProviderError> {
            Err(ProviderError::other("unused"))
        }

        async fn set_thread_status(
            &self,
            id: &PullRequestId,
            thread_id: &ThreadId,
            status: ThreadStatus,
        ) -> Result<PullRequestThreads, ProviderError> {
            if *self.fail_writes.lock().expect("lock") {
                return Err(ProviderError::other("provider write failed"));
            }
            let mut map = self.threads.lock().expect("lock");
            let mut snapshot = map.get(id.as_str()).cloned().unwrap_or_default();
            let thread = snapshot
                .threads
                .iter_mut()
                .find(|t| t.id.as_str() == thread_id.as_str())
                .ok_or(ProviderError::NotFound)?;
            if matches!(thread.status, ThreadStatus::Outdated) {
                return Err(ProviderError::other("cannot resolve outdated thread"));
            }
            thread.status = status;
            map.insert(id.as_str().to_string(), snapshot.clone());
            Ok(snapshot)
        }

        async fn publish_timeline_comment(
            &self,
            id: &PullRequestId,
            comment: TimelineConversationComment,
        ) -> Result<PullRequestThreads, ProviderError> {
            if *self.fail_writes.lock().expect("lock") {
                return Err(ProviderError::other("provider write failed"));
            }
            let mut map = self.threads.lock().expect("lock");
            let mut snapshot = map.get(id.as_str()).cloned().unwrap_or_default();
            let suggestion = suggestion_from_body(&comment.body);
            let new_comment = ReviewComment {
                id: ReviewCommentId::new(format!(
                    "c-timeline-{}",
                    snapshot
                        .threads
                        .iter()
                        .map(|t| t.comments.len())
                        .sum::<usize>()
                        + 1
                )),
                author_login: "viewer".into(),
                body: comment.body,
                is_pending: false,
                suggestion,
                created_at: None,
                kind: None,
            };
            snapshot.threads.push(Thread {
                verdict: None,
                id: ThreadId::new(format!("t-timeline-{}", snapshot.threads.len() + 1)),
                anchor: None,
                status: ThreadStatus::Open,
                comments: vec![new_comment],
            });
            map.insert(id.as_str().to_string(), snapshot.clone());
            Ok(snapshot)
        }
    }

    async fn open_app_store() -> (tempfile::TempDir, AppLocalStore) {
        let dir = tempdir().expect("tempdir");
        let path = dir.path().join("reviewdesk.db");
        let inner = TursoLocalStore::open(&path).await.expect("open");
        (dir, AppLocalStore::new(Arc::new(inner)))
    }

    fn sample_comment() -> PendingDiffReviewComment {
        PendingDiffReviewComment {
            reply_to_thread: None,
            anchor: DiffAnchor {
                path: "src/lib.rs".into(),
                side: DiffLineSide::Right,
                start_line: 10,
                end_line: 10,
            },
            body: "Please adjust this line.".into(),
        }
    }

    #[tokio::test]
    async fn draft_is_saved_to_the_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#1");

        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::AddDraft(sample_comment()),
        )
        .await
        .expect("write");

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(cached.pending_review.is_some());
        assert_eq!(cached.threads.len(), 1);
        assert!(cached.threads[0].comments[0].is_pending);
    }

    #[tokio::test]
    async fn submit_clears_pending_review_from_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#2");

        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::AddDraft(sample_comment()),
        )
        .await
        .expect("write");
        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::SubmitReview {
                event: ReviewSubmitEvent::Comment,
                summary_body: None,
            },
        )
        .await
        .expect("submit");

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(cached.pending_review.is_none());
        assert!(!cached.threads[0].comments[0].is_pending);
    }

    #[tokio::test]
    async fn discard_clears_pending_drafts_from_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#3");

        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::AddDraft(sample_comment()),
        )
        .await
        .expect("write");
        apply_threads_write(&provider, &store, &id, ThreadsWrite::DiscardReview)
            .await
            .expect("discard");

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(cached.pending_review.is_none());
        assert!(cached.threads.is_empty());
    }

    fn sample_open_thread() -> Thread {
        Thread {
            verdict: None,
            id: ThreadId::new("t-resolve"),
            anchor: Some(DiffAnchor {
                path: "src/lib.rs".into(),
                side: DiffLineSide::Right,
                start_line: 1,
                end_line: 1,
            }),
            status: ThreadStatus::Open,
            comments: vec![ReviewComment {
                id: ReviewCommentId::new("c-1"),
                author_login: "alice".into(),
                body: "Please fix.".into(),
                is_pending: false,
                suggestion: None,
                created_at: None,
                kind: None,
            }],
        }
    }

    async fn seed_threads(provider: &MemoryProvider, store: &AppLocalStore, id: &PullRequestId) {
        let snapshot = PullRequestThreads {
            threads: vec![sample_open_thread()],
            pending_review: None,
        };
        provider
            .threads
            .lock()
            .expect("lock")
            .insert(id.as_str().to_string(), snapshot.clone());
        store
            .put_pull_request_threads(id, &snapshot)
            .await
            .expect("seed");
    }

    #[tokio::test]
    async fn resolve_thread_write_through_updates_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#10");
        seed_threads(&provider, &store, &id).await;

        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::SetStatus {
                thread_id: ThreadId::new("t-resolve"),
                status: ThreadStatus::Resolved,
            },
        )
        .await
        .expect("resolve");

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(matches!(cached.threads[0].status, ThreadStatus::Resolved));
    }

    #[tokio::test]
    async fn timeline_comment_publishes_immediately_not_pending_review() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#11");

        apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::TimelineComment(TimelineConversationComment {
                body: "Ship when green.".into(),
            }),
        )
        .await
        .expect("publish");

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(cached.pending_review.is_none());
        assert_eq!(cached.threads.len(), 1);
        assert!(cached.threads[0].anchor.is_none());
        assert!(!cached.threads[0].comments[0].is_pending);
        assert_eq!(cached.threads[0].comments[0].body, "Ship when green.");
    }

    #[tokio::test]
    async fn resolve_failure_does_not_write_through_to_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        let id = pr_id("acme/widgets#12");
        seed_threads(&provider, &store, &id).await;
        provider.set_fail_writes(true);

        let err = apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::SetStatus {
                thread_id: ThreadId::new("t-resolve"),
                status: ThreadStatus::Resolved,
            },
        )
        .await
        .expect_err("expected failure");
        assert!(matches!(err, ProviderError::Other(_)));

        let cached = store
            .get_pull_request_threads(&id)
            .await
            .expect("read")
            .expect("snapshot");
        assert!(matches!(cached.threads[0].status, ThreadStatus::Open));
    }

    #[tokio::test]
    async fn provider_failure_does_not_write_through_to_store() {
        let (_dir, store) = open_app_store().await;
        let provider = MemoryProvider::new();
        provider.set_fail_writes(true);
        let id = pr_id("acme/widgets#4");

        let err = apply_threads_write(
            &provider,
            &store,
            &id,
            ThreadsWrite::AddDraft(sample_comment()),
        )
        .await
        .expect_err("expected failure");
        assert!(matches!(err, ProviderError::Other(_)));

        let cached = store.get_pull_request_threads(&id).await.expect("read");
        assert!(cached.is_none());
    }

    #[test]
    fn optimistic_writes_change_only_what_is_certain() {
        let mut thread = sample_open_thread();
        thread.comments[0].is_pending = true;
        let comment_id = thread.comments[0].id.clone();
        let mut snapshot = PullRequestThreads {
            threads: vec![thread],
            pending_review: None,
        };

        ThreadsWrite::EditDraft {
            comment_id: comment_id.clone(),
            body: "New text".into(),
        }
        .apply_optimistically(&mut snapshot);
        assert_eq!(snapshot.threads[0].comments[0].body, "New text");

        ThreadsWrite::SetStatus {
            thread_id: ThreadId::new("t-resolve"),
            status: ThreadStatus::Resolved,
        }
        .apply_optimistically(&mut snapshot);
        assert_eq!(snapshot.threads[0].status, ThreadStatus::Resolved);

        ThreadsWrite::AddDraft(sample_comment()).apply_optimistically(&mut snapshot);
        assert_eq!(snapshot.threads.len(), 1);

        ThreadsWrite::DeleteDraft(comment_id).apply_optimistically(&mut snapshot);
        assert!(snapshot.threads.is_empty());
    }
}
