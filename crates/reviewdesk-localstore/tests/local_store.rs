use chrono::Utc;
use reviewdesk_core::{
    CheckRollup, CheckRollupState, Job, JobState, LocalStore, LocalStoreError, Patch, Pipeline,
    PipelineKind, PipelinesSnapshot, PullRequestDetail, PullRequestId, PullRequestLabel,
    RerunAction, Reviewer, ViewedFiles, empty_metadata_fields,
};
use reviewdesk_localstore::TursoLocalStore;
use tempfile::tempdir;

fn sample_detail() -> PullRequestDetail {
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
    ) = empty_metadata_fields();
    PullRequestDetail {
        id: PullRequestId::new("octo/repo#42").expect("id"),
        title: "Fix the thing".into(),
        body: "What changed and why.".into(),
        author_login: "octo".into(),
        author_avatar_url: Some("https://avatars.example/octo.png".into()),
        is_draft: false,
        labels: vec![PullRequestLabel {
            name: "bug".into(),
            color: "ff0000".into(),
        }],
        web_url: "https://github.com/octo/repo/pull/42".into(),
        created_at: chrono::DateTime::from_timestamp(1_790_000_000, 0),
        reviewers: vec![
            Reviewer {
                login: "hubot".into(),
                avatar_url: None,
                status: reviewdesk_core::ReviewerStatus::Waiting,
            },
            Reviewer {
                login: "dev".into(),
                avatar_url: Some("https://avatars.example/dev.png".into()),
                status: reviewdesk_core::ReviewerStatus::Approved,
            },
        ],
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

#[tokio::test]
async fn open_on_temp_path_migrates_and_reports_schema_version() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");

    let store = TursoLocalStore::open(&path).await.expect("open");
    let version = store.schema_version().await.expect("schema_version");

    assert_eq!(version, 12);
}

#[tokio::test]
async fn store_survives_close_and_reopen() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");

    {
        let store = TursoLocalStore::open(&path).await.expect("open");
        assert_eq!(store.schema_version().await.expect("version"), 12);
    }

    let store = TursoLocalStore::open(&path).await.expect("reopen");
    assert_eq!(store.schema_version().await.expect("version"), 12);
}

#[tokio::test]
async fn migrate_is_idempotent_when_opening_twice() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");

    let first = TursoLocalStore::open(&path).await.expect("first open");
    let second = TursoLocalStore::open(&path).await.expect("second open");

    assert_eq!(first.schema_version().await.expect("v1"), 12);
    assert_eq!(second.schema_version().await.expect("v2"), 12);
}

#[tokio::test]
async fn pull_request_detail_round_trips_through_store() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let detail = sample_detail();

    store
        .put_pull_request_detail(&detail)
        .await
        .expect("put detail");

    let loaded = store
        .get_pull_request_detail(&detail.id)
        .await
        .expect("get detail")
        .expect("cached detail");

    assert_eq!(loaded, detail);
}

#[tokio::test]
async fn get_pull_request_detail_returns_none_when_missing() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let id = PullRequestId::new("octo/repo#99").expect("id");

    let loaded = store
        .get_pull_request_detail(&id)
        .await
        .expect("get detail");

    assert!(loaded.is_none());
}

#[tokio::test]
async fn put_pull_request_detail_overwrites_existing_row() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let mut detail = sample_detail();

    store
        .put_pull_request_detail(&detail)
        .await
        .expect("put detail");
    detail.title = "Updated title".into();
    store
        .put_pull_request_detail(&detail)
        .await
        .expect("put updated detail");

    let loaded = store
        .get_pull_request_detail(&detail.id)
        .await
        .expect("get detail")
        .expect("cached detail");

    assert_eq!(loaded.title, "Updated title");
}

#[tokio::test]
async fn patch_round_trips_through_store() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let id = PullRequestId::new("octo/repo#7").expect("id");
    let patch = Patch::new("diff --git a/foo b/foo\n");

    store.put_patch(&id, &patch).await.expect("put patch");

    let loaded = store
        .get_patch(&id)
        .await
        .expect("get patch")
        .expect("cached patch");

    assert_eq!(loaded, patch);
}

#[tokio::test]
async fn get_patch_returns_none_when_missing() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let id = PullRequestId::new("octo/repo#8").expect("id");

    let loaded = store.get_patch(&id).await.expect("get patch");

    assert!(loaded.is_none());
}

#[tokio::test]
async fn pipelines_snapshot_round_trips_through_store() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("reviewdesk.db");
    let store = TursoLocalStore::open(&path).await.expect("open");
    let id = PullRequestId::new("octo/repo#3").expect("id");
    let snapshot = PipelinesSnapshot {
        rollup: CheckRollup {
            state: CheckRollupState::Pending,
            label: "Checks pending".into(),
        },
        pipelines: vec![Pipeline {
            id: "run-1".into(),
            name: "CI".into(),
            run_label: "#1".into(),
            kind: PipelineKind::WorkflowRun,
            created_at: Utc::now(),
            jobs: vec![Job {
                web_url: None,
                started_at: None,
                completed_at: None,
                summary: None,
                id: "job-1".into(),
                name: "test".into(),
                state: JobState::Pending,
                required: true,
                rerun: RerunAction::Gated {
                    reason: "not actions".into(),
                },
            }],
            rerun: RerunAction::Gated {
                reason: "not actions".into(),
            },
        }],
    };

    store
        .put_pipelines(&id, &snapshot)
        .await
        .expect("put pipelines");

    let loaded = store
        .get_pipelines(&id)
        .await
        .expect("get pipelines")
        .expect("cached pipelines");

    assert_eq!(loaded, snapshot);
}

#[tokio::test]
async fn viewed_files_round_trip_per_pull_request() {
    let dir = tempdir().expect("tempdir");
    let store = TursoLocalStore::open(dir.path().join("viewed.db"))
        .await
        .expect("open");
    let (id, other) = (
        PullRequestId::new("a/b#1").expect("id"),
        PullRequestId::new("a/b#2").expect("id"),
    );
    let files = ViewedFiles::from([("src/lib.rs".to_string(), "abc".to_string())]);
    store.put_viewed_files(&id, &files).await.expect("put");
    assert_eq!(store.get_viewed_files(&id).await.expect("get"), files);
    let none = store.get_viewed_files(&other).await.expect("get");
    assert!(none.is_empty());

    store
        .put_viewed_files(&id, &ViewedFiles::new())
        .await
        .expect("clear");
    assert!(store.get_viewed_files(&id).await.expect("get").is_empty());
}

#[tokio::test]
async fn unopenable_path_returns_typed_open_error() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().to_path_buf();

    let result = TursoLocalStore::open(&path).await;
    assert!(matches!(result, Err(LocalStoreError::Open { .. })));
}
