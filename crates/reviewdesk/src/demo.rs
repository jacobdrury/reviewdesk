//! Offline Provider with invented data, for UI review and performance runs.
//!
//! `cargo run -p reviewdesk --features demo` needs no GitHub token, touches no
//! real pull request, and keeps its database in a temporary directory. Writes
//! change memory only. The heavy pull request is the named fixture for Changes
//! performance work, and the Renovate one is the fixture for Overview.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Mutex;
use std::time::Duration;

use async_trait::async_trait;
use chrono::{Duration as ChronoDuration, Utc};
use gpui_kit::component::diff::DiffSide;
use reviewdesk_core::{
    Assignee, CheckRollup, CodeownersRule, CommentKind, DiffAnchor, DiffLineSide, Job, JobState,
    MergeMethod, MergeableState, MetadataWriteCapabilities, NotificationListOptions,
    NotificationPage, NotificationReason, NotificationThread, NotificationThreadId, Patch,
    PendingDiffReviewComment, PendingReview, Pipeline, PipelineKind, PipelinesSnapshot, Provider,
    ProviderError, PullRequestDetail, PullRequestFacts, PullRequestId, PullRequestLabel,
    PullRequestListItem, PullRequestListOptions, PullRequestState, PullRequestThreads, RerunAction,
    RerunTarget, ReviewComment, ReviewCommentId, ReviewDecision, ReviewState, ReviewSubmitEvent,
    ReviewVerdict, Reviewer, ReviewerStatus, Thread, ThreadId, ThreadStatus,
    TimelineConversationComment, compute_check_rollup, suggestion_from_body,
};

use crate::patch_index::{PatchIndex, load_patch};

const VIEWER: &str = "demo-viewer";
const LATENCY: Duration = Duration::from_millis(120);
const HEAVY_FILES: usize = 250;
const HEAVY_LINES_PER_FILE: usize = 160;
const FILLER_PULL_REQUESTS: usize = 140;

struct DemoPullRequest {
    item: PullRequestListItem,
    detail: PullRequestDetail,
    patch: Result<String, ProviderError>,
    threads: PullRequestThreads,
    pipelines: PipelinesSnapshot,
}

impl DemoPullRequest {
    /// GitHub takes the request back once the viewer reviews.
    fn awaits_viewer(&self) -> bool {
        let mut reviewers = self.detail.reviewers.iter();
        let is_mine = self.detail.author_login == VIEWER;
        !is_mine && !reviewers.any(|r| r.login == VIEWER && r.status != ReviewerStatus::Waiting)
    }

    fn list_item(&self) -> PullRequestListItem {
        let patch = self.patch.as_deref().unwrap_or_default();
        let count = |sign: &str| {
            let header = sign.repeat(3);
            let lines = patch.lines().filter(|line| line.starts_with(sign));
            lines.filter(|line| !line.starts_with(&header)).count() as u32
        };
        let comments = self
            .threads
            .threads
            .iter()
            .flat_map(|thread| &thread.comments);
        PullRequestListItem {
            facts: PullRequestFacts {
                checks: self.pipelines.rollup.state,
                additions: count("+"),
                deletions: count("-"),
                drafts: comments.filter(|comment| comment.is_pending).count() as u32,
                conflicts: self.detail.mergeable == MergeableState::Conflicting,
                awaits_viewer: self.awaits_viewer(),
            },
            ..self.item.clone()
        }
    }
}

struct DemoData {
    /// List order, newest first.
    order: Vec<String>,
    pull_requests: HashMap<String, DemoPullRequest>,
    notifications: Vec<NotificationThread>,
    next_id: usize,
}

pub struct DemoProvider {
    data: Mutex<DemoData>,
}

impl DemoProvider {
    pub fn new() -> Self {
        Self {
            data: Mutex::new(DemoData::new()),
        }
    }

    async fn with_pull_request<T>(
        &self,
        id: &PullRequestId,
        act: impl FnOnce(&mut DemoPullRequest, &mut usize) -> T,
    ) -> Result<T, ProviderError> {
        tokio::time::sleep(LATENCY).await;
        let mut data = self.data.lock().expect("demo data lock");
        let data = &mut *data;
        let pull_request = data
            .pull_requests
            .get_mut(id.as_str())
            .ok_or(ProviderError::NotFound)?;
        Ok(act(pull_request, &mut data.next_id))
    }
}

