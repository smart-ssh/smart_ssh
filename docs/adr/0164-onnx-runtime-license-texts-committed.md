# ADR 0164 — ONNX Runtime license texts are committed, not taken from a crate

## Status

Accepted · Issue: #1615 · Spec 0099 · Extends ADR 0092 §2

## Context

`crates/speech` depends on `ort`, whose `ort-sys` downloads a prebuilt static ONNX Runtime at build time and links it into the app. The library contains third-party code (abseil, protobuf, onnx, re2, Eigen, …). ONNX Runtime's `LICENSE` and `ThirdPartyNotices.txt` are in no crate source, so the mechanism of ADR 0092 §2 (`VENDORED_LICENSE_FILES`, a file inside a crate) cannot supply them.

## Decision

- `licenses/onnxruntime/` holds `LICENSE`, `ThirdPartyNotices.txt` (about 330 KB) and `VERSION` (`1.31.0`). The two texts come from the v1.31.0 source tree (verified with `git hash-object`: `48bc6bb4…` and `75af6ad7…`).
- Whenever `ort-sys` is in the dependency tree, the generator adds both texts to the notices section, labelled with the version.
- The generator reads the version `ort-sys` expects (`ms@<version>` in its `build/download/dist.tsv`) and fails if it differs from `VERSION`, telling the developer to update the committed files. An `ort` bump cannot ship stale notices.
- Without `ort-sys` in the tree nothing is added or required.

## Consequences

- The notices file grows by about 340 KB. The notices marker (ADR 0100) is unchanged: it identifies the file format, not its content.
- Updating ONNX Runtime means replacing the three files together.
