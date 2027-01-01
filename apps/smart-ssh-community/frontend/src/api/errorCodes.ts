import { commandErrorCode, commandErrorMessage } from "./api";
import { escapeHiddenChars } from "../lib/hiddenChars";
import { dynamicKey, type TranslateFn } from "../i18nTypes";
import { isWindowsLike } from "../lib/platform";

/** Spec 0069, Teil A1: die Codes des Fünf-Minuten-Pfads (Provider
 * einrichten → Server anlegen → Verbindung testen → verbinden → Frage
 * stellen) — jeder hier gelistete Code hat DE/EN-Text mit Ursache und
 * nächstem Schritt (geprüft von `errorCodes.test.ts`) UND
 * steht in `KNOWN_ERROR_CODES` unten. Bewusst als eigene, geprüfte Liste
 * statt implizit "alles in `KNOWN_ERROR_CODES`" — die größere Liste
 * enthält auch Filter-/Formular-Codes außerhalb dieses Pfads, für die die
 * "Ursache + nächster Schritt"-Anforderung nicht gilt. */
export const FIVE_MINUTE_PATH_ERROR_CODES = [
  "AI_AUTH_FAILED",
  "AI_MODEL_NOT_FOUND",
  "AI_MODEL_NO_TOOL_SUPPORT",
  "AI_LOCAL_PROVIDER_UNREACHABLE",
  "AI_NETWORK_ERROR",
  "AI_TIMEOUT",
  "AI_PROVIDER_UNAVAILABLE",
  "AI_RATE_LIMITED",
  "AI_NO_ACTIVE_PROVIDER",
  "SSH_CONNECTION_REFUSED",
  "SSH_HOST_NOT_FOUND",
  "SSH_HOST_UNREACHABLE",
  "SSH_TIMEOUT",
  "SSH_CONNECTION_CLOSED",
  "SSH_SESSION_CLOSED",
  "SSH_CONNECTION_FAILED",
  "SSH_AUTH_FAILED",
  "SSH_HOST_KEY_NOT_TRUSTED",
  "SSH_HOST_KEY_CONFIRM_TIMEOUT",
] as const;

/** Spec 0101, A20/T14: die Codes rund um das Master-Passwort. Eigene,
 * geprüfte Liste aus demselben Grund wie [`FIVE_MINUTE_PATH_ERROR_CODES`] —
 * `errorCodes.test.ts` prüft für jeden davon, dass er bekannt ist und einen
 * eigenen DE- **und** EN-Text hat. Ohne diese Liste wäre ein Code, der in
 * `KNOWN_ERROR_CODES` steht und in einer Locale-Datei fehlt, als roher
 * Schlüssel (`errors.APP_LOCKED`) sichtbar und von keinem Test gefangen. */
export const MASTER_PASSWORD_ERROR_CODES = [
  "WRONG_MASTER_PASSWORD",
  "MASTER_PASSWORD_FILE_FAILED",
  "MASTER_PASSWORD_FILE_ABSENT",
  "MASTER_PASSWORD_REJECTED",
  "MASTER_PASSWORD_MODE_MISMATCH",
  "MASTER_PASSWORD_WARNING_NOT_CONFIRMED",
  "STARTUP_FAILED",
  "KEYCHAIN_HOLDS_ANOTHER_KEY",
  "KEYCHAIN_KEY_MISMATCH",
  "APP_LOCKED",
] as const;

/** Spec 0024, Abschnitt 5: Mapping von stabilen Backend-`code`s (s.
 * `SshError`/`AiError`/`Decision`/`CommandError` in `crates/core`/
 * `crates/app-shell`) auf Übersetzungs-Keys im `errors`-Namespace der
 * `locales/*\/common.json`. Jeder bekannte Code übersetzt 1:1 zu
 * `errors.<CODE>` — die Menge hier definiert, welche Codes das Frontend
 * kennt; alles andere (unbekannter/zukünftiger Code, oder gar keiner) fällt
 * auf den mitgegebenen `fallback`-Text zurück, nie eine leere Anzeige. */
