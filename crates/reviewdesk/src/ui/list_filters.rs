//! What the Pull requests list can filter by. The filter picker and the chips
//! are both built from here.

use std::collections::HashMap;
use std::rc::Rc;

use reviewdesk_core::{
    DraftFilter, PullRequestListItem, ReviewState, UpdatedWithin, ViewFilter, ViewGroupBy,
    review_state_label,
};

use crate::pull_requests_pane::PullRequestsPaneView;
use crate::review_session::Intent;
use crate::ui::common::label_color;
use crate::ui::picker::Lead;

type MakeIntent = Rc<dyn Fn() -> Intent>;

/// One choice in the filter picker. Choosing it again turns it off.
#[derive(Clone)]
pub(super) struct FilterOption {
    pub lead: Option<Lead>,
    pub group: &'static str,
    pub label: String,
    pub checked: bool,
    pub toggle: MakeIntent,
}

/// An active filter, with the intent that removes it.
#[derive(Clone)]
pub(super) struct FilterChip {
    pub label: String,
    pub remove: MakeIntent,
}

const REVIEW_STATES: [ReviewState; 5] = [
    ReviewState::Pending,
    ReviewState::Approved,
    ReviewState::ChangesRequested,
    ReviewState::Commented,
    ReviewState::Dismissed,
];

pub(super) const GROUPINGS: [(ViewGroupBy, &str); 6] = [
    (ViewGroupBy::None, "No grouping"),
    (ViewGroupBy::Repo, "Repository"),
    (ViewGroupBy::ReviewState, "Review status"),
    (
        ViewGroupBy::RepoThenReviewState,
        "Repository, then review status",
    ),
    (ViewGroupBy::Author, "Author"),
    (ViewGroupBy::Label, "Label"),
];

fn updated_label(within: UpdatedWithin) -> &'static str {
    match within {
        UpdatedWithin::Any => "Any time",
        UpdatedWithin::Last24h => "Updated in the last day",
        UpdatedWithin::Last7d => "Updated in the last 7 days",
        UpdatedWithin::Last30d => "Updated in the last 30 days",
    }
}

fn draft_label(drafts: DraftFilter) -> &'static str {
    match drafts {
        DraftFilter::All => "Drafts and ready",
        DraftFilter::DraftsOnly => "Drafts only",
        DraftFilter::ReadyOnly => "Ready only",
    }
}

fn set(filter: ViewFilter) -> MakeIntent {
    Rc::new(move || Intent::SetWorkingFilter(filter.clone()))
}

fn changed(filter: &ViewFilter, change: impl FnOnce(&mut ViewFilter)) -> MakeIntent {
    let mut filter = filter.clone();
    change(&mut filter);
    set(filter)
}

fn toggle<T: PartialEq>(values: &mut Vec<T>, value: T) {
    match values.iter().position(|other| *other == value) {
        Some(ix) => {
            values.remove(ix);
        }
        None => values.push(value),
    }
}

pub(super) fn filter_options(
    pane: &PullRequestsPaneView,
    items: &[PullRequestListItem],
) -> Vec<FilterOption> {
    let filter = &pane.working_filter;
    let mut options = vec![
        FilterOption {
            group: "People",
            lead: None,
            label: "Waiting on me".into(),
            checked: filter.i_am_reviewer,
            toggle: changed(filter, |f| f.i_am_reviewer = !f.i_am_reviewer),
        },
        FilterOption {
            group: "People",
            lead: None,
            label: "Opened by me".into(),
            checked: filter.i_am_author,
            toggle: changed(filter, |f| f.i_am_author = !f.i_am_author),
        },
    ];
    for state in REVIEW_STATES {
        options.push(FilterOption {
            group: "Review status",
            lead: None,
            label: review_state_label(state, false).into(),
            checked: filter.review_states.contains(&state),
            toggle: changed(filter, |f| toggle(&mut f.review_states, state)),
        });
    }
    for drafts in [DraftFilter::ReadyOnly, DraftFilter::DraftsOnly] {
        let checked = filter.drafts == drafts;
        options.push(FilterOption {
            group: "Drafts",
            lead: None,
            label: draft_label(drafts).into(),
            checked,
            toggle: changed(filter, |f| {
                f.drafts = if checked { DraftFilter::All } else { drafts };
            }),
        });
    }
    for within in [
        UpdatedWithin::Last24h,
        UpdatedWithin::Last7d,
        UpdatedWithin::Last30d,
    ] {
        let checked = filter.updated_within == within;
        options.push(FilterOption {
            group: "Updated",
            lead: None,
            label: updated_label(within).into(),
            checked,
            toggle: changed(filter, |f| {
                f.updated_within = if checked { UpdatedWithin::Any } else { within };
            }),
        });
    }
    for author in distinct(items.iter().map(|item| item.author_login.as_str())) {
        options.push(FilterOption {
            group: "Author",
            lead: Some(Lead::Person),
            checked: filter.authors.contains(&author),
            toggle: changed(filter, |f| toggle(&mut f.authors, author.clone())),
            label: author,
        });
    }
    let labels = items.iter().flat_map(|item| &item.labels);
    let colors: HashMap<_, _> = labels
        .clone()
        .map(|label| (label.name.as_str(), label.color.as_str()))
        .collect();
    for label in distinct(labels.map(|label| label.name.as_str())) {
        let color = label_color(colors.get(label.as_str()).copied().unwrap_or_default());
        options.push(FilterOption {
            group: "Label",
            lead: Some(Lead::Label(color)),
            checked: filter.labels.contains(&label),
            toggle: changed(filter, |f| toggle(&mut f.labels, label.clone())),
            label,
        });
    }
    for repo in pane.repositories.iter() {
        let checked = pane.repo_scope.as_ref() == Some(repo);
        let scope = (!checked).then(|| repo.clone());
        options.push(FilterOption {
            group: "Repository",
            lead: None,
            label: repo.clone(),
            checked,
            toggle: Rc::new(move || Intent::SetRepoScope {
                repo: scope.clone(),
            }),
        });
    }
    options
}

