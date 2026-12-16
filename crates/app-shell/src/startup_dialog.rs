//! Nativer, Tauri-unabhängiger Fehlerdialog für fatale Startfehler (Spec
//! 0059) — läuft **vor** `tauri::Builder::default()`, wenn noch kein
//! Fenster/keine Tauri-Runtime existiert. Vier Startup-Fehlerfälle
//! (Release-Gate A) hatten bisher keinen Fehlerpfad: ein `.expect()`-Panic
//! vor dem ersten Fenster zeigt für einen Doppelklick-Nutzer nur ein
//! kurzes, undiagnostizierbares Aufblitzen ohne jedes Fenster.
//!
//! **Mechanismus: `rfd::MessageDialog`, nicht `tauri_plugin_dialog`** (Spec
//! 0059, Teil 0/1 — im echten Crate-Kontext geprüft, nicht aus der Doku
//! vermutet):
//! - `tauri-plugin-dialog` (bereits eine direkte `app-shell`-Abhängigkeit
//!   für die regulären In-App-Dialoge, z. B. Datei-/Ordnerauswahl) wickelt
//!   `rfd` intern über einen laufenden `tauri::AppHandle` — genau die
//!   Voraussetzung, die an dieser Stelle noch nicht existiert.
//! - `rfd` selbst (Version 0.16, bereits **transitiv** über `tauri-plugin-
//!   dialog` im Dependency-Baum, s. `Cargo.lock` — hier nur zu einer
//!   direkten Abhängigkeit hochgestuft) lässt sich davon unabhängig
//!   aufrufen: `rfd::MessageDialog::new()....show()` baut/zeigt den
//!   Dialog vollständig selbst (macOS: `NSAlert::runModal()`, ein
//!   eigenständiger modaler Run-Loop; Linux/GTK3: ein von `tauri-plugin-
//!   dialog` bereits standardmäßig genutzter, eigener GTK-Thread; Windows:
//!   `MessageBox`/`TaskDialogIndirect`) — blockiert synchron, ganz ohne
//!   vorher existierendes Fenster oder laufende Tauri-/Webview-Runtime.
//! - Keine dritte, plattformspezifische `#[cfg(...)]`-Lösung nötig — genau
//!   die von Spec 0059 Teil 0 bevorzugte "eine plattformübergreifende
//!   Crate, falls eine ohne Fenster-System funktioniert"-Option.
//!
//! **Logging zuerst, Dialog zusätzlich** (Spec 0047, Fund B1 / Spec 0059,
//! Teil 1): beide Funktionen hier loggen strukturiert, BEVOR der Dialog
//! erscheint — der 0047-B1-Logger läuft bereits als Allererstes in
//! `crate::run`, dieser Dialog ist die zusätzliche, sichtbare Ergänzung,
//! nicht der Ersatz. Ausnahme: die Prüfung des Datenverzeichnisses
//! (`resolve_data_dir_or_exit`) läuft vor dem Logger (er schreibt unter das
//! Datenverzeichnis) und schreibt stattdessen nach stderr (Spec 0059 §1,
//! #1794).

#[cfg(not(target_os = "android"))]
use rfd::{MessageButtons, MessageDialog, MessageLevel};

/// Text handed to `rfd` as the dialog description.
///
/// rfd 0.16's GTK3 backend passes the description as the *format string* of
/// `gtk_message_dialog_format_secondary_text` (printf-style, not Pango
/// markup), so a `%` in a path or reason would be read as a conversion and
/// garble or crash the dialog. Only `%` needs doubling; `<`, `>` and `&` are
/// shown literally and must not be escaped. The title goes through a `"%s"`
/// format in rfd and needs nothing. Other platforms show the text as is.
#[cfg(not(target_os = "android"))]
fn native_description(message: &str) -> std::borrow::Cow<'_, str> {
    #[cfg(target_os = "linux")]
    if message.contains('%') {
        return std::borrow::Cow::Owned(message.replace('%', "%%"));
    }
    std::borrow::Cow::Borrowed(message)
}

