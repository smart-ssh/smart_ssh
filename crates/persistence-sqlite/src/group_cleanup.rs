//! Cleanup helpers for deleting a group (issue #2080).

use ssh_manager_core::profiles::GroupId;

use crate::store::{backend_err, delete_rows_of_targets};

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
