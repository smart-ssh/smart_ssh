//! The security settings an import would change (Spec 0109, I3, #2033).
//!
//! Compares the stored local values with the ones in the file, key by key;
//! defaults play no part in *whether* a setting differs. They only decide
//! whether a change relaxes protection, because a missing key is read with its
//! default by the app.

use std::collections::BTreeMap;

use serde_json::Value;

use super::SecuritySettingEntry;
use crate::security_settings::LOCAL_SERVER_TAGS_KEY;

/// Stored value meaning "never" for the elevated idle timeout.
const IDLE_NEVER: u64 = 0;
/// Default idle timeout in minutes when nothing is stored.
const IDLE_DEFAULT: u64 = 15;
/// The timeouts the app accepts (and [`IDLE_NEVER`]); it reads any other
/// stored value as [`IDLE_DEFAULT`].
const IDLE_ALLOWED: [u64; 5] = [5, 15, 30, 60, IDLE_NEVER];

/// One security setting whose value the import would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityChange {
    /// The settings key, never a secret (the MCP token is not a setting).
    pub key: String,
    /// The change lowers a protection (see [`relaxes`]).
    pub relaxing: bool,
    /// The value after the import as the app will act on it (the idle timeout
    /// is shown as the app reads it); `None` when the file removes the key.
    pub new_value: Option<Value>,
    /// For the second-opinion provider: the name of the provider in the
    /// backup, filled in by the import. `None` for every other key.
    pub provider_name: Option<String>,
}

/// Every key whose stored value differs between `local` and `file`, in key
/// order. A backup without the section (`file` is `None`) changes nothing,
/// because the import then leaves the local settings alone. When the local
/// section is unknown (`local` is `None`), nothing can be compared: every key
/// of the file is listed and marked as weaker.
pub(super) fn security_changes(
    local: Option<&[SecuritySettingEntry]>,
    file: Option<&[SecuritySettingEntry]>,
) -> Vec<SecurityChange> {
    let Some(file) = file else {
        return Vec::new();
    };
    let map = |rows: &[SecuritySettingEntry]| -> BTreeMap<String, Value> {
        rows.iter()
            .map(|e| (e.key.clone(), e.value.clone()))
            .collect()
    };
    let local_unknown = local.is_none();
    let local = map(local.unwrap_or(&[]));
    let file = map(file);
    let mut keys: Vec<&String> = local.keys().chain(file.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| local_unknown || local.get(*k) != file.get(*k))
        .map(|k| SecurityChange {
            key: k.clone(),
            relaxing: local_unknown || relaxes(k, local.get(k), file.get(k)),
            new_value: effective_value(k, file.get(k)),
            provider_name: None,
        })
        .collect()
}

fn effective_bool(v: Option<&Value>, default: bool) -> bool {
    v.and_then(Value::as_bool).unwrap_or(default)
}

fn string_set(v: Option<&Value>) -> Vec<&str> {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect())
        .unwrap_or_default()
}

/// The idle timeout in minutes as the app reads it: a value that is not
/// selectable counts as the default, never as a longer time.
fn idle_minutes(v: Option<&Value>) -> u64 {
    v.and_then(Value::as_u64)
        .filter(|n| IDLE_ALLOWED.contains(n))
        .unwrap_or(IDLE_DEFAULT)
}

/// Longer idle time ranks higher; "never" is the highest.
fn idle_rank(v: Option<&Value>) -> u64 {
    match idle_minutes(v) {
        IDLE_NEVER => u64::MAX,
        n => n,
    }
}

/// What the app will act on after the import, for display.
fn effective_value(key: &str, v: Option<&Value>) -> Option<Value> {
    match (key, v) {
        ("elevatedIdleTimeoutMinutes", Some(v)) => Some(Value::from(idle_minutes(Some(v)))),
        _ => v.cloned(),
    }
}

