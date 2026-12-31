//! The security settings an import would change (Spec 0109, I3, #2033).
//!
//! Compares the stored local values with the ones in the file, key by key;
//! defaults play no part in *whether* a setting differs. They only decide
//! whether a change relaxes protection, because a missing key is read with its
//! default by the app. The second-opinion provider id is compared as a parsed
//! UUID, the way the app reads it. When the local section cannot be read,
//! nothing is compared and every key the import changes or removes is listed as
//! possibly weaker. A second opinion that stays on without a usable provider
//! counts as weaker too.

use std::collections::BTreeMap;

use serde_json::Value;

use persistence_sqlite::AiProviderRow;
use ssh_manager_core::filter::is_deceptive_unicode;
use uuid::Uuid;

use super::SecuritySettingEntry;
use crate::security_settings::{
    LOCAL_SERVER_TAGS_KEY, MCP_ALLOWED_SERVERS_KEY, RISK_CLASSIFIER_PROVIDER_KEY,
};

/// Stored value meaning "never" for the elevated idle timeout.
const IDLE_NEVER: u64 = 0;
/// Default idle timeout in minutes when nothing is stored.
const IDLE_DEFAULT: u64 = 15;
/// The timeouts the app accepts (and [`IDLE_NEVER`]); it reads any other
/// stored value as [`IDLE_DEFAULT`].
const IDLE_ALLOWED: [u64; 5] = [5, 15, 30, 60, IDLE_NEVER];

/// What a changed setting is set to, as the confirmation shows it. Resolved
/// where the change is built, so the display never depends on a half-filled
/// field.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangeValue {
    /// The file has no (usable) value for this key: the app reads its default.
    Removed,
    Bool(bool),
    Number(u64),
    /// A list; only its length is shown.
    Count(usize),
    /// The second opinion has no provider selected.
    NoProvider,
    /// The name of the selected provider in the backup, cleaned for display
    /// (see [`display_name`]).
    Provider(String),
    /// The selected provider id is not a provider of the backup (or has no
    /// usable name), so after the import the second opinion has none.
    UnknownProvider,
}

/// One security setting whose value the import would change.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SecurityChange {
    /// The settings key, never a secret (the MCP token is not a setting).
    pub key: String,
    /// The change lowers a protection (see [`relaxes`]), leaves the second
    /// opinion without a provider, or the local section was unreadable.
    pub relaxing: bool,
    /// The value after the import as the app will act on it (the idle timeout
    /// is shown as the app reads it).
    pub value: ChangeValue,
}

/// The result of comparing the security settings.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SecurityDiff {
    pub changes: Vec<SecurityChange>,
    /// The local settings could not be read, so nothing could be compared
    /// reliably: [`Self::changes`] lists every key the import changes or
    /// removes, each as possibly weaker.
    pub local_unreadable: bool,
}

/// The longest provider name shown in the confirmation, in characters.
const MAX_NAME_CHARS: usize = 64;

/// Quotation marks and bracket pairs that could make a name read as if the
/// text around it were the app's own (ASCII, typographic, guillemets, CJK).
fn is_quote_like(c: char) -> bool {
    matches!(
        c,
        '"' | '\'' | '`' | '\u{00AB}' | '\u{00BB}' | '\u{2018}'..='\u{201F}'
            | '\u{2039}' | '\u{203A}' | '\u{2E42}' | '\u{300C}'..='\u{300F}'
            | '\u{301D}'..='\u{301F}' | '\u{FE41}'..='\u{FE44}' | '\u{FF02}'
            | '\u{FF07}' | '\u{FF62}' | '\u{FF63}'
    )
}

/// Combining marks (a mark can attach to the quote or text next to the name).
fn is_combining(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{1AB0}'..='\u{1AFF}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20FF}'
            | '\u{FE20}'..='\u{FE2F}'
    ) || unicode_normalization::char::canonical_combining_class(c) != 0
}

/// A provider name comes from the file and is untrusted: control, bidi and
/// other invisible characters, quotation marks and combining marks are
/// dropped, whitespace runs collapse to one space and the length is capped.
/// The frontend shows it as data from the file in its own element.
fn display_name(raw: &str) -> String {
    let mut out = String::new();
    let mut count = 0;
    for c in raw.chars().map(|c| if c.is_whitespace() { ' ' } else { c }) {
        if c.is_control() || is_deceptive_unicode(c) || is_quote_like(c) || is_combining(c) {
            continue;
        }
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        if count == MAX_NAME_CHARS {
            break;
        }
        out.push(c);
        count += 1;
    }
    out.trim_end().to_string()
}