impl DemoData {
    fn new() -> Self {
        let mut data = Self {
            order: Vec::new(),
            pull_requests: HashMap::new(),
            notifications: Vec::new(),
            next_id: 1,
        };

        let mut review = demo_pull_request(
            "acme/widgets",
            418,
            "Refresh expired session tokens before retrying a request",
            "priya",
            0,
        );
        review.detail.body = REVIEW_BODY.into();
        review.patch = Ok(REVIEW_PATCH.into());
        review.threads = review_threads();
        review.pipelines = failing_pipelines();
        review.detail.review_decision = ReviewDecision::ChangesRequested;
        review.detail.mergeable = MergeableState::Blocked;
        review.detail.reviewers[1].status = ReviewerStatus::ChangesRequested;
        review.item.review_state = ReviewState::ChangesRequested;
        review.detail.codeowners_rules = vec![
            CodeownersRule {
                pattern: "/crates/session/".into(),
                owners: vec!["@acme/identity".into()],
                matched_paths: vec!["crates/session/src/client.rs".into()],
            },
            CodeownersRule {
                pattern: "*.ts".into(),
                owners: vec!["@acme/web".into()],
                matched_paths: vec!["web/src/api/session.ts".into()],
            },
        ];
        data.push(review);

        let mut heavy = demo_pull_request(
            "acme/platform",
            2207,
            "Heavy fixture: move every service to the generated client",
            "marcus",
            2,
        );
        heavy.patch = Ok(heavy_patch());
        heavy.threads = heavy_threads();
        data.push(heavy);

        let mut renovate = demo_pull_request(
            "acme/infra",
            903,
            "Update dependency home-assistant/core to v2026.12.3",
            "renovate[bot]",
            3,
        );
        renovate.detail.body = renovate_body();
        data.push(renovate);

        let mut conflicting = demo_pull_request(
            "acme/widgets",
            411,
            "Rename the billing module and split invoices, credit notes, and refunds into \
             separate crates so each team can release on its own schedule",
            "a-contributor-with-a-long-login",
            5,
        );
        conflicting.detail.mergeable = MergeableState::Conflicting;
        conflicting.detail.labels = many_labels();
        conflicting.item.labels = many_labels();
        data.push(conflicting);

        let mut broken = demo_pull_request(
            "acme/widgets",
            405,
            "Changes fail to load for this one",
            "sam",
            7,
        );
        broken.patch = Err(ProviderError::RateLimit);
        data.push(broken);

        let mut quiet = demo_pull_request("acme/docs", 77, "Fix a typo in the README", "lee", 9);
        quiet.detail.body.clear();
        quiet.pipelines = PipelinesSnapshot {
            rollup: compute_check_rollup(&[]),
            pipelines: Vec::new(),
        };
        data.push(quiet);

        let repos = ["acme/widgets", "acme/platform", "acme/infra", "acme/docs"];
        let authors = ["priya", "marcus", "sam", "lee", VIEWER];
        let titles = [
            "Cache the product catalog between requests",
            "Drop the unused feature flags table",
            "Handle an empty cart at checkout",
            "Speed up the nightly export",
            "Show the invoice currency next to each total",
        ];
        for ix in 0..FILLER_PULL_REQUESTS {
            let mut filler = demo_pull_request(
                repos[ix % repos.len()],
                3000 + ix,
                titles[ix % titles.len()],
                authors[(ix / 2) % authors.len()],
                12 + ix as i64 * 5,
            );
            let (state, decision, status) = [
                (
                    ReviewState::Pending,
                    ReviewDecision::ReviewRequired,
                    ReviewerStatus::Waiting,
                ),
                (
                    ReviewState::Approved,
                    ReviewDecision::Approved,
                    ReviewerStatus::Approved,
                ),
                (
                    ReviewState::Commented,
                    ReviewDecision::ReviewRequired,
                    ReviewerStatus::Commented,
                ),
                (
                    ReviewState::ChangesRequested,
                    ReviewDecision::ChangesRequested,
                    ReviewerStatus::ChangesRequested,
                ),
            ][ix % 4];
            filler.item.review_state = state;
            filler.detail.review_decision = decision;
            filler.detail.reviewers[1].status = status;
            filler.item.is_draft = ix % 9 == 0;
            filler.detail.is_draft = filler.item.is_draft;
            data.push(filler);
        }

        let reasons = [
            NotificationReason::ReviewRequested,
            NotificationReason::Mention,
            NotificationReason::Comment,
            NotificationReason::CiActivity,
            NotificationReason::Author,
            NotificationReason::StateChange,
        ];
        data.notifications = data
            .order
            .iter()
            .take(60)
            .enumerate()
            .map(|(ix, id)| {
                let item = &data.pull_requests[id].item;
                NotificationThread {
                    id: NotificationThreadId::new(format!("n-{ix}")).expect("non-empty id"),
                    pull_request_id: item.id.clone(),
                    title: item.title.clone(),
                    repo_label: item.repo_label.clone(),
                    reason: reasons[ix % reasons.len()],
                    unread: ix % 3 != 2,
                    updated_at: item.updated_at,
                }
            })
            .collect();
        data
    }

    fn push(&mut self, pull_request: DemoPullRequest) {
        let id = pull_request.item.id.as_str().to_owned();
        self.order.push(id.clone());
        self.pull_requests.insert(id, pull_request);
    }
}

