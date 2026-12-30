//! `SessionManager`: bookkeeping of the running sessions.

use ssh_manager_core::sync::lock_tolerating_poison;
use std::collections::HashMap;
use std::sync::{Arc, Mutex as StdMutex};

use ssh_manager_core::shared::ServerId;

use super::*;

/// Eine Zeile der `SessionManager::snapshot()`-Momentaufnahme (Spec 0017,
/// Abschnitt 2) — bewusst ohne `server_name`: dafür bräuchte es den
/// `ProfileStore`, den `SessionManager` absichtlich nicht kennt (reines
/// Session-Bookkeeping, keine Persistenz-Abhängigkeit). Die Auflösung auf
/// `SessionSummaryDto` (inkl. Servername) übernimmt der Aufrufer
/// (`app_shell::commands::list_sessions`).
#[derive(Debug, Clone, Copy)]
pub struct SessionSnapshotEntry {
    pub session_id: SessionId,
    pub server_id: ServerId,
    pub status: ConnectionStatus,
    pub has_pending_action: bool,
}

/// Kapselt `AppState.sessions` (Aufgabenstellung Teil 2, Punkt 1) — s.
/// Modul-Kommentar Punkt 1 zur Wahl von `std::sync::Mutex` für die äußere
/// Map.
#[derive(Default)]
pub struct SessionManager {
    /// Issue #1545: set when the exit sequence begins.
    exiting: std::sync::atomic::AtomicBool,
    sessions: StdMutex<HashMap<SessionId, Arc<Session>>>,
    /// Spec 0114 §4: number of open sessions, for the background keep-alive.
    count_tx: tokio::sync::watch::Sender<usize>,
    /// Spec 0017, Abschnitt 2: Verbindungsversuche, die aktuell auf
    /// `confirm_host_key` warten (`app_shell::commands::connect`) — diese
    /// Sessions existieren noch nicht in `sessions` (s. dortiger
    /// Kommentar zur Reihenfolge: `Session` wird erst nach erfolgreichem
    /// Aufbau eingefügt), sollen aber trotzdem in `list_sessions()`
    /// auftauchen (Status `AwaitingHostKey`), damit ein Frontend-Reload
    /// während eines offenen Host-Key-Dialogs den Tab nicht einfach
    /// verschwinden lässt.
    pending_connections: StdMutex<HashMap<SessionId, ServerId>>,
    /// Issue #242: Chat-Sitzungen, die gerade fortgesetzt (Resume) oder
    /// gelöscht werden. Schließt die Lücke zwischen "Resume gestartet" und
    /// `insert` der registrierten `Session`, in der `is_chat_session_active`
    /// noch `false` liefert. Reine synchrone Sperre, nie über ein `.await`
    /// hinweg gehalten.
    claimed_chat_sessions: StdMutex<HashMap<uuid::Uuid, ChatSessionClaimState>>,
    /// Issue #2334: source of redactor rebuild generations. Per manager, so
    /// the ordering state of one app instance (or one test) is its own.
    rebuild_generation: std::sync::atomic::AtomicU64,
    /// Highest rebuild generation applied so far per server; only touched
    /// while holding [`REDACTOR_APPLY_LOCK`].
    applied_rebuild_generation: StdMutex<HashMap<ServerId, u64>>,
}

/// Issue #2334: the place of one redactor rebuild in the order of rebuilds of
/// a [`SessionManager`]. Taken before the rebuild reads any secret, so a
/// higher number means a later read start.
#[derive(Clone, Copy)]
pub(crate) struct RebuildTicket<'a> {
    manager: &'a SessionManager,
    generation: u64,
}

