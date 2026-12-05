//! Spec 0071 A3, Spec 0101: what the startup reads from the environment
//! once per run, before it decides how the root key is obtained.

use std::sync::Arc;

/// Die Angaben, die der Startablauf einmal pro Programmlauf aus der
/// Umgebung liest (Spec 0071 A11a/A3) — vor jeder Entscheidung darüber, wie
/// K beschafft wird.
///
/// **Eigener Typ seit Spec 0101 Etappe 3:** Im Passwort-Modus wird der
/// Startablauf in zwei Hälften geteilt (§2 Frage 3). Die erste läuft in
/// [`run`](crate::run) vor dem Fenster, die zweite im Entsperr-Kommando.
/// Beide brauchen dieselben Angaben, und sie dürfen sich nicht
/// unterscheiden — die Umgebung wird deshalb genau einmal gelesen.
pub(crate) struct StartupInputs {
    pub(crate) db_path: std::path::PathBuf,
    /// Issue #19: die Sperre auf das Datenverzeichnis von `db_path`,
    /// genommen vor jedem Zugriff auf die Datenbank. Lebt in diesem Wert
    /// und damit bis zum Prozessende — im Passwort-Modus über
    /// `PendingStartup`, das die Angaben bis zur Entsperrung hält.
    pub(crate) data_dir_lock: persistence_sqlite::DataDirLock,
    pub(crate) language: app_logic::startup_error_messages::Language,
    pub(crate) keychain: credentials_keyring::KeychainAvailability,
    /// Issue #464: from `Wiring`, handed to the `AppState`.
    pub(crate) outgoing_transform: Option<Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
    /// Issue #610: from `Wiring`, handed to the `AppState`.
    pub(crate) ai_usage_observers: Arc<Vec<Arc<dyn app_logic::ai_usage::AiUsageObserver>>>,
    /// Issue #1505: from `Wiring`, handed to the `AppState`.
    pub(crate) activity: Arc<app_logic::activity::ActivityHub>,
    /// Issue #1246: from `Wiring`, handed to the `AppState`.
    pub(crate) ai_provider_decorators:
        Arc<Vec<Arc<dyn app_logic::ai_provider_decorator::AiProviderDecorator>>>,
    pub(crate) ai_provider_kinds: Arc<app_logic::ai_provider_kind::AiProviderKindRegistry>,
}

#[expect(clippy::too_many_arguments, reason = "startup inputs")]
pub(crate) fn startup_inputs(
    db_path: std::path::PathBuf,
    data_dir_lock: persistence_sqlite::DataDirLock,
    language: app_logic::startup_error_messages::Language,
    outgoing_transform: Option<Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
    ai_usage_observers: Arc<Vec<Arc<dyn app_logic::ai_usage::AiUsageObserver>>>,
    activity: Arc<app_logic::activity::ActivityHub>,
    ai_provider_decorators: Arc<
        Vec<Arc<dyn app_logic::ai_provider_decorator::AiProviderDecorator>>,
    >,
    ai_provider_kinds: Arc<app_logic::ai_provider_kind::AiProviderKindRegistry>,
) -> StartupInputs {
    // Spec 0071, A3/A16: Das Session-Bus-Indiz und der Schlüsselbund-Zustand
    // werden hier EINMAL pro Programmlauf ermittelt und danach im `AppState`
    // weitergereicht — kein Kommando probiert den Schlüsselbund zusätzlich
    // ab, um den Zustand zu erfahren (insbesondere nicht `list_servers`, das
    // `ServerDto::from_server` pro Server aufruft).
    //
    // Nur diese Stelle liest die Umgebung; die Regel selbst ist rein und
    // liegt in `credentials_keyring::session_bus_present` (A3). Der Wert von
    // `DBUS_SESSION_BUS_ADDRESS` wird dabei zu einem `bool` verdichtet und
    // nirgends weitergereicht — ein Steuerzeichen darin kann deshalb keinen
    // Dialogtext fortsetzen (X1).
    //
    // **Seit Spec 0101 vor dem Öffnen der Datenbank** (A3): Der
    // Schlüsselbund-Zustand ist eine Eingabe der Entscheidungstabelle, nicht
    // mehr eine Nachbemerkung zu einer schon offenen Datenbank.
    let dbus_address = std::env::var("DBUS_SESSION_BUS_ADDRESS").ok();
    let xdg_runtime_bus_exists = std::env::var("XDG_RUNTIME_DIR")
        .ok()
        .is_some_and(|dir| std::path::Path::new(&dir).join("bus").exists());
    let keychain = credentials_keyring::probe_keychain_availability(
        std::env::consts::OS,
        credentials_keyring::session_bus_present(dbus_address.as_deref(), xdg_runtime_bus_exists),
    );
    // spec-reviewer-Fund zur Klarstellung Q-BL-0031-01: §6.4 M1 verlangt
    // "Log enthält den vollen Grund". Der klassifizierte Zustand oben ist
    // dafür zu grob — die eigentliche `store_status()`-Fehlerkette existiert
    // nur hier. Sie geht ausschließlich ins Log, nie in einen Dialog, ein
    // DTO oder das Diagnosepaket (I1/X2; die Zeile steht bewusst NICHT in
    // `diagnostics::SAFE_LOG_MESSAGES` und fliegt damit aus dem exportierten
    // Paket).
    if let Some(chain) = credentials_keyring::store_status_cause_chain_for_log() {
        tracing::warn!(cause_chain = %chain, "OS keychain store initialisation failed");
    }
    tracing::info!(?keychain, "probed OS keychain availability");

    StartupInputs {
        db_path,
        data_dir_lock,
        language,
        keychain,
        outgoing_transform,
        ai_usage_observers,
        activity,
        ai_provider_decorators,
        ai_provider_kinds,
    }
}
