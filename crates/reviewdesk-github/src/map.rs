use chrono::{DateTime, Utc};
use reviewdesk_core::{
    Assignee, CheckRollupState, MergeMethod, MergeableState, MetadataWriteCapabilities,
    ProviderError, PullRequestDetail, PullRequestFacts, PullRequestLabel, PullRequestListItem,
    PullRequestState, ReviewDecision, ReviewState, Reviewer, ReviewerStatus,
};
use serde::Deserialize;

use crate::id::pull_request_id;

#[derive(Debug, Deserialize)]
pub struct GraphQlResponse<T> {
    pub data: Option<T>,
    pub errors: Option<Vec<GraphQlError>>,
}

#[derive(Debug, Deserialize)]
pub struct GraphQlError {
    pub message: String,
}

#[derive(Debug, Deserialize)]
pub struct ViewerData {
    pub viewer: Viewer,
}

#[derive(Debug, Deserialize)]
pub struct Viewer {
    pub login: String,
}

#[derive(Debug, Deserialize)]
pub struct SearchData {
    pub search: SearchConnection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SearchConnection {
    pub nodes: Vec<Option<PullRequestNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestNode {
    pub number: u64,
    pub title: String,
    pub url: String,
    pub updated_at: DateTime<Utc>,
    pub created_at: Option<DateTime<Utc>>,
    pub is_draft: bool,
    pub author: Option<Actor>,
    pub repository: Repository,
    #[serde(default)]
    pub labels: LabelConnection,
    pub review_decision: Option<String>,
    pub viewer_latest_review: Option<LatestReview>,
    pub body: Option<String>,
    pub review_requests: Option<ReviewRequestConnection>,
    pub head_ref_name: Option<String>,
    pub latest_reviews: Option<LatestReviewConnection>,
    pub base_ref_name: Option<String>,
    pub mergeable: Option<String>,
    pub assignees: Option<AssigneeConnection>,
    pub state: Option<String>,
    pub auto_merge_request: Option<AutoMergeRequest>,
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    pub status_check_rollup: Option<RollupNode>,
    pub pending_reviews: Option<PendingReviewConnection>,
}

#[derive(Debug, Deserialize)]
pub struct RollupNode {
    pub state: String,
}

/// GitHub shows a pending review only to its author, so these are the viewer's.
#[derive(Debug, Deserialize)]
pub struct PendingReviewConnection {
    pub nodes: Vec<Option<PendingReviewNode>>,
}

#[derive(Debug, Deserialize)]
pub struct PendingReviewNode {
    pub comments: TotalCount,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TotalCount {
    pub total_count: u32,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AutoMergeRequest {
    pub enabled_at: Option<DateTime<Utc>>,
    pub merge_method: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AssigneeConnection {
    pub nodes: Vec<Option<Actor>>,
}

#[derive(Debug, Deserialize)]
pub struct Actor {
    pub login: String,
    #[serde(rename = "avatarUrl")]
    pub avatar_url: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Repository {
    pub name_with_owner: String,
    pub owner: Owner,
    pub name: String,
}

#[derive(Debug, Deserialize)]
pub struct Owner {
    pub login: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct LabelConnection {
    #[serde(default)]
    pub nodes: Vec<LabelNode>,
}

#[derive(Debug, Deserialize)]
pub struct LabelNode {
    pub name: String,
    pub color: String,
}

#[derive(Debug, Deserialize)]
pub struct LatestReview {
    pub state: String,
}

#[derive(Debug, Deserialize)]
pub struct LatestReviewConnection {
    pub nodes: Vec<Option<ReviewerReview>>,
}

#[derive(Debug, Deserialize)]
pub struct ReviewerReview {
    pub state: String,
    pub author: Option<Actor>,
}

#[derive(Debug, Deserialize)]
pub struct ReviewRequestConnection {
    pub nodes: Vec<ReviewRequestNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewRequestNode {
    pub requested_reviewer: Option<RequestedReviewer>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestedReviewer {
    pub login: Option<String>,
    pub avatar_url: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct PullRequestData {
    pub repository: Option<RepositoryPull>,
}

#[derive(Debug, Deserialize)]
pub struct PullRequestNodeIdData {
    pub repository: Option<RepositoryNodeId>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryNodeId {
    pub pull_request: Option<PullRequestIdNode>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PullRequestIdNode {
    pub id: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RepositoryPull {
    pub auto_merge_allowed: Option<bool>,
    pub pull_request: Option<PullRequestNode>,
}

fn map_facts(node: &PullRequestNode) -> PullRequestFacts {
    let checks = node.status_check_rollup.as_ref();
    let checks = match checks.map(|rollup| rollup.state.as_str()) {
        Some("SUCCESS") => CheckRollupState::Success,
        Some("FAILURE") => CheckRollupState::Failure,
        Some("ERROR") => CheckRollupState::Error,
        Some(_) => CheckRollupState::Pending,
        None => CheckRollupState::Absent,
    };
    let pending = node
        .pending_reviews
        .iter()
        .flat_map(|reviews| &reviews.nodes);
    PullRequestFacts {
        checks,
        additions: node.additions.unwrap_or_default(),
        deletions: node.deletions.unwrap_or_default(),
        drafts: pending
            .flatten()
            .map(|review| review.comments.total_count)
            .sum(),
        conflicts: node.mergeable.as_deref() == Some("CONFLICTING"),
        // Only the search that found it knows.
        awaits_viewer: false,
    }
}

pub fn map_pull_request_list_item(
    node: &PullRequestNode,
) -> Result<PullRequestListItem, ProviderError> {
    let id = pull_request_id(
        &node.repository.owner.login,
        &node.repository.name,
        node.number,
    )?;

    let author = node.author.as_ref();
    Ok(PullRequestListItem {
        id,
        title: node.title.clone(),
        web_url: node.url.clone(),
        updated_at: node.updated_at,
        author_login: author
            .map(|a| a.login.clone())
            .unwrap_or_else(|| "unknown".into()),
        author_avatar_url: author.and_then(|a| a.avatar_url.clone()),
        repo_label: node.repository.name_with_owner.clone(),
        labels: node
            .labels
            .nodes
            .iter()
            .map(|l| PullRequestLabel {
                name: l.name.clone(),
                color: l.color.clone(),
            })
            .collect(),
        review_state: map_review_state(node),
        is_draft: node.is_draft,
        facts: map_facts(node),
    })
}

pub fn map_pull_request_detail(
    node: &PullRequestNode,
    allow_auto_merge: bool,
) -> Result<PullRequestDetail, ProviderError> {
    let item = map_pull_request_list_item(node)?;
    let reviewers = map_reviewers(node);
    let assignees = node
        .assignees
        .as_ref()
        .map(|c| {
            c.nodes
                .iter()
                .filter_map(|actor| {
                    let actor = actor.as_ref()?;
                    Some(Assignee {
                        login: actor.login.clone(),
                        avatar_url: actor.avatar_url.clone(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    Ok(PullRequestDetail {
        id: item.id,
        title: item.title,
        body: node.body.clone().unwrap_or_default(),
        author_login: item.author_login,
        author_avatar_url: item.author_avatar_url,
        is_draft: item.is_draft,
        labels: item.labels,
        web_url: item.web_url,
        created_at: node.created_at,
        reviewers,
        assignees,
        head_ref: node.head_ref_name.clone().unwrap_or_default(),
        base_ref: node.base_ref_name.clone().unwrap_or_default(),
        review_decision: map_review_decision(node),
        mergeable: map_mergeable(node),
        state: map_pull_request_state(node),
        auto_merge: map_auto_merge(node),
        codeowners_rules: Vec::new(),
        write_capabilities: github_write_capabilities(allow_auto_merge),
    })
}

/// People asked to review, then everyone who already did. GitHub drops a
/// reviewer from the requests once they answer.
fn map_reviewers(node: &PullRequestNode) -> Vec<Reviewer> {
    let requested = node.review_requests.iter().flat_map(|c| &c.nodes);
    let mut reviewers: Vec<Reviewer> = requested
        .filter_map(|request| {
            let reviewer = request.requested_reviewer.as_ref()?;
            Some(Reviewer {
                login: reviewer.login.clone()?,
                avatar_url: reviewer.avatar_url.clone(),
                status: ReviewerStatus::Waiting,
            })
        })
        .collect();
    let author = node.author.as_ref().map(|author| author.login.as_str());
    for review in node.latest_reviews.iter().flat_map(|c| &c.nodes).flatten() {
        let Some(reviewer) = &review.author else {
            continue;
        };
        let status = match review.state.as_str() {
            "APPROVED" => ReviewerStatus::Approved,
            "CHANGES_REQUESTED" => ReviewerStatus::ChangesRequested,
            "COMMENTED" => ReviewerStatus::Commented,
            "DISMISSED" => ReviewerStatus::Dismissed,
            _ => continue,
        };
        // Authors who reply to threads show up as having commented.
        if Some(reviewer.login.as_str()) == author
            || reviewers.iter().any(|known| known.login == reviewer.login)
        {
            continue;
        }
        reviewers.push(Reviewer {
            login: reviewer.login.clone(),
            avatar_url: reviewer.avatar_url.clone(),
            status,
        });
    }
    reviewers
}

fn map_review_decision(node: &PullRequestNode) -> ReviewDecision {
    match node.review_decision.as_deref() {
        Some("APPROVED") => ReviewDecision::Approved,
        Some("CHANGES_REQUESTED") => ReviewDecision::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewDecision::ReviewRequired,
        _ => ReviewDecision::Unknown,
    }
}

fn map_mergeable(node: &PullRequestNode) -> MergeableState {
    match node.mergeable.as_deref() {
        Some("MERGEABLE") => MergeableState::Mergeable,
        Some("CONFLICTING") => MergeableState::Conflicting,
        Some("UNKNOWN") => MergeableState::Unknown,
        _ => MergeableState::Unknown,
    }
}

pub fn github_write_capabilities(allow_auto_merge: bool) -> MetadataWriteCapabilities {
    MetadataWriteCapabilities {
        labels: true,
        assignees: true,
        reviewers: true,
        draft_ready: true,
        base_ref: true,
        merge: true,
        auto_merge: allow_auto_merge,
    }
}

fn map_pull_request_state(node: &PullRequestNode) -> PullRequestState {
    match node.state.as_deref() {
        Some("MERGED") => PullRequestState::Merged,
        Some("CLOSED") => PullRequestState::Closed,
        _ => PullRequestState::Open,
    }
}

fn map_auto_merge(node: &PullRequestNode) -> Option<MergeMethod> {
    let request = node.auto_merge_request.as_ref()?;
    request.enabled_at?;
    Some(match request.merge_method.as_deref() {
        Some("SQUASH") => MergeMethod::Squash,
        Some("REBASE") => MergeMethod::Rebase,
        _ => MergeMethod::Merge,
    })
}

pub fn merge_method_to_rest(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "merge",
        MergeMethod::Squash => "squash",
        MergeMethod::Rebase => "rebase",
    }
}

pub fn merge_method_to_graphql(method: MergeMethod) -> &'static str {
    match method {
        MergeMethod::Merge => "MERGE",
        MergeMethod::Squash => "SQUASH",
        MergeMethod::Rebase => "REBASE",
    }
}

fn map_review_state(node: &PullRequestNode) -> ReviewState {
    if let Some(review) = &node.viewer_latest_review {
        return match review.state.as_str() {
            "APPROVED" => ReviewState::Approved,
            "CHANGES_REQUESTED" => ReviewState::ChangesRequested,
            "COMMENTED" => ReviewState::Commented,
            "DISMISSED" => ReviewState::Dismissed,
            "PENDING" => ReviewState::Pending,
            _ => ReviewState::Unknown,
        };
    }
    match node.review_decision.as_deref() {
        Some("APPROVED") => ReviewState::Approved,
        Some("CHANGES_REQUESTED") => ReviewState::ChangesRequested,
        Some("REVIEW_REQUIRED") => ReviewState::Pending,
        _ => ReviewState::Pending,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PULL_REQUEST_SEARCH_FIXTURE: &str = r#"{
      "data": {
        "search": {
          "nodes": [
            {
              "number": 12,
              "title": "Add widgets",
              "url": "https://github.com/acme/widgets/pull/12",
              "updatedAt": "2026-10-17T12:00:00Z",
              "isDraft": false,
              "author": { "login": "alice", "avatarUrl": "https://avatars.example/alice" },
              "repository": {
                "nameWithOwner": "acme/widgets",
                "owner": { "login": "acme" },
                "name": "widgets"
              },
              "labels": { "nodes": [{ "name": "ready", "color": "0e8a16" }] },
              "additions": 12,
            "deletions": 3,
            "statusCheckRollup": { "state": "FAILURE" },
            "pendingReviews": { "nodes": [{ "comments": { "totalCount": 2 } }] },
            "reviewDecision": "REVIEW_REQUIRED",
              "viewerLatestReview": null
            }
          ]
        }
      }
    }"#;

    const DETAIL_FIXTURE: &str = r#"{
      "data": {
        "repository": {
          "pullRequest": {
            "number": 12,
            "title": "Add widgets",
            "url": "https://github.com/acme/widgets/pull/12",
            "updatedAt": "2026-10-17T12:00:00Z",
            "isDraft": false,
            "body": "Please review.",
            "author": { "login": "alice", "avatarUrl": "https://avatars.example/alice" },
            "repository": {
              "nameWithOwner": "acme/widgets",
              "owner": { "login": "acme" },
              "name": "widgets"
            },
            "labels": { "nodes": [] },
            "reviewDecision": "REVIEW_REQUIRED",
            "viewerLatestReview": null,
            "reviewRequests": {
              "nodes": [
                {
                  "requestedReviewer": {
                    "login": "bob",
                    "avatarUrl": "https://avatars.example/bob"
                  }
                }
              ]
            },
            "latestReviews": {
              "nodes": [
                { "state": "APPROVED", "author": { "login": "carol", "avatarUrl": null } },
                { "state": "COMMENTED", "author": { "login": "alice", "avatarUrl": null } },
                { "state": "CHANGES_REQUESTED", "author": { "login": "bob", "avatarUrl": null } }
              ]
            }
          }
        }
      }
    }"#;

    #[test]
    fn maps_pull_request_search_fixture() {
        let parsed: GraphQlResponse<SearchData> =
            serde_json::from_str(PULL_REQUEST_SEARCH_FIXTURE).unwrap();
        let data = parsed.data.unwrap();
        let node = data.search.nodes[0].as_ref().unwrap();
        let item = map_pull_request_list_item(node).unwrap();
        assert_eq!(item.id.as_str(), "acme/widgets#12");
        assert_eq!(item.title, "Add widgets");
        assert_eq!(item.author_login, "alice");
        assert_eq!(item.repo_label, "acme/widgets");
        assert_eq!(item.labels.len(), 1);
        assert_eq!(item.labels[0].name, "ready");
        assert!(!item.is_draft);
        assert_eq!(item.review_state, ReviewState::Pending);
        assert_eq!(
            item.facts,
            PullRequestFacts {
                checks: CheckRollupState::Failure,
                additions: 12,
                deletions: 3,
                drafts: 2,
                conflicts: false,
                awaits_viewer: false,
            }
        );
    }

    #[test]
    fn pull_request_node_defaults_missing_labels() {
        let json = r#"{
          "number": 7,
          "title": "No labels",
          "url": "https://example.test/pr/7",
          "updatedAt": "2026-01-02T00:00:00Z",
          "isDraft": false,
          "author": { "login": "alice", "avatarUrl": null },
          "repository": {
            "nameWithOwner": "acme/widgets",
            "owner": { "login": "acme" },
            "name": "widgets"
          }
        }"#;
        let node: PullRequestNode = serde_json::from_str(json).unwrap();
        assert!(node.labels.nodes.is_empty());
        let item = map_pull_request_list_item(&node).unwrap();
        assert!(item.labels.is_empty());
    }

    #[test]
    fn maps_pull_request_detail_fixture() {
        let parsed: GraphQlResponse<PullRequestData> =
            serde_json::from_str(DETAIL_FIXTURE).unwrap();
        let node = parsed
            .data
            .unwrap()
            .repository
            .unwrap()
            .pull_request
            .unwrap();
        let detail = map_pull_request_detail(&node, true).unwrap();
        assert_eq!(detail.body, "Please review.");
        let reviewers: Vec<_> = detail
            .reviewers
            .iter()
            .map(|reviewer| (reviewer.login.as_str(), reviewer.status))
            .collect();
        // Bob was asked again after his review, and Alice is the author.
        assert_eq!(
            reviewers,
            [
                ("bob", ReviewerStatus::Waiting),
                ("carol", ReviewerStatus::Approved),
            ]
        );
    }
}
