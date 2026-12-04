# ADR 0165 — AI provider kinds contributed by the embedding application

## Status

Accepted · Issue: #1637 · Epic #1636 · Spec 0006, Spec 0038

## Context

An embedding application needs AI providers the core does not know. The provider type was a closed enum, so every new kind meant a core change.

## Decision

- A new provider type `extension` plus a registry of `AiProviderKind`s given to `Wiring`. A config names its kind by id and carries kind-specific settings as JSON (migration 0031).
- Budget identity of an extension config is the kind id (as endpoint) plus a hash of credential and settings, so changing either gives a fresh budget like a changed endpoint does for built-in kinds.
- Extension configs may not carry a base URL, an attestation URL or extra headers; they would be a second, unchecked way to point traffic elsewhere. There is no kind-level model discovery.
- Settings are plain JSON, are returned to the frontend and are part of backups. Secrets go through the credential.
- An unknown kind id (e.g. after a backup restore into an app without that kind) keeps the config visible but refuses to build, test or use it.
- The UI offers no way to create extension configs in Community, which registers no kind; rows are labelled with the kind id.

## Consequences

- No behavioural change without a registered kind.
- A kind is trusted code of the embedding application; it still gets only redacted context and cannot reach the filter or confirmation path.
