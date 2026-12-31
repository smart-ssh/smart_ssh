//! Test-only setters of `Session` (gated by `any(test, feature = "test-support")`).

use super::*;

impl Session {
    // Spec 0086, A3.3 / ADR 0080 (decision 4): Test-Setter, je einer pro
    // Feld, das Tests tatsächlich überschreiben. Alle hinter dem Feature
    // `test-support` wie [`Session::set_sftp_for_tests`]: Produktivbauten
    // aktivieren es nicht, also gibt es für Produktivcode keinen Weg, ein
    // Feld einer bestehenden Sitzung zu überschreiben (`cargo build
    // --workspace` lehnt einen Aufruf ab; `clippy --all-targets`/`cargo
    // test` haben das Feature an). Jeder Setter ändert genau ein Feld —
    // `set_filter_engine_for_tests`, `set_ai_provider_for_tests` und
    // `set_sudo_password_for_tests` sind die sicherheitsrelevanten.

    pub fn set_chat_content_for_tests(
        &mut self,
        value: Arc<crate::chat_content_extension::ChatContentRegistry>,
    ) {
        self.parts.persistence.chat_content = value;
    }

    pub fn set_outgoing_transform_for_tests(
        &mut self,
        value: Option<Arc<dyn ssh_manager_core::outgoing::OutgoingTransform>>,
    ) {
        self.parts.safety.outgoing_transform = value;
    }

    pub fn set_filter_engine_for_tests(&mut self, value: Box<dyn CommandEvaluator>) {
        self.parts.safety.filter_engine = value;
    }

    pub fn set_model_context_window_tokens_for_tests(&mut self, value: usize) {
        self.parts.ai.model_context_window_tokens = value;
    }

    pub fn set_ai_provider_for_tests(&mut self, value: Box<dyn AiProvider>) {
        self.chat_provider_mut_for_tests().provider = value;
    }

    pub fn set_post_ingest_policy_for_tests(
        &mut self,
        value: ssh_manager_core::profiles::PostIngestPolicy,
    ) {
        self.parts.safety.post_ingest_policy = value;
    }

    pub fn set_sudo_password_for_tests(&mut self, value: Option<secrecy::SecretString>) {
        self.parts.safety.sudo_password = SwappableSudoPassword::new(value);
    }

    /// Swaps the stored sudo password of a shared session, as a reconnect does
    /// (`None` clears it).
    pub fn swap_sudo_password_for_tests(&self, value: Option<secrecy::SecretString>) {
        self.parts.safety.sudo_password.replace(value);
    }

    pub fn set_injection_check_provider_for_tests(&mut self, value: Option<Box<dyn AiProvider>>) {
        self.parts.safety.injection_check_provider = value;
    }

    pub fn set_injection_check_budget_for_tests(
        &mut self,
        value: Option<Arc<ai_providers::ProviderBudgetGuard>>,
    ) {
        self.parts.safety.injection_check_budget = value;
    }

    /// Turns the session into one connected without an AI provider.
    pub fn remove_chat_provider_for_tests(&mut self) {
        self.parts.ai.chat = None;
        self.parts.ai.model_context_window_tokens = 0;
    }

    fn chat_provider_mut_for_tests(&mut self) -> &mut super::SessionProvider {
        #[expect(clippy::expect_used, reason = "test code")]
        self.parts
            .ai
            .chat
            .as_mut()
            .expect("test session without a chat provider")
    }

    pub fn set_server_id_for_tests(&mut self, value: ServerId) {
        self.parts.server_id = value;
    }

    pub fn set_red_risk_always_confirm_for_tests(&mut self, value: bool) {
        self.parts.safety.red_risk_always_confirm = value;
    }

    pub fn set_command_shell_for_tests(&mut self, value: ssh_manager_core::ssh::CommandShell) {
        self.parts.safety.store_command_shell(value);
    }

    pub fn set_chat_session_id_for_tests(&mut self, value: AsyncMutex<Option<uuid::Uuid>>) {
        self.parts.persistence.chat_session_id = value;
    }

    pub fn set_system_context_parts_for_tests(
        &mut self,
        mut value: AsyncMutex<crate::compaction::SystemContextParts>,
    ) {
        // A session starts with the snapshot announced (connect does the same).
        *self.parts.ai.announced_notes.get_mut() = value.get_mut().note_sections.clone();
        self.parts.ai.system_context_parts = value;
    }

    pub fn set_risk_second_opinion_provider_for_tests(
        &mut self,
        value: Option<Box<dyn AiProvider>>,
    ) {
        self.parts.safety.risk_second_opinion_provider = value;
    }

    pub fn set_risk_second_opinion_budget_for_tests(
        &mut self,
        value: Option<Arc<ai_providers::ProviderBudgetGuard>>,
    ) {
        self.parts.safety.risk_second_opinion_budget = value;
    }

    pub fn set_chat_session_store_for_tests(
        &mut self,
        value: Option<persistence_sqlite::SqliteChatSessionStore>,
    ) {
        self.parts.persistence.chat_session_store = value;
    }

    pub fn set_transport_for_tests(&mut self, value: SessionTransport) {
        self.parts.transport = value;
    }

    pub fn set_ai_provider_budget_for_tests(
        &mut self,
        value: Arc<ai_providers::ProviderBudgetGuard>,
    ) {
        self.chat_provider_mut_for_tests().budget = value;
    }

    /// Spec 0085, A3.3: Setzt einen Test-Kanal ein. Hinter dem Feature
    /// `test-support` (Spec 0084, A5) statt hinter reinem `#[cfg(test)]`,
    /// weil `app-shell`s Tests ihn ebenfalls brauchen; Produktivbauten
    /// aktivieren das Feature nicht.
    pub async fn set_sftp_for_tests(&self, sftp: Box<dyn SftpSession>) {
        *self.sftp.inner.lock().await = Some(sftp);
    }

    /// Issue #1666: sets the capabilities of a session built by a test.
    pub fn set_capabilities_for_tests(&self, capabilities: super::SessionCapabilities) {
        self.capabilities.update(|c| *c = capabilities);
    }

    /// Issue #1666: sets the loss signal of a session built by a test.
    pub fn set_loss_watch_for_tests(
        &self,
        watch: Option<ssh_manager_core::ssh::ConnectionLossWatch>,
    ) {
        *lock_tolerating_poison(&self.transport.loss_watch) = watch;
    }
}
