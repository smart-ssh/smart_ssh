//! Extension point for transforming approved text right before it is sent
//! to a server (Spec 0038).
//!
//! A transform runs **after** filter, risk check, second opinion and
//! confirmation, on the final approved text, and immediately before the
//! transport call. Everything before that point (filter, risk, dialog,
//! ledger, result event, history, logs) sees the original text; the filter and
//! escalation chain also see the transform's [`filter_preview`](OutgoingTransform::filter_preview)
//! (never secret values) and keep the stricter result, and the dialog shows
//! that preview next to the original. The
//! prepared text exists only for the transport call, so [`Prepared`] never
//! shows it in `Debug`.

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use secrecy::{ExposeSecret, SecretString};

use crate::profiles::GroupId;
use crate::shared::ServerId;

/// What kind of text is about to be sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OutgoingKind {
    /// A shell command (AI-proposed or MCP-proposed).
    Command,
    /// The content of an AI `WriteRemoteFile` action.
    FileContent,
}

/// The server an extension point is asked about. Shared by the session
/// extension and the outgoing transform so both describe the same target
/// server the same way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServerScope {
    /// The server id; the local pseudo-server carries the nil id.
    pub server_id: ServerId,
    /// The group chain of the server, root first. Empty for servers
    /// without a group and for the local pseudo-server.
    pub group_chain: Vec<GroupId>,
    /// The tags of the server.
    pub tags: Vec<String>,
}

/// Stable identifiers of stored secrets (never their values). A transform names
/// the secrets a text would use ([`OutgoingTransform::secret_ids`]) and the
/// ones a preparation really inserted ([`Prepared::with_secret_ids`]); the core
/// compares the two sets. `Debug` shows only the count, so an identifier
/// reaches no log.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SecretIds(BTreeSet<String>);

impl SecretIds {
    /// The set of the given identifiers.
    pub fn new(ids: impl IntoIterator<Item = String>) -> Self {
        Self(ids.into_iter().collect())
    }

    /// Whether every identifier of `self` is also in `other`.
    pub fn is_subset(&self, other: &SecretIds) -> bool {
        self.0.is_subset(&other.0)
    }

    /// The identifiers in both sets.
    pub fn intersection(&self, other: &SecretIds) -> SecretIds {
        SecretIds(self.0.intersection(&other.0).cloned().collect())
    }

    /// The identifiers in either set.
    pub fn union(&self, other: &SecretIds) -> SecretIds {
        SecretIds(self.0.union(&other.0).cloned().collect())
    }

    /// The same identifiers, marked as belonging to the member at `position`
    /// of a composite. The result of two different positions never overlaps,
    /// whatever strings the members use, also when composites are nested.
    fn of_member(&self, position: usize) -> SecretIds {
        SecretIds(self.0.iter().map(|id| format!("{position}:{id}")).collect())
    }

    /// Whether the set is empty.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl std::fmt::Debug for SecretIds {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SecretIds({})", self.0.len())
    }
}

/// Joins two optional named sets: `None` (not named) only if neither names.
pub fn join_secret_ids(a: Option<SecretIds>, b: Option<SecretIds>) -> Option<SecretIds> {
    match (a, b) {
        (None, None) => None,
        (Some(x), None) | (None, Some(x)) => Some(x),
        (Some(x), Some(y)) => Some(x.union(&y)),
    }
}

/// The result of a transform: the text to send and the secret values it
/// inserted. The secret values are added to the session's redactor before the
/// command starts. `Debug` shows neither the text nor the values.
pub struct Prepared {
    text: SecretString,
    secrets: Vec<SecretString>,
    secret_ids: Option<SecretIds>,
    /// Set by a composite when a member inserted secrets it did not name.
    unattributed: bool,
}

impl Prepared {
    /// `text` is what gets sent; `secrets` are the values inserted into it.
    pub fn new(text: String, secrets: Vec<SecretString>) -> Self {
        Self {
            text: SecretString::from(text),
            secrets,
            secret_ids: None,
            unattributed: false,
        }
    }

