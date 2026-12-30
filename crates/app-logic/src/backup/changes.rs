//! Public building blocks for integrations (issue #670): a consistent read of
//! the whole data set and a validated change set applied in one transaction.
//!
//! Both work on the typed v1 structures of the backup ([`Snapshot`]). The
//! change set goes through exactly the checks an imported file goes through
//! (Spec 0109, U5 references and cycles, U6 filter rules, F12 limits): the
//! result of applying the changes is validated as a whole, so a change set
//! cannot create anything a file could not. Nothing here writes a table
//! directly.

use std::collections::BTreeMap;

use base64::Engine;
use persistence_sqlite::{
    AiProviderRow, GroupRow, NoteRevisionRow, RuleRow, SecretRow, ServerRow, SqliteBackupStore,
    TagRow,
};
use uuid::Uuid;

use super::import::{host_key_records, reload_host_keys};
use super::validate::validate;
use super::{BackupOpError, HostKeyRow, Snapshot, SnapshotCounts, SnapshotToken};
use crate::host_key_store::DatabaseHostKeyStore;

/// One per-entry operation: insert-or-update the entry, or delete it by its
/// key (host keys differ per operation, see the variants).
#[derive(Debug, Clone, PartialEq)]
pub enum Change<Entry, Key> {
    /// Inserts the entry, or replaces the stored one with the same key. A
    /// host-key upsert replaces only the key of its own algorithm for the host
    /// and port; the host's keys of other algorithms stay.
    Upsert(Entry),
    /// Deletes the entry; deleting one that does not exist is a no-op. A
    /// host-key delete removes every key of the host and port.
    Delete(Key),
}

/// A set of changes per entity type. Within one type the operations apply in
/// list order. Keys: ids for servers, groups, rules, notes and AI providers;
/// server id and tag for tags; the owner reference for
/// secrets; host and port for host keys.
///
/// Deleting a server also removes its tags, notes with revisions, credentials
/// (`server:<id>:…`) and the rules bound to it, as the UI delete does; chat
/// history goes with it through the schema; deleting an AI provider likewise
/// removes its key, and a key that belongs to no provider is left out. Any
/// other entry that still refers to something that no longer exists makes the
/// whole set fail.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct ChangeSet {
    pub groups: Vec<Change<GroupRow, Uuid>>,
    pub servers: Vec<Change<ServerRow, Uuid>>,
    pub tags: Vec<Change<TagRow, (Uuid, String)>>,
    pub rules: Vec<Change<RuleRow, Uuid>>,
    pub notes: Vec<Change<NoteRevisionRow, Uuid>>,
    pub ai_providers: Vec<Change<AiProviderRow, Uuid>>,
    pub secrets: Vec<Change<SecretRow, String>>,
    pub host_keys: Vec<Change<HostKeyRow, (String, u16)>>,
}

/// What [`apply_changes`] reports: the counts of the content afterwards.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ApplySummary {
    pub counts: SnapshotCounts,
    /// The data and the trusted host keys are committed, but the running
    /// host-key store could not be reloaded: it refuses every host and every
    /// new trust decision until a reload succeeds or the app restarts.
    pub host_keys_reload_failed: bool,
}

/// Reads all user data as one consistent snapshot: every table in a single
/// read transaction, plus the trusted host keys. The content is exactly what
/// an export holds (Spec 0109, C1, C2).
pub async fn read_snapshot(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
) -> Result<Snapshot, BackupOpError> {
    Snapshot::read(store, host_keys).await
}

/// Applies `changes` in **one** database transaction. The content after the
/// changes must pass the validation of the import; otherwise, and on any
/// failure while writing, nothing changes. Host-key changes are written in
/// the same transaction (I5) and the running store reloads after the commit;
/// a reload that fails then is reported as [`ApplySummary::host_keys_reload_failed`],
/// not as an error, because the data is committed.
/// The data-change notification (views reload) fires for the affected kinds.
pub async fn apply_changes(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
    changes: &ChangeSet,
) -> Result<ApplySummary, BackupOpError> {
    apply_changes_with(store, host_keys, changes, &mut |_| false).await
}

