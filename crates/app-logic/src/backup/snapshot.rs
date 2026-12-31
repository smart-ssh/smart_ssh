//! The typed v1 snapshot of all backup content (Spec 0109, F10, F11, C1, C2).

use base64::Engine;
use persistence_sqlite::{
    AiProviderRow, DatabaseSnapshot, GroupRow, NoteRevisionRow, RuleRow, SecretRow, ServerRow,
    SqliteBackupStore, TagRow,
};
use serde::{Deserialize, Serialize};
use ssh_manager_core::backup::Section;

use super::BackupOpError;
use crate::host_key_store::DatabaseHostKeyStore;

/// Section types of format version 1 (F10); all but the security settings
/// (below) are required and version 1.
const SECTION_SERVERS: u16 = 1;
const SECTION_GROUPS: u16 = 2;
const SECTION_TAGS: u16 = 3;
const SECTION_RULES: u16 = 4;
const SECTION_NOTES: u16 = 5;
const SECTION_AI_PROVIDERS: u16 = 6;
const SECTION_SECRETS: u16 = 7;
const SECTION_HOST_KEYS: u16 = 8;
/// Optional (F7): older backups do not have it and an older program may skip it.
const SECTION_SECURITY_SETTINGS: u16 = 9;
const SECTION_VERSION: u16 = 1;

/// The section types this program understands (for `open`).
pub const KNOWN_SECTIONS: &[u16] = &[
    SECTION_SERVERS,
    SECTION_GROUPS,
    SECTION_TAGS,
    SECTION_RULES,
    SECTION_NOTES,
    SECTION_AI_PROVIDERS,
    SECTION_SECRETS,
    SECTION_HOST_KEYS,
    SECTION_SECURITY_SETTINGS,
];

/// A trusted host key. The key blob is base64 (JSON has no byte strings).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostKeyRow {
    pub host: String,
    pub port: u16,
    pub raw_key: String,
}

/// One security setting (Spec 0101, A12.1). The MCP token is never part of it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SecuritySettingEntry {
    pub key: String,
    pub value: serde_json::Value,
}

/// Row counts only; safe to log.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SnapshotCounts {
    pub servers: usize,
    pub groups: usize,
    pub tags: usize,
    pub rules: usize,
    pub notes: usize,
    pub ai_providers: usize,
    pub secrets: usize,
    pub host_keys: usize,
}

/// Everything a full backup holds, read at one point in time. All references
/// are UUIDs (F11). Public so that the import and other features needing a
/// consistent snapshot can reuse it.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct Snapshot {
    pub servers: Vec<ServerRow>,
    pub groups: Vec<GroupRow>,
    pub tags: Vec<TagRow>,
    pub rules: Vec<RuleRow>,
    pub notes: Vec<NoteRevisionRow>,
    pub ai_providers: Vec<AiProviderRow>,
    pub secrets: Vec<SecretRow>,
    pub host_keys: Vec<HostKeyRow>,
    /// `None` when the section is absent: an older backup, an export while the
    /// move is pending, or an export with an invalid stored value. An import
    /// leaves the local security settings alone, except that MCP allow-list
    /// entries without a server are dropped.
    pub security_settings: Option<Vec<SecuritySettingEntry>>,
}

/// Opaque digest of a [`Snapshot`]'s content (SHA-256 over a canonical,
/// order-independent encoding of every entry, including host keys). Secrets
/// enter only as a per-entry digest. Nothing is stored; it is recomputed from
/// the content. Its `Debug` output shows only the first six bytes of the digest,
/// which reveals nothing about the content.
#[derive(Clone, PartialEq, Eq)]
pub struct SnapshotToken([u8; 32]);

impl std::fmt::Debug for SnapshotToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SnapshotToken(")?;
        for b in &self.0[..6] {
            write!(f, "{b:02x}")?;
        }
        f.write_str("…)")
    }
}

