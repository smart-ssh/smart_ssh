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

/// One security setting whose value the import would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityChange {
    /// The settings key, never a secret (the MCP token is not a setting).
    pub key: String,
    /// The change lowers a protection (see [`relaxes`]).
    pub relaxing: bool,
    /// The value after the import; `None` when the file removes the key.
    pub new_value: Option<Value>,
}

/// Every key whose stored value differs between `local` and `file`, in key
/// order. A backup without the section (`file` is `None`) changes nothing,
/// because the import then leaves the local settings alone.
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
    let local = map(local.unwrap_or(&[]));
    let file = map(file);
    let mut keys: Vec<&String> = local.keys().chain(file.keys()).collect();
    keys.sort();
    keys.dedup();
    keys.into_iter()
        .filter(|k| local.get(*k) != file.get(*k))
        .map(|k| SecurityChange {
            key: k.clone(),
            relaxing: relaxes(k, local.get(k), file.get(k)),
            new_value: file.get(k).cloned(),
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

/// Longer idle time ranks higher; "never" is the highest.
fn idle_rank(v: Option<&Value>) -> u64 {
    match v.and_then(Value::as_u64).unwrap_or(IDLE_DEFAULT) {
        IDLE_NEVER => u64::MAX,
        n => n,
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
        // A removed tag can switch tag-scoped rules off for the local server.
        LOCAL_SERVER_TAGS_KEY => {
            let new = string_set(new);
            string_set(old).iter().any(|t| !new.contains(t))
        }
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
            ("localServerTags", json!([]), json!(["prod"]), false),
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
    fn a_reordered_list_is_a_change_that_does_not_relax() {
        for key in ["localServerTags", "mcpServerAllowedServerIds"] {
            let c = one(Some(json!(["a", "b"])), Some(json!(["b", "a"])), key);
            assert_eq!(c.len(), 1, "{key}");
            assert!(!c[0].relaxing, "{key}");
        }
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
