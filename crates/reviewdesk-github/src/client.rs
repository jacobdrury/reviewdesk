use std::time::Duration;

use async_trait::async_trait;
use reqwest::header::HeaderMap;
use reqwest::{Client, StatusCode, Url};
use reviewdesk_core::{
    CommentKind, Credentials, MergeMethod, NotificationListOptions, NotificationPage,
    NotificationThreadId, Patch, PendingDiffReviewComment, PipelinesSnapshot, Provider,
    ProviderError, PullRequestDetail, PullRequestId, PullRequestLabel, PullRequestListItem,
    PullRequestListOptions, PullRequestThreads, RerunTarget, ReviewCommentId, ReviewSubmitEvent,
    ThreadId, ThreadStatus, TimelineConversationComment, codeowners_breakdown, parse_codeowners,
};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::json;

use crate::error_map::from_status;
use crate::id::parse_pull_request_id;
use crate::map::{
    GraphQlResponse, PullRequestData, PullRequestNodeIdData, SearchData, ViewerData,
    map_pull_request_detail, map_pull_request_list_item, merge_method_to_graphql,
    merge_method_to_rest,
};
use crate::notification::{NotificationThreadPayload, map_notification_thread};
use crate::pipelines_map::{PipelinesData, map_pipelines};
use crate::query::pull_request_search_queries;
use crate::threads_map::{
    AddPendingReviewData, PendingReviewData, PendingReviewRef, ReviewConnection,
    ReviewThreadConnection, ReviewThreadNode, ReviewThreadsData, ReviewThreadsPullRequest,
    map_pull_request_threads, review_submit_event_to_rest, review_thread_input,
};

const GRAPHQL_URL: &str = "https://api.github.com/graphql";
const API_BASE: &str = "https://api.github.com";
const USER_AGENT: &str = "reviewdesk";
const REST_ACCEPT: &str = "application/vnd.github+json";

const VIEWER_QUERY: &str = r#"
query Viewer {
  viewer { login }
}
"#;

const PULL_REQUEST_SEARCH_QUERY: &str = r#"
query PullRequestSearch($q: String!) {
  search(query: $q, type: ISSUE, first: 50) {
    nodes {
      ... on PullRequest {
        number
        title
        url
        updatedAt
        isDraft
        author { login avatarUrl }
        repository {
          nameWithOwner
          owner { login }
          name
        }
        labels(first: 20) { nodes { name color } }
        reviewDecision
        viewerLatestReview { state }
        mergeable
        additions
        deletions
        statusCheckRollup { state }
        pendingReviews: reviews(states: [PENDING], first: 1) {
          nodes { comments { totalCount } }
        }
      }
    }
  }
}
"#;

const PULL_REQUEST_PIPELINES_QUERY: &str = r#"
query PullRequestPipelines($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      statusCheckRollup {
        contexts(first: 100) {
          nodes {
            __typename
            ... on CheckRun {
              databaseId
              name
              status
              conclusion
              detailsUrl
              startedAt
              completedAt
              title
              isRequired(pullRequestNumber: $number)
              checkSuite {
                id
                app { name }
                workflowRun {
                  databaseId
                  runNumber
                  createdAt
                  workflow { name }
                }
              }
            }
            ... on StatusContext {
              id
              context
              state
              targetUrl
              createdAt
              isRequired(pullRequestNumber: $number)
            }
          }
        }
      }
    }
  }
}
"#;

const PULL_REQUEST_QUERY: &str = r#"
query PullRequest($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    autoMergeAllowed
    pullRequest(number: $number) {
      number
      title
      url
      updatedAt
      createdAt
      isDraft
      body
      author { login avatarUrl }
      repository {
        nameWithOwner
        owner { login }
        name
      }
      labels(first: 20) { nodes { name color } }
      reviewDecision
      viewerLatestReview { state }
      reviewRequests(first: 20) {
        nodes {
          requestedReviewer {
            ... on User { login avatarUrl }
          }
        }
      }
      latestReviews(first: 30) {
        nodes { state author { login avatarUrl } }
      }
      headRefName
      baseRefName
      mergeable
      state
      autoMergeRequest { enabledAt mergeMethod }
      assignees(first: 20) {
        nodes { login avatarUrl }
      }
    }
  }
}
"#;

const PULL_REQUEST_NODE_ID_QUERY: &str = r#"
query PullRequestNodeId($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) { id }
  }
}
"#;

const ENABLE_AUTO_MERGE_MUTATION: &str = r#"
mutation EnablePullRequestAutoMerge($input: EnablePullRequestAutoMergeInput!) {
  enablePullRequestAutoMerge(input: $input) {
    clientMutationId
  }
}
"#;

