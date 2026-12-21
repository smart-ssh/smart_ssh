//! Spec 0101, §2 Frage 2: die eine Annahme über Tauris Async-Runtime,
//! auf der der synchrone Secret-Speicher steht — als Test, nicht als Satz
//! in einem Kommentar.
//!
//! `persistence_sqlite::SqliteCredentialStore` überbrückt den synchronen
//! `CredentialStore`-Trait zur asynchronen `sqlx`-API mit
//! `tokio::task::block_in_place` + `Handle::block_on`. `block_in_place`
//! **panickt** auf einer `current_thread`-Runtime („can call blocking only
//! when running on the multi-threaded runtime", gemessen).
//!
//! Die Brücke (`persistence_sqlite::runtime_bridge`) weicht auf einer
//! `current_thread`-Runtime auf einen Hilfsthread aus und paniciert dort nicht;
//! die Multi-Thread-Annahme ist trotzdem der vorgesehene Weg. Dieser Test
//! sorgt dafür, dass ein Wechsel der Runtime-Konfiguration **hier** auffällt
//! und nicht erst beim Nutzer. (`open_and_assemble` ist `async` und holt
//! `Handle::current()` innerhalb der Laufzeit; der Griff geht in den Store.)

/// Tauris Async-Runtime ist eine Multi-Thread-Runtime. Ändert sich das,
/// scheitert dieser Test — und die Annahme hinter dem Secret-Speicher
/// (Arbeitsthread blockieren) muss neu entschieden werden (zweiter Pool,
/// eigener Arbeitsthread oder ein asynchroner Trait; alles Entscheidungen,
/// die nicht nebenbei fallen dürfen).
#[test]
fn test_spec_0101_the_tauri_async_runtime_is_multi_threaded() {
    let flavor = tauri::async_runtime::block_on(async {
        tokio::runtime::Handle::current().runtime_flavor()
    });

    assert_eq!(
        flavor,
        tokio::runtime::RuntimeFlavor::MultiThread,
        "der synchrone CredentialStore (Spec 0101, A9) blockiert mit \
         `block_in_place` einen Arbeitsthread — das geht nur auf einer \
         Multi-Thread-Runtime"
    );
}
