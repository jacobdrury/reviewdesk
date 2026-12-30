use reviewdesk_core::LocalStoreError;
use turso::{Connection, Error as TursoError};

/// Runs `work` in one transaction, so it reaches the disk once.
pub async fn in_transaction(
    conn: &Connection,
    work: impl Future<Output = Result<(), LocalStoreError>>,
) -> Result<(), LocalStoreError> {
    conn.execute("begin", ()).await.map_err(map_other)?;
    let result = work.await;
    let end = if result.is_ok() { "commit" } else { "rollback" };
    let ended = conn.execute(end, ()).await.map_err(map_other);
    result?;
    ended?;
    Ok(())
}

pub fn map_open(path: &std::path::Path, err: TursoError) -> LocalStoreError {
    LocalStoreError::open(path.display().to_string(), err.to_string())
}

pub fn map_migration(err: TursoError) -> LocalStoreError {
    LocalStoreError::migration(err.to_string())
}

pub fn map_other(err: TursoError) -> LocalStoreError {
    LocalStoreError::other(err.to_string())
}
