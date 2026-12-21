use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::shared::ServerId;

/// Eindeutige Kennung einer Gruppe.
///
/// Bleibt (anders als [`ServerId`]) lokal in `profiles`: `filter` kennt das
/// Konzept "Gruppe" nicht, es gibt daher keinen Grund, den Typ nach
/// `crate::shared` auszulagern (s. dortiger Modul-Kommentar).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct GroupId(pub Uuid);

impl GroupId {
    /// A fresh random id.
    pub fn new() -> Self {
        Self(Uuid::new_v4())
    }
}

impl Default for GroupId {
    fn default() -> Self {
        Self::new()
    }
}

/// Hierarchische Gruppe zur Organisation von Servern (Spec 0003, Abschnitt
/// 2). **Kein** Ersatz für die `Tag`-Scopes der Filter-Engine (Spec 0002) —
/// Gruppen dienen der Organisation/dem Notizen-Kontext, Tags der
/// Policy-Steuerung. Ein Server kann beides unabhängig voneinander tragen.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Group {
    pub id: GroupId,
    pub name: String,
    pub parent_id: Option<GroupId>,
    /// Aktueller LLM-Kontext dieser Gruppe, s. Abschnitt 5.
    pub notes: String,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

/// Server-Verbindungsprofil (Spec 0003, Abschnitt 3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Server {
    pub id: ServerId,
    pub name: String,
    pub host: String,
    pub port: u16,
    pub username: String,
    pub group_id: Option<GroupId>,
    // Bewusst derselbe Typ (`Vec<String>`) wie `EvalContext::tags`/
    // `Scope::Tag` in `crate::filter` (Spec 0002) — beide Specs definieren
    // Tags identisch als reinen String, ein eigener `Tag`-Newtype würde hier
    // nur verlustfreie Konvertierungen erzwingen, ohne dass irgendwo eine
    // zweite Repräsentation existiert, die zusammengeführt werden müsste.
    // Siehe `crate::shared`-Modul-Kommentar für die ausführliche Begründung.
    pub tags: Vec<String>,
    pub auth: AuthMethod,
    /// Aktueller LLM-Kontext dieses Servers, s. Abschnitt 5.
    pub notes: String,
    /// Bastion/Jump-Host-Verkettung.
    pub jump_host: Option<ServerId>,
    /// Zusätzliche Eskalation, nachdem in dieser Sitzung Serverinhalt
    /// eingelesen wurde (Spec 0039, Abschnitt 5.1) — steuert NICHT das
    /// Fencing selbst (das ist in jeder Stufe aktiv), nur ob/wann danach
    /// zusätzlich auf `Confirm` eskaliert wird.
    pub post_ingest_policy: PostIngestPolicy,
    /// Spec 0039, Abschnitt 5.2: optionale KI-Prüfung auf eingeschleuste
    /// Anweisungen im gelesenen Inhalt — nur wirksam, wenn zusätzlich ein
    /// Zweitmeinungs-Provider konfiguriert ist (Spec 0026, Abschnitt 3,
    /// app-weite Einstellung in `settings.json`, nicht hier). Orthogonal zu
    /// `post_ingest_policy`, mit jeder Stufe kombinierbar.
    pub ai_injection_check_enabled: bool,
    /// Spec 0067, A2: Override für den Pfad von `sftp-server` im erhöhten
    /// Dateibrowser-Modus. `None` = automatisch erkennen.
    pub sftp_server_path: Option<String>,
    /// Spec 0102: optionales Startverzeichnis für das interaktive Terminal
    /// und den SFTP-Dateibrowser (`/…` oder `~/…`, s.
    /// [`crate::profiles::normalize_start_directory`]). `None` = Home des
    /// Login-Nutzers wie bisher. KI-Kommandos laufen unabhängig davon immer
    /// im Home.
    #[serde(default)]
    pub start_directory: Option<String>,
    /// Issue #1194, Spec 0067 A5: whether the file browser may offer elevated
    /// rights for this server. Default `true`; when `false` the backend
    /// refuses `sftp_elevation_enable` without probing the server.
    #[serde(default = "default_elevation_allowed")]
    pub elevation_allowed: bool,
    /// Issue #1669, Spec 0003: the session skips command probes and the
    /// terminal and only offers the file browser (SFTP via subsystem).
    /// Default `false`.
    #[serde(default)]
    pub file_transfer_only: bool,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

fn default_elevation_allowed() -> bool {
    true
}

/// Issue #100: Warum ein gespeicherter Server nicht nutzbar ist.
///
/// Heute gibt es genau einen Grund: Die gespeicherte Anmeldeart lässt sich
/// nicht lesen. Die beiden Varianten unterscheiden nur, was der Nutzer als
/// Ursache genannt bekommt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnusableReason {
    /// Gültiges JSON, aber eine Anmeldeart, die diese Version nicht kennt —
    /// typischerweise gespeichert von einer neueren Version der App.
    UnknownAuthMethod,
    /// Die gespeicherte Anmeldeart ist kein lesbares JSON (beschädigt).
    UnreadableAuthMethod,
}

