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

    /// Stores `key` only if the stored keys still give the finding `shown`,
    /// the one the user confirmed (they can change while the question is
    /// open, e.g. by a backup import). A key that is trusted by now counts as
    /// stored. Otherwise nothing is written and the current finding is
    /// returned, so the caller can ask again.
    ///
    /// The default compares and stores in two steps; a store that other
    /// writers change concurrently overrides it to do both atomically.
    fn trust_if_unchanged(
        &self,
        host: &str,
        port: u16,
        key: &[u8],
        shown: &HostKeyDecision,
    ) -> Result<TrustOutcome, SshError> {
        match self.check(host, port, key) {
            HostKeyDecision::Trusted => Ok(TrustOutcome::Stored),
            current if current == *shown => {
                self.trust(host, port, key)?;
                Ok(TrustOutcome::Stored)
            }
            current => Ok(TrustOutcome::Changed(current)),
        }
    }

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

/// Result of [`HostKeyStore::trust_if_unchanged`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustOutcome {
    /// The key is trusted now.
    Stored,
    /// Nothing was written: the stored keys no longer give the finding the
    /// user saw. Carries the current one.
    Changed(HostKeyDecision),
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

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    /// Always finds `finding` and counts the writes.
    struct Store {
        finding: HostKeyDecision,
        writes: AtomicUsize,
    }

    impl HostKeyStore for Store {
        fn check(&self, _host: &str, _port: u16, _key: &[u8]) -> HostKeyDecision {
            self.finding.clone()
        }

        fn trust(&self, _host: &str, _port: u16, _key: &[u8]) -> Result<(), SshError> {
            self.writes.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    }

    fn unknown() -> HostKeyDecision {
        HostKeyDecision::Unknown {
            fingerprint: "SHA256:new".to_string(),
        }
    }

    fn mismatch() -> HostKeyDecision {
        HostKeyDecision::Mismatch {
            expected_fingerprint: "SHA256:old".to_string(),
            actual_fingerprint: "SHA256:new".to_string(),
        }
    }

    #[test]
    fn test_default_trust_if_unchanged_writes_only_for_the_shown_finding() {
        let cases = [
            (unknown(), TrustOutcome::Stored, 1),
            (mismatch(), TrustOutcome::Changed(mismatch()), 0),
            (HostKeyDecision::Trusted, TrustOutcome::Stored, 0),
        ];
        for (finding, expected, writes) in cases {
            let store = Store {
                finding,
                writes: AtomicUsize::new(0),
            };
            let outcome = store.trust_if_unchanged("h", 22, b"key", &unknown());
            assert_eq!(outcome.unwrap(), expected);
            assert_eq!(store.writes.load(Ordering::SeqCst), writes);
        }
    }
}
