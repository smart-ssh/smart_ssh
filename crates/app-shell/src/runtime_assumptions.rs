//! Spec 0101, §2 Frage 2: die eine Annahme über Tauris Async-Runtime,
//! auf der der synchrone Secret-Speicher steht — als Test, nicht als Satz
//! in einem Kommentar.
//!
//! `persistence_sqlite::SqliteCredentialStore` überbrückt den synchronen
//! `CredentialStore`-Trait zur asynchronen `sqlx`-API mit
//! `persistence_sqlite::runtime_bridge::block_on_io`. Die Brücke kennt drei
//! Fälle: ohne Runtime auf dem aufrufenden Thread blockiert sie direkt, auf
//! einer Multi-Thread-Runtime mit `block_in_place` + `Handle::block_on`, und
//! auf einer `current_thread`-Runtime weicht sie auf einen Hilfsthread aus.
//! Sie panickt in keinem der Fälle (`block_in_place` allein würde auf
//! `current_thread` panicken).
//!
//! Die Multi-Thread-Runtime ist trotzdem der vorgesehene Weg: Nur dort
//! blockiert ein Aufruf einen Arbeitsthread, ohne einen weiteren Thread zu
//! brauchen. Dieser Test sorgt dafür, dass ein Wechsel der Runtime-Konfiguration
//! **hier** auffällt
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
        "der synchrone CredentialStore (Spec 0101, A9) setzt auf einer \
         Multi-Thread-Runtime auf (`block_in_place`, ohne Hilfsthread); \
         auf `current_thread` würde die Brücke einen Hilfsthread nutzen"
    );
}