const DISABLE_AUTO_MERGE_MUTATION: &str = r#"
mutation DisablePullRequestAutoMerge($input: DisablePullRequestAutoMergeInput!) {
  disablePullRequestAutoMerge(input: $input) {
    clientMutationId
  }
}
"#;

const CODEOWNERS_PATHS: [&str; 3] = [".github/CODEOWNERS", "CODEOWNERS", "docs/CODEOWNERS"];

const PULL_REQUEST_REVIEW_THREADS_QUERY: &str = r#"
query PullRequestReviewThreads($owner: String!, $name: String!, $number: Int!, $after: String) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      headRefOid
      reviews(states: [PENDING], first: 5) {
        nodes { id databaseId }
      }
      submittedReviews: reviews(
        states: [APPROVED, CHANGES_REQUESTED, COMMENTED, DISMISSED]
        last: 100
      ) {
        nodes { id databaseId body state submittedAt author { login } }
      }
      comments(last: 100) {
        nodes { id databaseId body createdAt author { login } }
      }
      reviewThreads(first: 100, after: $after) {
        pageInfo { hasNextPage endCursor }
        nodes {
          id
          isResolved
          isOutdated
          path
          line
          startLine
          diffSide
          startDiffSide
          subjectType
          comments(first: 100) {
            nodes {
              id
              databaseId
              body
              state
              createdAt
              author { login }
            }
          }
        }
      }
    }
  }
}
"#;

const PENDING_REVIEW_QUERY: &str = r#"
query PendingReview($owner: String!, $name: String!, $number: Int!) {
  repository(owner: $owner, name: $name) {
    pullRequest(number: $number) {
      id
      reviews(states: [PENDING], first: 1) {
        nodes {
          id
          databaseId
          comments(first: 100) { nodes { id databaseId } }
        }
      }
    }
  }
}
"#;

/// Leaving `event` out creates the review in the PENDING state.
const ADD_PENDING_REVIEW_MUTATION: &str = r#"
mutation AddPendingReview($input: AddPullRequestReviewInput!) {
  addPullRequestReview(input: $input) {
    pullRequestReview { id databaseId }
  }
}
"#;

const ADD_REVIEW_THREAD_MUTATION: &str = r#"
mutation AddReviewThread($input: AddPullRequestReviewThreadInput!) {
  addPullRequestReviewThread(input: $input) { thread { id } }
}
"#;

const ADD_REVIEW_REPLY_MUTATION: &str = r#"
mutation AddReviewReply($input: AddPullRequestReviewThreadReplyInput!) {
  addPullRequestReviewThreadReply(input: $input) { comment { id } }
}
"#;

const UPDATE_REVIEW_COMMENT_MUTATION: &str = r#"
mutation UpdateReviewComment($input: UpdatePullRequestReviewCommentInput!) {
  updatePullRequestReviewComment(input: $input) { pullRequestReviewComment { id } }
}
"#;

const DELETE_REVIEW_COMMENT_MUTATION: &str = r#"
mutation DeleteReviewComment($input: DeletePullRequestReviewCommentInput!) {
  deletePullRequestReviewComment(input: $input) { clientMutationId }
}
"#;

const UPDATE_ISSUE_COMMENT_MUTATION: &str = r#"
mutation UpdateIssueComment($input: UpdateIssueCommentInput!) {
  updateIssueComment(input: $input) { issueComment { id } }
}
"#;

const DELETE_ISSUE_COMMENT_MUTATION: &str = r#"
mutation DeleteIssueComment($input: DeleteIssueCommentInput!) {
  deleteIssueComment(input: $input) { clientMutationId }
}
"#;

const UPDATE_REVIEW_MUTATION: &str = r#"
mutation UpdateReview($input: UpdatePullRequestReviewInput!) {
  updatePullRequestReview(input: $input) { pullRequestReview { id } }
}
"#;

const CONVERT_TO_DRAFT_MUTATION: &str = r#"
mutation ConvertToDraft($input: ConvertPullRequestToDraftInput!) {
  convertPullRequestToDraft(input: $input) { pullRequest { id } }
}
"#;

const MARK_READY_MUTATION: &str = r#"
mutation MarkReady($input: MarkPullRequestReadyForReviewInput!) {
  markPullRequestReadyForReview(input: $input) { pullRequest { id } }
}
"#;

const RESOLVE_REVIEW_THREAD: &str = r#"
mutation ResolveReviewThread($threadId: ID!) {
  resolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}