    /// Names the stored secrets that were really inserted. A transform that
    /// answers [`OutgoingTransform::secret_ids`] must name them here too, one
    /// identifier per inserted stored secret; the send is refused for a secret
    /// the decision did not name. Values inserted under an empty set count as
    /// unattributed ([`Prepared::unattributed`]). A set that names only some
    /// of the inserted secrets is not detected: naming every one is the
    /// transform's contract.
    pub fn with_secret_ids(mut self, ids: SecretIds) -> Self {
        self.secret_ids = Some(ids);
        self
    }

    /// The identifiers of the inserted stored secrets that were named; `None`
    /// if the transform names none (the default of [`Prepared::new`]).
    pub fn secret_ids(&self) -> Option<&SecretIds> {
        self.secret_ids.as_ref()
    }

    /// Whether secret values were inserted that no identifier covers: the
    /// preparation named none (or an empty set) for the values it inserted, or
    /// a member of a composite did. Such a send is refused whenever the
    /// decision named a set; [`Prepared::secret_ids`] then holds only the
    /// identifiers that were named.
    pub fn unattributed(&self) -> bool {
        self.unattributed
            || (!self.secrets.is_empty()
                && self.secret_ids.as_ref().is_none_or(SecretIds::is_empty))
    }

    /// The text to send.
    pub fn text(&self) -> &SecretString {
        &self.text
    }

    /// The secret values the transform inserted into the text.
    pub fn secrets(&self) -> &[SecretString] {
        &self.secrets
    }
}

impl std::fmt::Debug for Prepared {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Prepared")
            .field("text", &"[REDACTED]")
            .field("secrets", &self.secrets.len())
            .field("secret_ids", &self.secret_ids)
            .finish()
    }
}

/// The transform refuses to prepare the text. Nothing is sent; `message` is
/// returned to the AI as the action result and must not contain secret values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    /// Text returned to the AI as the action result.
    pub message: String,
}

