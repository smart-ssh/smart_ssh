//! ssh-manager core library.
//!
//! UI-unabhängige Geschäftslogik für ssh-manager. Dieses Crate darf keine
//! Abhängigkeit auf ein UI-/App-Framework (z. B. Tauri) haben – es wird von
//! `app-shell` und potenziell weiteren Frontends (CLI, TUI, ...) genutzt.

pub mod ai;
pub mod atomic_write;
pub mod audit;
pub mod backup;
pub mod credentials;
pub mod crypto;
pub mod data_change;
pub mod entitlements;
pub mod filter;
pub mod fs_hardening;
pub mod ipc_error;
#[cfg(test)]
mod log_capture;
pub mod outgoing;
pub mod profiles;
pub mod risk;
pub mod session;
pub mod shared;
pub mod ssh;
pub mod sync;
#[cfg(any(test, feature = "test-support"))]
pub mod testing;
pub mod windows_names;