impl RebuildTicket<'_> {
    /// Whether this rebuild may still be applied for `server_id`; records it
    /// as applied if so. A rebuild older than one already applied for the
    /// server read its secrets before that one started, so applying it would
    /// replace a newer secret set with an older one. Needs
    /// [`REDACTOR_APPLY_LOCK`] held (the guard proves it).
    pub(crate) fn claim(
        &self,
        _guard: &std::sync::MutexGuard<'_, ()>,
        server_id: ServerId,
    ) -> bool {
        let mut map = lock_tolerating_poison(&self.manager.applied_rebuild_generation);
        let applied = map.entry(server_id).or_insert(0);
        if self.generation < *applied {
            return false;
        }
        *applied = self.generation;
        true
    }
}

#[derive(Default, Clone, Copy)]
struct ChatSessionClaimState {
    resumers: usize,
    deleting: bool,
}

/// Die Chat-Sitzung ist gerade in Benutzung (Resume läuft, ein Tab nutzt
/// sie) bzw. wird gerade gelöscht.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatSessionClaimError {
    /// Ein Tab nutzt die Sitzung oder ein Resume läuft gerade.
    InUse,
    /// Ein Löschvorgang für diese Sitzung läuft gerade.
    BeingDeleted,
}

/// RAII-Anspruch auf eine Chat-Sitzung; gibt sie beim `Drop` frei — auch auf
/// jedem Fehlerpfad eines Resume.
#[must_use = "dropping the claim releases it immediately"]
pub struct ChatSessionClaim<'a> {
    manager: &'a SessionManager,
    chat_session_id: uuid::Uuid,
    exclusive: bool,
}

impl Drop for ChatSessionClaim<'_> {
    fn drop(&mut self) {
        let mut claims = lock_tolerating_poison(&self.manager.claimed_chat_sessions);
        if let Some(state) = claims.get_mut(&self.chat_session_id) {
            if self.exclusive {
                state.deleting = false;
            } else {
                state.resumers = state.resumers.saturating_sub(1);
            }
            if !state.deleting && state.resumers == 0 {
                claims.remove(&self.chat_session_id);
            }
        }
    }
}

impl SessionManager {
    /// Issue #2334: takes the place of a new redactor rebuild. Call it
    /// **before** the secret read of that rebuild.
    pub(crate) fn begin_rebuild(&self) -> RebuildTicket<'_> {
        RebuildTicket {
            manager: self,
            generation: self
                .rebuild_generation
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
                + 1,
        }
    }

    /// Issue #242: Anspruch eines Resume. Mehrere gleichzeitige Resumes
    /// derselben Sitzung bleiben möglich; nur ein laufendes
    /// Löschen schließt sie aus. Vor dem Laden der Historie nehmen, bis nach
    /// `insert` der `Session` halten.
    pub fn claim_chat_session_for_resume(
        &self,
        chat_session_id: uuid::Uuid,
    ) -> Result<ChatSessionClaim<'_>, ChatSessionClaimError> {
        let mut claims = lock_tolerating_poison(&self.claimed_chat_sessions);
        let state = claims.entry(chat_session_id).or_default();
        if state.deleting {
            return Err(ChatSessionClaimError::BeingDeleted);
        }
        state.resumers += 1;
        Ok(ChatSessionClaim {
            manager: self,
            chat_session_id,
            exclusive: false,
        })
    }

    /// Issue #242: exklusiver Anspruch für das Löschen. Scheitert mit
    /// `InUse`, wenn ein Resume läuft oder ein Tab die Sitzung nutzt;
    /// Prüfung und Anspruch gehören zusammen, der Aufrufer löscht, solange
    /// er die Rückgabe hält.
    pub async fn claim_chat_session_for_delete(
        &self,
        chat_session_id: uuid::Uuid,
    ) -> Result<ChatSessionClaim<'_>, ChatSessionClaimError> {
        {
            let mut claims = lock_tolerating_poison(&self.claimed_chat_sessions);
            let state = claims.entry(chat_session_id).or_default();
            if state.deleting {
                return Err(ChatSessionClaimError::BeingDeleted);
            }
            if state.resumers > 0 {
                return Err(ChatSessionClaimError::InUse);
            }
            state.deleting = true;
        }
        // Ab hier hält der Anspruch (Drop gibt frei, auch beim Fehler unten).
        let claim = ChatSessionClaim {
            manager: self,
            chat_session_id,
            exclusive: true,
        };
        if self.is_chat_session_active(chat_session_id).await {
            return Err(ChatSessionClaimError::InUse);
        }
        Ok(claim)
    }
}