fn demo_pull_request(
    repo: &str,
    number: usize,
    title: &str,
    author: &str,
    hours_ago: i64,
) -> DemoPullRequest {
    let id = PullRequestId::new(format!("{repo}#{number}")).expect("non-empty id");
    let web_url = format!("https://example.test/{repo}/pull/{number}");
    let labels = vec![label("bug", "d73a4a"), label("backend", "0e8a16")];
    DemoPullRequest {
        item: PullRequestListItem {
            facts: Default::default(),
            id: id.clone(),
            title: title.into(),
            web_url: web_url.clone(),
            updated_at: Utc::now() - ChronoDuration::hours(hours_ago),
            author_login: author.into(),
            author_avatar_url: None,
            repo_label: repo.into(),
            labels: labels.clone(),
            review_state: ReviewState::Pending,
            is_draft: false,
        },
        detail: PullRequestDetail {
            id,
            title: title.into(),
            body: format!("{title}.\n\n- Adds a test\n- No migration needed\n"),
            author_login: author.into(),
            author_avatar_url: None,
            is_draft: false,
            labels,
            web_url,
            created_at: Some(Utc::now() - ChronoDuration::hours(hours_ago + 50)),
            reviewers: vec![reviewer(VIEWER), reviewer("marcus")],
            assignees: vec![Assignee {
                login: author.into(),
                avatar_url: None,
            }],
            head_ref: format!("{author}/change-{number}"),
            base_ref: "main".into(),
            review_decision: ReviewDecision::ReviewRequired,
            mergeable: MergeableState::Mergeable,
            state: PullRequestState::Open,
            auto_merge: None,
            codeowners_rules: Vec::new(),
            write_capabilities: MetadataWriteCapabilities {
                labels: true,
                assignees: true,
                reviewers: true,
                draft_ready: true,
                base_ref: true,
                merge: true,
                auto_merge: true,
            },
        },
        patch: Ok(SMALL_PATCH.into()),
        threads: PullRequestThreads::default(),
        pipelines: passing_pipelines(),
    }
}

fn label(name: &str, color: &str) -> PullRequestLabel {
    PullRequestLabel {
        name: name.into(),
        color: color.into(),
    }
}

fn many_labels() -> Vec<PullRequestLabel> {
    [
        ("breaking-change", "b60205"),
        ("billing", "5319e7"),
        ("needs-migration", "fbca04"),
        ("documentation", "0075ca"),
        ("good first issue", "7057ff"),
        ("dependencies", "0366d6"),
    ]
    .map(|(name, color)| label(name, color))
    .into()
}

fn set_reviewer_status(pr: &mut DemoPullRequest, login: &str, status: ReviewerStatus) {
    for reviewer in pr.detail.reviewers.iter_mut().filter(|r| r.login == login) {
        reviewer.status = status;
    }
}

fn reviewer(login: &str) -> Reviewer {
    Reviewer {
        login: login.into(),
        avatar_url: None,
        status: ReviewerStatus::Waiting,
    }
}

fn job(name: &str, state: JobState, required: bool, job_id: u64) -> Job {
    let started = Utc::now() - ChronoDuration::seconds(58);
    let took = match state {
        JobState::Skipped => ChronoDuration::zero(),
        _ => ChronoDuration::seconds(9 + 14 * (job_id as i64 % 4)),
    };
    Job {
        id: format!("job-{job_id}"),
        name: name.into(),
        state,
        required,
        rerun: RerunAction::Allowed(RerunTarget::WorkflowJob { job_id }),
        web_url: Some(format!("https://example.test/jobs/{job_id}")),
        started_at: Some(started),
        completed_at: (state != JobState::Pending).then(|| started + took),
        summary: (state == JobState::Failure)
            .then(|| "2 of 341 tests failed: refresh_races, retry_after_401".into()),
    }
}

fn pipelines(pipelines: Vec<Pipeline>) -> PipelinesSnapshot {
    let jobs: Vec<&Job> = pipelines.iter().flat_map(|p| &p.jobs).collect();
    let rollup: CheckRollup = compute_check_rollup(&jobs);
    PipelinesSnapshot { rollup, pipelines }.sorted_newest_first()
}

fn workflow(name: &str, run_id: u64, jobs: Vec<Job>) -> Pipeline {
    Pipeline {
        id: format!("run-{run_id}"),
        name: name.into(),
        run_label: format!("#{run_id}"),
        kind: PipelineKind::WorkflowRun,
        created_at: Utc::now() - ChronoDuration::minutes(run_id as i64 % 90),
        jobs,
        rerun: RerunAction::Allowed(RerunTarget::WorkflowRun { run_id }),
    }
}

fn passing_pipelines() -> PipelinesSnapshot {
    pipelines(vec![workflow(
        "CI",
        812,
        vec![
            job("build", JobState::Success, true, 1),
            job("test", JobState::Success, true, 2),
        ],
    )])
}

