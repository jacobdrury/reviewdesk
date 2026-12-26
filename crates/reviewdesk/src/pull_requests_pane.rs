//! Pull requests list pane projection (Views, scope, grouped rows, empty states).

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::Utc;
use reviewdesk_core::{
    PullRequestListItem, PullRequestListRow, PullRequestListSort, PullRequestsEmptyKind, View,
    ViewFilter, ViewGroupBy, ViewId, build_pull_request_list_rows, distinct_repo_labels,
};

use crate::review_session::{LoadState, SyncView};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PullRequestsPaneView {
    pub sync: SyncView,
    pub cache: LoadState<()>,
    pub empty: Option<PullRequestsEmptyKind>,
    pub rows: Arc<[PullRequestListRow]>,
    pub views: Arc<[View]>,
    pub active_view_id: Option<ViewId>,
    pub active_view_name: Option<String>,
    pub view_dirty: bool,
    pub group_by: ViewGroupBy,
    pub sort: PullRequestListSort,
    pub repo_scope: Option<String>,
    pub repositories: Arc<[String]>,
    /// Every cached pull request, whatever the filters hide.
    pub cache_count: usize,
    /// How many pull requests each of `views` shows in the chosen repository.
    pub view_counts: Arc<[usize]>,
    /// Each repository in the cache with all its pull requests, so the counts
    /// in the sidebar stay the same from view to view.
    pub repo_counts: Arc<[(String, usize)]>,
    pub working_filter: ViewFilter,
}

impl Default for PullRequestsPaneView {
    fn default() -> Self {
        Self {
            sync: SyncView::default(),
            cache: LoadState::Loading,
            empty: None,
            rows: Arc::from([]),
            views: Arc::from([]),
            active_view_id: None,
            active_view_name: None,
            view_dirty: false,
            group_by: ViewGroupBy::None,
            sort: PullRequestListSort::default(),
            repo_scope: None,
            repositories: Arc::from([]),
            cache_count: 0,
            view_counts: Arc::from([]),
            repo_counts: Arc::from([]),
            working_filter: ViewFilter::default(),
        }
    }
}

pub struct PullRequestsPaneInputs<'a> {
    pub sync: SyncView,
    pub cache: &'a LoadState<Arc<[PullRequestListItem]>>,
    pub views: &'a LoadState<Arc<[View]>>,
    pub active_view_id: &'a Option<ViewId>,
    pub working_filter: &'a ViewFilter,
    pub working_group_by: ViewGroupBy,
    pub working_sort: &'a PullRequestListSort,
    pub saved_snapshot: &'a Option<(ViewFilter, ViewGroupBy, PullRequestListSort)>,
    pub viewer_login: &'a Option<String>,
    pub repo_scope: &'a Option<String>,
}

pub fn project_pull_requests_pane(inputs: &PullRequestsPaneInputs<'_>) -> PullRequestsPaneView {
    let cache_state = match inputs.cache {
        LoadState::Idle | LoadState::Loading => LoadState::Loading,
        LoadState::Error(error) => LoadState::Error(error.clone()),
        LoadState::Ready(_) => LoadState::Ready(()),
    };

    let views_arc = match inputs.views {
        LoadState::Ready(v) => v.clone(),
        _ => Arc::from([] as [View; 0]),
    };

    let active_name = inputs.active_view_id.as_ref().and_then(|id| {
        views_arc
            .iter()
            .find(|v| &v.id == id)
            .map(|v| v.name.clone())
    });

    let view_dirty = inputs.saved_snapshot.as_ref().is_some_and(|(f, g, s)| {
        f != inputs.working_filter || *g != inputs.working_group_by || s != inputs.working_sort
    });

    let (rows, empty, repositories, cache_count, repo_counts): (
        _,
        _,
        _,
        _,
        Arc<[(String, usize)]>,
    ) = match inputs.cache {
        LoadState::Ready(items) => {
            let repos = distinct_repo_labels(items);
            let now = Utc::now();
            let repo_counts = count_by_repo(items);
            // One repository needs no heading with its own name.
            let group_by = match (inputs.repo_scope, inputs.working_group_by) {
                (Some(_), ViewGroupBy::Repo) => ViewGroupBy::None,
                (Some(_), ViewGroupBy::RepoThenReviewState) => ViewGroupBy::ReviewState,
                (_, group_by) => group_by,
            };
            let (rows, empty) = build_pull_request_list_rows(
                items,
                inputs.working_filter,
                group_by,
                inputs.working_sort,
                inputs.viewer_login.as_deref(),
                now,
                inputs.repo_scope.as_deref(),
            );
            (
                Arc::from(rows),
                empty,
                Arc::from(repos),
                items.len(),
                Arc::from(repo_counts),
            )
        }
        _ => (
            Arc::from([] as [PullRequestListRow; 0]),
            None,
            Arc::from([]),
            0,
            Arc::from([]),
        ),
    };

    PullRequestsPaneView {
        sync: inputs.sync.clone(),
        cache: cache_state,
        empty,
        rows,
        views: views_arc.clone(),
        active_view_id: inputs.active_view_id.clone(),
        active_view_name: active_name,
        view_dirty,
        group_by: inputs.working_group_by,
        sort: inputs.working_sort.clone(),
        repo_scope: inputs.repo_scope.clone(),
        repositories,
        cache_count,
        view_counts: count_by_view(inputs, &views_arc),
        repo_counts,
        working_filter: inputs.working_filter.clone(),
    }
}

/// Unsaved filters count for the active view.
fn count_by_view(inputs: &PullRequestsPaneInputs<'_>, views: &[View]) -> Arc<[usize]> {
    let LoadState::Ready(items) = inputs.cache else {
        return Arc::from([]);
    };
    let (now, viewer) = (Utc::now(), inputs.viewer_login.as_deref());
    let scope = inputs.repo_scope.as_ref();
    let counts = views.iter().map(|view| {
        let filter = if inputs.active_view_id.as_ref() == Some(&view.id) {
            inputs.working_filter
        } else {
            &view.filter
        };
        let shown = items.iter();
        let shown = shown.filter(|item| scope.is_none_or(|scope| item.repo_label == *scope));
        shown
            .filter(|item| filter.matches(item, viewer, now))
            .count()
    });
    counts.collect()
}

fn count_by_repo(items: &[PullRequestListItem]) -> Vec<(String, usize)> {
    let mut counts = BTreeMap::<String, usize>::new();
    for item in items {
        *counts.entry(item.repo_label.clone()).or_insert(0) += 1;
    }
    counts.into_iter().collect()
}
