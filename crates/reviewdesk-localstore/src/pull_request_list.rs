use std::collections::HashMap;

use chrono::{DateTime, Utc};
use reviewdesk_core::{
    CheckRollupState, DraftFilter, LocalStoreError, PullRequestFacts, PullRequestLabel,
    PullRequestListItem, PullRequestListQuery, PullRequestListSortField, ReviewState,
    SortDirection,
};
use turso::Connection;

use crate::error::{in_transaction, map_other};

pub async fn sync_pull_requests(
    conn: &Connection,
    items: &[PullRequestListItem],
) -> Result<(), LocalStoreError> {
    in_transaction(conn, async {
        for item in items {
            upsert_item(conn, item).await?;
        }
        reconcile(conn, items).await
    })
    .await
}

pub async fn upsert_item(
    conn: &Connection,
    item: &PullRequestListItem,
) -> Result<(), LocalStoreError> {
    let review_state = encode_review_state(item.review_state);
    let updated_at = item.updated_at.to_rfc3339();
    let is_draft = if item.is_draft { 1i64 } else { 0 };

    conn.execute(
        "
insert into reviewdesk_pull_request_list_items (
    id, title, web_url, updated_at, author_login, author_avatar_url, repo_label, review_state, is_draft,
    checks, additions, deletions, drafts, conflicts, awaits_viewer
) values (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
on conflict(id) do update set
    title = excluded.title,
    web_url = excluded.web_url,
    updated_at = excluded.updated_at,
    author_login = excluded.author_login,
    author_avatar_url = excluded.author_avatar_url,
    repo_label = excluded.repo_label,
    review_state = excluded.review_state,
    is_draft = excluded.is_draft,
    checks = excluded.checks,
    additions = excluded.additions,
    deletions = excluded.deletions,
    drafts = excluded.drafts,
    conflicts = excluded.conflicts,
    awaits_viewer = excluded.awaits_viewer
",
        (
            item.id.as_str(),
            item.title.as_str(),
            item.web_url.as_str(),
            updated_at.as_str(),
            item.author_login.as_str(),
            item.author_avatar_url.as_deref(),
            item.repo_label.as_str(),
            review_state.as_str(),
            is_draft,
            encode_checks(item.facts.checks),
            i64::from(item.facts.additions),
            i64::from(item.facts.deletions),
            i64::from(item.facts.drafts),
            i64::from(item.facts.conflicts),
            i64::from(item.facts.awaits_viewer),
        ),
    )
    .await
    .map_err(map_other)?;

    conn.execute(
        "delete from reviewdesk_pull_request_list_item_labels where pull_request_list_item_id = ?1",
        [item.id.as_str()],
    )
    .await
    .map_err(map_other)?;

    for label in &item.labels {
        conn.execute(
            "
insert into reviewdesk_pull_request_list_item_labels (pull_request_list_item_id, name, color)
values (?1, ?2, ?3)
",
            (item.id.as_str(), label.name.as_str(), label.color.as_str()),
        )
        .await
        .map_err(map_other)?;
    }

    Ok(())
}

async fn reconcile(
    conn: &Connection,
    items: &[PullRequestListItem],
) -> Result<(), LocalStoreError> {
    if items.is_empty() {
        conn.execute("delete from reviewdesk_pull_request_list_items", ())
            .await
            .map_err(map_other)?;
        return Ok(());
    }

    let mut stmt = conn
        .prepare("delete from reviewdesk_pull_request_list_items where id = ?1")
        .await
        .map_err(map_other)?;

    let keep: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let mut rows = conn
        .query("select id from reviewdesk_pull_request_list_items", ())
        .await
        .map_err(map_other)?;

    let mut stale = Vec::new();
    while let Some(row) = rows.next().await.map_err(map_other)? {
        let id = row
            .get_value(0)
            .map_err(|e| LocalStoreError::other(e.to_string()))?;
        let id = value_to_string(&id)?;
        if !keep.contains(id.as_str()) {
            stale.push(id);
        }
    }

    for id in stale {
        stmt.execute([id.as_str()]).await.map_err(map_other)?;
    }

    Ok(())
}

pub async fn query_pull_requests(
    conn: &Connection,
    query: &PullRequestListQuery,
) -> Result<Vec<PullRequestListItem>, LocalStoreError> {
    let (sql, params) = build_list_sql(query)?;
    let mut rows = conn.query(&sql, params).await.map_err(map_other)?;

    let mut items = Vec::new();
    let mut ids = Vec::new();
    while let Some(row) = rows.next().await.map_err(map_other)? {
        let (item, id) = row_to_pull_request_list_item(&row)?;
        items.push(item);
        ids.push(id);
    }

    if ids.is_empty() {
        return Ok(items);
    }

    let labels = load_labels(conn, &ids).await?;
    for item in &mut items {
        item.labels = labels.get(item.id.as_str()).cloned().unwrap_or_default();
    }

    Ok(items)
}

fn build_list_sql(
    query: &PullRequestListQuery,
) -> Result<(String, Vec<turso::Value>), LocalStoreError> {
    let mut clauses = Vec::new();
    let mut params: Vec<turso::Value> = Vec::new();

    match query.filter.options.drafts {
        DraftFilter::ReadyOnly => clauses.push("is_draft = 0".to_string()),
        DraftFilter::DraftsOnly => clauses.push("is_draft = 1".to_string()),
        DraftFilter::All => {}
    }

    if let Some(repo) = &query.filter.repo_label {
        params.push(turso::Value::Text(repo.clone()));
        clauses.push(format!("repo_label = ?{}", params.len()));
    }
    if let Some(author) = &query.filter.author_login {
        params.push(turso::Value::Text(author.clone()));
        clauses.push(format!("author_login = ?{}", params.len()));
    }
    if let Some(state) = query.filter.review_state {
        params.push(turso::Value::Text(encode_review_state(state)));
        clauses.push(format!("review_state = ?{}", params.len()));
    }
    if let Some(label) = &query.filter.has_label {
        params.push(turso::Value::Text(label.clone()));
        clauses.push(format!(
            "exists (select 1 from reviewdesk_pull_request_list_item_labels l where l.pull_request_list_item_id = reviewdesk_pull_request_list_items.id and l.name = ?{})",
            params.len()
        ));
    }

    let order = match (query.sort.field, query.sort.direction) {
        (PullRequestListSortField::UpdatedAt, SortDirection::Desc) => "updated_at desc",
        (PullRequestListSortField::UpdatedAt, SortDirection::Asc) => "updated_at asc",
    };

    let where_sql = if clauses.is_empty() {
        String::new()
    } else {
        format!(" where {}", clauses.join(" and "))
    };

    let sql = format!(
        "select id, title, web_url, updated_at, author_login, author_avatar_url, repo_label, review_state, is_draft, checks, additions, deletions, drafts, conflicts, awaits_viewer from reviewdesk_pull_request_list_items{where_sql} order by {order}"
    );

    Ok((sql, params))
}

async fn load_labels(
    conn: &Connection,
    ids: &[String],
) -> Result<HashMap<String, Vec<PullRequestLabel>>, LocalStoreError> {
    let mut map: HashMap<String, Vec<PullRequestLabel>> = HashMap::new();
    for id in ids {
        let mut rows = conn
            .query(
                "select name, color from reviewdesk_pull_request_list_item_labels where pull_request_list_item_id = ?1 order by name",
                [id.as_str()],
            )
            .await
            .map_err(map_other)?;
        while let Some(row) = rows.next().await.map_err(map_other)? {
            let name = value_to_string(
                &row.get_value(0)
                    .map_err(|e| LocalStoreError::other(e.to_string()))?,
            )?;
            let color = value_to_string(
                &row.get_value(1)
                    .map_err(|e| LocalStoreError::other(e.to_string()))?,
            )?;
            map.entry(id.clone())
                .or_default()
                .push(PullRequestLabel { name, color });
        }
    }
    Ok(map)
}

fn row_to_pull_request_list_item(
    row: &turso::Row,
) -> Result<(PullRequestListItem, String), LocalStoreError> {
    use reviewdesk_core::PullRequestId;

    let id = value_to_string(
        &row.get_value(0)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let title = value_to_string(
        &row.get_value(1)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let web_url = value_to_string(
        &row.get_value(2)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let updated_raw = value_to_string(
        &row.get_value(3)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let author_login = value_to_string(
        &row.get_value(4)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let author_avatar_url = optional_string(
        row.get_value(5)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let repo_label = value_to_string(
        &row.get_value(6)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?;
    let review_state = decode_review_state(&value_to_string(
        &row.get_value(7)
            .map_err(|e| LocalStoreError::other(e.to_string()))?,
    )?)?;
    let is_draft = match row
        .get_value(8)
        .map_err(|e| LocalStoreError::other(e.to_string()))?
    {
        turso::Value::Integer(v) => v != 0,
        _ => false,
    };

    let updated_at = DateTime::parse_from_rfc3339(&updated_raw)
        .map_err(|e| LocalStoreError::other(e.to_string()))?
        .with_timezone(&Utc);

    let pr_id =
        PullRequestId::new(id.clone()).map_err(|e| LocalStoreError::other(e.to_string()))?;

    let item = PullRequestListItem {
        id: pr_id,
        title,
        web_url,
        updated_at,
        author_login,
        author_avatar_url,
        repo_label,
        labels: Vec::new(),
        review_state,
        is_draft,
        facts: PullRequestFacts {
            checks: decode_checks(&value_to_string(&column(row, 9)?)?),
            additions: count(row, 10)?,
            deletions: count(row, 11)?,
            drafts: count(row, 12)?,
            conflicts: count(row, 13)? != 0,
            awaits_viewer: count(row, 14)? != 0,
        },
    };

    Ok((item, id))
}

fn value_to_string(value: &turso::Value) -> Result<String, LocalStoreError> {
    match value {
        turso::Value::Text(s) => Ok(s.clone()),
        turso::Value::Integer(i) => Ok(i.to_string()),
        turso::Value::Null => Ok(String::new()),
        _ => Err(LocalStoreError::other("unexpected column type")),
    }
}

fn optional_string(value: turso::Value) -> Result<Option<String>, LocalStoreError> {
    match value {
        turso::Value::Null => Ok(None),
        other => Ok(Some(value_to_string(&other)?)),
    }
}

fn column(row: &turso::Row, ix: usize) -> Result<turso::Value, LocalStoreError> {
    row.get_value(ix)
        .map_err(|e| LocalStoreError::other(e.to_string()))
}

fn count(row: &turso::Row, ix: usize) -> Result<u32, LocalStoreError> {
    match column(row, ix)? {
        turso::Value::Integer(value) => Ok(u32::try_from(value).unwrap_or_default()),
        _ => Err(LocalStoreError::other("unexpected column type")),
    }
}

fn encode_checks(checks: CheckRollupState) -> &'static str {
    match checks {
        CheckRollupState::Absent => "absent",
        CheckRollupState::Success => "success",
        CheckRollupState::Pending => "pending",
        CheckRollupState::Failure => "failure",
        CheckRollupState::Error => "error",
    }
}

fn decode_checks(raw: &str) -> CheckRollupState {
    match raw {
        "success" => CheckRollupState::Success,
        "pending" => CheckRollupState::Pending,
        "failure" => CheckRollupState::Failure,
        "error" => CheckRollupState::Error,
        _ => CheckRollupState::Absent,
    }
}

fn encode_review_state(state: ReviewState) -> String {
    match state {
        ReviewState::Pending => "pending",
        ReviewState::Approved => "approved",
        ReviewState::ChangesRequested => "changes_requested",
        ReviewState::Commented => "commented",
        ReviewState::Dismissed => "dismissed",
        ReviewState::Unknown => "unknown",
    }
    .to_string()
}

fn decode_review_state(raw: &str) -> Result<ReviewState, LocalStoreError> {
    Ok(match raw {
        "pending" => ReviewState::Pending,
        "approved" => ReviewState::Approved,
        "changes_requested" => ReviewState::ChangesRequested,
        "commented" => ReviewState::Commented,
        "dismissed" => ReviewState::Dismissed,
        "unknown" => ReviewState::Unknown,
        _ => ReviewState::Unknown,
    })
}