/// As [`apply_changes`]; `abort_after` is asked after the steps "upsert" and
/// "delete" and fails the transaction when it returns `true` (tests).
pub async fn apply_changes_with(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
    changes: &ChangeSet,
    abort_after: &mut (dyn FnMut(&'static str) -> bool + Send),
) -> Result<ApplySummary, BackupOpError> {
    let result = run(store, host_keys, changes, None, abort_after).await;
    if let Err(err) = &result {
        tracing::warn!(result = ?err, "change set rejected; data unchanged");
    }
    result
}

/// As [`apply_changes`], with a precondition: `expected` is the
/// [`Snapshot::token`] of the snapshot the change set was computed from. The
/// token is compared with the content read inside the apply transaction (the
/// read that feeds the target); on a mismatch nothing is written, no
/// notification fires and the result is [`BackupOpError::Conflict`]. The check
/// only rejects; validation of the result is unchanged.
///
/// Host keys are part of the token and are read from the database inside the
/// same transaction, so an edit racing with the apply is caught too.
pub async fn apply_changes_expecting(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
    changes: &ChangeSet,
    expected: &SnapshotToken,
) -> Result<ApplySummary, BackupOpError> {
    let result = run(store, host_keys, changes, Some(expected), &mut |_| false).await;
    if let Err(err) = &result {
        tracing::warn!(result = ?err, "change set rejected; data unchanged");
    }
    result
}

/// Shared body of the `apply_changes*` functions: computes the target
/// content, validates it and writes it in one transaction, then reloads the
/// host-key store.
async fn run(
    store: &SqliteBackupStore,
    host_keys: &DatabaseHostKeyStore,
    changes: &ChangeSet,
    expected: Option<&SnapshotToken>,
    abort_after: &mut (dyn FnMut(&'static str) -> bool + Send),
) -> Result<ApplySummary, BackupOpError> {
    let mut counts = None;
    let mut host_keys_changed = false;
    store
        .apply_changes_with(
            |current, stored_keys| {
                // The trusted keys come from the transaction's own read, never
                // from the in-memory store: a concurrent import or change set
                // cannot be overwritten with a stale copy (I5).
                let current_keys = host_key_rows(stored_keys);
                let target_keys = merge_host_keys(&current_keys, &changes.host_keys)?;
                host_keys_changed = target_keys != current_keys;
                let current = Snapshot::from_parts(current.clone(), current_keys)?;
                if expected.is_some_and(|t| *t != current.token()) {
                    return Err(BackupOpError::Conflict);
                }
                let mut target = target_snapshot(current, changes, target_keys);
                target.limit_then_leave_out_unowned()?;
                validate(&target)?;
                let records = host_keys_changed
                    .then(|| host_key_records(&target.host_keys))
                    .transpose()?;
                counts = Some(target.counts());
                Ok::<_, BackupOpError>((target.to_database(), records))
            },
            &chrono::Utc::now().to_rfc3339(),
            abort_after,
        )
        .await?;

    // The data is committed; a failed reload is reported in the summary.
    let host_keys_reload_failed = host_keys_changed && !reload_host_keys(host_keys).await;
    Ok(ApplySummary {
        counts: counts.unwrap_or_default(),
        host_keys_reload_failed,
    })
}

/// The stored trusted keys as snapshot rows, in the order of
/// `DatabaseHostKeyStore::entries` so that the snapshot token is the same.
fn host_key_rows(records: &[persistence_sqlite::HostKeyRecord]) -> Vec<HostKeyRow> {
    sorted_rows(
        records
            .iter()
            .map(|(host, port, _, raw)| (host.clone(), *port, raw.clone()))
            .collect(),
    )
}

/// Sorts the keys like `DatabaseHostKeyStore::entries` and encodes them as
/// snapshot rows.
fn sorted_rows(mut rows: Vec<(String, u16, Vec<u8>)>) -> Vec<HostKeyRow> {
    let b64 = base64::engine::general_purpose::STANDARD;
    rows.sort();
    rows.into_iter()
        .map(|(host, port, raw)| HostKeyRow {
            host,
            port,
            raw_key: b64.encode(raw),
        })
        .collect()
}

/// The trusted keys after the host-key changes: an upsert replaces the key of
/// the same host, port and algorithm and leaves the host's other algorithms
/// alone; a delete removes every key of the host and port.
fn merge_host_keys(
    current: &[HostKeyRow],
    changes: &[Change<HostKeyRow, (String, u16)>],
) -> Result<Vec<HostKeyRow>, BackupOpError> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let decode = |row: &HostKeyRow| {
        b64.decode(&row.raw_key)
            .map_err(|_| BackupOpError::HostKeys)
            .map(|raw| {
                let algo = crate::host_key_store::algorithm_key(&raw);
                ((row.host.clone(), row.port, algo), raw)
            })
    };
    let mut map: BTreeMap<(String, u16, String), Vec<u8>> =
        current.iter().map(decode).collect::<Result<_, _>>()?;
    for change in changes {
        match change {
            Change::Upsert(row) => {
                let (key, raw) = decode(row)?;
                map.insert(key, raw);
            }
            Change::Delete((host, port)) => {
                map.retain(|(h, p, _), _| !(h == host && p == port));
            }
        }
    }
    Ok(sorted_rows(
        map.into_iter()
            .map(|((host, port, _), raw)| (host, port, raw))
            .collect(),
    ))
}

/// Applies per-entry operations to `rows`, keyed by `key`; the result is
/// ordered by key.
fn apply<T, K: Ord + Clone>(rows: Vec<T>, changes: &[Change<T, K>], key: impl Fn(&T) -> K) -> Vec<T>
where
    T: Clone,
{
    let mut map: BTreeMap<K, T> = rows.into_iter().map(|r| (key(&r), r)).collect();
    for c in changes {
        match c {
            Change::Upsert(row) => {
                map.insert(key(row), row.clone());
            }
            Change::Delete(k) => {
                map.remove(k);
            }
        }
    }
    map.into_values().collect()
}

/// The complete content after the change set, including the cascade of
/// deleted servers.
fn target_snapshot(current: Snapshot, changes: &ChangeSet, host_keys: Vec<HostKeyRow>) -> Snapshot {
    let old_servers: Vec<Uuid> = current.servers.iter().map(|s| s.id).collect();
    let mut t = Snapshot {
        groups: apply(current.groups, &changes.groups, |g| g.id),
        servers: apply(current.servers, &changes.servers, |s| s.id),
        tags: apply(current.tags, &changes.tags, |t| {
            (t.server_id, t.tag.clone())
        }),
        rules: apply(current.rules, &changes.rules, |r| r.id),
        notes: apply(current.notes, &changes.notes, |n| n.id),
        ai_providers: apply(current.ai_providers, &changes.ai_providers, |a| a.id),
        secrets: apply(current.secrets, &changes.secrets, |s| s.owner_ref.clone()),
        host_keys,
        // Not part of a change set: carried through unchanged.
        security_settings: current.security_settings,
    };
    let alive: std::collections::HashSet<Uuid> = t.servers.iter().map(|s| s.id).collect();
    let gone: std::collections::HashSet<Uuid> = old_servers
        .into_iter()
        .filter(|id| !alive.contains(id))
        .collect();
    if !gone.is_empty() {
        t.tags.retain(|x| !gone.contains(&x.server_id));
        t.notes
            .retain(|n| !(n.target_type == "server" && gone.contains(&n.target_id)));
        t.rules.retain(|r| {
            !(r.scope_type == "server"
                && r.scope_value
                    .as_deref()
                    .and_then(|v| Uuid::parse_str(v).ok())
                    .is_some_and(|id| gone.contains(&id)))
        });
        t.secrets.retain(|s| {
            !gone
                .iter()
                .any(|id| s.owner_ref.starts_with(&format!("server:{id}:")))
        });
    }
    t
}