fn failing_pipelines() -> PipelinesSnapshot {
    pipelines(vec![
        workflow(
            "CI",
            901,
            vec![
                job("build", JobState::Success, true, 1),
                job("test (linux)", JobState::Failure, true, 2),
                job("test (macos)", JobState::Pending, true, 3),
                job("coverage", JobState::Skipped, false, 4),
            ],
        ),
        workflow(
            "Security",
            902,
            vec![job("audit", JobState::Success, false, 5)],
        ),
        Pipeline {
            rerun: RerunAction::Gated {
                reason: "Re-run is only available for GitHub Actions".into(),
            },
            kind: PipelineKind::StatusContext,
            jobs: vec![Job {
                rerun: RerunAction::Gated {
                    reason: "Re-run is only available for GitHub Actions".into(),
                },
                ..job("deploy/preview", JobState::Success, false, 6)
            }],
            ..workflow("deploy/preview", 903, Vec::new())
        },
    ])
}

fn new_comment(id: &str, author: &str, body: &str) -> ReviewComment {
    ReviewComment {
        id: ReviewCommentId::new(id),
        author_login: author.into(),
        body: body.into(),
        is_pending: false,
        suggestion: suggestion_from_body(body),
        created_at: Some(Utc::now() - ChronoDuration::minutes(age_minutes(id))),
        kind: Some(CommentKind::Timeline),
    }
}

/// Spreads sample comments over the last two days. New ones are current.
fn age_minutes(id: &str) -> i64 {
    match id.strip_prefix("c-").or_else(|| id.strip_prefix("hc-")) {
        Some(number) => 2880 / (number.parse::<i64>().unwrap_or(0) + 1),
        None => 0,
    }
}

fn anchor(path: &str, line: u32) -> Option<DiffAnchor> {
    Some(DiffAnchor {
        path: path.into(),
        side: DiffLineSide::Right,
        start_line: line,
        end_line: line,
    })
}

fn review_threads() -> PullRequestThreads {
    PullRequestThreads {
        threads: vec![
            Thread {
                verdict: None,
                id: ThreadId::new("t-1"),
                anchor: anchor("crates/session/src/client.rs", 16),
                status: ThreadStatus::Open,
                comments: vec![
                    new_comment(
                        "c-1",
                        "marcus",
                        "Two requests can both see the expired token and refresh twice. \
                         Could this hold the lock across the refresh?",
                    ),
                    new_comment("c-2", "priya", "Good catch, I will move it under the lock."),
                ],
            },
            Thread {
                verdict: None,
                id: ThreadId::new("t-2"),
                anchor: anchor("web/src/api/session.ts", 5),
                status: ThreadStatus::Open,
                comments: vec![new_comment(
                    "c-3",
                    "marcus",
                    "Name this number:\n\n```suggestion\n  if (remaining > REFRESH_MARGIN_MS) {\n```",
                )],
            },
            Thread {
                verdict: None,
                id: ThreadId::new("t-3"),
                anchor: anchor("crates/session/src/token.rs", 7),
                status: ThreadStatus::Resolved,
                comments: vec![new_comment(
                    "c-4",
                    "lee",
                    "Is this in seconds? Yes, never mind.",
                )],
            },
            Thread {
                verdict: None,
                id: ThreadId::new("t-4"),
                anchor: None,
                status: ThreadStatus::Open,
                comments: vec![new_comment(
                    "c-5",
                    "sam",
                    "Tested on staging with a **5 minute** token. The retry works.",
                )],
            },
            Thread {
                verdict: Some(ReviewVerdict::ChangesRequested),
                id: ThreadId::new("t-5"),
                anchor: None,
                status: ThreadStatus::Open,
                comments: vec![new_comment("c-6", "marcus", "")],
            },
        ],
        pending_review: None,
    }
}

fn heavy_threads() -> PullRequestThreads {
    let threads = (0..80)
        .map(|ix| Thread {
            verdict: None,
            id: ThreadId::new(format!("h-{ix}")),
            anchor: anchor(&heavy_path(ix * 3), 12),
            status: ThreadStatus::Open,
            comments: vec![new_comment(
                &format!("hc-{ix}"),
                "priya",
                "Does the generated client keep the old timeout here?",
            )],
        })
        .collect();
    PullRequestThreads {
        threads,
        pending_review: None,
    }
}

fn heavy_path(file: usize) -> String {
    format!(
        "services/service_{:02}/src/handlers/handler_{file:03}.rs",
        file / 10
    )
}

