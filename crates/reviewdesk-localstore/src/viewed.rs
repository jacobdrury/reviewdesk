use reviewdesk_core::{LocalStoreError, PullRequestId, ViewedFiles};
use turso::Connection;

use crate::error::map_other;

pub async fn put_viewed_files(
    conn: &Connection,
    id: &PullRequestId,
    files: &ViewedFiles,
) -> Result<(), LocalStoreError> {
    let json = serde_json::to_string(files).map_err(|e| LocalStoreError::other(e.to_string()))?;
    conn.execute(
        "
insert into pull_request_viewed_files (pull_request_id, files_json)
values (?1, ?2)
on conflict(pull_request_id) do update set files_json = excluded.files_json
",
        (id.as_str(), json.as_str()),
    )
    .await
    .map_err(map_other)?;
    Ok(())
}

pub async fn get_viewed_files(
    conn: &Connection,
    id: &PullRequestId,
) -> Result<ViewedFiles, LocalStoreError> {
    let mut rows = conn
        .query(
            "select files_json from pull_request_viewed_files where pull_request_id = ?1",
            [id.as_str()],
        )
        .await
        .map_err(map_other)?;
    let Some(row) = rows.next().await.map_err(map_other)? else {
        return Ok(ViewedFiles::new());
    };
    let json: String = row
        .get(0)
        .map_err(|e| LocalStoreError::other(e.to_string()))?;
    serde_json::from_str(&json).map_err(|e| LocalStoreError::other(e.to_string()))
}