"#;

const UNRESOLVE_REVIEW_THREAD: &str = r#"
mutation UnresolveReviewThread($threadId: ID!) {
  unresolveReviewThread(input: { threadId: $threadId }) {
    thread { id isResolved }
  }
}
"#;

pub struct GitHubProvider {
    client: Client,
    credentials: Credentials,
}

impl GitHubProvider {
    async fn fetch_pull_request_node_id(
        &self,
        id: &PullRequestId,
    ) -> Result<String, ProviderError> {
        let (owner, name, number) = parse_pull_request_id(id)?;
        let data: PullRequestNodeIdData = self
            .graphql(
                PULL_REQUEST_NODE_ID_QUERY,
                json!({
                    "owner": owner,
                    "name": name,
                    "number": number as i64,
                }),
            )
            .await?;
        data.repository
            .and_then(|r| r.pull_request)
            .and_then(|pr| pr.id)
            .ok_or(ProviderError::NotFound)
    }

    pub fn new(credentials: Credentials) -> Result<Self, ProviderError> {
        let client = Client::builder()
            .user_agent(USER_AGENT)
            .build()
            .map_err(|e| ProviderError::other(e.to_string()))?;
        Ok(Self {
            client,
            credentials,
        })
    }

    async fn graphql<T: serde::de::DeserializeOwned>(
        &self,
        query: &str,
        variables: serde_json::Value,
    ) -> Result<T, ProviderError> {
        let response = self
            .client
            .post(GRAPHQL_URL)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "query": query, "variables": variables }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        if !status.is_success() {
            return Err(from_status(status.as_u16(), &body));
        }

        let parsed: GraphQlResponse<T> = serde_json::from_str(&body)
            .map_err(|e| ProviderError::other(format!("graphql decode: {e}")))?;

        if let Some(errors) = parsed.errors {
            let message = errors
                .into_iter()
                .map(|e| e.message)
                .collect::<Vec<_>>()
                .join("; ");
            let lower = message.to_lowercase();
            if lower.contains("bad credentials")
                || lower.contains("requires authentication")
                || lower.contains("unauthorized")
            {
                return Err(ProviderError::Auth);
            }
            if lower.contains("rate limit") {
                return Err(ProviderError::RateLimit);
            }
            if lower.contains("could not resolve") || lower.contains("not found") {
                return Err(ProviderError::NotFound);
            }
            return Err(ProviderError::other(message));
        }

        parsed
            .data
            .ok_or_else(|| ProviderError::other("graphql response missing data"))
    }

    async fn load_review_threads(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError> {
        let (owner, name, number) = parse_pull_request_id(id)?;
        let mut after: Option<String> = None;
        let mut head_ref_oid = None;
        let mut pending_nodes = Vec::new();
        let mut submitted_reviews = None;
        let mut timeline_comments = None;
        let mut all_thread_nodes: Vec<ReviewThreadNode> = Vec::new();

        loop {
            let data: ReviewThreadsData = self
                .graphql(
                    PULL_REQUEST_REVIEW_THREADS_QUERY,
                    json!({
                        "owner": owner,
                        "name": name,
                        "number": number as i64,
                        "after": after,
                    }),
                )
                .await?;
            let pull_request = data
                .repository
                .and_then(|repository| repository.pull_request)
                .ok_or(ProviderError::NotFound)?;

            if head_ref_oid.is_none() {
                head_ref_oid = pull_request.head_ref_oid.clone();
            }
            if pending_nodes.is_empty() {
                pending_nodes = pull_request.reviews.nodes;
            }
            // Both are the same on every page of review threads.
            submitted_reviews.get_or_insert(pull_request.submitted_reviews);
            timeline_comments.get_or_insert(pull_request.comments);
            for thread in pull_request.review_threads.nodes.into_iter().flatten() {
                all_thread_nodes.push(thread);
            }
            if !pull_request.review_threads.page_info.has_next_page {
                break;
            }
            after = pull_request.review_threads.page_info.end_cursor;
        }

        let merged = ReviewThreadsPullRequest {
            head_ref_oid,
            review_threads: ReviewThreadConnection {
                page_info: crate::threads_map::PageInfo {
                    has_next_page: false,
                    end_cursor: None,
                },
                nodes: all_thread_nodes.into_iter().map(Some).collect(),
            },
            reviews: ReviewConnection {
                nodes: pending_nodes,
            },
            submitted_reviews: submitted_reviews.unwrap_or_default(),
            comments: timeline_comments.unwrap_or_default(),
        };
        Ok(map_pull_request_threads(id, &merged))
    }

    /// The viewer's Pending review, and the node id of the pull request.
    async fn pending_review(
        &self,
        id: &PullRequestId,
    ) -> Result<(String, Option<PendingReviewRef>), ProviderError> {
        let (owner, name, number) = parse_pull_request_id(id)?;
        let data: PendingReviewData = self
            .graphql(
                PENDING_REVIEW_QUERY,
                json!({ "owner": owner, "name": name, "number": number as i64 }),
            )
            .await?;
        data.into_review().ok_or(ProviderError::NotFound)
    }

    async fn ensure_pending_review_id(&self, id: &PullRequestId) -> Result<String, ProviderError> {
        let (pull_request_id, review) = self.pending_review(id).await?;
        if let Some(review) = review {
            return Ok(review.id);
        }
        let data: AddPendingReviewData = self
            .graphql(
                ADD_PENDING_REVIEW_MUTATION,
                json!({ "input": { "pullRequestId": pull_request_id } }),
            )
            .await?;
        data.review_id()
            .ok_or_else(|| ProviderError::other("GitHub did not return the new pending review"))
    }

    /// GraphQL node id of a draft on the viewer's Pending review.
    async fn draft_node_id(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
    ) -> Result<String, ProviderError> {
        let (_, review) = self.pending_review(id).await?;
        review
            .and_then(|review| review.comment_node_id(comment_id.as_str()))
            .ok_or_else(|| ProviderError::other("this draft is no longer on your pending review"))
    }

    async fn mutate(&self, query: &str, input: serde_json::Value) -> Result<(), ProviderError> {
        self.graphql::<serde_json::Value>(query, json!({ "input": input }))
            .await
            .map(|_| ())
    }
}