// Android (Spec 0114): `rfd` has no Android backend. Fatal errors are logged
// (the log names the cause) and the process exits; warnings and notices are
// logged only. Choice dialogs are shown in the window instead (Issue #944).
#[cfg(target_os = "android")]
pub fn show_fatal_error_and_exit(title: &str, message: &str) -> ! {
    tracing::error!(
        title,
        message,
        "fatal startup error (no native dialog on Android)"
    );
    std::process::exit(1);
}

#[cfg(target_os = "android")]
#[expect(
    dead_code,
    reason = "no caller yet; kept for non-fatal startup notices (see doc comment)"
)]
pub fn show_warning(title: &str, message: &str) {
    tracing::warn!(
        title,
        message,
        "startup warning (no native dialog on Android)"
    );
}

/// Not reached on Android: the keychain-mode startup runs in the window there
/// (`startup_prompt::startup_prompt_placement`, Issue #944), where the user
/// answers every choice. If it is ever called, the answer is "cancel" — the
/// "touch nothing" outcome, never a destructive or setup choice.
#[cfg(target_os = "android")]
pub fn ask(
    title: &str,
    message: &str,
    _confirm: &str,
    _cancel: &str,
    _extra: Option<&str>,
) -> DialogAnswer {
    tracing::error!(
        title,
        message,
        "a native startup choice was requested on Android; declining without a change"
    );
    DialogAnswer::Cancel
}

#[cfg(target_os = "android")]
pub fn show_info(title: &str, message: &str) {
    tracing::info!(
        title,
        message,
        "startup notice (no native dialog on Android)"
    );
}

/// Zeigt einen fatalen Fehlerdialog und beendet den Prozess danach sauber
/// — nie ein Zurückkehren in einen halb aufgebauten/kaputten Zustand (Spec
/// 0059, Invarianten: "Dialog ändert nichts an den Daten … nur melden +
/// beenden"). `std::process::exit` statt `panic!`: ein Panic würde (a) den
/// gerade erst installierten Panic-Hook erneut durchlaufen (verwirrende
/// doppelte Log-Zeile) und (b) auf manchen Plattformen einen zusätzlichen
/// Betriebssystem-Crash-Reporter/-Dialog auslösen — genau das
/// undiagnostizierbare, technische "Aufblitzen", das dieser Mechanismus
/// gerade ersetzen soll. Exit-Code `1`: dieselbe Konvention wie ein
/// fehlgeschlagener `.run(context).expect(...)` am Ende von `crate::run`.
#[cfg(not(target_os = "android"))]
pub fn show_fatal_error_and_exit(title: &str, message: &str) -> ! {
    tracing::error!(title, message, "showing fatal startup error dialog");
    MessageDialog::new()
        .set_title(title)
        .set_description(native_description(message))
        .set_level(MessageLevel::Error)
        .set_buttons(MessageButtons::Ok)
        .show();
    std::process::exit(1);
}