fn distinct<'a>(values: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut values: Vec<_> = values.map(str::to_string).collect();
    values.sort_unstable_by_key(|value| value.to_lowercase());
    values.dedup();
    values
}

pub(super) fn filter_chips(pane: &PullRequestsPaneView) -> Vec<FilterChip> {
    let filter = &pane.working_filter;
    let mut chips = Vec::new();
    let mut add = |label: String, remove: MakeIntent| chips.push(FilterChip { label, remove });
    if let Some(repo) = &pane.repo_scope {
        add(
            repo.clone(),
            Rc::new(|| Intent::SetRepoScope { repo: None }),
        );
    }
    if filter.i_am_reviewer {
        add(
            "Waiting on me".into(),
            changed(filter, |f| f.i_am_reviewer = false),
        );
    }
    if filter.i_am_author {
        add(
            "Opened by me".into(),
            changed(filter, |f| f.i_am_author = false),
        );
    }
    for state in &filter.review_states {
        add(
            review_state_label(*state, false).into(),
            changed(filter, |f| f.review_states.retain(|other| other != state)),
        );
    }
    if filter.drafts != DraftFilter::All {
        add(
            draft_label(filter.drafts).into(),
            changed(filter, |f| f.drafts = DraftFilter::All),
        );
    }
    if filter.updated_within != UpdatedWithin::Any {
        add(
            updated_label(filter.updated_within).into(),
            changed(filter, |f| f.updated_within = UpdatedWithin::Any),
        );
    }
    for repo in &filter.repos {
        add(
            repo.clone(),
            changed(filter, |f| f.repos.retain(|other| other != repo)),
        );
    }
    for author in &filter.authors {
        add(
            format!("By {author}"),
            changed(filter, |f| f.authors.retain(|other| other != author)),
        );
    }
    for label in &filter.labels {
        add(
            format!("Label {label}"),
            changed(filter, |f| f.labels.retain(|other| other != label)),
        );
    }
    chips
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(filter: ViewFilter) -> PullRequestsPaneView {
        PullRequestsPaneView {
            working_filter: filter,
            repo_scope: Some("acme/widgets".into()),
            repositories: ["acme/widgets".to_string()].into(),
            ..PullRequestsPaneView::default()
        }
    }

    fn filter_of(intent: Intent) -> ViewFilter {
        match intent {
            Intent::SetWorkingFilter(filter) => filter,
            other => panic!("expected a filter, got {other:?}"),
        }
    }

    #[test]
    fn removing_a_chip_clears_only_that_filter() {
        let pane = pane(ViewFilter {
            i_am_reviewer: true,
            review_states: vec![ReviewState::Pending, ReviewState::Approved],
            updated_within: UpdatedWithin::Last7d,
            ..ViewFilter::default()
        });
        let chips = filter_chips(&pane);
        assert_eq!(chips.len(), 5);
        assert!(matches!(
            (chips[0].remove)(),
            Intent::SetRepoScope { repo: None }
        ));
        let filter = filter_of((chips[2].remove)());
        assert_eq!(filter.review_states, [ReviewState::Approved]);
        assert!(filter.i_am_reviewer);
        let filter = filter_of((chips[4].remove)());
        assert_eq!(filter.updated_within, UpdatedWithin::Any);
    }

    #[test]
    fn choosing_a_checked_option_turns_it_off() {
        let pane = pane(ViewFilter {
            drafts: DraftFilter::DraftsOnly,
            ..ViewFilter::default()
        });
        let options = filter_options(&pane, &[]);
        let checked: Vec<_> = options.iter().filter(|option| option.checked).collect();
        assert_eq!(checked.len(), 2);
        assert_eq!(filter_of((checked[0].toggle)()).drafts, DraftFilter::All);
        assert!(matches!(
            (checked[1].toggle)(),
            Intent::SetRepoScope { repo: None }
        ));
    }
}
