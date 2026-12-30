use chrono::{DateTime, Utc};
use reviewdesk_core::{
    CommentKind, DiffAnchor, DiffLineSide, PendingDiffReviewComment, PendingReview, PullRequestId,
    PullRequestThreads, ReviewComment, ReviewCommentId, ReviewSubmitEvent, ReviewVerdict, Thread,
    ThreadId, ThreadStatus, suggestion_from_body,
};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadsData {
    pub repository: Option<ReviewThreadsRepository>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadsRepository {
    pub pull_request: Option<ReviewThreadsPullRequest>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadsPullRequest {
    pub head_ref_oid: Option<String>,
    pub review_threads: ReviewThreadConnection,
    pub reviews: ReviewConnection,
    #[serde(default)]
    pub submitted_reviews: TimelineConnection,
    #[serde(default)]
    pub comments: TimelineConnection,
}

/// Submitted reviews and pull request comments, which have no diff anchor.
#[derive(Debug, Default, Deserialize)]
pub struct TimelineConnection {
    pub nodes: Vec<Option<TimelineNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineNode {
    pub id: String,
    pub body: String,
    pub state: Option<String>,
    #[serde(alias = "submittedAt")]
    pub created_at: Option<DateTime<Utc>>,
    pub author: Option<CommentAuthor>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadConnection {
    pub page_info: PageInfo,
    pub nodes: Vec<Option<ReviewThreadNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewConnection {
    pub nodes: Vec<Option<PendingReviewNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReviewNode {
    pub id: String,
    pub database_id: Option<u64>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct PageInfo {
    pub has_next_page: bool,
    pub end_cursor: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewThreadNode {
    pub id: String,
    pub is_resolved: bool,
    pub is_outdated: bool,
    pub path: Option<String>,
    pub line: Option<i64>,
    pub start_line: Option<i64>,
    pub diff_side: Option<String>,
    #[allow(dead_code)]
    pub start_diff_side: Option<String>,
    pub subject_type: Option<String>,
    pub comments: ReviewCommentConnection,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCommentConnection {
    pub nodes: Vec<Option<ReviewCommentNode>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReviewCommentNode {
    pub id: String,
    pub database_id: Option<u64>,
    pub body: String,
    pub state: Option<String>,
    pub created_at: Option<DateTime<Utc>>,
    pub author: Option<CommentAuthor>,
}

#[derive(Debug, Deserialize)]
pub struct CommentAuthor {
    pub login: Option<String>,
}

pub fn map_pull_request_threads(
    id: &PullRequestId,
    pull_request: &ReviewThreadsPullRequest,
) -> PullRequestThreads {
    let pending_review = pull_request
        .reviews
        .nodes
        .iter()
        .filter_map(|node| node.as_ref())
        .next()
        .map(|review| PendingReview {
            pull_request_id: id.clone(),
            provider_review_id: review
                .database_id
                .map(|n| n.to_string())
                .or_else(|| Some(review.id.clone())),
            summary_body: None,
        });

    let threads = pull_request
        .review_threads
        .nodes
        .iter()
        .filter_map(|node| node.as_ref())
        .map(map_review_thread);
    let timeline = |nodes: &[Option<TimelineNode>], kind| {
        let nodes = nodes.iter().flatten();
        let threads = nodes.filter_map(|node| map_timeline_node(node, kind));
        threads.collect::<Vec<_>>()
    };
    let reviews = timeline(&pull_request.submitted_reviews.nodes, CommentKind::Review);
    let comments = timeline(&pull_request.comments.nodes, CommentKind::Timeline);

    let mut threads: Vec<Thread> = threads.chain(reviews).chain(comments).collect();
    // Oldest first, like the page on GitHub. The sort is stable.
    threads.sort_by_key(|thread| thread.comments.first().and_then(|c| c.created_at));

    PullRequestThreads {
        threads,
        pending_review,
    }
}

fn map_timeline_node(node: &TimelineNode, kind: CommentKind) -> Option<Thread> {
    let verdict = match node.state.as_deref() {
        Some("APPROVED") => Some(ReviewVerdict::Approved),
        Some("CHANGES_REQUESTED") => Some(ReviewVerdict::ChangesRequested),
        _ => None,
    };
    let body = node.body.trim();
    if verdict.is_none() && body.is_empty() {
        // A review that only carries diff comments has nothing to add here.
        return None;
    }
    Some(Thread {
        verdict,
        id: ThreadId::new(node.id.clone()),
        anchor: None,
        status: ThreadStatus::Open,
        comments: vec![ReviewComment {
            id: ReviewCommentId::new(node.id.clone()),
            author_login: login_or_ghost(node.author.as_ref()),
            body: body.to_string(),
            is_pending: false,
            suggestion: None,
            created_at: node.created_at,
            kind: Some(kind),
        }],
    })
}

fn login_or_ghost(author: Option<&CommentAuthor>) -> String {
    author
        .and_then(|author| author.login.clone())
        .unwrap_or_else(|| "ghost".into())
}

fn map_review_thread(node: &ReviewThreadNode) -> Thread {
    let status = if node.is_resolved {
        ThreadStatus::Resolved
    } else if node.is_outdated {
        ThreadStatus::Outdated
    } else {
        ThreadStatus::Open
    };

    let anchor = map_thread_anchor(node);

    let comments = node
        .comments
        .nodes
        .iter()
        .filter_map(|c| c.as_ref())
        .map(map_review_comment)
        .collect();

    Thread {
        verdict: None,
        id: ThreadId::new(node.id.clone()),
        anchor,
        status,
        comments,
    }
}

fn map_thread_anchor(node: &ReviewThreadNode) -> Option<DiffAnchor> {
    let path = node.path.clone()?;
    if node.subject_type.as_deref() == Some("FILE") {
        return Some(DiffAnchor {
            path,
            side: map_diff_side(node.diff_side.as_deref()),
            start_line: node.start_line.unwrap_or(0).max(0) as u32,
            end_line: node.line.unwrap_or(0).max(0) as u32,
        });
    }
    let line = node.line.unwrap_or(0).max(0) as u32;
    let start = node.start_line.unwrap_or(line as i64).max(0) as u32;
    Some(DiffAnchor {
        path,
        side: map_diff_side(node.diff_side.as_deref()),
        start_line: start.min(line),
        end_line: line.max(start),
    })
}

fn map_review_comment(node: &ReviewCommentNode) -> ReviewComment {
    let is_pending = node.state.as_deref() == Some("PENDING");
    let author_login = login_or_ghost(node.author.as_ref());
    let suggestion = suggestion_from_body(&node.body);
    let id = node
        .database_id
        .map(|n| n.to_string())
        .unwrap_or_else(|| node.id.clone());
    ReviewComment {
        id: ReviewCommentId::new(id),
        author_login,
        body: node.body.clone(),
        is_pending,
        suggestion,
        created_at: node.created_at,
        kind: Some(CommentKind::Diff),
    }
}

fn map_diff_side(raw: Option<&str>) -> DiffLineSide {
    match raw {
        Some("LEFT") => DiffLineSide::Left,
        _ => DiffLineSide::Right,
    }
}

pub fn review_submit_event_to_rest(event: ReviewSubmitEvent) -> &'static str {
    match event {
        ReviewSubmitEvent::Approve => "APPROVE",
        ReviewSubmitEvent::RequestChanges => "REQUEST_CHANGES",
        ReviewSubmitEvent::Comment => "COMMENT",
    }
}

fn diff_side_to_graphql(side: DiffLineSide) -> &'static str {
    match side {
        DiffLineSide::Left => "LEFT",
        DiffLineSide::Right => "RIGHT",
    }
}

/// `AddPullRequestReviewThreadInput` for a new diff comment.
pub fn review_thread_input(review_id: &str, comment: &PendingDiffReviewComment) -> Value {
    let anchor = &comment.anchor;
    let side = diff_side_to_graphql(anchor.side);
    let mut input = json!({
        "pullRequestReviewId": review_id,
        "body": comment.body,
        "path": anchor.path,
        "line": anchor.end_line,
        "side": side,
    });
    if anchor.start_line != anchor.end_line {
        input["startLine"] = json!(anchor.start_line);
        input["startSide"] = json!(side);
    }
    input
}

#[derive(Debug, Deserialize)]
pub struct PendingReviewData {
    repository: Option<PendingReviewRepository>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct PendingReviewRepository {
    pull_request: Option<PendingReviewPullRequest>,
}

#[derive(Debug, Deserialize)]
struct PendingReviewPullRequest {
    id: String,
    reviews: PendingReviewRefs,
}

#[derive(Debug, Deserialize)]
struct PendingReviewRefs {
    nodes: Vec<Option<PendingReviewRef>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PendingReviewRef {
    pub id: String,
    pub database_id: Option<u64>,
    comments: DraftRefs,
}

#[derive(Debug, Deserialize)]
struct DraftRefs {
    nodes: Vec<Option<DraftRef>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct DraftRef {
    id: String,
    database_id: Option<u64>,
}

impl PendingReviewData {
    /// Pull request node id, and the viewer's Pending review if there is one.
    pub fn into_review(self) -> Option<(String, Option<PendingReviewRef>)> {
        let pull_request = self.repository?.pull_request?;
        let review = pull_request.reviews.nodes.into_iter().flatten().next();
        Some((pull_request.id, review))
    }
}

impl PendingReviewRef {
    /// Node id of the draft shown as `comment_id`, see [`map_review_comment`].
    pub fn comment_node_id(&self, comment_id: &str) -> Option<String> {
        self.comments
            .nodes
            .iter()
            .flatten()
            .find(|draft| {
                draft.id == comment_id
                    || draft
                        .database_id
                        .is_some_and(|id| id.to_string() == comment_id)
            })
            .map(|draft| draft.id.clone())
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddPendingReviewData {
    add_pull_request_review: Option<AddPendingReviewPayload>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddPendingReviewPayload {
    pull_request_review: Option<PendingReviewNode>,
}

impl AddPendingReviewData {
    pub fn review_id(self) -> Option<String> {
        Some(self.add_pull_request_review?.pull_request_review?.id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use reviewdesk_core::PullRequestId;

    fn pr_id() -> PullRequestId {
        PullRequestId::new("acme/widgets#42").expect("id")
    }

    #[test]
    fn maps_review_thread_with_pending_comment_and_suggestion() {
        let json = include_str!("../testdata/review_threads_page.json");
        let data: ReviewThreadsData = serde_json::from_str(json).expect("decode");
        let pull_request = data.repository.unwrap().pull_request.unwrap();
        let snapshot = map_pull_request_threads(&pr_id(), &pull_request);

        assert_eq!(snapshot.threads.len(), 1);
        let thread = &snapshot.threads[0];
        assert_eq!(thread.status, ThreadStatus::Open);
        assert_eq!(thread.comments.len(), 2);
        assert!(thread.comments[1].is_pending);
        assert_eq!(thread.comments[0].suggestion.as_deref(), Some("let x = 1;"));
        assert!(snapshot.pending_review.is_some());
        assert_eq!(
            snapshot.pending_review.as_ref().unwrap().provider_review_id,
            Some("991".into())
        );
    }

    #[test]
    fn timeline_comments_and_review_summaries_become_unanchored_threads() {
        let page = json!({ "repository": { "pullRequest": {
            "headRefOid": "abc",
            "reviews": { "nodes": [] },
            "reviewThreads": {
                "pageInfo": { "hasNextPage": false, "endCursor": null },
                "nodes": []
            },
            "submittedReviews": { "nodes": [
                { "id": "R2", "databaseId": 2, "body": "", "state": "APPROVED",
                  "submittedAt": "2026-01-03T00:00:00Z", "author": { "login": "bob" } },
                { "id": "R1", "databaseId": 1, "body": "", "state": "COMMENTED",
                  "submittedAt": "2026-01-01T00:00:00Z", "author": { "login": "bob" } }
            ] },
            "comments": { "nodes": [
                { "id": "C1", "databaseId": 3, "body": "Hello",
                  "createdAt": "2026-01-02T00:00:00Z", "author": null }
            ] }
        } } });
        let data: ReviewThreadsData = serde_json::from_value(page).expect("decode");
        let pull_request = data.repository.unwrap().pull_request.unwrap();
        let threads = map_pull_request_threads(&pr_id(), &pull_request).threads;

        let shown: Vec<_> = threads
            .iter()
            .map(|thread| {
                assert!(thread.anchor.is_none());
                let comment = &thread.comments[0];
                (comment.author_login.as_str(), comment.body.as_str())
            })
            .collect();
        assert_eq!(shown, [("ghost", "Hello"), ("bob", "")]);
    }

    #[test]
    fn review_thread_input_sends_a_start_only_for_ranges() {
        let comment = |start_line| PendingDiffReviewComment {
            reply_to_thread: None,
            anchor: DiffAnchor {
                path: "a.rs".into(),
                side: DiffLineSide::Left,
                start_line,
                end_line: 9,
            },
            body: "b".into(),
        };
        let single = review_thread_input("PRR_1", &comment(9));
        assert_eq!(single["pullRequestReviewId"], "PRR_1");
        assert_eq!(single["line"], 9);
        assert_eq!(single["side"], "LEFT");
        assert!(single.get("startLine").is_none());
        let range = review_thread_input("PRR_1", &comment(4));
        assert_eq!(range["startLine"], 4);
        assert_eq!(range["startSide"], "LEFT");
    }

    #[test]
    fn draft_node_id_resolves_from_the_shown_comment_id() {
        let data: PendingReviewData = serde_json::from_value(json!({ "repository": {
            "pullRequest": { "id": "PR_1", "reviews": { "nodes": [{
                "id": "PRR_1", "databaseId": 991,
                "comments": { "nodes": [{ "id": "PRRC_2", "databaseId": 1002 }] }
            }] } }
        } }))
        .expect("decode");
        let (pull_request_id, review) = data.into_review().expect("pull request");
        let review = review.expect("pending review");
        assert_eq!(pull_request_id, "PR_1");
        assert_eq!(review.comment_node_id("1002").as_deref(), Some("PRRC_2"));
        assert_eq!(review.comment_node_id("7"), None);
    }
}