/// 250 files and 40,000 changed lines, some of them long enough to wrap.
/// The new side of a file, with made-up code around what the Patch has.
fn whole_file(patch: &PatchIndex, path: &str) -> String {
    let filler = |line: usize| match line % 6 {
        1 => format!("/// Step {line} of the session, which this change leaves alone."),
        2 => format!("fn step_{line}(state: &mut State) -> Result<(), SessionError> {{"),
        3 => format!("    state.advance({line})?;"),
        4 => "    Ok(())".into(),
        5 => "}".into(),
        _ => String::new(),
    };
    let known = patch.lines(path).into_iter();
    let known = known.filter(|line| line.side == DiffSide::Modified);
    let mut lines: Vec<String> = Vec::new();
    for place in known {
        lines.extend((lines.len() + 1..place.line).map(filler));
        let line = u32::try_from(place.line).unwrap_or(u32::MAX);
        let anchor = DiffAnchor {
            path: path.into(),
            side: DiffLineSide::Right,
            start_line: line,
            end_line: line,
        };
        let code = patch.code(&anchor, 0);
        lines.extend(code.iter().map(|line| line.text.to_string()));
    }
    let end = lines.len();
    lines.extend((end + 1..end + 60).map(filler));
    lines.join("\n") + "\n"
}

fn heavy_patch() -> String {
    let mut patch = String::new();
    for file in 0..HEAVY_FILES {
        let path = heavy_path(file);
        let lines = HEAVY_LINES_PER_FILE / 2;
        writeln!(
            patch,
            "diff --git a/{path} b/{path}\n--- a/{path}\n+++ b/{path}\n@@ -1,{lines} +1,{lines} @@"
        )
        .expect("write to string");
        for line in 0..lines {
            writeln!(
                patch,
                "-    let response_{line} = legacy_client.get(\"/v1/items/{line}\").await?;"
            )
            .expect("write to string");
        }
        for line in 0..lines {
            let extra = if line % 20 == 0 {
                " // generated from the OpenAPI schema; do not edit this call by hand, change the \
                 schema and run the generator again so every service stays in step"
            } else {
                ""
            };
            writeln!(
                patch,
                "+    let response_{line} = client.items().get(ItemId::new({line})).await?;{extra}"
            )
            .expect("write to string");
        }
    }
    patch
}

/// A long release-notes body with large `<details>` sections.
fn renovate_body() -> String {
    let mut body = String::from(
        "This PR contains the following updates:\n\n| Package | Update | Change |\n\
         |---|---|---|\n| home-assistant/core | minor | `2026.11.1` -> `2026.12.3` |\n\n\
         ### Release notes\n\n",
    );
    for release in 0..12 {
        write!(
            body,
            "<details>\n<summary>v2026.12.{release}</summary>\n\n#### What changed\n\n"
        )
        .expect("write to string");
        for change in 0..150 {
            writeln!(
                body,
                "- Fix integration {change} so it reconnects after a restart \
                 ([#{release}{change:03}](https://example.test/{release}{change:03}))"
            )
            .expect("write to string");
        }
        body.push_str("\n</details>\n\n");
    }
    body
}

#[async_trait]
impl Provider for DemoProvider {
    async fn current_user(&self) -> Result<String, ProviderError> {
        Ok(VIEWER.into())
    }

    async fn list_pull_requests(
        &self,
        _options: &PullRequestListOptions,
    ) -> Result<Vec<PullRequestListItem>, ProviderError> {
        tokio::time::sleep(LATENCY).await;
        let data = self.data.lock().expect("demo data lock");
        Ok(data
            .order
            .iter()
            .map(|id| &data.pull_requests[id])
            .map(DemoPullRequest::list_item)
            .collect())
    }

    async fn fetch_patch(&self, id: &PullRequestId) -> Result<Patch, ProviderError> {
        self.with_pull_request(id, |pr, _| pr.patch.clone().map(Patch::new))
            .await?
    }