/// Zeigt eine SICHTBARE, aber nicht-fatale Warnung — die App läuft danach
/// unverändert weiter. Spec 0059, Fall 3 (Keychain/Secret-Service gesperrt
/// oder fehlt): bewusste Entscheidung, die Spec-0040-Design-Entscheidung zu
/// bewahren, dass ein Keychain-Problem den App-**Start** nicht verhindert —
/// der Dialog macht das bisher stille `tracing::warn!` nur zusätzlich
/// SICHTBAR, statt die App abzubrechen.
///
/// **Korrektur durch Spec 0071 (spec-reviewer-Fund):** Hier stand bis dahin,
/// ein Keychain-Problem betreffe „nur EINE optionale Komfortfunktion
/// (Chat-Persistenz/Prompt-Historie/Ledger), nicht den App-Kern
/// (SSH-Verbindungen, KI-Chat, Filter-Engine funktionieren unverändert)".
/// Das ist falsch und war der Kern von BL-0031: Ohne Schlüsselbund
/// scheitert **jeder** Zugriff auf den `CredentialStore`, also lässt sich
/// kein KI-Provider anlegen (und damit gibt es keinen KI-Chat), kein
/// Server-Passwort, keine Passphrase und kein Sudo-Passwort speichern oder
/// lesen. Unverändert funktionieren nur SSH-Verbindungen über den
/// SSH-Agent oder mit einem Schlüssel ohne Passphrase. Nicht-fatal heißt
/// also „die App startet", nicht „alles andere geht".
///
/// **Seit Spec 0101 (A3) nicht mehr aufgerufen, und das ist kein
/// Versehen.** Der Fall, für den diese Warnung gebaut wurde — der
/// Schlüsselbund ist nicht erreichbar, die App läuft trotzdem, nur ohne
/// Chat-Persistenz —, existiert nicht mehr: Ohne K lässt sich die
/// verschlüsselte Datenbank gar nicht öffnen, und der Start endet in Dialog
/// D1 („Erneut versuchen" / „Beenden"). Das ist strenger als vorher, nicht
/// nachlässiger: Es gibt keinen halb benutzbaren Zustand mehr, in dem
/// unklar bleibt, was gerade geschrieben wird und was nicht.
///
/// Die Funktion bleibt stehen, weil Etappe 3 (A11.1, A17) wieder
/// nicht-fatale Hinweise beim Start braucht — und ein zweites Mal denselben
/// `rfd`-Aufruf zu schreiben wäre die schlechtere Lösung als ein `allow`.
#[cfg(not(target_os = "android"))]
#[expect(
    dead_code,
    reason = "no caller yet; kept for non-fatal startup notices (see doc comment)"
)]
pub fn show_warning(title: &str, message: &str) {
    tracing::warn!(title, message, "showing non-fatal startup warning dialog");
    MessageDialog::new()
        .set_title(title)
        .set_description(native_description(message))
        .set_level(MessageLevel::Warning)
        .set_buttons(MessageButtons::Ok)
        .show();
}

/// Welchen Knopf der Nutzer in einem Dialog mit Wahl gedrückt hat (Spec
/// 0101, D1–D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DialogAnswer {
    /// Der Knopf, der die Handlung auslöst.
    Confirm,
    /// Der Knopf, der nichts tut — **und jeder andere Ausgang**, s. [`ask`].
    Cancel,
    /// Der dritte Knopf, falls der Dialog einen hatte.
    #[cfg_attr(target_os = "android", allow(dead_code))]
    // the rfd dialogs that produce it are not compiled on Android
    Extra,
}

/// Spec 0101, A3/A5: ein nativer Dialog mit zwei oder drei beschrifteten
/// Knöpfen, vor der Tauri-Runtime — derselbe `rfd`-Mechanismus wie
/// [`show_fatal_error_and_exit`] (s. Moduldoku), nur mit eigenen
/// Beschriftungen statt eines bloßen „OK".
///
/// **Jeder nicht eindeutige Ausgang gilt als [`DialogAnswer::Cancel`]**
/// (Dialog mit Escape geschlossen, Fenstermanager schließt ihn, eine
/// künftige `rfd`-Fassung liefert etwas Unerwartetes). Das ist die sichere
/// Richtung: `Cancel` heißt an jeder Aufrufstelle „nichts anfassen". Ein
/// Rückfall auf `Confirm` würde eine Datei umbenennen oder einen Schlüssel
/// ersetzen, ohne dass jemand zugestimmt hat.
#[cfg(not(target_os = "android"))]
pub fn ask(
    title: &str,
    message: &str,
    confirm: &str,
    cancel: &str,
    extra: Option<&str>,
) -> DialogAnswer {
    tracing::info!(title, "showing startup choice dialog");
    let buttons = match extra {
        Some(extra) => MessageButtons::YesNoCancelCustom(
            confirm.to_string(),
            extra.to_string(),
            cancel.to_string(),
        ),
        None => MessageButtons::OkCancelCustom(confirm.to_string(), cancel.to_string()),
    };
    let result = MessageDialog::new()
        .set_title(title)
        .set_description(native_description(message))
        .set_level(MessageLevel::Warning)
        .set_buttons(buttons)
        .show();
    let answer = match &result {
        rfd::MessageDialogResult::Custom(label) if label == confirm => DialogAnswer::Confirm,
        rfd::MessageDialogResult::Custom(label) if Some(label.as_str()) == extra => {
            DialogAnswer::Extra
        }
        _ => DialogAnswer::Cancel,
    };
    tracing::info!(?answer, "startup choice dialog answered");
    answer
}