/// The provider id in the form the app compares: the parsed UUID, written
/// hyphenated and lower case. Anything else is returned as it is.
fn canonical_provider_id(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| Uuid::parse_str(s).ok())
        .map_or_else(|| v.clone(), |id| Value::from(id.to_string()))
}

/// Rewrites the provider id of the file's settings to its canonical form, so
/// the stored value, the comparison and the shown name all mean the same
/// provider.
pub(super) fn canonicalise_provider_id(file: &mut [SecuritySettingEntry]) {
    for e in file
        .iter_mut()
        .filter(|e| e.key == RISK_CLASSIFIER_PROVIDER_KEY)
    {
        e.value = canonical_provider_id(&e.value);
    }
}

fn same_value(key: &str, a: Option<&Value>, b: Option<&Value>) -> bool {
    if key == RISK_CLASSIFIER_PROVIDER_KEY {
        return a.map(canonical_provider_id) == b.map(canonical_provider_id);
    }
    a == b
}

/// Every key whose stored value differs between `local` and `file`, in key
/// order, plus the provider key when the second opinion stays on in `file`
/// without a usable provider, even if its stored value is equal. A backup
/// without the section (`file` is `None`) lists nothing; the import then only
/// drops MCP allow-list entries without a server.
///
/// `local` is `None` when the local section cannot be read as settings (a
/// stored value of the wrong shape); `stored` is then the raw stored content.
/// Nothing can be compared reliably, so every key the import changes or
/// removes is listed as weaker and [`SecurityDiff::local_unreadable`] is set.
/// `providers` are the providers of the backup, which name the selected one.
///
/// `local_servers` are the ids of the local servers. A local allow-list entry
/// without one shares nothing, so it is not counted: a backup that lists it
/// adds a share, which is listed and must be confirmed.
pub(super) fn security_changes(
    local: Option<&[SecuritySettingEntry]>,
    stored: &[SecuritySettingEntry],
    file: Option<&[SecuritySettingEntry]>,
    providers: &[AiProviderRow],
    local_servers: &[Uuid],
) -> SecurityDiff {
    let Some(file) = file else {
        return SecurityDiff::default();
    };
    let local_unreadable = local.is_none();
    let map = |rows: &[SecuritySettingEntry]| -> BTreeMap<String, Value> {
        rows.iter()
            .map(|e| (e.key.clone(), e.value.clone()))
            .collect()
    };
    let mut local = map(local.unwrap_or(stored));
    if let Some(Value::Array(allowed)) = local.get_mut(MCP_ALLOWED_SERVERS_KEY) {
        // The nil id is the local pseudo-server, which has no row.
        allowed.retain(|entry| {
            entry
                .as_str()
                .and_then(|s| Uuid::parse_str(s).ok())
                .is_none_or(|id| id.is_nil() || local_servers.contains(&id))
        });
    }
    let file = map(file);
    let mut keys: Vec<&String> = local.keys().chain(file.keys()).collect();
    keys.sort();
    keys.dedup();
    let second_opinion_on = effective_bool(file.get("riskClassifierEnabled"), false);
    let changes = keys
        .into_iter()
        .filter_map(|k| {
            let value = change_value(k, file.get(k), providers);
            let provider_lost = provider_lost(k, second_opinion_on, &value);
            if !provider_lost && same_value(k, local.get(k), file.get(k)) {
                return None;
            }
            Some(SecurityChange {
                key: k.clone(),
                relaxing: local_unreadable
                    || provider_lost
                    || relaxes(k, local.get(k), file.get(k)),
                value,
            })
        })
        .collect();
    SecurityDiff {
        changes,
        local_unreadable,
    }
}

/// A second opinion that stays on without a usable provider (none selected, or
/// an id the file has no provider for) gets no opinions at all, which drops a
/// protection. This holds even when the stored value is unchanged, so the
/// provider line is listed then.
fn provider_lost(key: &str, second_opinion_on: bool, value: &ChangeValue) -> bool {
    key == RISK_CLASSIFIER_PROVIDER_KEY
        && second_opinion_on
        && matches!(
            value,
            ChangeValue::NoProvider | ChangeValue::UnknownProvider
        )
}