#[async_trait]
impl Provider for GitHubProvider {
    async fn current_user(&self) -> Result<String, ProviderError> {
        let data: ViewerData = self.graphql(VIEWER_QUERY, json!({})).await?;
        Ok(data.viewer.login)
    }

    async fn list_pull_requests(
        &self,
        options: &PullRequestListOptions,
    ) -> Result<Vec<PullRequestListItem>, ProviderError> {
        let mut items = Vec::new();
        let mut seen = std::collections::HashSet::new();
        for (ix, q) in pull_request_search_queries(options).into_iter().enumerate() {
            let data: SearchData = self
                .graphql(PULL_REQUEST_SEARCH_QUERY, json!({ "q": q }))
                .await?;
            for node in data.search.nodes.into_iter().flatten() {
                let mut item = map_pull_request_list_item(&node)?;
                item.facts.awaits_viewer = ix == 0;
                if seen.insert(item.id.clone()) {
                    items.push(item);
                }
            }
        }
        Ok(items)
    }

    async fn fetch_patch(&self, id: &PullRequestId) -> Result<Patch, ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}");

        let response = self
            .client
            .get(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", "application/vnd.github.diff")
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        match status {
            StatusCode::OK => Ok(Patch::new(body)),
            other => Err(from_status(other.as_u16(), &body)),
        }
    }

    async fn fetch_pull_request(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestDetail, ProviderError> {
        let (owner, name, number) = parse_pull_request_id(id)?;
        let data: PullRequestData = self
            .graphql(
                PULL_REQUEST_QUERY,
                json!({
                    "owner": owner,
                    "name": name,
                    "number": number as i64,
                }),
            )
            .await?;

        let repository = data.repository.ok_or(ProviderError::NotFound)?;
        let allow_auto_merge = repository.auto_merge_allowed.unwrap_or(false);
        let node = repository.pull_request.ok_or(ProviderError::NotFound)?;
        let mut detail = map_pull_request_detail(&node, allow_auto_merge)?;
        enrich_codeowners(self, &mut detail).await;
        Ok(detail)
    }

    async fn repository_labels(
        &self,
        id: &PullRequestId,
    ) -> Result<Vec<PullRequestLabel>, ProviderError> {
        fetch_every_page(self, id, "labels").await
    }

    async fn file_text(&self, id: &PullRequestId, path: &str) -> Result<String, ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        fetch_raw(
            self,
            &owner,
            &repo,
            path,
            &format!("refs/pull/{number}/head"),
        )
        .await
    }

    async fn repository_branches(&self, id: &PullRequestId) -> Result<Vec<String>, ProviderError> {
        #[derive(Deserialize)]
        struct Branch {
            name: String,
        }
        let branches: Vec<Branch> = fetch_every_page(self, id, "branches").await?;
        Ok(branches.into_iter().map(|branch| branch.name).collect())
    }

    async fn set_pull_request_labels(
        &self,
        id: &PullRequestId,
        labels: &[String],
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/issues/{number}/labels");
        let response = self
            .client
            .put(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "labels": labels }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn set_pull_request_assignees(
        &self,
        id: &PullRequestId,
        assignees: &[String],
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/issues/{number}/assignees");
        let response = self
            .client
            .post(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "assignees": assignees }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn request_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/requested_reviewers");
        let response = self
            .client
            .post(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "reviewers": [login] }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn remove_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/requested_reviewers");
        let response = self
            .client
            .delete(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "reviewers": [login] }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn rerequest_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        self.remove_pull_request_reviewer(id, login).await?;
        self.request_pull_request_reviewer(id, login).await
    }

    async fn set_pull_request_draft(
        &self,
        id: &PullRequestId,
        is_draft: bool,
    ) -> Result<(), ProviderError> {
        // The REST endpoint for a pull request ignores `draft`.
        let (node_id, _) = self.pending_review(id).await?;
        let mutation = if is_draft {
            CONVERT_TO_DRAFT_MUTATION
        } else {
            MARK_READY_MUTATION
        };
        self.mutate(mutation, json!({ "pullRequestId": node_id }))
            .await
    }

    async fn set_pull_request_body(
        &self,
        id: &PullRequestId,
        before: &str,
        after: &str,
    ) -> Result<(), ProviderError> {
        #[derive(Deserialize)]
        struct Current {
            body: Option<String>,
        }
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}");
        let response = self
            .client
            .get(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        if !status.is_success() {
            return Err(from_status(status.as_u16(), &text));
        }
        let current: Current = serde_json::from_str(&text)
            .map_err(|e| ProviderError::other(format!("pull request decode: {e}")))?;
        if current.body.unwrap_or_default() != before {
            return Err(ProviderError::other(
                "somebody changed the description since you opened it",
            ));
        }
        let response = self
            .client
            .patch(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "body": after }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn set_pull_request_base(
        &self,
        id: &PullRequestId,
        base_ref: &str,
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}");
        let response = self
            .client
            .patch(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "base": base_ref }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn fetch_pipelines(
        &self,
        id: &PullRequestId,
    ) -> Result<PipelinesSnapshot, ProviderError> {
        let (owner, name, number) = parse_pull_request_id(id)?;
        let data: PipelinesData = self
            .graphql(
                PULL_REQUEST_PIPELINES_QUERY,
                json!({
                    "owner": owner,
                    "name": name,
                    "number": number as i64,
                }),
            )
            .await?;
        map_pipelines(data, number)
    }

    async fn rerun_check(
        &self,
        id: &PullRequestId,
        target: &RerunTarget,
    ) -> Result<(), ProviderError> {
        let (owner, repo, _number) = parse_pull_request_id(id)?;
        let url = match target {
            RerunTarget::WorkflowRun { run_id } => {
                format!("{API_BASE}/repos/{owner}/{repo}/actions/runs/{run_id}/rerun")
            }
            RerunTarget::WorkflowJob { job_id } => {
                format!("{API_BASE}/repos/{owner}/{repo}/actions/jobs/{job_id}/rerun")
            }
        };

        let response = self
            .client
            .post(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        ensure_success(response).await
    }

    async fn merge_pull_request(
        &self,
        id: &PullRequestId,
        method: MergeMethod,
    ) -> Result<(), ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/merge");
        let response = self
            .client
            .put(&url)
            .bearer_auth(self.credentials.token())
            .json(&json!({ "merge_method": merge_method_to_rest(method) }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        map_write_response(response).await
    }

    async fn set_pull_request_auto_merge(
        &self,
        id: &PullRequestId,
        enabled: bool,
        method: MergeMethod,
    ) -> Result<(), ProviderError> {
        let node_id = self.fetch_pull_request_node_id(id).await?;
        if enabled {
            let _: serde_json::Value = self
                .graphql(
                    ENABLE_AUTO_MERGE_MUTATION,
                    json!({
                        "input": {
                            "pullRequestId": node_id,
                            "mergeMethod": merge_method_to_graphql(method),
                        }
                    }),
                )
                .await?;
        } else {
            let _: serde_json::Value = self
                .graphql(
                    DISABLE_AUTO_MERGE_MUTATION,
                    json!({ "input": { "pullRequestId": node_id } }),
                )
                .await?;
        }
        Ok(())
    }

    async fn list_notifications(
        &self,
        options: &NotificationListOptions,
    ) -> Result<NotificationPage, ProviderError> {
        let url = format!("{API_BASE}/notifications?all={}", options.all);
        let mut request = self
            .client
            .get(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT);
        if let Some(since) = &options.if_modified_since {
            request = request.header("If-Modified-Since", since);
        }

        let response = request
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        let status = response.status();
        let poll_interval = poll_interval_from_headers(response.headers());
        let last_modified = last_modified_from_headers(response.headers());

        if status == StatusCode::NOT_MODIFIED {
            return Ok(NotificationPage {
                threads: Vec::new(),
                poll_interval,
                last_modified,
                not_modified: true,
            });
        }

        let body = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;

        if !status.is_success() {
            return Err(from_status(status.as_u16(), &body));
        }

        let payloads: Vec<NotificationThreadPayload> = serde_json::from_str(&body)
            .map_err(|e| ProviderError::other(format!("notifications decode: {e}")))?;
        let threads = payloads
            .iter()
            .filter_map(map_notification_thread)
            .collect();

        Ok(NotificationPage {
            threads,
            poll_interval,
            last_modified,
            not_modified: false,
        })
    }

    async fn mark_notification_read(&self, id: &NotificationThreadId) -> Result<(), ProviderError> {
        let url = format!("{API_BASE}/notifications/threads/{}", id.as_str());
        let response = self
            .client
            .patch(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        ensure_success(response).await
    }

    async fn mark_notification_done(&self, id: &NotificationThreadId) -> Result<(), ProviderError> {
        let url = format!("{API_BASE}/notifications/threads/{}", id.as_str());
        let response = self
            .client
            .delete(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        ensure_success(response).await
    }

    async fn fetch_pull_request_threads(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.load_review_threads(id).await
    }

    async fn add_pending_diff_review_comment(
        &self,
        id: &PullRequestId,
        comment: PendingDiffReviewComment,
    ) -> Result<PullRequestThreads, ProviderError> {
        let review_id = self.ensure_pending_review_id(id).await?;
        // The REST comment endpoints publish at once. Only these mutations can
        // attach a comment to a Pending review.
        if let Some(thread_id) = &comment.reply_to_thread {
            self.mutate(
                ADD_REVIEW_REPLY_MUTATION,
                json!({
                    "pullRequestReviewId": review_id,
                    "pullRequestReviewThreadId": thread_id.as_str(),
                    "body": comment.body,
                }),
            )
            .await?;
        } else {
            self.mutate(
                ADD_REVIEW_THREAD_MUTATION,
                review_thread_input(&review_id, &comment),
            )
            .await?;
        }
        self.load_review_threads(id).await
    }

    async fn update_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        let node_id = self.draft_node_id(id, comment_id).await?;
        self.mutate(
            UPDATE_REVIEW_COMMENT_MUTATION,
            json!({ "pullRequestReviewCommentId": node_id, "body": body }),
        )
        .await?;
        self.load_review_threads(id).await
    }

    async fn delete_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
    ) -> Result<PullRequestThreads, ProviderError> {
        let node_id = self.draft_node_id(id, comment_id).await?;
        self.mutate(DELETE_REVIEW_COMMENT_MUTATION, json!({ "id": node_id }))
            .await?;
        self.load_review_threads(id).await
    }

    async fn update_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        kind: CommentKind,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        let comment = comment_id.as_str();
        match kind {
            CommentKind::Diff => {
                let request = self.client.patch(diff_comment_url(id, comment)?);
                let response = request
                    .bearer_auth(self.credentials.token())
                    .header("Accept", REST_ACCEPT)
                    .json(&json!({ "body": body }))
                    .send()
                    .await
                    .map_err(|e| ProviderError::other(e.to_string()))?;
                ensure_success(response).await?;
            }
            CommentKind::Timeline => {
                let input = json!({ "id": comment, "body": body });
                self.mutate(UPDATE_ISSUE_COMMENT_MUTATION, input).await?;
            }
            CommentKind::Review => {
                let input = json!({ "pullRequestReviewId": comment, "body": body });
                self.mutate(UPDATE_REVIEW_MUTATION, input).await?;
            }
        }
        self.load_review_threads(id).await
    }

    async fn delete_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        kind: CommentKind,
    ) -> Result<PullRequestThreads, ProviderError> {
        let comment = comment_id.as_str();
        match kind {
            CommentKind::Diff => {
                let request = self.client.delete(diff_comment_url(id, comment)?);
                let response = request
                    .bearer_auth(self.credentials.token())
                    .header("Accept", REST_ACCEPT)
                    .send()
                    .await
                    .map_err(|e| ProviderError::other(e.to_string()))?;
                ensure_success(response).await?;
            }
            CommentKind::Timeline => {
                self.mutate(DELETE_ISSUE_COMMENT_MUTATION, json!({ "id": comment }))
                    .await?;
            }
            CommentKind::Review => {
                return Err(ProviderError::other("GitHub keeps submitted reviews"));
            }
        }
        self.load_review_threads(id).await
    }

    async fn submit_pending_review(
        &self,
        id: &PullRequestId,
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    ) -> Result<PullRequestThreads, ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let (_, review) = self.pending_review(id).await?;
        let reviews = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/reviews");
        let url = match review.and_then(|review| review.database_id) {
            Some(review_id) => format!("{reviews}/{review_id}/events"),
            // No drafts: create the review already submitted.
            None => reviews,
        };
        let mut payload = json!({ "event": review_submit_event_to_rest(event) });
        if let Some(body) = summary_body {
            payload["body"] = json!(body);
        }
        let response = self
            .client
            .post(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .json(&payload)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        ensure_success(response).await?;
        self.load_review_threads(id).await
    }

    async fn discard_pending_review(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let (_, review) = self.pending_review(id).await?;
        let review_id = review
            .and_then(|review| review.database_id)
            .ok_or_else(|| ProviderError::other("no pending review to discard"))?;

        let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/reviews/{review_id}");
        let response = self
            .client
            .delete(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        ensure_success(response).await?;
        self.load_review_threads(id).await
    }

    async fn set_thread_status(
        &self,
        id: &PullRequestId,
        thread_id: &ThreadId,
        status: ThreadStatus,
    ) -> Result<PullRequestThreads, ProviderError> {
        let _ = id;
        let query = match status {
            ThreadStatus::Resolved => RESOLVE_REVIEW_THREAD,
            ThreadStatus::Open => UNRESOLVE_REVIEW_THREAD,
            ThreadStatus::Outdated => {
                return Err(ProviderError::other(
                    "outdated threads cannot be resolved via GitHub",
                ));
            }
        };
        self.graphql::<serde_json::Value>(query, json!({ "threadId": thread_id.as_str() }))
            .await?;
        self.load_review_threads(id).await
    }

    async fn publish_timeline_comment(
        &self,
        id: &PullRequestId,
        comment: TimelineConversationComment,
    ) -> Result<PullRequestThreads, ProviderError> {
        let (owner, repo, number) = parse_pull_request_id(id)?;
        let url = format!("{API_BASE}/repos/{owner}/{repo}/issues/{number}/comments");
        let response = self
            .client
            .post(&url)
            .bearer_auth(self.credentials.token())
            .header("Accept", REST_ACCEPT)
            .json(&json!({ "body": comment.body }))
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        if !status.is_success() {
            return Err(from_status(status.as_u16(), &body));
        }
        self.load_review_threads(id).await
    }
}

fn poll_interval_from_headers(headers: &HeaderMap) -> Option<Duration> {
    headers
        .get("x-poll-interval")
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.parse::<u64>().ok())
        .map(Duration::from_secs)
}

fn last_modified_from_headers(headers: &HeaderMap) -> Option<String> {
    headers
        .get("last-modified")
        .and_then(|value| value.to_str().ok())
        .map(|value| value.to_string())
}

fn diff_comment_url(id: &PullRequestId, comment: &str) -> Result<String, ProviderError> {
    let (owner, repo, _) = parse_pull_request_id(id)?;
    Ok(format!(
        "{API_BASE}/repos/{owner}/{repo}/pulls/comments/{comment}"
    ))
}

async fn ensure_success(response: reqwest::Response) -> Result<(), ProviderError> {
    let status = response.status();
    if status.is_success() {
        return Ok(());
    }
    let body = response.text().await.unwrap_or_default();
    Err(from_status(status.as_u16(), &body))
}

async fn map_write_response(response: reqwest::Response) -> Result<(), ProviderError> {
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    if status.is_success() {
        return Ok(());
    }
    Err(from_status(status.as_u16(), &body))
}

async fn enrich_codeowners(provider: &GitHubProvider, detail: &mut PullRequestDetail) {
    let Ok((owner, repo, number)) = parse_pull_request_id(&detail.id) else {
        return;
    };
    let paths = match fetch_changed_paths(provider, &owner, &repo, number).await {
        Ok(paths) => paths,
        Err(_) => return,
    };
    let source = match fetch_codeowners_source(provider, &owner, &repo, &detail.base_ref).await {
        Ok(source) => source,
        Err(_) => return,
    };
    let rules = parse_codeowners(&source);
    detail.codeowners_rules = codeowners_breakdown(&rules, &paths);
}

/// The `list` of the repository that `id` is in, such as its labels.
async fn fetch_every_page<T: DeserializeOwned>(
    provider: &GitHubProvider,
    id: &PullRequestId,
    list: &str,
) -> Result<Vec<T>, ProviderError> {
    const PER_PAGE: usize = 100;
    /// Far more than anyone picks from.
    const MAX_PAGES: usize = 10;
    let (owner, repo, _) = parse_pull_request_id(id)?;
    let mut items = Vec::new();
    for page in 1..=MAX_PAGES {
        let url = format!("{API_BASE}/repos/{owner}/{repo}/{list}?per_page={PER_PAGE}&page={page}");
        let response = provider
            .client
            .get(&url)
            .bearer_auth(provider.credentials.token())
            .header("Accept", REST_ACCEPT)
            .send()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        let status = response.status();
        let body = response
            .text()
            .await
            .map_err(|e| ProviderError::other(e.to_string()))?;
        if !status.is_success() {
            return Err(from_status(status.as_u16(), &body));
        }
        let found: Vec<T> = serde_json::from_str(&body)
            .map_err(|e| ProviderError::other(format!("{list} decode: {e}")))?;
        let count = found.len();
        items.extend(found);
        if count < PER_PAGE {
            break;
        }
    }
    Ok(items)
}

async fn fetch_changed_paths(
    provider: &GitHubProvider,
    owner: &str,
    repo: &str,
    number: u64,
) -> Result<Vec<String>, ProviderError> {
    let url = format!("{API_BASE}/repos/{owner}/{repo}/pulls/{number}/files?per_page=100");
    let response = provider
        .client
        .get(&url)
        .bearer_auth(provider.credentials.token())
        .send()
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    let status = response.status();
    let body = response
        .text()
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    if !status.is_success() {
        return Err(from_status(status.as_u16(), &body));
    }
    let files: Vec<PullFileRow> = serde_json::from_str(&body)
        .map_err(|e| ProviderError::other(format!("pull files decode: {e}")))?;
    Ok(files.into_iter().map(|f| f.filename).collect())
}

#[derive(serde::Deserialize)]
struct PullFileRow {
    filename: String,
}

async fn fetch_codeowners_source(
    provider: &GitHubProvider,
    owner: &str,
    repo: &str,
    base_ref: &str,
) -> Result<String, ProviderError> {
    if base_ref.is_empty() {
        return Err(ProviderError::NotFound);
    }
    for path in CODEOWNERS_PATHS {
        match fetch_raw(provider, owner, repo, path, base_ref).await {
            Err(ProviderError::NotFound) => {}
            result => return result,
        }
    }
    Err(ProviderError::NotFound)
}

/// Where GitHub has the text of the file `path` at `git_ref`.
fn contents_url(owner: &str, repo: &str, path: &str, git_ref: &str) -> Result<Url, ProviderError> {
    let mut url = Url::parse(API_BASE).map_err(|e| ProviderError::other(e.to_string()))?;
    // Names of files and branches may have characters that end a path.
    if let Ok(mut segments) = url.path_segments_mut() {
        segments
            .extend(["repos", owner, repo, "contents"])
            .extend(path.split('/'));
    }
    url.query_pairs_mut().append_pair("ref", git_ref);
    Ok(url)
}

async fn fetch_raw(
    provider: &GitHubProvider,
    owner: &str,
    repo: &str,
    path: &str,
    git_ref: &str,
) -> Result<String, ProviderError> {
    let response = provider
        .client
        .get(contents_url(owner, repo, path, git_ref)?)
        .bearer_auth(provider.credentials.token())
        .header("Accept", "application/vnd.github.raw")
        .send()
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    let status = response.status();
    if status == StatusCode::NOT_FOUND {
        return Err(ProviderError::NotFound);
    }
    let body = response
        .text()
        .await
        .map_err(|e| ProviderError::other(e.to_string()))?;
    if status.is_success() {
        return Ok(body);
    }
    Err(from_status(status.as_u16(), &body))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_names_are_escaped_in_the_address() {
        let url = contents_url("acme", "web", "app/[id]/a b#1?.ts", "refs/pull/7/head").unwrap();
        assert_eq!(
            url.path(),
            "/repos/acme/web/contents/app/[id]/a%20b%231%3F.ts"
        );
        assert_eq!(url.fragment(), None);
    }
}
