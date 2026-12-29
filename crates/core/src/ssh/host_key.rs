use super::error::SshError;
use super::types::HostKeyDecision;

/// Store of known host keys, trust on first use (Spec 0005, section 6).
/// Unknown or changed keys are never accepted automatically: how to handle
/// `Unknown`/`Mismatch` is up to the caller (confirmation dialog), not this
/// trait.
///
/// Deliberately synchronous (no `async_trait`), as the spec prescribes. The
/// concrete storage (own table in `persistence-sqlite` or a `known_hosts`
/// file) is not part of the spec (section 6); the trait only offers the
/// lookup (`check`), recording a key the user trusted (`trust`) and a
/// read-only listing (`stored_keys`).
pub trait HostKeyStore: Send + Sync {
    /// `Unknown` only when nothing at all is stored for `(host, port)`. A
    /// host with stored keys, none of them `key`, is a `Mismatch`, also when
    /// they have another algorithm than `key` (Spec 0005, 6.1).
    fn check(&self, host: &str, port: u16, key: &[u8]) -> HostKeyDecision;
    /// Stores `key` as trusted for `(host, port)`; called only after the user
    /// confirmed it.
    fn trust(&self, host: &str, port: u16, key: &[u8]) -> Result<(), SshError>;

    /// Read-only listing of the stored keys for `(host, port)` (algorithm +
    /// fingerprint, never the raw key), for display and for the order in
    /// which host key algorithms are offered (Spec 0005, 6.1). Never changes
    /// the trust state and never decides trust. Default: nothing listed.
    fn stored_keys(&self, _host: &str, _port: u16) -> Vec<StoredHostKeyInfo> {
        Vec::new()
    }

    /// `true` while the store cannot show what is stored (a reload after an
    /// import failed): every `check` is then refused and the connect flow
    /// tells the user to restart instead of showing a host key dialog.
    /// Default: never.
    fn restart_required(&self) -> bool {
        false
    }
}

/// Display-only description of one stored host key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredHostKeyInfo {
    /// SSH algorithm name (e.g. `ssh-ed25519`), or `unknown` when the
    /// stored blob has no parseable algorithm.
    pub algorithm: String,
    /// OpenSSH format `SHA256:<base64>`.
    pub fingerprint: String,
}