impl SessionManager {
    /// An empty manager.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers an open session; refuses its `SessionStarted` activity event
    /// once the exit began (issue #1545).
    pub fn insert(&self, id: SessionId, session: Arc<Session>) {
        let mut sessions = lock_tolerating_poison(&self.sessions);
        if self.exiting.load(std::sync::atomic::Ordering::SeqCst) {
            session.refuse_activity_start();
        }
        sessions.insert(id, session);
        self.count_tx.send_replace(sessions.len());
    }

    /// Watches the number of open sessions (Spec 0114 §4).
    pub fn subscribe_count(&self) -> tokio::sync::watch::Receiver<usize> {
        self.count_tx.subscribe()
    }

    /// The open session with this id, if any.
    pub fn get(&self, id: SessionId) -> Option<Arc<Session>> {
        lock_tolerating_poison(&self.sessions).get(&id).cloned()
    }

    /// Tells the observers that every session still open ended because the
    /// app quits (`SessionEndReason::AppExit`). Sessions without an observer
    /// build nothing; sessions that did not emit `SessionStarted` (connect
    /// still running) get no end event. Call after the session scopes ended
    /// and before the app scope is cancelled, so the worker drains the events.
    pub async fn emit_app_exit_activity(&self) {
        self.begin_exit();
        let sessions: Vec<Arc<Session>> = lock_tolerating_poison(&self.sessions)
            .values()
            .cloned()
            .collect();
        for session in sessions.iter().filter(|s| s.activity_started()) {
            // Issue #1507: the connection ends before the session does.
            if *lock_tolerating_poison(&session.conn.status) == ConnectionStatus::Connected {
                session
                    .emit_connection(
                        crate::activity::ConnectionChange::Disconnected(
                            crate::activity::DisconnectReason::AppExit,
                        ),
                        crate::activity::ActivitySource::User,
                    )
                    .await;
            }
            session
                .emit_session_ended(crate::activity::SessionEndReason::AppExit)
                .await;
        }
    }

    /// Issue #1545: marks the exit as begun. Sessions inserted from now on and
    /// every session already open refuse to queue `SessionStarted`, so no
    /// start is left without an end. Idempotent.
    pub fn begin_exit(&self) {
        let sessions = lock_tolerating_poison(&self.sessions);
        self.exiting
            .store(true, std::sync::atomic::Ordering::SeqCst);
        for session in sessions.values() {
            session.refuse_activity_start();
        }
    }

    /// The exit sequence for the scopes and the activity stream (issues
    /// #669, #1532, #1539): session scopes end first, then every started
    /// session gets `SessionEnded { AppExit }`, last the app scope drains the
    /// queue. Each step has its own budget from [`crate::tasks::ExitBudget`], so the total
    /// stays within their sum even if a step hangs.
    pub async fn shutdown_for_exit(
        &self,
        tasks: &crate::tasks::TaskSupervisor,
        budget: crate::tasks::ExitBudget,
    ) {
        self.begin_exit();
        tasks.shutdown_sessions(budget.sessions).await;
        if tokio::time::timeout(budget.end_events, self.emit_app_exit_activity())
            .await
            .is_err()
        {
            tracing::warn!("emitting the app-exit activity events timed out");
        }
        tasks.shutdown_app(budget.drain).await;
    }

    /// Takes a session out of the manager and returns it.
    pub fn remove(&self, id: SessionId) -> Option<Arc<Session>> {
        let mut sessions = lock_tolerating_poison(&self.sessions);
        let removed = sessions.remove(&id);
        self.count_tx.send_replace(sessions.len());
        removed
    }