/// Whether going from `old` to `new` lowers a protection, judged on the
/// values the app acts on (a missing key counts as its default).
fn relaxes(key: &str, old: Option<&Value>, new: Option<&Value>) -> bool {
    match key {
        // Default on: asking for every red-risk command.
        "redRiskAlwaysConfirm" => effective_bool(old, true) && !effective_bool(new, true),
        // The second opinion can only escalate; switching it off drops it.
        "riskClassifierEnabled" => effective_bool(old, false) && !effective_bool(new, false),
        "mcpServerEnabled" => !effective_bool(old, false) && effective_bool(new, false),
        // A wider allow list lets MCP clients reach more servers.
        "mcpServerAllowedServerIds" => {
            let old = string_set(old);
            string_set(new).iter().any(|id| !old.contains(id))
        }
        // Tags decide which tag-scoped rules apply to the local server; an
        // added tag can bring a rule that allows more, a removed one switches
        // a rule off. Every change counts as weaker.
        LOCAL_SERVER_TAGS_KEY => true,
        "elevatedIdleTimeoutMinutes" => idle_rank(new) > idle_rank(old),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn e(key: &str, value: Value) -> SecuritySettingEntry {
        SecuritySettingEntry {
            key: key.into(),
            value,
        }
    }

    fn one(old: Option<Value>, new: Option<Value>, key: &str) -> Vec<SecurityChange> {
        let l: Vec<_> = old.map(|v| e(key, v)).into_iter().collect();
        let f: Vec<_> = new.map(|v| e(key, v)).into_iter().collect();
        security_changes(Some(&l), Some(&f))
    }

    #[test]
    fn equal_values_and_an_absent_section_list_nothing() {
        let a = vec![e("redRiskAlwaysConfirm", json!(true))];
        assert!(security_changes(Some(&a), Some(&a)).is_empty());
        assert!(security_changes(Some(&a), None).is_empty());
        assert!(security_changes(None, None).is_empty());
    }

    #[test]
    fn a_stored_default_differs_from_a_missing_key_but_does_not_relax() {
        let c = one(None, Some(json!(true)), "redRiskAlwaysConfirm");
        assert_eq!(c.len(), 1);
        assert!(!c[0].relaxing);
    }

    #[test]
    fn relaxations_are_marked_and_tightenings_are_not() {
        for (key, old, new, relaxing) in [
            ("redRiskAlwaysConfirm", json!(true), json!(false), true),
            ("redRiskAlwaysConfirm", json!(false), json!(true), false),
            ("riskClassifierEnabled", json!(true), json!(false), true),
            ("riskClassifierEnabled", json!(false), json!(true), false),
            ("mcpServerEnabled", json!(false), json!(true), true),
            ("mcpServerEnabled", json!(true), json!(false), false),
            (
                "mcpServerAllowedServerIds",
                json!(["a"]),
                json!(["a", "b"]),
                true,
            ),
            (
                "mcpServerAllowedServerIds",
                json!(["a", "b"]),
                json!(["a"]),
                false,
            ),
            ("localServerTags", json!(["prod"]), json!([]), true),
            ("localServerTags", json!([]), json!(["prod"]), true),
            ("localServerTags", json!(["a"]), json!(["a", "b"]), true),
            (
                "localServerTags",
                json!(["a", "b"]),
                json!(["b", "a"]),
                true,
            ),
            // A value the app does not offer is read as the default (15).
            ("elevatedIdleTimeoutMinutes", json!(5), json!(7), true),
            ("elevatedIdleTimeoutMinutes", json!(60), json!(7), false),
            (
                "elevatedIdleTimeoutMinutes",
                json!(60),
                json!(4_000_000_000u64),
                false,
            ),
            ("elevatedIdleTimeoutMinutes", json!(15), json!(0), true),
            ("elevatedIdleTimeoutMinutes", json!(15), json!(60), true),
            ("elevatedIdleTimeoutMinutes", json!(0), json!(5), false),
            ("mcpServerConfirmTimeoutSecs", json!(30), json!(600), false),
        ] {
            let c = one(Some(old), Some(new), key);
            assert_eq!(c.len(), 1, "{key}");
            assert_eq!(c[0].relaxing, relaxing, "{key}");
        }
    }

    #[test]
    fn a_key_the_file_lacks_is_a_change_to_the_default() {
        let c = one(Some(json!(false)), None, "redRiskAlwaysConfirm");
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].new_value, None);
        assert!(!c[0].relaxing);
        let c = one(Some(json!(15)), None, "elevatedIdleTimeoutMinutes");
        assert!(!c[0].relaxing);
    }

    #[test]
    fn provider_and_confirm_timeout_changes_are_listed_but_not_marked() {
        for (key, old, new) in [
            ("riskClassifierProviderId", json!("a"), json!("b")),
            ("riskClassifierProviderId", json!("a"), Value::Null),
            ("mcpServerConfirmTimeoutSecs", json!(30), json!(5)),
        ] {
            let c = one(Some(old), Some(new), key);
            assert_eq!(c.len(), 1, "{key}");
            assert!(!c[0].relaxing, "{key}");
        }
    }

    #[test]
    fn a_reordered_allow_list_is_a_change_that_does_not_relax() {
        let c = one(
            Some(json!(["a", "b"])),
            Some(json!(["b", "a"])),
            "mcpServerAllowedServerIds",
        );
        assert_eq!(c.len(), 1);
        assert!(!c[0].relaxing);
    }

    #[test]
    fn the_idle_timeout_is_shown_as_the_app_reads_it() {
        let c = one(
            Some(json!(60)),
            Some(json!(7)),
            "elevatedIdleTimeoutMinutes",
        );
        assert_eq!(c[0].new_value, Some(json!(15)));
        let c = one(
            Some(json!(60)),
            Some(json!(0)),
            "elevatedIdleTimeoutMinutes",
        );
        assert_eq!(c[0].new_value, Some(json!(0)));
    }

    #[test]
    fn an_unknown_local_section_lists_every_key_as_weaker() {
        let f = vec![
            e("redRiskAlwaysConfirm", json!(true)),
            e("mcpServerEnabled", json!(false)),
        ];
        let c = security_changes(None, Some(&f));
        assert_eq!(c.len(), 2);
        assert!(c.iter().all(|c| c.relaxing));
    }

    #[test]
    fn changes_come_in_key_order() {
        let l = vec![e("mcpServerEnabled", json!(false))];
        let f = vec![
            e("redRiskAlwaysConfirm", json!(false)),
            e("mcpServerEnabled", json!(true)),
        ];
        let keys: Vec<_> = security_changes(Some(&l), Some(&f))
            .into_iter()
            .map(|c| c.key)
            .collect();
        assert_eq!(keys, ["mcpServerEnabled", "redRiskAlwaysConfirm"]);
    }
}