/// Issue #100: ein gespeicherter Server, dessen Anmeldeart diese Version
/// nicht lesen kann. Bewusst **kein** [`Server`]: Ein `Server` hat immer
/// eine nutzbare [`AuthMethod`], und es gibt keinen Rückfall (etwa auf
/// `Agent`), der aus einer unlesbaren Anmeldeart eine nutzbare macht. Nur
/// die Felder, die zum Anzeigen im Baum und zum Löschen nötig sind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnusableServer {
    pub id: ServerId,
    pub name: String,
    pub host: String,
    /// Eigene Spalte, nicht Teil der Anmeldeart: nur für den Abgleich auf
    /// Namens-/Adress-Dopplungen (SSH-config-Import), nie zum Verbinden.
    pub port: u16,
    /// Wie `port`: eigene Spalte, nur für den Konfliktabgleich.
    pub username: String,
    pub group_id: Option<GroupId>,
    pub reason: UnusableReason,
}

/// Issue #100: Ergebnis von [`crate::profiles::ProfileStore::list_server_entries`]
/// — die nutzbaren Server unverändert wie bei `list_servers`, die nicht
/// nutzbaren getrennt daneben.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServerListing {
    pub servers: Vec<Server>,
    pub unusable: Vec<UnusableServer>,
}

/// Spec 0039, Abschnitt 5.1: steuert ausschließlich die zusätzliche
/// Eskalation, nachdem `Session::untrusted_content_ingested == true` ist
/// — das Fencing (Abschnitt 3/4) ist in **allen** Stufen aktiv und nicht
/// abschaltbar. Bewusste Benennung ohne "safe"/"unsafe" — keine Stufe soll
/// implizieren, die anderen seien unsicher.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum PostIngestPolicy {
    /// Sobald Serverinhalt gelesen wurde, wird JEDE weitere Aktion
    /// bestätigt.
    Strict,
    /// Nur verändernde/schreibende Aktionen werden eskaliert; reine
    /// Leseoperationen laufen weiter gemäß Regeln (auch `AutoExec`).
    Balanced,
    /// Keine zusätzliche Eskalation; Regeln greifen wie gewohnt. Vertraut
    /// allein auf Fencing (Abschnitt 3/4) plus die reguläre Filter-Engine.
    Standard,
}

impl Default for PostIngestPolicy {
    /// Ein neuer Server bekommt automatisch den geschützten Fall; wer die
    /// volle Allow-Regel-Bequemlichkeit will, wählt `Standard` bewusst.
    fn default() -> Self {
        PostIngestPolicy::Balanced
    }
}

/// Authentifizierungsmethode eines Servers (Spec 0003, Abschnitt 3).
///
/// Hält ausschließlich [`CredentialRef`]s, niemals ein Secret selbst — daher
/// ist ein `Debug`-Print von `AuthMethod`/`Server` strukturell unbedenklich
/// (s. `CredentialRef`-Kommentar).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum AuthMethod {
    Password {
        credential_ref: CredentialRef,
    },
    PrivateKey {
        credential_ref: CredentialRef,
        passphrase_ref: Option<CredentialRef>,
    },
    Agent,
    /// Issue #632: Passwortmethode **ohne** gespeichertes Passwort — für
    /// Server, deren Daemon eine Anmeldung ohne Passwort erlaubt. Bewusst
    /// eine eigene Variante und kein `Password` mit fehlendem Schlüsselbund-
    /// Eintrag: Ein fehlender Eintrag bei `Password` bleibt ein Fehler
    /// ("Secret verschwunden"), nur diese Variante ist der ausdrückliche
    /// Wunsch "kein Passwort". Verbunden wird erst mit SSH-Methode `none`,
    /// dann mit leerem `password`.
    NoPassword,
    Certificate {
        cert_ref: CredentialRef,
        key_ref: CredentialRef,
    },
    /// Spec 0076, A-1: Anmeldung mit einer Schlüsseldatei auf der Platte
    /// statt mit einem im Schlüsselbund abgelegten Schlüsselinhalt.
    ///
    /// `path` wird gespeichert, **wie der Nutzer ihn angegeben hat** — kein
    /// `realpath`, keine Normalisierung, kein Auflösen von `~` beim
    /// Speichern (A-1, §4.4): `~/.ssh/id_ed25519` wird auf zwei Rechnern zu
    /// zwei verschiedenen Pfaden, der Server hinge sonst an dem Rechner, auf
    /// dem er angelegt wurde. Aufgelöst wird erst beim Lesen (A-3).
    ///
    /// Ein Pfad ist **kein** Secret (anders als die übrigen Varianten trägt
    /// diese hier deshalb einen Klartextwert) — er darf in der DB, im Log
    /// und im `ServerDto` stehen (B-4). Die optionale Passphrase liegt
    /// weiterhin im Schlüsselbund, genau wie bei
    /// [`AuthMethod::PrivateKey`] (A-5).
    IdentityFile {
        path: String,
        passphrase_ref: Option<CredentialRef>,
    },
}

