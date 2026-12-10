//! Filter-/Policy-Engine.
//!
//! Setzt `docs/specs/0002-filter-engine-spec.md` um: entscheidet für jedes
//! (KI-vorgeschlagene) Kommando, ob es automatisch ausgeführt werden darf
//! (`AutoExec`), eine Nutzerbestätigung braucht (`Confirm`) oder komplett
//! verweigert wird (`Deny`). Siehe die Spec für die vollständige
//! Präzedenz-Kette (Abschnitt 3) und den Test-Katalog (Abschnitt 6).

mod arithmetic;
mod blacklist;
mod combined;
mod command_runners;
mod compound;
mod engine;
mod naive_split;
mod parser;
mod pattern;
mod plain_sudo;
mod policy_rules;
mod prefix_strip;
mod prefix_words;
mod segments;
mod shell_lexer;
mod types;
mod wrapper_options;

#[cfg(test)]
mod tests;

#[cfg(test)]
mod adversarial_tests;

#[cfg(test)]
mod property_tests;

#[cfg(test)]
mod tests_ambiguous_overlong;

pub use combined::CombinedPolicySource;
pub use engine::{
    allow_rule_matches_segment, exceeds_command_length_limit, matches_hard_blacklist,
    scope_applies, FilterEngine, PolicySource, PolicySourceError, PolicySourceResult, PolicyStore,
    DEFAULT_MAX_COMMAND_LENGTH,
};
pub use plain_sudo::{is_plain_sudo_for_other_shells, is_plain_sudo_invocation};
pub use policy_rules::PolicyRules;
// Spec 0043, Fund B: von `crate::risk::classifier` wiederverwendet, damit
// beide Konsumenten (Filter-Engine hier, Risiko-Klassifizierer dort)
// denselben Rekursions-Cap für verschachtelte Command-Substitution nutzen
// — analog zu `DEFAULT_MAX_COMMAND_LENGTH` oben.
pub use parser::{split_top_level_segments, MAX_SUBSTITUTION_DEPTH};
// Spec 0077, 3.1.1: Prüfung eines Musters beim Speichern und Melden.
pub use pattern::{normalize_lexical_path, PatternError};
pub use types::{
    Decision, EffectiveScope, EvalContext, EvaluationTrace, Pattern, Rule, RuleAction, RuleId,
    RuleOrigin, Scope, TraceKind,
};
// Spec 0026, Abschnitt 2: von `crate::risk` wiederverwendet, s.
// `parser::segment_command`-Doc-Kommentar. `pub(crate)` statt `pub` — bleibt
// ein internes Detail zwischen den beiden Modulen dieser Crate, keine
// Garantie für Aufrufer außerhalb.
#[cfg(test)]
pub(crate) use command_runners::runs_given_commands;
// The command lines that `watch`, `su -c`, `ssh host …` and the like run,
// for `crate::risk`: rated like the code of `sh -c`.
pub(crate) use command_runners::runner_commands;
pub(crate) use naive_split::overlong_parts;
pub(crate) use parser::{
    ambiguous_text_fragments, resolved_forms, resolved_forms_with, segment_command,
    segment_command_with, strip_substitutions,
};
pub(crate) use pattern::CompiledPattern;
// The risk rating denies what the engine denies for too much syntax
// (`risk::classifier`); internal detail between the two modules.
#[cfg(test)]
pub(crate) use compound::ANALYSIS_MAX_BYTES;
pub(crate) use compound::{exceeds_syntax_bounds, within_analysis_limit};
// Unabhängiger Review-Pass, Spec 0026: ebenfalls von `crate::risk` wieder-
// verwendet — ohne diese Normalisierung sind die Risiko-Muster durch ein
// vorangestelltes `sudo`/`env`/`bash -c` wirkungslos, weil fast alle Muster
// am Anfang verankert sind (`^(?:cat|less|...)`, `shutdown*`, `kill *`
// usw.), s. `risk::classifier`-Doc-Kommentar. Wie `segment_command`
// bewusst `pub(crate)` — internes Detail zwischen den beiden Modulen.
pub(crate) use parser::resolve_effective_command;
use wrapper_options::{
    classify_env_option, env_split_string, has_splitting_expansion, is_argument_assignment,
    EnvOption, Strip,
};
pub(crate) use wrapper_options::{classify_sudo_option, wrapper_option_takes_value, SudoOption};
// Issue #88: also reused by `crate::risk`, so the risk classifier rates the
// code of a `bash -c '…'`/`sh -c '…'` call with the same extraction the
// filter engine uses for its own checks (no second `-c` parser). Internal
// detail between the two modules, hence `pub(crate)`.
pub(crate) use parser::extract_shell_c_style_codes;
// Issue #126: the risk classifier also takes the `-c`/`-e`-style code from
// the source the engine's per-segment path uses, so `ksh -c '…'`, `fish -c
// '…'`, `bash5 -c '…'` and unknown `*sh` names are rated too. Read-only
// reuse; internal detail between the two modules, hence `pub(crate)`.
pub(crate) use parser::{program_source, ProgramSource};
// Unabhängiger Review-Pass, Spec 0011: von `app-shell::rule_suggestions`
// wiederverwendet, damit die Regel-Schnellvorschlag-Heuristik dieselbe
// Elevation-/Wrapper-Erkennung nutzt wie die Hard-Blacklist-Prüfung, statt
// eine eigene, potenziell abweichende Liste zu pflegen. Hier bewusst `pub`
// (nicht nur `pub(crate)`) — anders als `segment_command` wird das von
// außerhalb dieser Crate gebraucht.
pub use parser::is_elevation_or_passthrough_wrapper;
// `ServerId` ist seit Spec 0003 ein von `filter` und `profiles` gemeinsam
// genutzter Typ, siehe `crate::shared`-Modul-Kommentar.
pub use crate::shared::ServerId;

/// Öffentlicher Read-Only-Zugriff auf die fest codierte Hard-Blacklist (Spec
/// 0002, Abschnitt 3.1) — für `list_hard_blacklist` (Spec 0009, Abschnitt 3):
/// zeigt dem Nutzer, welche Muster fest im Core codiert sind, ohne sie
/// bearbeiten zu können. Siehe Doc-Kommentar bei `blacklist::hard_blacklist`
/// zur Kapselungs-Entscheidung.
pub fn hard_blacklist_patterns() -> &'static [Pattern] {
    blacklist::hard_blacklist()
}