export const KNOWN_ERROR_CODES = new Set<string>([
  // Issue #2275: an upload that replaces an existing file.
  "SFTP_REPLACE_LINK_UNRESOLVED",
  "SFTP_REPLACE_LINK_CHANGED",
  "SFTP_REPLACE_NOT_A_FILE",
  "SFTP_REPLACE_IN_PLACE_UNCONFIRMED",
  "SFTP_REPLACE_ELEVATED_NOT_POSSIBLE",
  "SFTP_REPLACE_ATTRIBUTES_FAILED",
  "SFTP_REPLACE_RENAME_FAILED",
  "SFTP_REPLACE_TEMP_LEFT",
  "SFTP_REPLACE_TARGET_CHANGED",
  "SFTP_REPLACE_TEMP_NOT_PRIVATE",
  // Opening an edit copy locally (Spec 0054, part 4)
  "EDIT_COPY_PROGRAM_REFUSED",
  "EDIT_COPY_PROGRAM_TYPE",
  "EDIT_COPY_NO_PROGRAM",
  // Refused local file name (Spec 0054, part 4)
  "SFTP_FILE_NAME_CONTROL_CHAR",
  "SFTP_UNSAFE_FILE_NAME",
  // SshError (crates/core/src/ssh/error.rs)
  "SSH_CONNECTION_FAILED",
  "SSH_AUTH_FAILED",
  "SSH_HOST_KEY_REJECTED",
  "SSH_CHANNEL_ERROR",
  // Issue #1665: the server refused the shell / exec request.
  "SSH_SHELL_UNAVAILABLE",
  "SSH_EXEC_UNAVAILABLE",
  // Issue #1666: no shell, no command execution and no SFTP.
  "SERVER_NO_USABLE_CHANNEL",
  // Issue #1669: "File transfer only" server whose SFTP subsystem is refused.
  "FILE_TRANSFER_ONLY_SFTP_FAILED",
  // Issue #1667: an AI or MCP action needs command execution or SFTP the server lacks.
  "ACTION_EXEC_MISSING",
  "ACTION_SFTP_MISSING",
  "SSH_TIMEOUT",
  "SSH_JUMP_HOST_CYCLE",
  "SSH_CREDENTIAL_RESOLUTION_FAILED",
  "SSH_SFTP_PERMISSION_DENIED",
  // Issue #570: name already exists in the file browser.
  "SSH_SFTP_ALREADY_EXISTS",
  // Spec 0054, part 3: a recursive action stopped because the tree changed.
  "SSH_SFTP_TREE_CHANGED",
  // Issue #2270: elevated folder upload refused.
  "SFTP_UPLOAD_FOLDER_NOT_PRIVATE",
  // Issue #1738: backup before a write aborted, file larger than reported.
  "SSH_SFTP_BACKUP_SIZE_MISMATCH",
  // Issue #1790: backup before a write aborted, the file changed meanwhile.
  "SSH_SFTP_BACKUP_CHANGED",
  // Spec 0069, Teil A3:
  "SSH_CONNECTION_REFUSED",
  "SSH_HOST_NOT_FOUND",
  "SSH_HOST_UNREACHABLE",
  "SSH_CONNECTION_CLOSED",
  // Issue #96: Verbindungsverlust einer bereits aufgebauten Sitzung.
  "SSH_SESSION_CLOSED",
  // Spec 0069, Teil A4:
  "SSH_HOST_KEY_NOT_TRUSTED",
  "SSH_HOST_KEY_CONFIRM_TIMEOUT",
  "HOST_KEYS_RESTART_REQUIRED",
  // Spec 0069, Teil A5: dritter Ausgang der Host-Key-Wartestelle
  // (Frontend-Reload während offener Abfrage).
  "SSH_CONNECTION_ABANDONED",
  // Issue #546: the user cancelled a running connect.
  "SSH_CONNECT_CANCELLED",
  // Issue #1173: no algorithm in common with the server.
  "SSH_NO_COMMON_ALGORITHM",
  // AiError (crates/core/src/ai/types.rs)
  "AI_AUTH_FAILED",
  "AI_RATE_LIMITED",
  "AI_NETWORK_ERROR",
  "AI_INVALID_RESPONSE",
  // Issue #604: repeated unknown/invalid tool calls ended the turn.
  "AI_INVALID_TOOL_CALL",
  "AI_CONTEXT_TOO_LARGE",
  "AI_PROVIDER_UNAVAILABLE",
  // Issue #599: overload, exhausted credit, rejected request.
  "AI_PROVIDER_OVERLOADED",
  "AI_PROVIDER_BILLING",
  // Issue #631: provider usage/spending limit reached.
  "AI_PROVIDER_USAGE_LIMIT",
  "AI_PROVIDER_REJECTED_REQUEST",
  // Spec 0065, Teil 3: response cut off by the token limit.
  "AI_RESPONSE_TRUNCATED",
  // Spec 0069, Teil A2:
  "AI_MODEL_NOT_FOUND",
  "AI_MODEL_NO_TOOL_SUPPORT",
  "AI_LOCAL_PROVIDER_UNREACHABLE",
  "AI_TIMEOUT",
  // Issue #694: total deadline of one AI request.
  "AI_TOTAL_DEADLINE",
  // Spec 0105 §7 (Issue #169):
  "AI_WEB_RESEARCH_REJECTED",
  // Spec 0006 (Issue #470): model cannot read an attached image/PDF.
  "AI_ATTACHMENT_UNSUPPORTED",
  // Spec 0069, Teil A4:
  "AI_NO_ACTIVE_PROVIDER",
  // Decision/EvaluationTrace (crates/core/src/filter/engine.rs +
  // crates/app-shell/src/orchestration.rs)
  "FILTER_EMPTY_COMMAND",
  "FILTER_COMMAND_TOO_LONG",
  "FILTER_PARSE_AMBIGUOUS",
  "FILTER_HARD_BLACKLIST",
  "FILTER_OUTPUT_REDIRECTION",
  "FILTER_COMMAND_SUBSTITUTION",
  "FILTER_SUBSTITUTION_TOO_DEEP",
  "FILTER_RULE_DENY",
  "OUTGOING_PREVIEW_CHANGED",
  "EDIT_RULES_UNAVAILABLE",
  "EDIT_SERVER_DATA_UNAVAILABLE",
  "FILTER_RULE_CONFIRM",
  "FILTER_NO_RULE_MATCHED",
  "FILTER_POST_INGEST_REQUIRES_CONFIRM",
  "FILTER_INJECTION_SUSPECTED_REQUIRES_CONFIRM",
  "FILTER_MCP_ORIGIN_REQUIRES_CONFIRM",
  "FILTER_SUDO_PASSWORD_REQUIRES_CONFIRM",
  "FILTER_RULES_UNAVAILABLE",
  "FILTER_INSERTED_SECRET_REQUIRES_CONFIRM",
  "FILTER_SECRET_PATH_READ_REQUIRES_CONFIRM",
  "FILTER_EARLIER_ACTION_REJECTED_REQUIRES_CONFIRM",
  "FILTER_SFTP_SERVER_REQUIRES_CONFIRM",
  // Issue #109: Secret-Pfad-/sftp-server-Prüfung nicht möglich (zu lang
  // oder zu tief verschachtelt).
  "FILTER_COMMAND_NOT_ASSESSABLE_REQUIRES_CONFIRM",
  // Spec 0092, A2/A3: Rot auf einer der beiden Risiko-Achsen (oder ein zu
  // langes, nicht einschätzbares Kommando), Einstellung „Bei rotem Risiko
  // immer nachfragen" an.
  "FILTER_RED_RISK_REQUIRES_CONFIRM",
  // Issue #102: KI-Zweitmeinung bzw. Injection-Check nicht verfügbar
  // (Provider-Fehler) → Bestätigung (fail closed, pro Aktion), plus die
  // Sitzungs-Hinweise.
  "FILTER_SECOND_OPINION_UNAVAILABLE_REQUIRES_CONFIRM",
  "FILTER_INJECTION_CHECK_UNAVAILABLE_REQUIRES_CONFIRM",
  "AI_INJECTION_CHECK_UNAVAILABLE",
  "AI_SECOND_OPINION_SETUP_FAILED",
  // Issue #843: secret values may not be masked / server tags unreadable.
  "REDACTION_INCOMPLETE",
  "FILTER_SERVER_TAGS_UNAVAILABLE",
  // The server's shell is not one the filter follows.
  "FILTER_SHELL_NOT_POSIX_REQUIRES_CONFIRM",
  // Issue #231: Injection-Prüfung am Server an, aber kein KI-Anbieter.
  "AI_INJECTION_CHECK_INACTIVE",
  "FILTER_NOTE_UPDATE_REQUIRES_CONFIRM",
  "FILTER_FILE_WRITE_REQUIRES_CONFIRM",
  "FILTER_FILE_PATH_REQUIRES_CONFIRM",
  "FILTER_FILE_PATH_NUL",
  // CommandError (crates/app-shell/src/error.rs) — Server-/Gruppen-Formulare
  "GROUP_SELF_PARENT",
  "GROUP_CYCLE_DETECTED",
  "SERVER_PASSWORD_REQUIRED",
  "SERVER_PRIVATE_KEY_REQUIRED",
  "SERVER_CERTIFICATE_REQUIRED",
  "SERVER_CERTIFICATE_KEY_REQUIRED",
  "SERVER_JUMP_HOST_LOCAL",
  // Spec 0076 (BL-0221/BL-0222): `KeyFileError` (crates/core/src/ssh/
  // auth.rs) — Vorab-Befund (B-3), Überführungsknopf (C-7) und
  // Überführung selbst (C-1) können jeden dieser Codes zurückgeben.
  "KEY_FILE_NOT_FOUND",
  "KEY_FILE_NOT_FOUND_ON_DEVICE",
  "KEY_FILE_NOT_READABLE",
  "KEY_FILE_PERMISSIONS_TOO_OPEN",
  "KEY_FILE_TOO_LARGE",
  "KEY_FILE_NOT_A_REGULAR_FILE",
  "KEY_FILE_PATH_NOT_ABSOLUTE",
  "KEY_FILE_INVALID_KEY",
  // Spec 0076, A-1: leerer Pfad beim Speichern.
  "SERVER_IDENTITY_FILE_REQUIRED",
  // Spec 0076, C-1: `convert_identity_file_to_keychain` auf einem Server,
  // der sich nicht mit einer Schlüsseldatei anmeldet.
  "SERVER_NOT_AN_IDENTITY_FILE",
  // Spec 0076, C-6 (ADR 0065 §12): der Rollback der Überführung konnte den
  // Schlüsselbund nicht zurücksetzen — ein Eintrag ist liegen geblieben.
  "IDENTITY_FILE_ROLLBACK_LEFT_KEY_BEHIND",
  // Spec 0031: das First-Run-Notice-Gate lehnt ab, solange der Hinweis nicht
  // bestätigt ist; ohne Eintrag sähe der Nutzer den rohen Backend-Text.
  "FIRST_RUN_NOTICE_NOT_ACKNOWLEDGED",
  // Spec 0071, A13: Ohne diesen Eintrag zeigte das Frontend den rohen,
  // englischen `Display`-Text der `keyring`-Crate ("No default store has
  // been set, so cannot search or create entries") — genau der Fehler, den
  // BL-0031 beanstandet.
  "KEYCHAIN_UNAVAILABLE",
  // Spec 0098, A6: der Gegenstück-Code zu `KEYCHAIN_UNAVAILABLE` für den
  // Fall, dass der Schlüsselbund beim Start **da** war und erst jetzt nicht
  // antwortet — gesperrt, Dialog abgelehnt, Plattformfehler. Ohne diesen
  // Eintrag zeigte das Frontend den rohen Text der `keyring`-Bibliothek
  // (BL-0244) bzw. „✗ Netzwerkfehler: Passwort: No default store …"
  // (BL-0206). Der Text sagt bewusst **nicht** „nicht verfügbar": Der
  // Schlüsselbund ist vorhanden, dieser eine Zugriff ist gescheitert, und
  // der nächste kann gelingen (A3).
  "KEYCHAIN_ACCESS_FAILED",
  // Spec 0101, A9/A9.1: Secrets (API-Keys, Server-Passwörter, Passphrasen,
  // Sudo-Passwörter, Provider-Header, MCP-Token) liegen in der
  // verschlüsselten Datenbank, nicht im Schlüsselbund — ein gescheiterter
  // Zugriff ist deshalb kein Schlüsselbund-Fehler. `KEYCHAIN_ACCESS_FAILED`
  // würde den Nutzer in die Systemeinstellungen schicken, wo es nichts zu
  // reparieren gibt, und die eigentliche Ursache (Datenbank nicht
  // schreibbar, Platte voll) ungenannt lassen.
  "SECRET_STORE_FAILED",
  // Spec 0077, 3.1.4/3.1.6: Das Muster einer Filterregel lässt sich nicht
  // übersetzen. Im Regel-Formular steht unter dem übersetzten Satz
  // zusätzlich der Fehlertext der Bibliothek (er nennt die Stelle im
  // Muster) — bei der Schnellregel bewusst nicht, dort wird ein Vorschlag
  // angelegt und kein selbstgeschriebenes Muster.
  "FILTER_RULE_PATTERN_INVALID",
  // Issue #2081: a server-scoped filter rule names a server that no longer
  // exists (e.g. saved from a session whose server was just deleted).
  "FILTER_RULE_SERVER_NOT_FOUND",
  // Spec 0101, A20: die Codes rund um das Master-Passwort.
  // „Passwort falsch" und „Datei beschädigt" sind **derselbe** Code: Sie
  // sind nach A17 nicht unterscheidbar, und ein zweiter Code wäre ein
  // Orakel darüber, welcher der beiden Fälle vorliegt.
  "WRONG_MASTER_PASSWORD",
  // Jeder Fehler an der Verpackungsdatei, bei dem sie noch **da** ist, aber
  // gerade nicht lesbar (Klarstellung 10a). Ein eigener Code für „liegt da,
  // ist aber gesperrt" wäre ein Orakel darüber, ob sie bloß gesperrt oder
  // beschädigt ist; die Oberfläche tut in beiden Fällen dasselbe. Der
  // Unterschied steht im Text, den das Backend mitschickt.
  "MASTER_PASSWORD_FILE_FAILED",
  // „Neu anfangen“ auf eine Datenbank **ohne** Datei an diesem Ort — kein
  // Dateifehler, sondern der Schlüsselbund-Modus. Eigener Code, weil
  // `MASTER_PASSWORD_FILE_FAILED` „gerade nicht lesbar" behaupten würde, wo
  // es gar keine Datei gibt.
  "MASTER_PASSWORD_FILE_ABSENT",
  // A13: zu kurz oder nicht wiederholt.
  "MASTER_PASSWORD_REJECTED",
  // Der Vorgang passt nicht zum aktiven Modus (A18) — kein Dateifehler; als
  // einer gemeldet, behauptete die Meldung einen Zustand, der nicht vorliegt.
  "MASTER_PASSWORD_MODE_MISMATCH",
  // Klarstellung 12 (A13/E10): Die Warnung ist nicht bestätigt. Über die
  // Oberfläche unerreichbar (der Knopf bleibt ohne Häkchen aus) — der Code
  // beschreibt einen Aufruf, der das Formular umgangen hat, und braucht
  // trotzdem einen Text, damit er nicht als roher Schlüssel erscheint.
  "MASTER_PASSWORD_WARNING_NOT_CONFIRMED",
  // Der Schlüssel im Schlüsselbund gehört nicht zu dieser Datenbank. Im
  // Schlüsselbund-Modus gibt es gar keine Schlüsseldatei — „ließ sich nicht
  // lesen" würde dort in die falsche Fehlersuche führen.
  "KEYCHAIN_KEY_MISMATCH",
  // A16: Der Start ist nach dem Entsperren gescheitert oder abgebrochen.
  "STARTUP_FAILED",
  // Klarstellung 10b: Im Schlüsselbund liegt ein **anderer** Schlüssel. Der
  // einzige dieser Codes mit einer Fortsetzung — die Oberfläche stellt die
  // Frage und ruft `switchToOsKeychain` mit `replaceAnotherKey` erneut.
  "KEYCHAIN_HOLDS_ANOTHER_KEY",
  // A16: Das Tor hat ein Kommando vor der Entsperrung abgewiesen. Sollte
  // niemandem begegnen (die Oberfläche zeigt die App erst danach) —
  // begegnet es doch, soll kein roher Text erscheinen.
  "APP_LOCKED",
  // Issue #357, Spec 0086 A1.1: „Dateiinhalt kopieren" (der Abbruch-Code
  // SFTP_COPY_CANCELLED wird nie angezeigt).
  "SFTP_CONTENT_TOO_LARGE",
  // Issue #656: an action carried the identity of an earlier elevated-mode
  // state; the backend refused it instead of switching silently.
  "ELEVATED_USER_CHANGED",
  // Issue #358: „Datei kopieren" konnte die Zwischenablage nicht belegen.
  "CLIPBOARD_FILE_FAILED",
  // Issue #856: the backend refused a risk second-opinion setting.
  "RISK_SETTINGS_PROVIDER_UNKNOWN",
  "RISK_SETTINGS_PROVIDER_REQUIRED",
  // Issue #883: a command named a session that is no longer open.
  "SESSION_NOT_FOUND",
  // Issue #1500: the saved chat to resume is gone (or was never a chat).
  "CHAT_SESSION_NOT_FOUND",
]);

