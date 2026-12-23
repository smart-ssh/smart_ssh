//! Test double for [`PolicyStore`]: "no user rules apply in this context".
//!
//! The real store is `persistence_sqlite::SqlitePolicyStore`
//! (`crate::state::AppState::policy_store`). `NoRulesPolicyStore` is only
//! available behind `cfg(any(test, feature = "test-support"))` (Spec 0084,
//! A5; `app-shell`'s tests need it cross-crate) for tests where the concrete
//! policy is irrelevant: [`FilterEngine::evaluate`] then falls back to its
//! built-in defaults (the hard blacklist stays active, everything else lands
//! on `Confirm` instead of `AutoExec`, Spec 0002 section 3).

use async_trait::async_trait;
use ssh_manager_core::filter::PolicyRules;

use ssh_manager_core::filter::{EffectiveScope, PolicyStore};

pub struct NoRulesPolicyStore;

#[async_trait]
impl PolicyStore for NoRulesPolicyStore {
    async fn rules_for(&self, _scope: &EffectiveScope) -> PolicyRules {
        PolicyRules::complete(Vec::new())
    }
}