    async fn fetch_pull_request(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestDetail, ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.clone()).await
    }

    async fn list_notifications(
        &self,
        options: &NotificationListOptions,
    ) -> Result<NotificationPage, ProviderError> {
        tokio::time::sleep(LATENCY).await;
        let data = self.data.lock().expect("demo data lock");
        Ok(NotificationPage {
            threads: data
                .notifications
                .iter()
                .filter(|thread| options.all || thread.unread)
                .cloned()
                .collect(),
            poll_interval: None,
            last_modified: None,
            not_modified: false,
        })
    }

    async fn mark_notification_read(&self, id: &NotificationThreadId) -> Result<(), ProviderError> {
        let mut data = self.data.lock().expect("demo data lock");
        let thread = data
            .notifications
            .iter_mut()
            .find(|thread| thread.id == *id)
            .ok_or(ProviderError::NotFound)?;
        thread.unread = false;
        Ok(())
    }

    async fn mark_notification_done(&self, id: &NotificationThreadId) -> Result<(), ProviderError> {
        let mut data = self.data.lock().expect("demo data lock");
        data.notifications.retain(|thread| thread.id != *id);
        Ok(())
    }

    async fn fetch_pull_request_threads(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| pr.threads.clone()).await
    }

    async fn add_pending_diff_review_comment(
        &self,
        id: &PullRequestId,
        comment: PendingDiffReviewComment,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, next_id| {
            pr.threads
                .pending_review
                .get_or_insert_with(|| PendingReview {
                    pull_request_id: id.clone(),
                    provider_review_id: Some("demo-pending".into()),
                    summary_body: None,
                });
            *next_id += 1;
            let new = ReviewComment {
                id: ReviewCommentId::new(format!("new-{next_id}")),
                author_login: VIEWER.into(),
                suggestion: suggestion_from_body(&comment.body),
                body: comment.body,
                is_pending: true,
                created_at: Some(Utc::now()),
                kind: Some(CommentKind::Diff),
            };
            match comment.reply_to_thread {
                Some(thread_id) => pr
                    .threads
                    .threads
                    .iter_mut()
                    .find(|thread| thread.id == thread_id)
                    .ok_or(ProviderError::NotFound)?
                    .comments
                    .push(new),
                None => pr.threads.threads.push(Thread {
                    verdict: None,
                    id: ThreadId::new(format!("new-thread-{next_id}")),
                    anchor: Some(comment.anchor),
                    status: ThreadStatus::Open,
                    comments: vec![new],
                }),
            }
            Ok(pr.threads.clone())
        })
        .await?
    }

    async fn update_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            let comment = pr
                .threads
                .threads
                .iter_mut()
                .flat_map(|thread| &mut thread.comments)
                .find(|comment| comment.is_pending && comment.id == *comment_id)
                .ok_or(ProviderError::NotFound)?;
            comment.body = body.into();
            comment.suggestion = suggestion_from_body(body);
            Ok(pr.threads.clone())
        })
        .await?
    }

    async fn delete_pending_review_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            for thread in &mut pr.threads.threads {
                thread
                    .comments
                    .retain(|comment| !(comment.is_pending && comment.id == *comment_id));
            }
            pr.threads.threads.retain(|t| !t.comments.is_empty());
            pr.threads.clone()
        })
        .await
    }

    async fn update_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        _: CommentKind,
        body: &str,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            for comment in pr.threads.threads.iter_mut().flat_map(|t| &mut t.comments) {
                if comment.id == *comment_id {
                    comment.body = body.into();
                    comment.suggestion = suggestion_from_body(body);
                }
            }
            pr.threads.clone()
        })
        .await
    }

    async fn delete_posted_comment(
        &self,
        id: &PullRequestId,
        comment_id: &ReviewCommentId,
        _: CommentKind,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            for thread in &mut pr.threads.threads {
                thread.comments.retain(|comment| comment.id != *comment_id);
            }
            pr.threads.threads.retain(|t| !t.comments.is_empty());
            pr.threads.clone()
        })
        .await
    }

    async fn submit_pending_review(
        &self,
        id: &PullRequestId,
        event: ReviewSubmitEvent,
        summary_body: Option<String>,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, next_id| {
            for comment in pr.threads.threads.iter_mut().flat_map(|t| &mut t.comments) {
                comment.is_pending = false;
            }
            pr.threads.pending_review = None;
            let status = match event {
                ReviewSubmitEvent::Approve => ReviewerStatus::Approved,
                ReviewSubmitEvent::RequestChanges => ReviewerStatus::ChangesRequested,
                ReviewSubmitEvent::Comment => ReviewerStatus::Commented,
            };
            set_reviewer_status(pr, VIEWER, status);
            match event {
                ReviewSubmitEvent::Approve => {
                    // One approval does not settle what somebody else asked for.
                    let mut reviewers = pr.detail.reviewers.iter();
                    if !reviewers.any(|r| r.status == ReviewerStatus::ChangesRequested) {
                        pr.detail.review_decision = ReviewDecision::Approved;
                    }
                    pr.item.review_state = ReviewState::Approved;
                }
                ReviewSubmitEvent::RequestChanges => {
                    pr.detail.review_decision = ReviewDecision::ChangesRequested;
                    pr.item.review_state = ReviewState::ChangesRequested;
                }
                ReviewSubmitEvent::Comment => {}
            }
            let verdict = match event {
                ReviewSubmitEvent::Approve => Some(ReviewVerdict::Approved),
                ReviewSubmitEvent::RequestChanges => Some(ReviewVerdict::ChangesRequested),
                ReviewSubmitEvent::Comment => None,
            };
            let body = summary_body.unwrap_or_default();
            if verdict.is_some() || !body.is_empty() {
                *next_id += 1;
                pr.threads.threads.push(Thread {
                    verdict,
                    id: ThreadId::new(format!("review-{next_id}")),
                    anchor: None,
                    status: ThreadStatus::Open,
                    comments: vec![new_comment(&format!("review-c-{next_id}"), VIEWER, &body)],
                });
            }
            pr.threads.clone()
        })
        .await
    }

    async fn discard_pending_review(
        &self,
        id: &PullRequestId,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            for thread in &mut pr.threads.threads {
                thread.comments.retain(|comment| !comment.is_pending);
            }
            pr.threads.threads.retain(|t| !t.comments.is_empty());
            pr.threads.pending_review = None;
            pr.threads.clone()
        })
        .await
    }

    async fn repository_labels(
        &self,
        id: &PullRequestId,
    ) -> Result<Vec<PullRequestLabel>, ProviderError> {
        self.with_pull_request(id, |_, _| {
            vec![
                label("breaking-change", "b60205"),
                label("bug", "d73a4a"),
                label("documentation", "0075ca"),
                label("good first issue", "7057ff"),
                label("performance", "fbca04"),
            ]
        })
        .await
    }

    async fn file_text(&self, id: &PullRequestId, path: &str) -> Result<String, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            let patch = load_patch(Patch::new(pr.patch.clone()?))?;
            Ok(whole_file(&patch.index, path))
        })
        .await?
    }

    async fn repository_branches(&self, id: &PullRequestId) -> Result<Vec<String>, ProviderError> {
        self.with_pull_request(id, |_, _| {
            ["main", "develop", "release/1.4", "release/1.5"]
                .map(String::from)
                .to_vec()
        })
        .await
    }

    async fn set_pull_request_labels(
        &self,
        id: &PullRequestId,
        labels: &[String],
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            pr.detail.labels = labels
                .iter()
                .map(|name| {
                    let known = pr.detail.labels.iter().chain(&pr.item.labels);
                    let color = known.clone().find(|l| l.name == *name);
                    label(name, color.map_or("5319e7", |l| &l.color))
                })
                .collect();
            pr.item.labels.clone_from(&pr.detail.labels);
        })
        .await
    }

    async fn set_pull_request_assignees(
        &self,
        id: &PullRequestId,
        assignees: &[String],
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            pr.detail.assignees = assignees
                .iter()
                .map(|login| Assignee {
                    login: login.clone(),
                    avatar_url: None,
                })
                .collect();
        })
        .await
    }

    async fn request_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            if !pr.detail.reviewers.iter().any(|r| r.login == login) {
                pr.detail.reviewers.push(reviewer(login));
            }
        })
        .await
    }

    async fn remove_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.reviewers.retain(|r| r.login != login))
            .await
    }

    async fn rerequest_pull_request_reviewer(
        &self,
        id: &PullRequestId,
        login: &str,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            set_reviewer_status(pr, login, ReviewerStatus::Waiting);
        })
        .await
    }

    async fn set_pull_request_draft(
        &self,
        id: &PullRequestId,
        is_draft: bool,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            pr.detail.is_draft = is_draft;
            pr.item.is_draft = is_draft;
        })
        .await
    }

    async fn set_pull_request_body(
        &self,
        id: &PullRequestId,
        _: &str,
        after: &str,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.body = after.into())
            .await
    }

    async fn set_pull_request_base(
        &self,
        id: &PullRequestId,
        base_ref: &str,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.base_ref = base_ref.into())
            .await
    }

    async fn fetch_pipelines(
        &self,
        id: &PullRequestId,
    ) -> Result<PipelinesSnapshot, ProviderError> {
        self.with_pull_request(id, |pr, _| pr.pipelines.clone())
            .await
    }

    async fn rerun_check(
        &self,
        id: &PullRequestId,
        target: &RerunTarget,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| {
            for pipeline in &mut pr.pipelines.pipelines {
                let whole_run = pipeline.rerun == RerunAction::Allowed(target.clone());
                if whole_run {
                    pipeline.created_at = Utc::now();
                }
                for job in &mut pipeline.jobs {
                    if whole_run || job.rerun == RerunAction::Allowed(target.clone()) {
                        job.state = JobState::Pending;
                        job.started_at = Some(Utc::now());
                        job.completed_at = None;
                        job.summary = None;
                    }
                }
            }
            let jobs = pr.pipelines.pipelines.iter().flat_map(|run| &run.jobs);
            pr.pipelines.rollup = compute_check_rollup(&jobs.collect::<Vec<_>>());
        })
        .await
    }

    async fn set_thread_status(
        &self,
        id: &PullRequestId,
        thread_id: &ThreadId,
        status: ThreadStatus,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, _| {
            pr.threads
                .threads
                .iter_mut()
                .find(|thread| thread.id == *thread_id)
                .ok_or(ProviderError::NotFound)?
                .status = status;
            Ok(pr.threads.clone())
        })
        .await?
    }

    async fn publish_timeline_comment(
        &self,
        id: &PullRequestId,
        comment: TimelineConversationComment,
    ) -> Result<PullRequestThreads, ProviderError> {
        self.with_pull_request(id, |pr, next_id| {
            *next_id += 1;
            pr.threads.threads.push(Thread {
                verdict: None,
                id: ThreadId::new(format!("timeline-{next_id}")),
                anchor: None,
                status: ThreadStatus::Open,
                comments: vec![new_comment(
                    &format!("timeline-c-{next_id}"),
                    VIEWER,
                    &comment.body,
                )],
            });
            pr.threads.clone()
        })
        .await
    }

    async fn merge_pull_request(
        &self,
        id: &PullRequestId,
        _method: MergeMethod,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.state = PullRequestState::Merged)
            .await?;
        // GitHub lists open pull requests only.
        let mut data = self.data.lock().expect("demo data lock");
        data.order.retain(|listed| listed != id.as_str());
        Ok(())
    }

    async fn set_pull_request_auto_merge(
        &self,
        id: &PullRequestId,
        enabled: bool,
        method: MergeMethod,
    ) -> Result<(), ProviderError> {
        self.with_pull_request(id, |pr, _| pr.detail.auto_merge = enabled.then_some(method))
            .await
    }
}

