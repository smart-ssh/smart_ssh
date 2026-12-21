//! Tauri-freier Kern der lesenden MCP-Tools `list_servers` und
//! `get_server_notes` (Spec 0028, Issue #35).
//!
//! `app_shell::mcp_backend::AppMcpBackend` hält nur ein `AppHandle` und
//! ließe sich ohne laufende Tauri-App nicht bauen. Die Schritte, an denen
//! Schutzschichten hängen — Allow-Liste (Spec 0028, Abschnitt 6) sowie
//! Redaction → Fencing der Notizen (Spec 0039, ADR 0034, ADR 0103) —
//! liegen deshalb hier und sind gegen die In-Memory-Stores aus
//! `test_support` testbar. `AppMcpBackend` reicht nur noch die Teile aus
//! `AppState` durch. Die einzige Eingabe, die nicht aus `AppState` stammt, ist der
//! synthetische Localhost-Server (Spec 0032): s. `McpLookup::with_local_server`.
//!
//! `propose_action`/`ensure_session` bleiben bewusst in `app-shell`: sie
//! brauchen die Sitzungs- und Event-Maschinerie. Die Entscheidung in
//! `ensure_session` (welche Sitzung, wann verbinden, wann austragen oder
//! trennen) liegt aber Tauri-frei in
//! `crate::mcp_sessions::ensure_mcp_session` (Issue #67).

use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashSet;
use std::sync::Mutex;

use mcp_server::{LookupError, ServerSummary};
use ssh_manager_core::profiles::{CredentialStore, ProfileStore, Server};
use ssh_manager_core::shared::ServerId;

use crate::dto::is_local;
use crate::server_redaction::{redacted_fenced_effective_notes, server_redactor};
use crate::session_extension::{known_secrets, server_scope, SessionExtension};
use crate::state::AppState;

/// Die Abhängigkeiten der lesenden MCP-Tools, einzeln statt als ganzer
/// `AppState`, damit Tests nur die nötigen Doubles bauen müssen. Die Felder
/// sind privat: `from_state` ist der einzige Produktiv-Einstieg, eine
/// Allow-Liste lässt sich von außen nicht unterschieben. Everything but the
/// synthetic Localhost server comes from `AppState`; Localhost has no store row
/// and is added by the caller through `with_local_server`. Die Tests unten
/// bauen die Struktur als Kindmodul direkt.
pub struct McpLookup<'a> {
    allowed_servers: &'a Mutex<HashSet<ServerId>>,
    profile_store: &'a dyn ProfileStore,
    credential_store: &'a (dyn CredentialStore + Send + Sync),
    session_extension: Option<&'a dyn SessionExtension>,
    /// The synthetic Localhost server (Spec 0032), which has no profile-store
    /// row. `None` where it does not exist (Android) or, for the notes, when its
    /// tags cannot be read.
    local_server: Option<Server>,
}

impl<'a> McpLookup<'a> {
    /// Die Sicht des MCP-Backends auf den App-Zustand. Without
    /// [`Self::with_local_server`] the lookup knows only the profile store.
    pub fn from_state(state: &'a AppState) -> Self {
        Self {
            local_server: None,
            allowed_servers: &state.mcp.allowed_servers,
            profile_store: state.profile_store.as_ref(),
            credential_store: state.credential_store.as_ref(),
            session_extension: state.session_extension.as_deref(),
        }
    }

    /// Adds the synthetic Localhost server (Spec 0032). It is the one input
    /// that does not come from `AppState`: the profile store has no row for
    /// it, so the caller builds it and only the listing and notes paths hand
    /// it in.
    pub fn with_local_server(mut self, local_server: Option<Server>) -> Self {
        self.local_server = local_server;
        self
    }

    /// The Localhost server when `server_id` is its id and it exists here.
    fn local_for(&self, server_id: &ServerId) -> Option<&Server> {
        self.local_server
            .as_ref()
            .filter(|s| is_local(*server_id) && s.id == *server_id)
    }

    /// Ob `server_id` auf der MCP-Allow-Liste steht.
    pub fn is_allowed(&self, server_id: &ServerId) -> bool {
        lock_tolerating_poison(self.allowed_servers).contains(server_id)
    }