/// Opaker Schlüssel ins OS-Keychain (Spec 0003, Abschnitt 4). **Kein**
/// Secret — nur ein Lookup-Key, der unbedenklich in der lokalen DB und in
/// Logs auftauchen darf; das eigentliche Secret liefert erst
/// [`crate::profiles::CredentialStore::get`] als `SecretString`. Das innere
/// Feld ist bewusst privat (die Spec nennt den Typ "opak") — Konstruktion nur
/// über [`CredentialRef::new`], Zugriff auf den Rohwert nur über
/// [`CredentialRef::as_str`] für konkrete `CredentialStore`-Implementierungen.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct CredentialRef(String);

impl CredentialRef {
    /// Wraps the key under which a secret is stored.
    pub fn new(key: impl Into<String>) -> Self {
        Self(key.into())
    }

    /// The key as the credential store expects it.
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// Ziel einer KI-Notiz-Änderung (Spec 0003, Abschnitt 5.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum NoteTarget {
    Server(ServerId),
    Group(GroupId),
}

/// Wohin sich ein `ProposeNoteUpdate`-Vorschlag bezieht (Spec 0016,
/// Abschnitt 6) — bewusst **kein** Freitext-/ID-Feld: die KI müsste
/// dafür eine `ServerId`/`GroupId` als Text korrekt kennen/formatieren
/// — fehleranfällig (`target_id ist keine gültige UUID`). Stattdessen wählt die KI nur zwischen zwei relativen
/// Optionen; das Backend löst daraus die tatsächliche `ServerId`/`GroupId`
/// **selbst** aus dem Session-Kontext auf (nie eine von der KI gelieferte
/// ID, s. `app-logic::orchestration::notes::resolve_note_target`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum NoteTargetSelector {
    CurrentServer,
    CurrentServerGroup,
}

/// Von der KI vorgeschlagene Aktion (Spec 0003, Abschnitt 5.2; erweitert um
/// `GenerateDocument` in Spec 0012, Abschnitt 2; `ProposeNoteUpdate.target`
/// auf [`NoteTargetSelector`] umgestellt in Spec 0016, Abschnitt 6; erweitert
/// um `ReadRemoteFile`/`WriteRemoteFile` in Spec 0020, Abschnitt 4). Nur
/// `SuggestCommand` läuft durch die Filter-Engine (Spec 0002) — die betrifft
/// ausschließlich Shell-Kommandos. `ProposeNoteUpdate` ist immer manuell zu
/// bestätigen (Diff-Ansicht), nie automatisch übernehmbar. `GenerateDocument`
/// läuft weder durch die Filter-Engine noch durch einen Bestätigungsdialog —
/// es erzeugt reinen lokalen Inhalt, nichts wird ungefragt auf die
/// Festplatte geschrieben (Spec 0012, Abschnitt 2). `ReadRemoteFile`/
/// `WriteRemoteFile` laufen — wie `SuggestCommand` — durch die Filter-Engine
/// (über die Pseudokommandos `sftp-read`/`sftp-write`, s.
/// `app-logic::orchestration::action_exec::evaluate_action`), `WriteRemoteFile` bekommt
/// dabei aber nie `AutoExec` (Spec 0020, Abschnitt 4.2, Punkt 2). Bewusst
/// **keine** `RemoveRemoteFile`/`RenameRemoteFile`/`CreateRemoteDir`-
/// Varianten (Spec 0020, Abschnitt 4.4) — dafür bleibt `SuggestCommand`
/// (reguläres Shell-Kommando durch dieselbe Filter-Engine samt
/// Hard-Blacklist) der einzige Weg.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub enum AiAction {
    SuggestCommand {
        command: String,
    },
    ProposeNoteUpdate {
        target: NoteTargetSelector,
        /// Vollständiger neuer Text, nicht nur ein Diff.
        new_content: String,
    },
    GenerateDocument {
        title: String,
        content_markdown: String,
    },
    ReadRemoteFile {
        path: String,
    },
    WriteRemoteFile {
        path: String,
        /// Vollständiger neuer Inhalt, nicht nur ein Diff (analog zu
        /// `ProposeNoteUpdate::new_content`) — der Diff wird aus
        /// `previousFile` + diesem Feld im Frontend berechnet (Spec
        /// 0020, Abschnitt 4.2, Punkt 3).
        content: String,
    },
    /// Issue #545 (Spec 0111): a clarifying question with answer
    /// options. Never executable: no filter, no confirmation, no
    /// execution. The fields are the raw model output; check them with
    /// [`validate_ask_user`] before showing a question card.
    AskUser {
        question: String,
        options: Vec<AskUserOption>,
        multi_select: bool,
    },
}

