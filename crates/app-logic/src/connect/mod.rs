//! Tauri-free parts of the connect flow: [`host_key_flow`] decides about an
//! unknown or changed host key, [`session_builder`] assembles the session
//! after a successful transport.

pub(crate) mod capability_probes;
pub mod host_key_flow;
pub mod session_builder;