/** Issue #1500: the connect error that means "the chat to resume is gone";
 * the tab then forgets the id so "Retry" connects normally. */
export const CHAT_SESSION_NOT_FOUND_CODE = "CHAT_SESSION_NOT_FOUND";

/** Issue #600: errors for which the error card offers "Try again". */
const RETRYABLE_AI_CODES = new Set<string>([
  "AI_PROVIDER_OVERLOADED",
  "AI_PROVIDER_UNAVAILABLE",
  "AI_RATE_LIMITED",
  "AI_TIMEOUT",
  "AI_TOTAL_DEADLINE",
  "AI_NETWORK_ERROR",
]);

export function isRetryableAiError(code: string | null | undefined): boolean {
  return !!code && RETRYABLE_AI_CODES.has(code);
}

/** An error text that already ends in its own sentence mark: question or
 * exclamation mark, also the Greek question mark (`;`, U+037E) and the
 * Arabic and full-width forms. */
const SENTENCE_MARK_END = /[?!;\u037E\u061F？！]$/u;

/** Übersetzt `code` über den `errors`-Namespace, fällt bei `null`/
 * `undefined`/unbekanntem Code auf `fallback` zurück (den bestehenden
 * `Display`-Text des Backend-Fehlers) — nie eine leere Anzeige (Spec 0024,
 * Abschnitt 5). */
