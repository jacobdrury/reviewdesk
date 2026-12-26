use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use crate::id::PullRequestId;
use crate::pipelines::CheckRollupState;

/// Options for listing Pull requests. Defaults match the first-slice hardcoded UI.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestListOptions {
    pub include_authored: bool,
    /// Also those the viewer reviewed. The Provider no longer asks for a review
    /// of them.
    pub include_reviewed: bool,
    pub drafts: DraftFilter,
}

impl Default for PullRequestListOptions {
    fn default() -> Self {
        Self {
            include_authored: false,
            include_reviewed: false,
            drafts: DraftFilter::All,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DraftFilter {
    ReadyOnly,
    DraftsOnly,
    All,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PullRequestLabel {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Pending,
    Approved,
    ChangesRequested,
    Commented,
    Dismissed,
    Unknown,
}

/// Sort direction for Pull requests queries and future saved views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SortDirection {
    Asc,
    Desc,
}

/// Fields supported for Pull requests ordering in v1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullRequestListSortField {
    UpdatedAt,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PullRequestListSort {
    pub field: PullRequestListSortField,
    pub direction: SortDirection,
}

impl Default for PullRequestListSort {
    fn default() -> Self {
        Self {
            field: PullRequestListSortField::UpdatedAt,
            direction: SortDirection::Desc,
        }
    }
}

/// Filter criteria for Pull requests queries. Extends [`PullRequestListOptions`] with optional view filters.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestListFilter {
    pub options: PullRequestListOptions,
    pub repo_label: Option<String>,
    pub author_login: Option<String>,
    pub review_state: Option<ReviewState>,
    pub has_label: Option<String>,
}

/// Query shape for listing Pull requests rows from LocalStore (baseline list and future custom views).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PullRequestListQuery {
    pub filter: PullRequestListFilter,
    pub sort: PullRequestListSort,
}

/// What a list row says besides its title, so a reviewer can choose what to
/// open next.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PullRequestFacts {
    pub checks: CheckRollupState,
    pub additions: u32,
    pub deletions: u32,
    /// Comments in the viewer's pending review, which nobody else can see.
    pub drafts: u32,
    /// It cannot merge until somebody resolves conflicts with its base.
    pub conflicts: bool,
    /// Somebody asked the viewer for a review that they have not given yet.
    pub awaits_viewer: bool,
}

/// One row in the Pull requests list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestListItem {
    pub id: PullRequestId,
    pub title: String,
    pub web_url: String,
    pub updated_at: DateTime<Utc>,
    pub author_login: String,
    pub author_avatar_url: Option<String>,
    pub repo_label: String,
    pub labels: Vec<PullRequestLabel>,
    pub review_state: ReviewState,
    pub is_draft: bool,
    pub facts: PullRequestFacts,
}
