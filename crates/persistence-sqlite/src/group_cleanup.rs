//! Cleanup helpers for deleting a group or a server (issue #2080).

use ssh_manager_core::profiles::GroupId;

use crate::store::backend_err;

type ProfileResult<T> = ssh_manager_core::profiles::ProfileResult<T>;

/// Ids of the group and all its descendants, collected before the delete
/// because the cascade removes the child rows.
async fn subtree_ids(
    tx: &mut sqlx::SqliteConnection,
    id: &GroupId,
) -> ProfileResult<Vec<uuid::Uuid>> {
    Ok(sqlx::query_scalar::<_, String>(
        "WITH RECURSIVE sub(id) AS ( \
             SELECT id FROM groups WHERE id = ? \
             UNION SELECT g.id FROM groups g JOIN sub ON g.parent_id = sub.id) \
         SELECT id FROM sub",
    )
    .bind(id.0.to_string())
    .fetch_all(&mut *tx)
    .await
    .map_err(backend_err)?
    .iter()
    .filter_map(|raw| uuid::Uuid::parse_str(raw).ok())
    .collect())
}

/// Deletes the note revisions of the group and all its descendants. The match
/// is on the parsed id (as in backup validation), so a row that spells the id
/// differently goes too.
pub(crate) async fn delete_note_revisions(
    tx: &mut sqlx::SqliteConnection,
    group: &GroupId,
) -> ProfileResult<()> {
    let groups = subtree_ids(tx, group).await?;
    delete_rows_of_targets(
        tx,
        "note_revisions",
        "target_id",
        "target_type",
        "group",
        &groups,
    )
    .await
}

/// Deletes the rows of `table` whose `kind_col` equals `kind` and whose
/// `id_col` parses to one of `ids` (any spelling `Uuid::parse_str` accepts).
/// Table and column names and `kind` are constants of the callers, never input.
pub(crate) async fn delete_rows_of_targets(
    tx: &mut sqlx::SqliteConnection,
    table: &'static str,
    id_col: &'static str,
    kind_col: &'static str,
    kind: &'static str,
    ids: &[uuid::Uuid],
) -> ProfileResult<()> {
    let spellings: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(format!(
        "SELECT DISTINCT {id_col} FROM {table} WHERE {kind_col} = '{kind}' AND {id_col} IS NOT NULL"
    )))
    .fetch_all(&mut *tx)
    .await
    .map_err(backend_err)?;
    for spelling in spellings.into_iter().filter(|raw| {
        uuid::Uuid::parse_str(raw)
            .ok()
            .is_some_and(|u| ids.contains(&u))
    }) {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DELETE FROM {table} WHERE {kind_col} = '{kind}' AND {id_col} = ?"
        )))
        .bind(spelling)
        .execute(&mut *tx)
        .await
        .map_err(backend_err)?;
    }
    Ok(())
}
