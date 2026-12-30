use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::PullRequestId;
use crate::metadata::{
    Assignee, CodeownersRule, MergeMethod, MergeableState, MetadataWriteCapabilities,
    PullRequestState, ReviewDecision,
};
use crate::pull_request_list::PullRequestLabel;

/// Overview detail for a selected pull request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestDetail {
    pub id: PullRequestId,
    pub title: String,
    pub body: String,
    pub author_login: String,
    pub author_avatar_url: Option<String>,
    pub is_draft: bool,
    pub labels: Vec<PullRequestLabel>,
    pub web_url: String,
    /// `None` in a copy saved before this was kept.
    pub created_at: Option<DateTime<Utc>>,
    pub reviewers: Vec<Reviewer>,
    pub assignees: Vec<Assignee>,
    pub head_ref: String,
    pub base_ref: String,
    pub review_decision: ReviewDecision,
    pub mergeable: MergeableState,
    pub state: PullRequestState,
    /// How it merges by itself once nothing blocks it.
    pub auto_merge: Option<MergeMethod>,
    pub codeowners_rules: Vec<CodeownersRule>,
    pub write_capabilities: MetadataWriteCapabilities,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reviewer {
    pub login: String,
    pub avatar_url: Option<String>,
    pub status: ReviewerStatus,
}

/// Where one reviewer stands on the pull request.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ReviewerStatus {
    /// Asked, and has not answered since.
    #[default]
    Waiting,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
}

type MetadataFields = (
    Vec<Assignee>,
    String,
    String,
    ReviewDecision,
    MergeableState,
    PullRequestState,
    Option<MergeMethod>,
    Vec<CodeownersRule>,
    MetadataWriteCapabilities,
);

/// Empty metadata-panel fields for tests and partial construction.
pub fn empty_metadata_fields() -> MetadataFields {
    (
        Vec::new(),
        String::new(),
        String::new(),
        ReviewDecision::Unknown,
        MergeableState::Unknown,
        PullRequestState::Open,
        None,
        Vec::new(),
        MetadataWriteCapabilities::default(),
    )
}
