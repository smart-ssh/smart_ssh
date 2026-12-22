//! Ordering of redactor rebuilds per server (issue #2334).

/// Source of rebuild generations (issue #2334): a rebuild takes its number
/// before it reads any secret, so a higher number means a later read start.
static REBUILD_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Highest rebuild generation applied so far per server. Only touched while
/// holding [`super::REDACTOR_APPLY_LOCK`].
static APPLIED_REBUILD_GENERATION: std::sync::Mutex<
    Option<std::collections::HashMap<ssh_manager_core::shared::ServerId, u64>>,
> = std::sync::Mutex::new(None);

/// Takes the generation of a new redactor rebuild. Call it **before** the
/// secret read of that rebuild.
pub(crate) fn next_rebuild_generation() -> u64 {
    REBUILD_GENERATION.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
}

/// Whether a rebuild of `generation` may still be applied for `server_id`;
/// records it as applied if so. A rebuild whose generation is lower than one
/// already applied read its secrets before that one started, so applying it
/// could only replace a newer secret set with an older one (issue #2334).
/// Must be called with [`super::REDACTOR_APPLY_LOCK`] held (the `_guard` proves it).
pub(crate) fn claim_rebuild_generation(
    _guard: &std::sync::MutexGuard<'_, ()>,
    server_id: ssh_manager_core::shared::ServerId,
    generation: u64,
) -> bool {
    let mut map = ssh_manager_core::sync::lock_tolerating_poison(&APPLIED_REBUILD_GENERATION);
    let applied = map
        .get_or_insert_with(std::collections::HashMap::new)
        .entry(server_id)
        .or_insert(0);
    if generation < *applied {
        return false;
    }
    *applied = generation;
    true
}
