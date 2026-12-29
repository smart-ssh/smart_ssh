use serde::{Deserialize, Serialize};
use uuid::Uuid;

use super::is_false;

/// Row of `servers`. `auth_method` is the stored JSON text, as is (C3:
/// a key file is exported as the path the record holds). `is_copy` as for
/// [`GroupRow`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ServerRow {
    pub id: Uuid,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub group_id: Option<Uuid>,
    pub auth_method: String,
    pub notes: String,
    pub jump_host_id: Option<Uuid>,
    pub created_at: String,
    pub updated_at: String,
    pub post_ingest_policy: String,
    pub ai_injection_check_enabled: bool,
    pub sftp_server_path: Option<String>,
    pub start_directory: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_copy: bool,
    /// Backups made before issue #1194 lack the field: restore as allowed.
    #[serde(default = "default_true")]
    pub elevation_allowed: bool,
    /// Backups made before issue #1669 lack the field: restore as off.
    #[serde(default)]
    pub file_transfer_only: bool,
}

fn default_true() -> bool {
    true
}