/// One answer option of an [`AiAction::AskUser`] question.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts-export", derive(ts_rs::TS))]
pub struct AskUserOption {
    pub label: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Fewest options an `AskUser` question may offer.
pub const ASK_USER_MIN_OPTIONS: usize = 2;
/// Most options an `AskUser` question may offer.
pub const ASK_USER_MAX_OPTIONS: usize = 4;
/// Longest question text, in characters.
pub const ASK_USER_QUESTION_MAX_CHARS: usize = 500;
/// Longest option label, in characters.
pub const ASK_USER_LABEL_MAX_CHARS: usize = 80;
/// Longest option description, in characters.
pub const ASK_USER_DESCRIPTION_MAX_CHARS: usize = 200;

/// `true` when the question may be shown as a question card: non-empty
/// question of at most 500 chars, 2 to 4 options, each with a non-empty
/// label of at most 80 chars and an optional description of at most 200.
pub fn validate_ask_user(question: &str, options: &[AskUserOption]) -> bool {
    let q = question.trim();
    if q.is_empty() || q.chars().count() > ASK_USER_QUESTION_MAX_CHARS {
        return false;
    }
    if !(ASK_USER_MIN_OPTIONS..=ASK_USER_MAX_OPTIONS).contains(&options.len()) {
        return false;
    }
    options.iter().all(|o| {
        let l = o.label.trim();
        !l.is_empty()
            && l.chars().count() <= ASK_USER_LABEL_MAX_CHARS
            && o.description
                .as_ref()
                .is_none_or(|d| d.chars().count() <= ASK_USER_DESCRIPTION_MAX_CHARS)
    })
}

/// Plain-text rendering of a question (used when the call is invalid):
/// the question followed by a bulleted list of the option labels.
pub fn ask_user_fallback_text(question: &str, options: &[AskUserOption]) -> String {
    let mut text = question.trim().to_string();
    for o in options {
        let label = o.label.trim();
        if label.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("- ");
        text.push_str(label);
    }
    text
}

/// How a stored question is shown to the model in later requests: the
/// question and the numbered option labels, as assistant text.
pub fn ask_user_model_text(question: &str, options: &[AskUserOption]) -> String {
    let mut text = question.trim().to_string();
    for (i, o) in options.iter().enumerate() {
        text.push_str(&format!("\n{}. {}", i + 1, o.label.trim()));
    }
    text
}

impl AiAction {
    /// Die **Art** der Aktion als fester Bezeichner, ohne jedes Feld.
    ///
    /// Spec 0094, A1.3 („Art der Aktion"): Jede Variante trägt Inhalt —
    /// `command`, `new_content`, `content_markdown`, `path`, `content` —,
    /// weshalb das `Debug` eines `AiAction` ab `info` nicht geloggt werden
    /// darf. Diese Methode ist das, was dort stattdessen steht: ein
    /// Bezeichner, der ohne jedes Feld auskommt, also per Konstruktion
    /// nichts vom Vorschlag verrät außer seiner Art.
    ///
    /// Bewusst `&'static str` mit ausgeschriebenem `match` statt
    /// `std::mem::discriminant` oder eines abgeschnittenen `Debug`: eine neue
    /// Variante erzwingt so eine Entscheidung an dieser Stelle, statt
    /// stillschweigend einen Feldwert mitzunehmen.
    pub fn kind(&self) -> &'static str {
        match self {
            AiAction::SuggestCommand { .. } => "suggest_command",
            AiAction::ProposeNoteUpdate { .. } => "propose_note_update",
            AiAction::GenerateDocument { .. } => "generate_document",
            AiAction::ReadRemoteFile { .. } => "read_remote_file",
            AiAction::WriteRemoteFile { .. } => "write_remote_file",
            AiAction::AskUser { .. } => "ask_user",
        }
    }
}

/// Wer eine [`NoteRevision`] erzeugt hat (Spec 0003, Abschnitt 5.3).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum NoteEditor {
    User,
    Ai { provider: String, model: String },
}

/// Ein Eintrag in der Änderungs-Historie einer Notiz (Spec 0003, Abschnitt
/// 5.3) — unabhängig vom aktuellen `notes`-Feld auf [`Server`]/[`Group`], das
/// immer nur den jeweils neuesten Stand hält.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NoteRevision {
    pub id: Uuid,
    pub target: NoteTarget,
    pub content: String,
    pub edited_by: NoteEditor,
    pub created_at: DateTime<Utc>,
}