/// A trusted edition extension, registered via the app wiring. Without one,
/// the text is sent unchanged.
#[async_trait]
pub trait OutgoingTransform: Send + Sync {
    /// Prepares the approved `text` for sending, or refuses it.
    async fn prepare_outgoing(
        &self,
        scope: &ServerScope,
        kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection>;

    /// Pure query: will `prepare_outgoing` change `text` (e.g. insert stored
    /// secret values)? `true` makes the core require a confirmation for an
    /// action that would otherwise run without one. No side effects; must
    /// neither see nor return secret values. Default: `false` (never asks).
    fn requires_confirmation(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        _text: &str,
    ) -> bool {
        false
    }

    /// Pure query: the stored secrets `prepare_outgoing` would insert into
    /// `text`, as stable identifiers (no secret value, no name shown to the
    /// user). An identifier denotes one stored secret of this transform: it is
    /// unique per stored secret across all scopes and stays valid for as long as that secret is
    /// stored (a deleted secret's identifier is never reused for another). A
    /// transform that implements the query answers `Some` (possibly empty) for
    /// every text. The decision records the set; at send time nothing is sent
    /// if the preparation inserted a secret that is not in it (fewer are fine),
    /// or inserted secrets without naming them via
    /// [`Prepared::with_secret_ids`] (see [`Prepared::unattributed`]).
    /// The confirmation binds identifiers, not values: if the value stored
    /// under a confirmed identifier changes before the send, the send stays
    /// covered (the user confirmed the use of that secret, not one value).
    /// No side effects; synchronous.
    /// Default: `None` (the transform names no secrets; the core only keeps
    /// the yes/no of [`requires_confirmation`](Self::requires_confirmation)).
    fn secret_ids(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        _text: &str,
    ) -> Option<SecretIds> {
        None
    }

    /// Pure query: the text this transform will send for `text`, with every
    /// substitution whose value may be shown applied (e.g. a path). Values
    /// that must stay secret remain in their unsubstituted form, so the
    /// preview never contains a secret value. No side effects; synchronous.
    ///
    /// The core evaluates the original text and the preview with the filter
    /// and escalation chain and applies the stricter decision, so a
    /// substitution cannot turn a command that needs confirmation into one
    /// that runs without it. Only consulted for [`OutgoingKind::Command`].
    /// Default: `None` (no preview; only the original text is evaluated).
    fn filter_preview(
        &self,
        _scope: &ServerScope,
        _kind: OutgoingKind,
        _text: &str,
    ) -> Option<String> {
        None
    }
}

/// Several transforms run as one (Spec 0038).
///
/// They run in registration order; transform *n+1* receives the text produced
/// by transform *n* (same scope and kind). The inserted secrets of all
/// transforms are returned together, in order. The first [`Rejection`] stops
/// the chain and nothing of the partial result is returned.
/// `requires_confirmation` is `true` if any transform answers `true`
/// (fail-closed); each is asked about the given text and, for commands, about
/// the chained preview of its predecessors (secret values unsubstituted).
/// `filter_preview` chains like `prepare_outgoing` (a
/// transform returning `None` leaves the current text as it is) and is `None`
/// when no transform returned a preview; the chained preview is the one text
/// the filter evaluates besides the original. The core's checks on the
/// transformed text (hard blacklist, redactor update, rejection redaction)
/// apply to the final text, once.
///
/// Each member has its own identifier space: [`SecretIds`] of a member are
/// marked with its position, in the query and in the preparation alike, so a
/// confirmed identifier of one member never covers a secret of another, even
/// if both use the same string.
pub struct CompositeOutgoingTransform {
    transforms: Vec<Arc<dyn OutgoingTransform>>,
}

impl CompositeOutgoingTransform {
    /// `transforms` run in the given order.
    pub fn new(transforms: Vec<Arc<dyn OutgoingTransform>>) -> Self {
        Self { transforms }
    }
}

impl std::fmt::Debug for CompositeOutgoingTransform {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CompositeOutgoingTransform")
            .field("transforms", &self.transforms.len())
            .finish()
    }
}

#[async_trait]
impl OutgoingTransform for CompositeOutgoingTransform {
    async fn prepare_outgoing(
        &self,
        scope: &ServerScope,
        kind: OutgoingKind,
        text: &str,
    ) -> Result<Prepared, Rejection> {
        let mut current = SecretString::from(text.to_string());
        let mut secrets: Vec<SecretString> = Vec::new();
        let mut ids: Option<SecretIds> = None;
        // A member inserted secrets without naming them: the flag is carried
        // beside the identifiers that were named, so a named secret outside the
        // decision's set is still refused when another member is unattributed.
        let mut unattributed = false;
        for (position, transform) in self.transforms.iter().enumerate() {
            let prepared = transform
                .prepare_outgoing(scope, kind, current.expose_secret())
                .await?;
            unattributed |= prepared.unattributed();
            current = prepared.text;
            ids = join_secret_ids(ids, prepared.secret_ids.map(|i| i.of_member(position)));
            secrets.extend(prepared.secrets);
        }
        Ok(Prepared {
            text: current,
            secrets,
            secret_ids: ids,
            unattributed,
        })
    }

    /// `true` if any transform answers `true`. Transform *n* is asked about
    /// the given text and, for [`OutgoingKind::Command`], about the chained
    /// preview of transforms *0..n* (secret values unsubstituted), so a
    /// transform that only marks its predecessor's output is caught wherever it sits in the chain.
    fn requires_confirmation(&self, scope: &ServerScope, kind: OutgoingKind, text: &str) -> bool {
        let mut current: Option<String> = None;
        for transform in &self.transforms {
            let input = current.as_deref().unwrap_or(text);
            if transform.requires_confirmation(scope, kind, text)
                || transform.requires_confirmation(scope, kind, input)
            {
                return true;
            }
            if kind == OutgoingKind::Command {
                if let Some(preview) = transform.filter_preview(scope, kind, input) {
                    current = Some(preview);
                }
            }
        }
        false
    }

