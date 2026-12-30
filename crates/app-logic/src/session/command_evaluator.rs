use async_trait::async_trait;
use ssh_manager_core::filter::{EvalContext, EvaluationTrace, FilterEngine, PolicyStore};

/// Objektsicherer Wrapper um `FilterEngine<S>::evaluate` (Aufgabenstellung
/// Teil 1, Punkt 4). `FilterEngine<S>` selbst ist über den `PolicyStore`-Typ
/// generisch, `Session` soll dieses Detail aber nicht nach außen tragen
/// (Tests wollen unterschiedliche `PolicyStore`-Implementierungen
/// einsetzen können, ohne `Session` selbst generisch machen zu müssen) —
/// ein kleines, dyn-kompatibles Trait löst das, analog zu `EventEmitter`.
///
/// `async fn`, weil `PolicyStore::rules_for` aus der SQLite-Datenbank liest
/// (Spec 0009).
///
/// Liefert Traces (Spec 0057, §1.1): das Ledger braucht die
/// `matched_rule`/`matched_rule_origin` einer Entscheidung, nicht nur deren
/// `Decision`. Die `Decision` selbst steht über `.decision` auf der
/// zurückgegebenen [`EvaluationTrace`] bereit.
#[async_trait]
pub trait CommandEvaluator: Send + Sync {
    async fn evaluate_explained(&self, command: &str, ctx: &EvalContext) -> EvaluationTrace;

    /// Evaluation of the pseudo command of an AI file action (Spec 0020,
    /// section 4), see [`FilterEngine::evaluate_file_action_explained`].
    async fn evaluate_file_action_explained(
        &self,
        pseudo_command: &str,
        ctx: &EvalContext,
    ) -> EvaluationTrace;

    /// Read-only evaluation as if `candidates` were additional stored rules
    /// (issue #596: verdict for a rule suggestion). Stores nothing.
    async fn evaluate_explained_with_candidates(
        &self,
        command: &str,
        ctx: &EvalContext,
        candidates: &[ssh_manager_core::filter::Rule],
    ) -> EvaluationTrace;

    /// Resolves rule ids of a trace to the rules currently stored (display
    /// only, issue #696). Deleted rules are absent from the result.
    async fn rules_by_ids(
        &self,
        ctx: &EvalContext,
        ids: &[ssh_manager_core::filter::RuleId],
    ) -> Vec<ssh_manager_core::filter::Rule>;
}

#[async_trait]
impl<S: PolicyStore + Send + Sync> CommandEvaluator for FilterEngine<S> {
    async fn evaluate_explained(&self, command: &str, ctx: &EvalContext) -> EvaluationTrace {
        FilterEngine::evaluate_explained(self, command, ctx).await
    }

    async fn evaluate_file_action_explained(
        &self,
        pseudo_command: &str,
        ctx: &EvalContext,
    ) -> EvaluationTrace {
        FilterEngine::evaluate_file_action_explained(self, pseudo_command, ctx).await
    }

    async fn evaluate_explained_with_candidates(
        &self,
        command: &str,
        ctx: &EvalContext,
        candidates: &[ssh_manager_core::filter::Rule],
    ) -> EvaluationTrace {
        FilterEngine::evaluate_explained_with_candidates(self, command, ctx, candidates).await
    }

    async fn rules_by_ids(
        &self,
        ctx: &EvalContext,
        ids: &[ssh_manager_core::filter::RuleId],
    ) -> Vec<ssh_manager_core::filter::Rule> {
        FilterEngine::rules_by_ids(self, ctx, ids).await
    }
}