export function translateErrorCode(
  t: TranslateFn,
  code: string | null | undefined,
  fallback: string,
  params?: Record<string, unknown>,
): string {
  if (!code || !KNOWN_ERROR_CODES.has(code)) return fallback;
  // Issue #631: the usage-limit text names the date access returns on.
  if (code === "AI_PROVIDER_USAGE_LIMIT" && typeof params?.date === "string" && params.date) {
    return t(dynamicKey(`errors.${code}_DATE`), params);
  }
  // Issue #1173: the backend message names the hop, the algorithm kind and
  // what the server offered; a static translation cannot, so it follows.
  if (code === "SSH_NO_COMMON_ALGORITHM" && fallback) {
    return `${t(dynamicKey(`errors.${code}`), params)} (${fallback})`;
  }
  // Refused file names: the backend message ends with the file name (control
  // characters spelled out); a folder download needs it to say which file is meant.
  if (code === "SFTP_FILE_NAME_CONTROL_CHAR" || code === "SFTP_UNSAFE_FILE_NAME") {
    const name = fallback.slice(fallback.indexOf(": '") + 3, -1);
    // Issue #2256: on Windows the reason is that Windows cannot store the name.
    const windows = code === "SFTP_UNSAFE_FILE_NAME" && isWindowsLike();
    const text = t(dynamicKey(`errors.${code}${windows ? "_WINDOWS" : ""}`), params);
    return name && fallback.includes(": '") ? `${text} (${name})` : text;
  }
  // `code` is in KNOWN_ERROR_CODES, so `errors.<code>` exists in every locale.
  const text = t(dynamicKey(`errors.${code}`), params);
  // Issue #2365: a cleanup that failed left entries on the server; the text
  // names them and what to do, whichever error came first. The locale text
  // owns the join (`{{error}}` plus its own stop). An error text that ends in
  // a full stop gives it up; one that ends in a question or exclamation mark
  // (any script) keeps it, and the locale's stop after it is dropped.
  if (typeof params?.paths === "string" && params.paths) {
    const error = text.replace(/[.。।]+\s*$/u, "");
    // `count` picks the singular or plural text (the caller counts the entries).
    const count = typeof params.count === "number" ? params.count : 1;
    const joined = t(dynamicKey("errors.LEFTOVER_ON_SERVER"), { ...params, error, count });
    // Every locale text starts with `{{error}}` and then its own stop.
    return SENTENCE_MARK_END.test(error) && joined.startsWith(error)
      ? error + joined.slice(error.length).replace(/^[.。।]+/u, "")
      : joined;
  }
  return text;
}

/** Issue #2275: the temporary file a failed upload may have left. */
export function commandErrorLeftoverPath(err: unknown): string | undefined {
  if (typeof err !== "object" || err === null || !("leftover_path" in err)) return undefined;
  return typeof err.leftover_path === "string" ? err.leftover_path : undefined;
}

/** `text` with the file left on the server, if any. The texts of the two codes
 * below already speak of it; any other one gets that sentence added. */
export function withLeftoverPath(t: TranslateFn, text: string, code: string | null | undefined, path: string | undefined): string {
  if (!path) return text;
  const shown = escapeHiddenChars(path);
  if (code === "SFTP_REPLACE_RENAME_FAILED" || code === "SFTP_REPLACE_TEMP_LEFT") return `${text} (${shown})`;
  return `${text} ${t("errors.SFTP_REPLACE_TEMP_LEFT")} (${shown})`;
}

/** The display text for a rejected command: the translated error code, else
 * the backend's own message (Spec 0024, Abschnitt 5). */
export function commandErrorText(
  t: TranslateFn,
  err: unknown,
): string {
  const code = commandErrorCode(err);
  const text = translateErrorCode(t, code, commandErrorMessage(err));
  return withLeftoverPath(t, text, code, commandErrorLeftoverPath(err));
}