    /// The joined set of the transforms, each marked with its member's
    /// position (`None` if none names secrets). Each is asked like in `requires_confirmation`: about the given text
    /// and, for commands, about the chained preview of its predecessors.
    fn secret_ids(&self, scope: &ServerScope, kind: OutgoingKind, text: &str) -> Option<SecretIds> {
        let mut current: Option<String> = None;
        let mut joined: Option<SecretIds> = None;
        for (position, transform) in self.transforms.iter().enumerate() {
            let input = current.as_deref().unwrap_or(text);
            for asked in [text, input] {
                let named = transform.secret_ids(scope, kind, asked);
                joined = join_secret_ids(joined, named.map(|i| i.of_member(position)));
            }
            if kind == OutgoingKind::Command {
                if let Some(preview) = transform.filter_preview(scope, kind, input) {
                    current = Some(preview);
                }
            }
        }
        joined
    }

    /// Chains the previews in registration order: transform *n+1* gets the
    /// preview of transform *n*, or the current text if *n* returned `None`.
    fn filter_preview(
        &self,
        scope: &ServerScope,
        kind: OutgoingKind,
        text: &str,
    ) -> Option<String> {
        if kind != OutgoingKind::Command {
            return None;
        }
        let mut current: Option<String> = None;
        for transform in &self.transforms {
            let input = current.as_deref().unwrap_or(text);
            if let Some(preview) = transform.filter_preview(scope, kind, input) {
                current = Some(preview);
            }
        }
        current
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct Step {
        from: &'static str,
        to: &'static str,
        secret: &'static str,
        confirm: bool,
        reject: bool,
        calls: AtomicUsize,
        seen: std::sync::Mutex<Vec<String>>,
    }

    impl Step {
        fn new(from: &'static str, to: &'static str, secret: &'static str) -> Arc<Self> {
            Arc::new(Self {
                from,
                to,
                secret,
                confirm: false,
                reject: false,
                calls: AtomicUsize::new(0),
                seen: Default::default(),
            })
        }
        fn with(from: &'static str, confirm: bool, reject: bool) -> Arc<Self> {
            Arc::new(Self {
                from,
                to: "",
                secret: "",
                confirm,
                reject,
                calls: AtomicUsize::new(0),
                seen: Default::default(),
            })
        }
    }

    #[async_trait]
    impl OutgoingTransform for Step {
        async fn prepare_outgoing(
            &self,
            _scope: &ServerScope,
            _kind: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.seen.lock().unwrap().push(text.to_string());
            if self.reject {
                return Err(Rejection {
                    message: format!("rejected by {}", self.from),
                });
            }
            Ok(Prepared::new(
                text.replace(self.from, self.to),
                vec![SecretString::from(self.secret.to_string())],
            ))
        }
        fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> bool {
            self.confirm
        }
        fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
            (!self.to.is_empty() && text.contains(self.from))
                .then(|| text.replace(self.from, self.to))
        }
    }

    /// Transform without a preview: relies on the trait default.
    struct NoPreview;