    /// Nur Server auf der Allow-Liste, die im Profil-Store (noch)
    /// existieren; Localhost (keine Store-Zeile) steht drin, wenn er
    /// freigegeben ist und es ihn auf dieser Plattform gibt. Die Liste wird
    /// vor dem ersten `await` kopiert, damit der Mutex nicht über einen
    /// Await-Punkt gehalten wird.
    pub async fn list_servers(&self) -> Vec<ServerSummary> {
        let allowed: Vec<ServerId> = lock_tolerating_poison(self.allowed_servers)
            .iter()
            .copied()
            .collect();

        let mut summaries = Vec::with_capacity(allowed.len());
        for id in allowed {
            if let Some(local) = self.local_for(&id) {
                summaries.push(ServerSummary {
                    id,
                    name: local.name.clone(),
                });
            } else if let Ok(server) = self.profile_store.get_server(&id).await {
                summaries.push(ServerSummary {
                    id,
                    name: server.name,
                });
            }
        }
        summaries
    }

    /// Effektive Notizen von `server_id` für einen externen MCP-Client.
    ///
    /// Reihenfolge ist Teil des Vertrags: zuerst die Allow-Liste (ein nicht
    /// freigegebener Server ist für den Client nicht von einem
    /// unbekannten zu unterscheiden, `LookupError::UnknownServer`), dann
    /// Server-Lookup, dann wie im Kontext der eingebauten KI erst
    /// redigiert (Session-Redactor dieses Servers, inkl. Sudo-Passwort),
    /// danach je Abschnitt als `ServerNote` gefenct (Issue #18).
    pub async fn server_notes(&self, server_id: ServerId) -> Result<String, LookupError> {
        if !self.is_allowed(&server_id) {
            return Err(LookupError::UnknownServer);
        }
        let server = match self.local_for(&server_id) {
            Some(local) => local.clone(),
            None => self
                .profile_store
                .get_server(&server_id)
                .await
                .map_err(|_| LookupError::UnknownServer)?,
        };
        let scope = server_scope(self.profile_store, &server).await;
        let extension_secrets = known_secrets(self.session_extension, Some(&scope));
        let redactor = server_redactor(self.credential_store, server_id, &extension_secrets);
        redacted_fenced_effective_notes(&server, self.profile_store, redactor.as_ref())
            .await
            .map_err(|_| LookupError::UnknownServer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ssh_manager_core::testing::ServerBuilder;

    use chrono::Utc;
    use ssh_manager_core::ai::REDACTED_PLACEHOLDER;
    use ssh_manager_core::profiles::{Group, GroupId};

    use crate::server_credentials::sudo_password_credential_ref;
    use crate::test_support::{InMemoryCredentialStore, InMemoryProfileStore};

    const TOKEN: &str = "ghp_0123456789abcdefghijABCDEFGHIJ012345";
    const KEY_BODY: &str = "b3BlbnNzaC1rZXktdjEAAAAABG5vbmUAAAAEbm9uZQAAAAAAAAAB";
    const SUDO_PASSWORD: &str = "Zq9!unusual.sudo";

    fn group(name: &str, notes: &str) -> Group {
        let now = Utc::now();
        Group {
            id: GroupId::new(),
            name: name.to_string(),
            parent_id: None,
            notes: notes.to_string(),
            created_at: now,
            updated_at: now,
        }
    }

    fn secret_notes() -> String {
        format!(
            "Deploy-Token: {TOKEN}\n\
             -----BEGIN OPENSSH PRIVATE KEY-----\n{KEY_BODY}\n-----END OPENSSH PRIVATE KEY-----\n\
             sudo geht mit {SUDO_PASSWORD}\n\
             Wartungsfenster: So 02:00"
        )
    }

    fn allow(ids: &[ServerId]) -> Mutex<HashSet<ServerId>> {
        Mutex::new(ids.iter().copied().collect())
    }

    /// Issue #35, AC 1: Ein Server, der im Profil-Store existiert, aber
    /// nicht auf der Allow-Liste steht, liefert `UnknownServer` — keine
    /// Notizen, auch keine redigierten.
    #[tokio::test]
    async fn test_server_notes_for_non_allowlisted_server_is_unknown_server() {
        let hidden = ServerBuilder::new()
            .name("hidden")
            .notes(&secret_notes())
            .group_id(None)
            .build();
        let visible = ServerBuilder::new()
            .name("visible")
            .notes("")
            .group_id(None)
            .build();
        let profiles = InMemoryProfileStore::new()
            .with_server(hidden.clone())
            .with_server(visible.clone());
        let credentials = InMemoryCredentialStore::new();
        let allowed = allow(&[visible.id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        assert_eq!(
            lookup.server_notes(hidden.id).await,
            Err(LookupError::UnknownServer)
        );
    }

    /// Ein freigegebener, aber nicht (mehr) existierender Server ist
    /// ebenso `UnknownServer`.
    #[tokio::test]
    async fn test_server_notes_for_allowlisted_but_missing_server_is_unknown_server() {
        let profiles = InMemoryProfileStore::new();
        let credentials = InMemoryCredentialStore::new();
        let missing = ServerId::new();
        let allowed = allow(&[missing]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        assert_eq!(
            lookup.server_notes(missing).await,
            Err(LookupError::UnknownServer)
        );
    }

    /// Issue #35, AC 2: Private Key, API-Token und das Sudo-Passwort des
    /// Servers kommen nicht im Klartext beim MCP-Client an; der Platzhalter
    /// steht an ihrer Stelle, harmloser Text bleibt erhalten.
    #[tokio::test]
    async fn test_server_notes_redacts_private_key_and_sudo_password() {
        let srv = ServerBuilder::new()
            .name("web-01")
            .notes(&secret_notes())
            .group_id(None)
            .build();
        let profiles = InMemoryProfileStore::new().with_server(srv.clone());
        let credentials = InMemoryCredentialStore::new()
            .with_secret(&sudo_password_credential_ref(srv.id), SUDO_PASSWORD);
        let allowed = allow(&[srv.id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        let out = lookup.server_notes(srv.id).await.expect("Notizen");

        assert!(!out.contains(KEY_BODY), "Schlüssel im Klartext: {out}");
        assert!(!out.contains(TOKEN), "Token im Klartext: {out}");
        assert!(
            !out.contains(SUDO_PASSWORD),
            "Sudo-Passwort im Klartext: {out}"
        );
        assert!(out.contains(REDACTED_PLACEHOLDER), "{out}");
        assert!(out.contains("Wartungsfenster: So 02:00"), "{out}");
    }

    /// Spec 0038, section 2a: a known secret of the session extension is
    /// masked in the notes for MCP (literally, regex characters included) —
    /// for its server only.
    #[tokio::test]
    async fn test_server_notes_masks_extension_secret_for_that_server_only() {
        use crate::session_extension::{ServerScope, SessionExtension};
        use secrecy::SecretString;

        const EXT_SECRET: &str = "ext.(secret)+[1]*";
        struct Ext(ServerId);
        impl SessionExtension for Ext {
            fn known_secrets(&self, scope: &ServerScope) -> Vec<SecretString> {
                if scope.server_id == self.0 {
                    vec![SecretString::from(EXT_SECRET.to_string())]
                } else {
                    Vec::new()
                }
            }
        }

        let notes = format!("login with {EXT_SECRET} please");
        let a = ServerBuilder::new()
            .name("a")
            .notes(&notes)
            .group_id(None)
            .build();
        let b = ServerBuilder::new()
            .name("b")
            .notes(&notes)
            .group_id(None)
            .build();
        let profiles = InMemoryProfileStore::new()
            .with_server(a.clone())
            .with_server(b.clone());
        let credentials = InMemoryCredentialStore::new();
        let allowed = allow(&[a.id, b.id]);
        let ext = Ext(a.id);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: Some(&ext),
            local_server: None,
        };

        let out_a = lookup.server_notes(a.id).await.expect("Notizen");
        assert!(!out_a.contains(EXT_SECRET), "{out_a}");
        assert!(out_a.contains("login with"), "{out_a}");
        let out_b = lookup.server_notes(b.id).await.expect("Notizen");
        assert!(out_b.contains(EXT_SECRET), "{out_b}");
    }

    /// Issue #35, AC 3: Jeder Abschnitt (Gruppe, dann Server) ist einzeln
    /// als `ServerNote` gefenct, mit seiner Quelle.
    #[tokio::test]
    async fn test_server_notes_fences_each_section_as_server_note() {
        let grp = group("prod", &format!("token={TOKEN}"));
        let srv = ServerBuilder::new()
            .name("web-01")
            .notes("nur Server-Notiz")
            .group_id(Some(grp.id))
            .build();
        let profiles = InMemoryProfileStore::new()
            .with_group(grp)
            .with_server(srv.clone());
        let credentials = InMemoryCredentialStore::new();
        let allowed = allow(&[srv.id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        let out = lookup.server_notes(srv.id).await.expect("Notizen");

        assert!(out.starts_with("<server_note>\n<source>"), "{out}");
        assert!(out.ends_with("</server_note>"), "{out}");
        assert_eq!(out.matches("<server_note>").count(), 2, "{out}");
        assert_eq!(out.matches("</server_note>").count(), 2, "{out}");
        assert!(out.contains("<source>prod</source>"), "{out}");
        assert!(out.contains("<source>Server \"web-01\"</source>"), "{out}");
        assert!(out.contains("nur Server-Notiz"), "{out}");
        assert!(!out.contains(TOKEN), "{out}");
        let group_pos = out.find("<source>prod").unwrap();
        let server_pos = out.find("<source>Server").unwrap();
        assert!(group_pos < server_pos, "allgemein vor spezifisch: {out}");
    }

    /// Issue #35, AC 4: `list_servers` nennt nur freigegebene Server; ein
    /// freigegebener, aber gelöschter Server fällt still heraus.
    #[tokio::test]
    async fn test_list_servers_returns_only_allowlisted_servers() {
        let a = ServerBuilder::new()
            .name("allowed-a")
            .notes("")
            .group_id(None)
            .build();
        let b = ServerBuilder::new()
            .name("allowed-b")
            .notes("")
            .group_id(None)
            .build();
        let hidden = ServerBuilder::new()
            .name("hidden")
            .notes("")
            .group_id(None)
            .build();
        let profiles = InMemoryProfileStore::new()
            .with_server(a.clone())
            .with_server(b.clone())
            .with_server(hidden.clone());
        let credentials = InMemoryCredentialStore::new();
        let allowed = allow(&[a.id, b.id, ServerId::new()]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        let mut listed = lookup.list_servers().await;
        listed.sort_by(|x, y| x.name.cmp(&y.name));

        assert_eq!(
            listed,
            vec![
                ServerSummary {
                    id: a.id,
                    name: "allowed-a".to_string()
                },
                ServerSummary {
                    id: b.id,
                    name: "allowed-b".to_string()
                },
            ]
        );
        assert!(listed.iter().all(|s| s.id != hidden.id));
    }

    /// Leere Allow-Liste: nichts ist sichtbar, obwohl Server existieren.
    #[tokio::test]
    async fn test_list_servers_with_empty_allowlist_is_empty() {
        let srv = ServerBuilder::new()
            .name("web-01")
            .notes("")
            .group_id(None)
            .build();
        let profiles = InMemoryProfileStore::new().with_server(srv);
        let credentials = InMemoryCredentialStore::new();
        let allowed = allow(&[]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };

        assert!(lookup.list_servers().await.is_empty());
    }

    fn local_server(notes: &str) -> Server {
        let mut s = ServerBuilder::new()
            .name("Localhost")
            .notes(notes)
            .group_id(None)
            .build();
        s.id = crate::dto::LOCAL_SERVER_ID;
        s
    }

    /// Issue #1723: an allowed Localhost is listed with its display name; a
    /// not-allowed one is not; where it does not exist (Android) nothing
    /// changes even if the nil id is on the list.
    #[tokio::test]
    async fn test_list_servers_includes_local_server_only_when_allowed() {
        let srv = ServerBuilder::new().name("web").group_id(None).build();
        let profiles = InMemoryProfileStore::new().with_server(srv.clone());
        let credentials = InMemoryCredentialStore::new();
        let local_id = crate::dto::LOCAL_SERVER_ID;

        let allowed = allow(&[srv.id, local_id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: Some(local_server("")),
        };
        let list = lookup.list_servers().await;
        assert_eq!(list.len(), 2);
        assert!(list
            .iter()
            .any(|s| s.id == local_id && s.name == "Localhost"));

        let allowed = allow(&[srv.id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: Some(local_server("")),
        };
        let list = lookup.list_servers().await;
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].id, srv.id);

        let allowed = allow(&[srv.id, local_id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };
        assert_eq!(lookup.list_servers().await.len(), 1);
    }

    /// Issue #1723: notes of an allowed Localhost are redacted and fenced;
    /// not allowed (or not existing here) is `UnknownServer`.
    #[tokio::test]
    async fn test_server_notes_for_local_server_redacted_and_allowlisted() {
        let profiles = InMemoryProfileStore::new();
        let credentials = InMemoryCredentialStore::new();
        let local_id = crate::dto::LOCAL_SERVER_ID;
        let notes = format!("Deploy-Token: {TOKEN}\nBackup nightly");

        let allowed = allow(&[local_id]);
        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: Some(local_server(&notes)),
        };
        let out = lookup.server_notes(local_id).await.expect("Notizen");
        assert!(!out.contains(TOKEN), "{out}");
        assert!(out.contains(REDACTED_PLACEHOLDER), "{out}");
        assert!(out.contains("Backup nightly"), "{out}");
        assert!(out.contains("Localhost"), "{out}");

        let none = allow(&[]);
        let lookup = McpLookup {
            allowed_servers: &none,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: Some(local_server(&notes)),
        };
        assert_eq!(
            lookup.server_notes(local_id).await,
            Err(LookupError::UnknownServer)
        );

        let lookup = McpLookup {
            allowed_servers: &allowed,
            profile_store: &profiles,
            credential_store: &credentials,
            session_extension: None,
            local_server: None,
        };
        assert_eq!(
            lookup.server_notes(local_id).await,
            Err(LookupError::UnknownServer)
        );
    }
}