/// What the app acts on after the import, for display.
fn change_value(key: &str, v: Option<&Value>, providers: &[AiProviderRow]) -> ChangeValue {
    if key == RISK_CLASSIFIER_PROVIDER_KEY {
        return match v {
            None | Some(Value::Null) => ChangeValue::NoProvider,
            Some(v) => provider_value(v, providers),
        };
    }
    match v {
        Some(Value::Bool(b)) => ChangeValue::Bool(*b),
        Some(v) if key == "elevatedIdleTimeoutMinutes" => {
            ChangeValue::Number(idle_minutes(Some(v)))
        }
        Some(Value::Number(n)) => n.as_u64().map_or(ChangeValue::Removed, ChangeValue::Number),
        Some(Value::Array(a)) => ChangeValue::Count(a.len()),
        _ => ChangeValue::Removed,
    }
}

/// The selected provider by its name in the backup; an id that parses to no
/// provider of the backup, or whose name is empty after cleaning, is unknown.
fn provider_value(v: &Value, providers: &[AiProviderRow]) -> ChangeValue {
    let Some(id) = v.as_str().and_then(|s| Uuid::parse_str(s).ok()) else {
        return ChangeValue::UnknownProvider;
    };
    providers
        .iter()
        .find(|p| p.id == id)
        .map(|p| display_name(&p.display_name))
        .filter(|name| !name.is_empty())
        .map_or(ChangeValue::UnknownProvider, ChangeValue::Provider)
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
        security_changes(Some(&l), &l, Some(&f), &[], &[]).changes
    }

    /// Issue #2082: a local entry without a server is no share, so a file that
    /// lists it adds one. The nil id and ids of local servers count.
    #[test]
    fn test_2082_a_local_entry_without_a_server_does_not_hide_a_new_share() {
        let (stale, kept) = (Uuid::new_v4(), Uuid::new_v4());
        let allow = |ids: &[String]| vec![e("mcpServerAllowedServerIds", json!(ids))];
        let diff = |local: &[String], file: &[String]| {
            let (l, f) = (allow(local), allow(file));
            security_changes(Some(&l), &l, Some(&f), &[], &[kept]).changes
        };
        let stale_upper = [stale.to_string().to_uppercase()];
        let changes = diff(&stale_upper, &stale_upper);
        assert_eq!(changes.len(), 1);
        assert!(changes[0].relaxing);
        let known = [kept.simple().to_string(), Uuid::nil().to_string()];
        assert!(diff(&known, &known).is_empty());
        // The same when the local section cannot be read as settings.
        let stored = allow(&stale_upper);
        let unreadable = security_changes(None, &stored, Some(&stored), &[], &[kept]);
        assert_eq!(unreadable.changes.len(), 1);
    }

    #[test]
    fn equal_values_and_an_absent_section_list_nothing() {
        let a = vec![e("redRiskAlwaysConfirm", json!(true))];
        assert!(security_changes(Some(&a), &a, Some(&a), &[], &[])
            .changes
            .is_empty());
        assert!(security_changes(Some(&a), &a, None, &[], &[])
            .changes
            .is_empty());
        assert!(security_changes(None, &a, None, &[], &[])
            .changes
            .is_empty());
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
        assert_eq!(c[0].value, ChangeValue::Removed);
        assert!(!c[0].relaxing);
        let c = one(Some(json!(15)), None, "elevatedIdleTimeoutMinutes");
        assert!(!c[0].relaxing);
    }

    #[test]
    fn provider_and_confirm_timeout_changes_are_not_marked_while_the_second_opinion_is_off() {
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
    fn an_unchanged_provider_id_the_backup_has_no_provider_for_is_listed_as_weaker() {
        let id = Uuid::new_v4();
        let s = vec![
            e("riskClassifierEnabled", json!(true)),
            e(RISK_CLASSIFIER_PROVIDER_KEY, json!(id.to_string())),
        ];
        // Same id on both sides, but the backup has no such provider.
        let d = security_changes(Some(&s), &s, Some(&s), &[], &[]);
        assert_eq!(d.changes.len(), 1);
        assert_eq!(d.changes[0].key, RISK_CLASSIFIER_PROVIDER_KEY);
        assert!(d.changes[0].relaxing);
        assert_eq!(d.changes[0].value, ChangeValue::UnknownProvider);
        // With the provider in the backup, nothing changes.
        let d = security_changes(Some(&s), &s, Some(&s), &[provider(id, "P")], &[]);
        assert!(d.changes.is_empty());
    }

    #[test]
    fn a_provider_the_second_opinion_is_left_without_is_marked_weaker() {
        let id = Uuid::new_v4();
        let l = vec![
            e("riskClassifierEnabled", json!(true)),
            e(RISK_CLASSIFIER_PROVIDER_KEY, json!(id.to_string())),
        ];
        let named = [provider(id, "P")];
        let relaxing =
            |file_provider: Option<Value>, enabled: Value, providers: &[AiProviderRow]| {
                let mut f = vec![e("riskClassifierEnabled", enabled)];
                f.extend(file_provider.map(|v| e(RISK_CLASSIFIER_PROVIDER_KEY, v)));
                let d = security_changes(Some(&l), &l, Some(&f), providers, &[]);
                d.changes
                    .iter()
                    .find(|c| c.key == RISK_CLASSIFIER_PROVIDER_KEY)
                    .map(|c| c.relaxing)
            };
        let other = Uuid::new_v4().to_string();
        // Stays on, but no usable provider: null, missing, an id the backup
        // has no provider for, and something that is no id.
        assert_eq!(relaxing(Some(Value::Null), json!(true), &named), Some(true));
        assert_eq!(relaxing(None, json!(true), &named), Some(true));
        assert_eq!(
            relaxing(Some(json!(other)), json!(true), &named),
            Some(true)
        );
        assert_eq!(relaxing(Some(json!("x")), json!(true), &named), Some(true));
        // Another provider of the backup, or the second opinion off, is not a
        // drop of this protection.
        let id2 = Uuid::new_v4();
        let both = [provider(id, "P"), provider(id2, "Q")];
        assert_eq!(
            relaxing(Some(json!(id2.to_string())), json!(true), &both),
            Some(false)
        );
        assert_eq!(
            relaxing(Some(Value::Null), json!(false), &named),
            Some(false)
        );
    }

    #[test]
    fn a_provider_name_cannot_pose_as_text_of_the_app() {
        let id = Uuid::new_v4();
        let l: Vec<SecuritySettingEntry> = Vec::new();
        let f = vec![e(RISK_CLASSIFIER_PROVIDER_KEY, json!(id.to_string()))];
        let shown =
            |name: &str| match security_changes(Some(&l), &l, Some(&f), &[provider(id, name)], &[])
                .changes
                .remove(0)
                .value
            {
                ChangeValue::Provider(n) => n,
                other => panic!("provider expected, got {other:?}"),
            };
        // Each class: ASCII, typographic, guillemet and CJK quotes, and
        // combining marks (plain, extended, supplement, symbols, half marks).
        assert_eq!(shown("a\"b'c`d"), "abcd");
        assert_eq!(shown("a\u{201C}b\u{2019}c\u{201E}d"), "abcd");
        assert_eq!(shown("a\u{00AB}b\u{203A}c"), "abc");
        assert_eq!(shown("a\u{300C}b\u{300F}c\u{FF02}d"), "abcd");
        assert_eq!(shown("e\u{0301}\u{1AB0}\u{1DC0}\u{20D2}\u{FE20}x"), "ex");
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
        assert_eq!(c[0].value, ChangeValue::Number(15));
        let c = one(
            Some(json!(60)),
            Some(json!(0)),
            "elevatedIdleTimeoutMinutes",
        );
        assert_eq!(c[0].value, ChangeValue::Number(0));
    }

    #[test]
    fn an_unreadable_local_section_lists_every_changed_or_removed_key_as_weaker() {
        // Raw local content: one key the file changes, one it removes, one it
        // keeps, and the file adds a fourth.
        let stored = vec![
            e("redRiskAlwaysConfirm", json!("not a bool")),
            e("localServerTags", json!(["prod"])),
            e("riskClassifierEnabled", json!(true)),
        ];
        let f = vec![
            e("redRiskAlwaysConfirm", json!(true)),
            e("riskClassifierEnabled", json!(true)),
            e("mcpServerEnabled", json!(false)),
        ];
        let d = security_changes(None, &stored, Some(&f), &[], &[]);
        assert!(d.local_unreadable);
        let keys: Vec<_> = d.changes.iter().map(|c| c.key.as_str()).collect();
        assert_eq!(
            keys,
            [
                "localServerTags",
                "mcpServerEnabled",
                "redRiskAlwaysConfirm"
            ]
        );
        assert!(d.changes.iter().all(|c| c.relaxing));
        let removed = &d.changes[0];
        assert_eq!(removed.value, ChangeValue::Removed);
    }

    #[test]
    fn a_readable_local_section_is_not_marked_unreadable() {
        let a = vec![e("redRiskAlwaysConfirm", json!(true))];
        assert!(!security_changes(Some(&a), &a, Some(&a), &[], &[]).local_unreadable);
    }

    fn provider(id: Uuid, name: &str) -> AiProviderRow {
        AiProviderRow {
            id,
            provider_type: "openai".into(),
            display_name: name.into(),
            base_url: None,
            model: "m".into(),
            supports_native_tool_calling: false,
            credential_ref: None,
            is_active: true,
            created_at: String::new(),
            updated_at: String::new(),
            extra_headers: "{}".into(),
            attestation_url: None,
            max_tokens_override: None,
            web_research_enabled: false,
            extension_kind: None,
            extension_settings: None,
        }
    }

    #[test]
    fn the_provider_id_is_compared_as_a_parsed_uuid() {
        let id = Uuid::new_v4();
        let upper = id.to_string().to_uppercase();
        let braced = format!("{{{id}}}");
        let l = vec![e(RISK_CLASSIFIER_PROVIDER_KEY, json!(id.to_string()))];
        for spelling in [upper, braced, id.simple().to_string()] {
            let f = vec![e(RISK_CLASSIFIER_PROVIDER_KEY, json!(spelling))];
            let d = security_changes(Some(&l), &l, Some(&f), &[provider(id, "P")], &[]);
            assert!(d.changes.is_empty(), "{spelling}");
        }
    }

    #[test]
    fn the_provider_is_shown_by_its_cleaned_name_or_as_unknown() {
        let id = Uuid::new_v4();
        let other = Uuid::new_v4();
        let l: Vec<SecuritySettingEntry> = Vec::new();
        let show = |value: Value, providers: &[AiProviderRow]| {
            let f = vec![e(RISK_CLASSIFIER_PROVIDER_KEY, value)];
            security_changes(Some(&l), &l, Some(&f), providers, &[]).changes[0]
                .value
                .clone()
        };
        let named = provider(id, "  My\u{202E} \n\tprovider \u{200B}  ");
        assert_eq!(
            show(
                json!(id.to_string().to_uppercase()),
                std::slice::from_ref(&named)
            ),
            ChangeValue::Provider("My provider".into())
        );
        // An id the backup has no provider for, and a name that is empty once
        // cleaned, are both "unknown".
        assert_eq!(
            show(json!(other.to_string()), std::slice::from_ref(&named)),
            ChangeValue::UnknownProvider
        );
        assert_eq!(
            show(json!(id.to_string()), &[provider(id, "\u{202E}\u{0}")]),
            ChangeValue::UnknownProvider
        );
        assert_eq!(show(Value::Null, &[named]), ChangeValue::NoProvider);
    }

    #[test]
    fn a_provider_name_is_capped() {
        let id = Uuid::new_v4();
        let long = "x".repeat(500);
        let l: Vec<SecuritySettingEntry> = Vec::new();
        let f = vec![e(RISK_CLASSIFIER_PROVIDER_KEY, json!(id.to_string()))];
        let d = security_changes(Some(&l), &l, Some(&f), &[provider(id, &long)], &[]);
        let ChangeValue::Provider(name) = &d.changes[0].value else {
            panic!("provider expected");
        };
        assert_eq!(name.chars().count(), MAX_NAME_CHARS);
    }

    #[test]
    fn canonicalising_rewrites_only_the_provider_id() {
        let id = Uuid::new_v4();
        let mut f = vec![
            e(
                RISK_CLASSIFIER_PROVIDER_KEY,
                json!(id.to_string().to_uppercase()),
            ),
            e("mcpServerEnabled", json!(true)),
        ];
        canonicalise_provider_id(&mut f);
        assert_eq!(f[0].value, json!(id.to_string()));
        assert_eq!(f[1].value, json!(true));
    }

    #[test]
    fn changes_come_in_key_order() {
        let l = vec![e("mcpServerEnabled", json!(false))];
        let f = vec![
            e("redRiskAlwaysConfirm", json!(false)),
            e("mcpServerEnabled", json!(true)),
        ];
        let keys: Vec<_> = security_changes(Some(&l), &l, Some(&f), &[], &[])
            .changes
            .into_iter()
            .map(|c| c.key)
            .collect();
        assert_eq!(keys, ["mcpServerEnabled", "redRiskAlwaysConfirm"]);
    }
}