const REVIEW_BODY: &str = "\
## Why

A request that fails with `401` now refreshes the session token once and retries. Before this, \
people were signed out in the middle of a long form.

## What changed

- `SessionClient::send` refreshes and retries once
- The web client refreshes 30 seconds before expiry
- [x] Unit tests
- [ ] Load test

```rust
let response = client.send(request).await?;
```

> The refresh endpoint is limited to 10 calls per minute.

<details>
<summary>How to test</summary>

1. Sign in on staging
2. Wait for the token to expire
3. Submit the form

</details>
";

const REVIEW_PATCH: &str = r#"diff --git a/crates/session/src/client.rs b/crates/session/src/client.rs
--- a/crates/session/src/client.rs
+++ b/crates/session/src/client.rs
@@ -8,14 +8,24 @@ pub struct SessionClient {
     http: HttpClient,
     tokens: Mutex<TokenPair>,
 }
 
 impl SessionClient {
     pub async fn send(&self, request: Request) -> Result<Response, SessionError> {
-        let token = self.tokens.lock().await.access.clone();
-        self.http.send(request.bearer(&token)).await
+        let token = self.access_token().await;
+        let response = self.http.send(request.clone().bearer(&token)).await?;
+        if response.status() != StatusCode::UNAUTHORIZED {
+            return Ok(response);
+        }
+        // Retry once. A second 401 means the refresh token is gone too.
+        let token = self.refresh().await?;
+        self.http.send(request.bearer(&token)).await
     }
 
+    async fn access_token(&self) -> String {
+        self.tokens.lock().await.access.clone()
+    }
+
     pub fn sign_out(&self) {
         self.http.clear_cookies();
     }
 }