/// Spec 0101, A5: meldet nach dem Umbenennen den neuen Dateinamen. Reine
/// Mitteilung, kein Fehler — deshalb `MessageLevel::Info` statt des
/// Warn-Stils von [`show_warning`].
#[cfg(not(target_os = "android"))]
pub fn show_info(title: &str, message: &str) {
    tracing::info!(title, message, "showing startup info dialog");
    MessageDialog::new()
        .set_title(title)
        .set_description(native_description(message))
        .set_level(MessageLevel::Info)
        .set_buttons(MessageButtons::Ok)
        .show();
}

/// Spec 0071, A11a/A11b: EINE Sprachwahl für ALLE Startdialoge dieses
/// Programmlaufs — hier, an der einzigen Stelle, die tatsächlich die
/// Umgebung und die Anzeigesprache des Betriebssystems liest. Die Entscheidungslogik selbst ist rein und liegt in
/// `startup_error_messages` (A11c). Würde jeder Dialog seine Sprache
/// selbst bestimmen, zeigte ein englischsprachiges System bei einem
/// DB-Fehler Deutsch und bei einem Schlüsselbund-Fehler Englisch.
///
/// Eigene Funktion seit Issue #19: Der Dialog „läuft bereits" erscheint vor
/// `startup_inputs` und braucht dieselbe Sprache.
pub(crate) fn startup_language() -> app_logic::startup_error_messages::Language {
    let lc_all = std::env::var("LC_ALL").ok();
    let lc_messages = std::env::var("LC_MESSAGES").ok();
    let lang = std::env::var("LANG").ok();
    app_logic::startup_error_messages::startup_language(
        app_logic::startup_error_messages::preferred_locale_value(
            lc_all.as_deref(),
            lc_messages.as_deref(),
            lang.as_deref(),
        ),
        tauri_plugin_os::locale().as_deref(),
    )
}

/// Issue #1313: decides the data directory from the command line, the
/// environment or the pointer file. An unusable choice shows the startup
/// error window and ends the process; the default directory is never used
/// as a fallback. The refusal is written to stderr (sanitised) before the
/// window appears, since no logger exists yet.
pub(crate) fn resolve_data_dir_or_exit(
    language: app_logic::startup_error_messages::Language,
) -> &'static persistence_sqlite::ResolvedDataDir {
    match persistence_sqlite::init_data_dir(
        std::env::args_os().map(|a| a.to_string_lossy().into_owned()),
    ) {
        Ok(resolved) => resolved,
        Err(err) => {
            // No subscriber exists yet (the logger writes below the data
            // directory), so the failure goes to stderr instead (issue #1794).
            // Best effort: a closed stderr (EPIPE) must not panic and
            // suppress the dialog.
            use std::io::Write as _;
            let _ = writeln!(
                std::io::stderr(),
                "{}",
                app_logic::data_dir_error_messages::data_dir_refusal_log_line(&err)
            );
            let text = app_logic::data_dir_error_messages::data_dir_failure_text(&err, language);
            show_fatal_error_and_exit(&text.title, &text.message)
        }
    }
}

#[cfg(all(test, not(target_os = "android")))]
mod description_tests {
    use super::native_description;

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(
            native_description("Data path: /home/a"),
            "Data path: /home/a"
        );
    }

    #[test]
    fn markup_characters_are_never_escaped() {
        let text = "/tmp/<b>x</b> & y > z";
        assert_eq!(native_description(text), text);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn percent_is_doubled_for_gtk_format_string() {
        assert_eq!(native_description("/home/a%sb"), "/home/a%%sb");
        assert_eq!(native_description("100%%"), "100%%%%");
        assert_eq!(native_description("/tmp/<b>%s&"), "/tmp/<b>%%s&");
    }

    #[cfg(not(target_os = "linux"))]
    #[test]
    fn percent_is_unchanged_off_linux() {
        assert_eq!(native_description("/home/a%sb"), "/home/a%sb");
    }
}