    /// Spec 0040, Abschnitt 7: Grundlage für `commands::delete_chat_session`s
    /// Schutz vor dem Löschen einer gerade aktiv verbundenen Sitzung — ohne
    /// diese Prüfung würde die zugehörige `chat_sessions`-Zeile unter einer
    /// noch laufenden `Session` weggezogen, und jeder weitere `push_history`-
    /// Aufruf dieser Sitzung liefe fortan ins Leere (Fremdschlüssel-Verletzung
    /// bei jedem Schreibversuch, nur als Warnung geloggt statt sichtbar zu
    /// scheitern — s. `orchestration::push_history_scoped`). Klont nur die
    /// `Arc`-Zeiger unter der kurzen synchronen Sperre, bevor der `.await`
    /// auf `chat_session_id` je Session erfolgt: die Map-Sperre ist
    /// synchron und darf nicht über ein `.await` gehalten werden.
    pub async fn is_chat_session_active(&self, chat_session_id: uuid::Uuid) -> bool {
        let sessions: Vec<Arc<Session>> = lock_tolerating_poison(&self.sessions)
            .values()
            .cloned()
            .collect();
        for session in sessions {
            if *session.persistence.chat_session_id.lock().await == Some(chat_session_id) {
                return true;
            }
        }
        false
    }

    /// Lists a connection attempt waiting for the host-key decision, so
    /// `snapshot` shows it as `AwaitingHostKey`.
    pub fn register_pending_connection(&self, id: SessionId, server_id: ServerId) {
        lock_tolerating_poison(&self.pending_connections).insert(id, server_id);
    }

    /// Removes a connection attempt registered with
    /// [`Self::register_pending_connection`].
    pub fn clear_pending_connection(&self, id: SessionId) {
        lock_tolerating_poison(&self.pending_connections).remove(&id);
    }

    /// The server of every open session and of every connection still waiting
    /// on a host-key decision (the same set `snapshot` lists), sorted by id,
    /// each server once.
    pub fn server_ids(&self) -> Vec<ServerId> {
        let mut ids: Vec<ServerId> = lock_tolerating_poison(&self.sessions)
            .values()
            .map(|session| session.server_id)
            .collect();
        ids.extend(lock_tolerating_poison(&self.pending_connections).values());
        ids.sort_by_key(|id| id.0);
        ids.dedup();
        ids
    }

    /// Momentaufnahme aller offenen Sessions plus aller noch auf einen
    /// Host-Key wartenden Verbindungsversuche (Spec 0017, Abschnitt 2) —
    /// Grundlage für `list_sessions()`. Synchron und ohne `.await`: unter der
    /// kurzen Sperre der äußeren `sessions`-Map wird je Session nur der
    /// eigene `Session`-interne Mutex (`status`, `pending_action`) kurz
    /// gesperrt, ein paralleles `insert`/`get`/`remove` wartet also nur
    /// kurz.
    pub fn snapshot(&self) -> Vec<SessionSnapshotEntry> {
        let mut result: Vec<SessionSnapshotEntry> = lock_tolerating_poison(&self.sessions)
            .iter()
            .map(|(id, session)| SessionSnapshotEntry {
                session_id: *id,
                server_id: session.server_id,
                status: *lock_tolerating_poison(&session.conn.status),
                // Spec 0088, A2.1: Der Tab-Indikator darf nicht daran
                // scheitern, dass irgendwo unter dieser Sperre einmal ein
                // Panic lief — sonst reißt eine einzelne vergiftete
                // Sitzung die Sitzungsliste aller Tabs mit.
                has_pending_action: ssh_manager_core::sync::lock_tolerating_poison(
                    &session.conn.pending_action,
                )
                .is_some(),
            })
            .collect();

        result.extend(
            lock_tolerating_poison(&self.pending_connections)
                .iter()
                .map(|(id, server_id)| SessionSnapshotEntry {
                    session_id: *id,
                    server_id: *server_id,
                    status: ConnectionStatus::AwaitingHostKey,
                    has_pending_action: false,
                }),
        );

        result
    }
}