/// The security settings of `db` as stored, in key order, whatever their
/// shape; a value that is not JSON is damage.
pub(super) fn stored_settings(
    db: &DatabaseSnapshot,
) -> Result<Vec<SecuritySettingEntry>, BackupOpError> {
    let mut entries = db
        .security_settings
        .iter()
        .flatten()
        .map(|r| {
            serde_json::from_str(&r.value)
                .map(|value| SecuritySettingEntry {
                    key: r.key.clone(),
                    value,
                })
                .map_err(|_| BackupOpError::Invalid("a security setting is damaged"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    entries.sort_by(|a, b| a.key.cmp(&b.key));
    Ok(entries)
}

/// The trusted host keys in the form the backup stores them. While the store
/// cannot show what is stored, its map is empty although keys exist: a backup
/// built from it would silently lack them, so this refuses
/// (`entries_unless_restart_required` checks under the same lock as the read).
pub(super) fn host_key_rows(
    host_keys: &DatabaseHostKeyStore,
) -> Result<Vec<HostKeyRow>, BackupOpError> {
    let b64 = base64::engine::general_purpose::STANDARD;
    let entries = host_keys
        .entries_unless_restart_required()
        .ok_or(BackupOpError::HostKeysRestart)?;
    Ok(entries
        .into_iter()
        .map(|(host, port, raw)| HostKeyRow {
            host,
            port,
            raw_key: b64.encode(raw),
        })
        .collect())
}

impl Snapshot {
    /// The content token for optimistic-concurrency checks
    /// (`apply_changes_expecting`). Equal content gives an equal token
    /// regardless of row order.
    pub fn token(&self) -> SnapshotToken {
        use sha2::{Digest, Sha256};
        fn digest_line(line: &[u8]) -> [u8; 32] {
            Sha256::digest(line).into()
        }
        fn section<T: Serialize>(
            h: &mut Sha256,
            name: &str,
            rows: &[T],
            line: impl Fn(&T) -> Vec<u8>,
        ) {
            let mut lines: Vec<[u8; 32]> = rows.iter().map(|r| digest_line(&line(r))).collect();
            lines.sort_unstable();
            h.update((name.len() as u64).to_be_bytes());
            h.update(name.as_bytes());
            h.update((lines.len() as u64).to_be_bytes());
            for l in lines {
                h.update(l);
            }
        }
        fn json<T: Serialize>(r: &T) -> Vec<u8> {
            // Rows are plain data, so serialization does not fail; the
            // fallback is a fixed marker rather than a panic.
            serde_json::to_vec(r).unwrap_or_else(|_| b"\0unserializable".to_vec())
        }
        let mut h = Sha256::new();
        section(&mut h, "servers", &self.servers, json);
        section(&mut h, "groups", &self.groups, json);
        section(&mut h, "tags", &self.tags, json);
        section(&mut h, "rules", &self.rules, json);
        section(&mut h, "notes", &self.notes, json);
        section(&mut h, "ai_providers", &self.ai_providers, json);
        section(&mut h, "secrets", &self.secrets, |s| {
            // Own digest so the plaintext never sits in a serialized buffer.
            let mut d = Sha256::new();
            d.update((s.owner_ref.len() as u64).to_be_bytes());
            d.update(s.owner_ref.as_bytes());
            d.update(s.value.as_bytes());
            d.finalize().to_vec()
        });
        section(&mut h, "host_keys", &self.host_keys, json);
        section(
            &mut h,
            "security_settings",
            self.security_settings.as_deref().unwrap_or(&[]),
            json,
        );
        SnapshotToken(h.finalize().into())
    }

    /// Reads the database in one read transaction (X2) and the trusted host
    /// keys in the same call. The host keys are read first; both reads are
    /// part of this single call and nothing else happens in between.
    pub async fn read(
        store: &SqliteBackupStore,
        host_keys: &DatabaseHostKeyStore,
    ) -> Result<Snapshot, BackupOpError> {
        Ok(Self::read_with_stored_settings(store, host_keys).await?.0)
    }

    /// As [`Self::read`], plus the security settings exactly as stored (the
    /// same read): the snapshot leaves the section out when a stored value has
    /// the wrong shape, and the import preview still has to name what it would
    /// replace.
    pub async fn read_with_stored_settings(
        store: &SqliteBackupStore,
        host_keys: &DatabaseHostKeyStore,
    ) -> Result<(Snapshot, Vec<SecuritySettingEntry>), BackupOpError> {
        let host_keys = host_key_rows(host_keys)?;
        let db = store.read_snapshot().await?;
        let stored = stored_settings(&db)?;
        Ok((Snapshot::from_parts(db, host_keys)?, stored))
    }

    /// Builds a snapshot from the database rows and the host keys. A damaged
    /// security setting is an error; one of the wrong shape leaves the whole
    /// security-settings section out (`None`).
    pub fn from_parts(
        db: DatabaseSnapshot,
        host_keys: Vec<HostKeyRow>,
    ) -> Result<Snapshot, BackupOpError> {
        let mut db = db;
        let security_settings = match db.security_settings.take() {
            None => None,
            Some(rows) => {
                let mut entries = Vec::with_capacity(rows.len());
                let mut all_valid = true;
                for r in rows {
                    // A stored value that is not JSON is damage, not "no setting".
                    let value = serde_json::from_str(&r.value)
                        .map_err(|_| BackupOpError::Invalid("a security setting is damaged"))?;
                    all_valid &= crate::security_settings::is_valid_setting(&r.key, &value);
                    entries.push(SecuritySettingEntry { key: r.key, value });
                }
                if all_valid {
                    Some(entries)
                } else {
                    // The import refuses a value of the wrong shape and replaces
                    // the section wholesale. Leaving out just that entry would
                    // delete a value that may still apply locally (e.g. tags), so
                    // the whole section stays out and the importing device keeps
                    // its own settings.
                    tracing::warn!(
                        "a stored security setting has an invalid shape; the security settings are left out of the backup"
                    );
                    None
                }
            }
        };
        let mut snapshot = Snapshot {
            servers: std::mem::take(&mut db.servers),
            groups: std::mem::take(&mut db.groups),
            tags: std::mem::take(&mut db.tags),
            rules: std::mem::take(&mut db.rules),
            notes: std::mem::take(&mut db.notes),
            ai_providers: std::mem::take(&mut db.ai_providers),
            secrets: std::mem::take(&mut db.secrets),
            host_keys,
            security_settings,
        };
        snapshot.leave_out_unowned_provider_keys();
        Ok(snapshot)
    }

    /// Runs the credential limits on the content as read, then leaves out the
    /// entries of [`Self::leave_out_unowned_provider_keys`].
    pub(super) fn limit_then_leave_out_unowned(&mut self) -> Result<(), BackupOpError> {
        super::validate::validate_secret_limits(self)?;
        self.leave_out_unowned_provider_keys();
        Ok(())
    }

    /// Leaves out every `ai-provider:` entry that is not exactly
    /// `ai-provider:<id>` of a provider in this snapshot (Spec 0109, C5).
    /// Nothing uses such an entry, and it must neither fail an export nor a
    /// change set. Never an error; returns the number left out and logs it
    /// (no reference, no value). Entries of servers are not touched.
    pub(super) fn leave_out_unowned_provider_keys(&mut self) -> usize {
        let keys: std::collections::HashSet<String> = self
            .ai_providers
            .iter()
            .map(|a| format!("ai-provider:{}", a.id))
            .collect();
        let before = self.secrets.len();
        self.secrets
            .retain(|s| !s.owner_ref.starts_with("ai-provider:") || keys.contains(&s.owner_ref));
        let left_out = before - self.secrets.len();
        if left_out > 0 {
            tracing::info!(
                left_out,
                "entries that belong to no AI provider are left out of the backup content"
            );
        }
        left_out
    }

    /// Row counts per section, safe to log.
    pub fn counts(&self) -> SnapshotCounts {
        SnapshotCounts {
            servers: self.servers.len(),
            groups: self.groups.len(),
            tags: self.tags.len(),
            rules: self.rules.len(),
            notes: self.notes.len(),
            ai_providers: self.ai_providers.len(),
            secrets: self.secrets.len(),
            host_keys: self.host_keys.len(),
        }
    }

    /// One section per type (F10), payload as JSON of the typed rows.
    pub fn to_sections(&self) -> Result<Vec<Section>, BackupOpError> {
        fn section<T: Serialize>(kind: u16, rows: &[T]) -> Result<Section, BackupOpError> {
            let payload = serde_json::to_vec(rows).map_err(|_| {
                BackupOpError::Format(ssh_manager_core::backup::BackupError::InvalidInput(
                    "snapshot",
                ))
            })?;
            Ok(Section::new(kind, SECTION_VERSION, true, payload))
        }
        let mut sections = vec![
            section(SECTION_SERVERS, &self.servers)?,
            section(SECTION_GROUPS, &self.groups)?,
            section(SECTION_TAGS, &self.tags)?,
            section(SECTION_RULES, &self.rules)?,
            section(SECTION_NOTES, &self.notes)?,
            section(SECTION_AI_PROVIDERS, &self.ai_providers)?,
            section(SECTION_SECRETS, &self.secrets)?,
            section(SECTION_HOST_KEYS, &self.host_keys)?,
        ];
        if let Some(settings) = &self.security_settings {
            let mut s = section(SECTION_SECURITY_SETTINGS, settings)?;
            s.required = false;
            sections.push(s);
        }
        Ok(sections)
    }

    /// Strict inverse of [`Self::to_sections`]: every section exactly once,
    /// version 1, unknown fields and wrong types are errors (U2).
    pub fn from_sections(sections: &[Section]) -> Result<Snapshot, BackupOpError> {
        fn parse<T: for<'de> Deserialize<'de>>(
            sections: &[Section],
            kind: u16,
        ) -> Result<Vec<T>, BackupOpError> {
            let bad = || BackupOpError::Format(ssh_manager_core::backup::BackupError::CannotOpen);
            let mut found = sections.iter().filter(|s| s.kind == kind);
            let section = found.next().ok_or_else(bad)?;
            if found.next().is_some() || section.version != SECTION_VERSION {
                return Err(bad());
            }
            serde_json::from_slice(&section.payload).map_err(|_| bad())
        }
        let security_settings = if sections.iter().any(|s| s.kind == SECTION_SECURITY_SETTINGS) {
            Some(parse(sections, SECTION_SECURITY_SETTINGS)?)
        } else {
            None
        };
        Ok(Snapshot {
            servers: parse(sections, SECTION_SERVERS)?,
            groups: parse(sections, SECTION_GROUPS)?,
            tags: parse(sections, SECTION_TAGS)?,
            rules: parse(sections, SECTION_RULES)?,
            notes: parse(sections, SECTION_NOTES)?,
            ai_providers: parse(sections, SECTION_AI_PROVIDERS)?,
            secrets: parse(sections, SECTION_SECRETS)?,
            host_keys: parse(sections, SECTION_HOST_KEYS)?,
            security_settings,
        })
    }
}