diff --git a/crates/session/src/token.rs b/crates/session/src/token.rs
--- a/crates/session/src/token.rs
+++ b/crates/session/src/token.rs
@@ -1,8 +1,12 @@
 use std::time::{Duration, Instant};
 
 pub struct TokenPair {
     pub access: String,
     pub refresh: String,
+    pub expires_at: Instant,
+    pub lifetime: Duration,
 }
 
-const MAX_AGE: u64 = 3600;
+impl TokenPair {
+    pub fn expired(&self) -> bool { Instant::now() >= self.expires_at }
+}
diff --git a/web/src/api/session.ts b/web/src/api/session.ts
--- a/web/src/api/session.ts
+++ b/web/src/api/session.ts
@@ -1,7 +1,11 @@
 import { api } from "./client";
 
 export async function ensureSession(session: Session): Promise<Session> {
-  return session;
+  const remaining = session.expiresAt - Date.now();
+  if (remaining > 30_000) {
+    return session;
+  }
+  return api.post<Session>("/session/refresh", { refreshToken: session.refreshToken, reason: "about-to-expire" });
 }
 
 export type Session = { expiresAt: number; refreshToken: string };
diff --git a/docs/session.md b/docs/session.md
new file mode 100644
--- /dev/null
+++ b/docs/session.md
@@ -0,0 +1,3 @@
+# Sessions
+
+The client refreshes an expired token once, then returns the error.
"#;

const SMALL_PATCH: &str = r#"diff --git a/src/catalog.rs b/src/catalog.rs
--- a/src/catalog.rs
+++ b/src/catalog.rs
@@ -1,5 +1,8 @@
 pub fn load(id: ProductId) -> Option<Product> {
-    database::product(id)
+    if let Some(product) = cache::product(id) {
+        return Some(product);
+    }
+    database::product(id)
 }
 
 pub fn count() -> usize { database::count() }
"#;

#[cfg(test)]
mod tests {
    use gpui_kit::component::diff::DiffFile;

    use super::*;

    #[test]
    fn demo_patches_parse() {
        assert_eq!(
            DiffFile::parse(REVIEW_PATCH).expect("review patch").len(),
            4
        );
        assert_eq!(DiffFile::parse(SMALL_PATCH).expect("small patch").len(), 1);
        assert_eq!(
            DiffFile::parse(&heavy_patch()).expect("heavy patch").len(),
            HEAVY_FILES
        );
    }
}