    #[async_trait]
    impl OutgoingTransform for NoPreview {
        async fn prepare_outgoing(
            &self,
            _: &ServerScope,
            _: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(text.to_string(), Vec::new()))
        }
    }

    #[test]
    fn test_filter_preview_default_is_none() {
        assert_eq!(
            NoPreview.filter_preview(&scope(), OutgoingKind::Command, "cat P"),
            None
        );
    }

    #[test]
    fn test_composite_filter_preview_chains_in_order() {
        let a = Step::new("AAA", "BBB", "s1");
        let b = Step::new("BBB", "CCC", "s2");
        let c = composite(&[&a, &b]);
        assert_eq!(
            c.filter_preview(&scope(), OutgoingKind::Command, "echo AAA"),
            Some("echo CCC".to_string())
        );
    }

    #[test]
    fn test_composite_filter_preview_skips_none_and_is_none_without_preview() {
        let a = Step::new("AAA", "BBB", "s1");
        let none: Arc<dyn OutgoingTransform> = Arc::new(NoPreview);
        let c = CompositeOutgoingTransform::new(vec![
            Arc::clone(&none),
            Arc::clone(&a) as Arc<dyn OutgoingTransform>,
            none.clone(),
        ]);
        // A transform without a preview leaves the current text for the next.
        assert_eq!(
            c.filter_preview(&scope(), OutgoingKind::Command, "echo AAA"),
            Some("echo BBB".to_string())
        );
        let only_none = CompositeOutgoingTransform::new(vec![none]);
        assert_eq!(
            only_none.filter_preview(&scope(), OutgoingKind::Command, "echo AAA"),
            None
        );
    }

    fn scope() -> ServerScope {
        ServerScope {
            server_id: ServerId::default(),
            group_chain: Vec::new(),
            tags: Vec::new(),
        }
    }

    fn composite(steps: &[&Arc<Step>]) -> CompositeOutgoingTransform {
        CompositeOutgoingTransform::new(
            steps
                .iter()
                .map(|s| Arc::clone(s) as Arc<dyn OutgoingTransform>)
                .collect(),
        )
    }

    #[tokio::test]
    async fn test_composite_chains_output_and_unions_secrets() {
        let a = Step::new("AAA", "BBB", "secret-one");
        let b = Step::new("BBB", "CCC", "secret-two");
        let c = composite(&[&a, &b]);
        let out = c
            .prepare_outgoing(&scope(), OutgoingKind::Command, "echo AAA")
            .await
            .unwrap();
        assert_eq!(b.seen.lock().unwrap().as_slice(), ["echo BBB"]);
        assert_eq!(out.text().expose_secret(), "echo CCC");
        let secrets: Vec<&str> = out.secrets().iter().map(|s| s.expose_secret()).collect();
        assert_eq!(secrets, ["secret-one", "secret-two"]);
        let shown = format!("{out:?} {c:?}");
        for needle in ["secret-one", "secret-two", "echo", "CCC"] {
            assert!(!shown.contains(needle), "{shown}");
        }
    }

    #[tokio::test]
    async fn test_composite_first_rejection_stops_chain() {
        let a = Step::with("first", false, true);
        let b = Step::new("x", "y", "s");
        let err = composite(&[&a, &b])
            .prepare_outgoing(&scope(), OutgoingKind::Command, "x")
            .await
            .unwrap_err();
        assert_eq!(err.message, "rejected by first");
        assert_eq!(b.calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn test_composite_second_rejection_is_returned() {
        let a = Step::new("x", "y", "s");
        let b = Step::with("second", false, true);
        let err = composite(&[&a, &b])
            .prepare_outgoing(&scope(), OutgoingKind::Command, "x")
            .await
            .unwrap_err();
        assert_eq!(err.message, "rejected by second");
    }

    #[test]
    fn test_composite_requires_confirmation_if_any_does() {
        let yes = Step::with("a", true, false);
        let no = Step::with("a", false, false);
        let q = |c: &CompositeOutgoingTransform| {
            c.requires_confirmation(&scope(), OutgoingKind::Command, "t")
        };
        assert!(q(&composite(&[&yes, &no])));
        assert!(q(&composite(&[&no, &yes])));
        assert!(q(&composite(&[&yes, &yes])));
        assert!(!q(&composite(&[&no, &no])));
    }

    /// Confirms only when its input contains the marker; rewrites it away.
    struct MarkerAsk;

    #[async_trait]
    impl OutgoingTransform for MarkerAsk {
        async fn prepare_outgoing(
            &self,
            _: &ServerScope,
            _: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(text.replace("MARK", "DONE"), Vec::new()))
        }
        fn requires_confirmation(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> bool {
            text.contains("MARK")
        }
        fn filter_preview(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<String> {
            text.contains("MARK").then(|| text.replace("MARK", "DONE"))
        }
    }

    #[test]
    fn test_composite_asks_each_transform_about_its_own_chained_input() {
        let a = Step::new("AAA", "BBB", "s1");
        let b = Step::new("BBB", "MARK", "s2");
        let c = CompositeOutgoingTransform::new(vec![
            a as Arc<dyn OutgoingTransform>,
            b as Arc<dyn OutgoingTransform>,
            Arc::new(MarkerAsk),
        ]);
        // Neither the original nor the final preview ("echo DONE") contains
        // the marker; only the third transform's own input does.
        assert!(c.requires_confirmation(&scope(), OutgoingKind::Command, "echo AAA"));
        assert!(!c.requires_confirmation(&scope(), OutgoingKind::Command, "echo ZZZ"));
    }

    /// Panics when asked for a preview of anything but a command.
    struct CommandOnly;

    #[async_trait]
    impl OutgoingTransform for CommandOnly {
        async fn prepare_outgoing(
            &self,
            _: &ServerScope,
            _: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(text.to_string(), Vec::new()))
        }
        fn filter_preview(&self, _: &ServerScope, kind: OutgoingKind, t: &str) -> Option<String> {
            assert_eq!(kind, OutgoingKind::Command, "preview for a non-command");
            Some(t.to_string())
        }
    }

    #[test]
    fn test_composite_previews_only_commands() {
        let c = CompositeOutgoingTransform::new(vec![Arc::new(CommandOnly)]);
        assert!(!c.requires_confirmation(&scope(), OutgoingKind::FileContent, "x"));
        assert_eq!(
            c.filter_preview(&scope(), OutgoingKind::FileContent, "x"),
            None
        );
        assert_eq!(
            c.filter_preview(&scope(), OutgoingKind::Command, "x")
                .as_deref(),
            Some("x")
        );
    }

    #[test]
    fn test_debug_of_prepared_shows_neither_text_nor_secrets() {
        let prepared = Prepared::new(
            "echo hunter2".to_string(),
            vec![SecretString::from("hunter2".to_string())],
        );
        let shown = format!("{prepared:?}");
        assert!(!shown.contains("hunter2"), "{shown}");
        assert!(!shown.contains("echo"), "{shown}");
    }

    /// Names the secrets of its text: `ids` for the query and for the prepare.
    struct Naming(&'static [&'static str]);

    #[async_trait]
    impl OutgoingTransform for Naming {
        async fn prepare_outgoing(
            &self,
            _: &ServerScope,
            _: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(
                text.to_string(),
                self.0
                    .iter()
                    .map(|_| SecretString::from("v".to_string()))
                    .collect(),
            )
            .with_secret_ids(ids(self.0)))
        }
        fn secret_ids(&self, _: &ServerScope, _: OutgoingKind, _: &str) -> Option<SecretIds> {
            Some(ids(self.0))
        }
    }

    fn ids(list: &[&str]) -> SecretIds {
        SecretIds::new(list.iter().map(|s| s.to_string()))
    }

    #[test]
    fn test_secret_ids_default_is_none() {
        assert_eq!(
            NoPreview.secret_ids(&scope(), OutgoingKind::Command, "x"),
            None
        );
        let c = CompositeOutgoingTransform::new(vec![Arc::new(NoPreview)]);
        assert_eq!(c.secret_ids(&scope(), OutgoingKind::Command, "x"), None);
    }

    #[tokio::test]
    async fn test_composite_joins_secret_ids_of_query_and_prepare() {
        let c = CompositeOutgoingTransform::new(vec![
            Arc::new(Naming(&["a", "b"])),
            Arc::new(NoPreview),
            Arc::new(Naming(&["b", "c"])),
        ]);
        assert_eq!(
            c.secret_ids(&scope(), OutgoingKind::Command, "x"),
            Some(ids(&["0:a", "0:b", "2:b", "2:c"]))
        );
        let out = c
            .prepare_outgoing(&scope(), OutgoingKind::Command, "x")
            .await
            .unwrap();
        assert_eq!(out.secret_ids(), Some(&ids(&["0:a", "0:b", "2:b", "2:c"])));
    }

    /// Names `b` only for a text that contains `y`.
    struct NamingOnY;

    #[async_trait]
    impl OutgoingTransform for NamingOnY {
        async fn prepare_outgoing(
            &self,
            _: &ServerScope,
            _: OutgoingKind,
            text: &str,
        ) -> Result<Prepared, Rejection> {
            Ok(Prepared::new(text.to_string(), vec![]))
        }

        fn secret_ids(&self, _: &ServerScope, _: OutgoingKind, text: &str) -> Option<SecretIds> {
            text.contains('y').then(|| ids(&["b"]))
        }
    }

    #[test]
    fn test_composite_asks_for_secret_ids_about_the_chained_preview() {
        let c = CompositeOutgoingTransform::new(vec![
            Step::new("x", "y", "s") as Arc<dyn OutgoingTransform>,
            Arc::new(NamingOnY),
        ]);
        assert_eq!(
            c.secret_ids(&scope(), OutgoingKind::Command, "x"),
            Some(ids(&["1:b"]))
        );
    }

    #[tokio::test]
    async fn test_nested_composites_keep_the_identifier_spaces_apart() {
        let inner = CompositeOutgoingTransform::new(vec![
            Arc::new(Naming(&["a"])),
            Arc::new(Naming(&["a"])),
        ]);
        let c = CompositeOutgoingTransform::new(vec![Arc::new(inner), Arc::new(Naming(&["0:a"]))]);
        let expected = ids(&["0:0:a", "0:1:a", "1:0:a"]);
        assert_eq!(
            c.secret_ids(&scope(), OutgoingKind::Command, "x"),
            Some(expected.clone())
        );
        let out = c
            .prepare_outgoing(&scope(), OutgoingKind::Command, "x")
            .await
            .unwrap();
        assert_eq!(out.secret_ids(), Some(&expected));
    }

    #[tokio::test]
    async fn test_composite_carries_named_ids_and_the_unattributed_flag_separately() {
        let c = CompositeOutgoingTransform::new(vec![
            Arc::new(Naming(&["a"])),
            Step::new("x", "y", "s") as Arc<dyn OutgoingTransform>,
        ]);
        let out = c
            .prepare_outgoing(&scope(), OutgoingKind::Command, "x")
            .await
            .unwrap();
        assert_eq!(out.secret_ids(), Some(&ids(&["0:a"])));
        assert!(out.unattributed());
        assert!(!out.secrets().is_empty());
    }

    #[test]
    fn test_values_under_an_empty_set_are_unattributed() {
        let v = vec![SecretString::from("v".to_string())];
        assert!(Prepared::new("t".into(), v.clone()).unattributed());
        assert!(Prepared::new("t".into(), v.clone())
            .with_secret_ids(ids(&[]))
            .unattributed());
        assert!(!Prepared::new("t".into(), v)
            .with_secret_ids(ids(&["a"]))
            .unattributed());
        assert!(!Prepared::new("t".into(), vec![]).unattributed());
    }

    #[test]
    fn test_debug_of_secret_ids_shows_no_identifier() {
        let shown = format!("{:?}", ids(&["db-prod-password"]));
        assert!(!shown.contains("db-prod"), "{shown}");
        let prepared = Prepared::new("t".into(), vec![]).with_secret_ids(ids(&["db-prod"]));
        assert!(!format!("{prepared:?}").contains("db-prod"));
    }
}
