// Issue #1772: keeps the frontend's `KNOWN_ERROR_CODES` and the error codes the
// Rust side emits in sync.
//
//   Rust     — (a) every `const … CODES: &[&str] = &[ … ]` list under `crates/`
//              (the `ErrorCode` types' own lists, `STORE_ERROR_CODES`), (b) the
//              literals and `path::CONST` items of the uniqueness test
//              `test_command_error_with_code_values_are_unique` in
//              `crates/app-logic/src/error.rs`, (c) the code argument of
//              every `with_code(message, CODE)` and `.or_code(CODE)` call in
//              non-test Rust code (`#[cfg(test)] mod` blocks are blanked, the
//              rest of the file counts). A call whose code argument is computed
//              fails the check unless its site is listed in COMPUTED_CODE_SITES.
//              An entry's codes must equal the literals and constants of its
//              `mapping` function, or the code arguments of the calls of its
//              `callers` function; an entry with neither must have `codes: []` (the
//              `err.code()` sites) is trusted: the code comes from the error
//              type's own `CODES` list, which part (a) already covers.
//              Constants resolve through the `const X: &str = "…";` items of
//              all crates (one map by name; two constants of one name with
//              different values fail the check). A `match` arm of a mapping
//              function that is neither a literal nor a constant (a delegating
//              call) fails too.
//   Mentioned — every `"CODE"` string literal in the crates' non-test Rust files.
//              Only used to detect a frontend code that no Rust file names any
//              more; it does not demand a frontend entry.
//   Frontend — the `KNOWN_ERROR_CODES` set in
//              `apps/smart-ssh-community/frontend/src/api/errorCodes.ts`.
//
// Fails when (a) a Rust code is missing in the frontend set and not in
// RUST_ONLY, (b) a frontend code is not mentioned in Rust and is not in
// FRONTEND_ONLY, (c) an allow list entry is stale, (d) the codes of a
// COMPUTED_CODE_SITES entry differ from its mapping function or from the code
// arguments of its callers, (e) a code is listed twice in KNOWN_ERROR_CODES.
// Text based, no dependencies, like `check-event-names.mjs`.
//
// Usage: `npm run check-error-codes` in the frontend (part of `npm run lint`).
// No shebang, a frontend test imports this file.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { isTestFile } from "./test-files.mjs";
import { matchingClose, stripJsComments, stripRustComments } from "./check-tauri-commands.mjs";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, "..");

const FRONTEND_FILE = "apps/smart-ssh-community/frontend/src/api/errorCodes.ts";
const TEST_FILE = "crates/app-logic/src/error.rs";
const TEST_FN = "test_command_error_with_code_values_are_unique";
const SELF = "scripts/check-error-codes.mjs";

/** Frontend codes that no Rust file names. Each needs a reason. */
export const FRONTEND_ONLY = {};

const OWN_HANDLING = "the frontend handles it itself and does not translate it";
const OWN_BACKUP = "translated by the backup import dialog itself (ERROR_KEYS in components/BackupImportDialog.tsx), not through KNOWN_ERROR_CODES";
const OWN_BACKUP_FALLBACK = "the backup dialogs show their own generic text (backup.errors.failed in components/BackupImportDialog.tsx and components/BackupDialogs.tsx), not through KNOWN_ERROR_CODES";
const BACKEND_TEXT = "no translation; the UI shows the backend's own message";

/** Rust codes (code lists, uniqueness test, `with_code`/`or_code` calls) that the frontend does not translate. Each needs a reason. */
export const RUST_ONLY = {
  SFTP_COPY_CANCELLED: OWN_HANDLING + " (never shown, the copy is just dropped)",
  SFTP_PREVIEW_TOO_LARGE: OWN_HANDLING + " (preview notice in lib/previewReadFailure.ts)",
  SFTP_PREVIEW_NOT_TEXT: OWN_HANDLING + " (preview notice in lib/previewReadFailure.ts)",
  UI_PREFERENCE_REJECTED: BACKEND_TEXT,
  IO_FAILED: BACKEND_TEXT,
  STORE_BUSY: BACKEND_TEXT,
  STORE_CONSTRAINT: BACKEND_TEXT,
  STORE_CORRUPT: BACKEND_TEXT,
  STORE_IO: BACKEND_TEXT,
  STORE_FAILED: BACKEND_TEXT,
  CHAT_BACKUP_NOT_FOUND: BACKEND_TEXT,
  SERVER_NOT_FOUND: BACKEND_TEXT,
  GROUP_NOT_FOUND: BACKEND_TEXT,
  GROUP_CHAIN_CYCLE: BACKEND_TEXT,
  AI_PROVIDER_NOT_FOUND: BACKEND_TEXT,
  AI_PROVIDER_ACTIVE_DELETION_FORBIDDEN: BACKEND_TEXT,
  POLICY_RULE_NOT_FOUND: BACKEND_TEXT,
  "activity_unknown": BACKEND_TEXT,
  "activity_not_cancellable": OWN_HANDLING + " (matched in lib/startActivity.ts)",
  "activity_running": BACKEND_TEXT,
  "activity_resume_unhandled": BACKEND_TEXT,
  AI_PROVIDER_KIND_UNKNOWN: BACKEND_TEXT,
  AI_PROVIDER_BUILD_FAILED: BACKEND_TEXT,
  AI_PROVIDER_EXTENSION_INVALID: BACKEND_TEXT,
  AI_PROVIDER_SETTINGS_INVALID: BACKEND_TEXT,
  AI_API_KEY_REQUIRED: BACKEND_TEXT,
  INVALID_PATTERN: BACKEND_TEXT,
  SEGMENT_INDEX_OUT_OF_RANGE: BACKEND_TEXT,
  CREDENTIAL_NOT_FOUND: BACKEND_TEXT,
  FOLDER_UPLOAD_IO_FAILED: BACKEND_TEXT,
  FOLDER_UPLOAD_NAME_INVALID: BACKEND_TEXT,
  FOLDER_UPLOAD_NOT_A_FOLDER: BACKEND_TEXT,
  FOLDER_UPLOAD_TOO_MANY_ENTRIES: BACKEND_TEXT,
  LOCAL_PATH_NOT_GRANTED: BACKEND_TEXT,
  CHAT_SWITCHING: OWN_HANDLING + " (matched in components/chat/useChatSend.ts)",
  NEW_CHAT_BUSY: BACKEND_TEXT,
  CHAT_NEW_SESSION_FAILED: BACKEND_TEXT,
  SERVER_LOCAL_NOT_EDITABLE: BACKEND_TEXT,
  SERVER_USABLE_NOT_UNUSABLE: BACKEND_TEXT,
  SERVER_LOCAL_NO_GROUP: BACKEND_TEXT,
  SERVER_DUPLICATE_UNSUPPORTED_CREDENTIAL: BACKEND_TEXT,
  SERVER_LOCAL_NOT_DUPLICABLE: BACKEND_TEXT,
  SERVER_NAME_EMPTY: BACKEND_TEXT,
  SERVER_UNUSABLE_NOT_DUPLICABLE: BACKEND_TEXT,
  CONNECT_REFUSED: BACKEND_TEXT,
  CHOWN_NOTHING_TO_CHANGE: BACKEND_TEXT,
  CHOWN_UNKNOWN_USER: OWN_HANDLING + " (matched in components/fileBrowser/useFileOperations.ts)",
  CHOWN_UNKNOWN_GROUP: OWN_HANDLING + " (matched in components/fileBrowser/useFileOperations.ts)",
  AI_MODEL_DISCOVERY_UNSUPPORTED: BACKEND_TEXT,
  AI_BASE_URL_REQUIRED: BACKEND_TEXT,
  NO_CACHE_DIR: BACKEND_TEXT,
  BACKUP_SAFETY_DIR_UNSUPPORTED: BACKEND_TEXT,
  BACKUP_FILE_REQUIRED: OWN_BACKUP_FALLBACK,
  BACKUP_FAILED: OWN_BACKUP_FALLBACK,
  RETRY_NOT_POSSIBLE: BACKEND_TEXT,
  ATTACHMENTS_WHILE_BUSY: BACKEND_TEXT,
  SERVER_LOCAL_NOT_DELETABLE: BACKEND_TEXT,
  SERVER_LOCAL_NO_CONNECTION_TEST: BACKEND_TEXT,
  BACKGROUND_TASK_FAILED: BACKEND_TEXT,
  FILE_PICKER_UNAVAILABLE: BACKEND_TEXT,
  SFTP_INTERNAL_ERROR: BACKEND_TEXT,
  SFTP_TOO_LARGE_FOR_EDITING: BACKEND_TEXT,
  EDIT_COPY_NOT_TEXT: BACKEND_TEXT,
  EDIT_COPY_TEXT_TOO_LARGE: BACKEND_TEXT,
  EDIT_SESSION_PATH_OUTSIDE: BACKEND_TEXT,
  SFTP_TARGET_IS_A_FILE: BACKEND_TEXT,
  FILE_OPERATION_STOPPED: OWN_HANDLING + " (matched in components/fileBrowser/useFileNotify.ts)",
  CLIPBOARD_WRITE_FAILED: BACKEND_TEXT,
  CLIPBOARD_READ_FAILED: BACKEND_TEXT,
  TERMINAL_NOT_OPEN: BACKEND_TEXT,
  TERMINAL_ID_IN_USE: BACKEND_TEXT,
  TERMINAL_CLOSED_DURING_OPEN: BACKEND_TEXT,
  SETTINGS_STORE_UNREADABLE: BACKEND_TEXT,
  SETTINGS_STORE_FAILED: BACKEND_TEXT,
  SECURITY_SETTINGS_FAILED: BACKEND_TEXT,
  SPEECH_MODELS_DIR_UNAVAILABLE: BACKEND_TEXT,
  "speech_model_unknown": BACKEND_TEXT,
  SSH_CONFIG_IS_BACKUP: OWN_HANDLING + " (matched in components/SshConfigImportDialog.tsx)",
  SSH_CONFIG_IMPORT_ABORTED: BACKEND_TEXT,
  SSH_CONFIG_NO_IMPORT_PREVIEW: BACKEND_TEXT,
  SSH_CONFIG_EXPORT_USER_CONFIG: BACKEND_TEXT,
  "speech_language_invalid": BACKEND_TEXT,
  ACTION_CONFIRMATION_UNKNOWN: OWN_HANDLING + " (matched in components/chat/useActionDecisions.ts)",
  MCP_SESSION_NOT_INTERACTIVE: BACKEND_TEXT,
  ATTACHMENT_UNRESOLVED: BACKEND_TEXT,
  ATTACHMENTS_UNAVAILABLE: BACKEND_TEXT,
  ATTACHMENTS_TOO_MANY: BACKEND_TEXT,
  ATTACHMENT_TOO_LARGE: BACKEND_TEXT,
  ATTACHMENT_INVALID: BACKEND_TEXT,
  ATTACHMENTS_REQUEST_TOO_LARGE: BACKEND_TEXT,
  AI_PROVIDER_TEST_UNSUPPORTED: BACKEND_TEXT,
  AI_ATTESTATION_UNAVAILABLE: BACKEND_TEXT,
  BACKUP_KEY_REQUIRED: BACKEND_TEXT,
  BACKUP_KEY_EXISTS: BACKEND_TEXT,
  BACKUP_PASSPHRASE_TOO_SHORT: BACKEND_TEXT,
  BACKUP_CODE_TYPO: OWN_BACKUP,
  BACKUP_CANNOT_OPEN: OWN_BACKUP,
  BACKUP_NOT_A_BACKUP: OWN_BACKUP,
  BACKUP_NEWER_VERSION: OWN_BACKUP,
  BACKUP_IMPORT_CHANGED: OWN_BACKUP,
  BACKUP_VERIFICATION_FAILED: OWN_BACKUP_FALLBACK,
  CHAT_SESSION_BEING_DELETED: BACKEND_TEXT,
  SESSION_NOT_RECONNECTABLE: BACKEND_TEXT,
  CHAT_SESSION_IN_USE: BACKEND_TEXT,
  DATA_FOLDER_MISSING: BACKEND_TEXT,
  ELEVATED_CHANNEL_INACTIVE: BACKEND_TEXT,
  ELEVATED_ACCESS_REVOKED: BACKEND_TEXT,
  AI_MAX_TOKENS_OVERRIDE_INVALID: BACKEND_TEXT,
  SERVER_SFTP_PATH_INVALID: BACKEND_TEXT,
  SERVER_START_DIRECTORY_INVALID: BACKEND_TEXT,
  CONFIRMATION_NOT_PENDING: BACKEND_TEXT,
  HOST_KEY_PROMPT_SUPERSEDED: BACKEND_TEXT,
  AUTH_PROMPT_NOT_PENDING: BACKEND_TEXT,
  OPEN_PATH_FAILED: BACKEND_TEXT,
  SETTINGS_STORE_UNAVAILABLE: BACKEND_TEXT,
  DATA_FOLDER_UNKNOWN: BACKEND_TEXT,
  NOTE_REVISION_NOT_FOUND: BACKEND_TEXT,
  LOCAL_SERVER_NOTES_FAILED: BACKEND_TEXT,
  LOCAL_SERVER_TAGS_FAILED: BACKEND_TEXT,
  FILE_PICKER_PATH_INVALID: BACKEND_TEXT,
  NO_DOWNLOAD_DIR: BACKEND_TEXT,
  TERMINAL_CHANNEL_CLOSED: BACKEND_TEXT,
  speech_model_busy: BACKEND_TEXT,
  speech_already_recording: BACKEND_TEXT,
  speech_not_recording: BACKEND_TEXT,
  speech_model_io: OWN_HANDLING + " (matched in settings/voiceInputSettings.ts)",
  speech_no_model: OWN_HANDLING + " (matched in hooks/useVoiceInput.ts)",
  speech_no_device: OWN_HANDLING + " (matched in settings/voiceInputSettings.ts)",
  speech_permission_denied: OWN_HANDLING + " (matched in settings/voiceInputSettings.ts)",
  speech_transcription_failed: OWN_HANDLING + " (matched in settings/voiceInputSettings.ts)",
};

const FROM_ERROR_CODE_FN = "the code comes from the error type's own `code()`, which is covered by its `CODES` list";

/**
 * `with_code` / `or_code` calls whose code argument is computed (key
 * `file::argument`). `codes` are the codes such a call can hand out; they count
 * as Rust codes, so the frontend set or RUST_ONLY has to cover them. A stale
 * entry (no such call any more) fails the check. Each needs a reason.
 * Three kinds, by how the codes are known:
 * - `mapping` names the function that picks the code: its string literals and
 *   `&str` constants must equal `codes`, so a new match arm fails the check
 *   until it is listed.
 * - `callers` names a function of the same file that takes the code as its
 *   `arg`-th argument (0-based): the literals and constants passed there by
 *   its non-test calls must equal `codes`.
 * - Neither, with `codes: []`: the code comes from the error type's own
 *   `code()`, whose values are covered by that type's `CODES` list.
 * @type {Record<string, { reason: string, codes: string[], mapping?: { file: string, fn: string }, callers?: { fn: string, arg: number } }>}
 */
export const COMPUTED_CODE_SITES = {
  "crates/app-logic/src/error.rs::err.code()": { reason: FROM_ERROR_CODE_FN, codes: [] },
  "crates/app-logic/src/identity_file.rs::err.code()": { reason: FROM_ERROR_CODE_FN, codes: [] },
  "crates/app-shell/src/commands/ai_providers.rs::err.code()": { reason: FROM_ERROR_CODE_FN, codes: [] },
  "crates/core/src/ipc_error.rs::err.code()": { reason: FROM_ERROR_CODE_FN, codes: [] },
  "crates/app-logic/src/orchestration/attachments.rs::limit_error_code(&err)": {
    reason: "`limit_error_code` returns one of the `ATTACHMENT*` constants of that module",
    mapping: { file: "crates/app-logic/src/chat_content_extension.rs", fn: "limit_error_code" },
    codes: ["ATTACHMENTS_TOO_MANY", "ATTACHMENT_TOO_LARGE", "ATTACHMENT_INVALID", "ATTACHMENTS_REQUEST_TOO_LARGE"],
  },
  "crates/app-logic/src/server_credentials.rs::code": {
    reason: "`write_or_reuse_secret` takes the code from its caller (one per credential kind)",
    callers: { fn: "write_or_reuse_secret", arg: 5 },
    codes: ["SERVER_PRIVATE_KEY_REQUIRED", "SERVER_CERTIFICATE_REQUIRED", "SERVER_CERTIFICATE_KEY_REQUIRED"],
  },
  "crates/app-logic/src/test_connection.rs::code": {
    reason: "the connection test takes the code from its caller (one per credential kind)",
    callers: { fn: "resolve_secret", arg: 3 },
    codes: ["SERVER_PASSWORD_REQUIRED", "SERVER_PRIVATE_KEY_REQUIRED", "SERVER_CERTIFICATE_REQUIRED", "SERVER_CERTIFICATE_KEY_REQUIRED"],
  },
  "crates/app-shell/src/commands/backup.rs::code": {
    reason: "`command_error` maps each `BackupOpError` to one code in a local `match`",
    mapping: { file: "crates/app-shell/src/commands/backup.rs", fn: "command_error" },
    codes: [
      "BACKUP_KEY_REQUIRED",
      "BACKUP_KEY_EXISTS",
      "BACKUP_PASSPHRASE_TOO_SHORT",
      "BACKUP_CODE_TYPO",
      "BACKUP_CANNOT_OPEN",
      "BACKUP_NOT_A_BACKUP",
      "BACKUP_NEWER_VERSION",
      "BACKUP_IMPORT_CHANGED",
      "BACKUP_VERIFICATION_FAILED",
      "HOST_KEYS_RESTART_REQUIRED",
      "BACKUP_FAILED",
    ],
  },
  "crates/app-shell/src/commands/master_password.rs::code": {
    reason: "`to_command_error` maps each master password failure to one `*_CODE` constant in a local `match`",
    mapping: { file: "crates/app-shell/src/commands/master_password.rs", fn: "to_command_error" },
    codes: [
      "WRONG_MASTER_PASSWORD",
      "MASTER_PASSWORD_FILE_FAILED",
      "MASTER_PASSWORD_REJECTED",
      "KEYCHAIN_HOLDS_ANOTHER_KEY",
      "MASTER_PASSWORD_MODE_MISMATCH",
      "MASTER_PASSWORD_WARNING_NOT_CONFIRMED",
    ],
  },
  "crates/app-shell/src/speech_models.rs::code": {
    reason: "`manager_error` maps each `ModelManagerError` to one code in a local `match`",
    mapping: { file: "crates/app-shell/src/speech_models.rs", fn: "manager_error" },
    codes: ["speech_model_busy", "speech_model_io"],
  },
  "crates/app-shell/src/voice_input.rs::err.key()": {
    reason: "`RecordError::key()` in the speech crate maps each variant to one code",
    mapping: { file: "crates/speech/src/recorder.rs", fn: "key" },
    codes: ["speech_no_model", "speech_no_device", "speech_permission_denied", "speech_transcription_failed", "speech_already_recording", "speech_not_recording"],
  },
};

class ParseError extends Error {}
const fail = (message) => {
  throw new ParseError(message);
};

function lineOf(text, index) {
  let line = 1;
  for (let i = 0; i < index && i < text.length; i++) if (text[i] === "\n") line++;
  return line;
}

const CODE_RE = /^[A-Z][A-Z0-9_]*$/;

/** `const X: &str = "…";` items (any visibility). @returns {ConstMap} */
export function parseStrConsts(src) {
  const consts = new ConstMap();
  for (const [k, v] of strConstItems(src)) consts.add(k, v, "<source>");
  return consts;
}

/** The same items as `parseStrConsts`, as `[name, value]` pairs (a name defined twice in a file stays twice). */
function strConstItems(src) {
  const body = stripRustComments(src);
  const re = /\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*"([^"\\]*)"\s*;/g;
  return [...body.matchAll(re)].map((m) => [m[1], m[2]]);
}

/**
 * `&str` constants by name. Two constants of one name with different values
 * (in different crates or files) cannot both be what a name resolves to, and
 * the last file read would silently win. Most such names are unrelated test
 * fixtures, so a clash only counts once the name is looked up as a code:
 * `clashes()` lists those, naming both files.
 */
class ConstMap extends Map {
  #origins = new Map(); // name -> [{ file, value }] (distinct values only)
  #looked = new Set();

  add(name, value, file) {
    const seen = this.#origins.get(name) ?? [];
    if (!seen.some((o) => o.value === value)) seen.push({ file, value });
    this.#origins.set(name, seen);
    this.set(name, value);
  }

  /**
   * The value of a constant looked up as a code (undefined if there is none).
   * Only lookups through here make a clash of that name count in `clashes()`;
   * `get`/`has` stay plain `Map` reads.
   */
  resolve(name) {
    this.#looked.add(name);
    return this.get(name);
  }

  /** @returns {{ kind: string, name: string, where: string }[]} */
  clashes() {
    const out = [];
    for (const name of this.#looked) {
      const seen = this.#origins.get(name);
      if (seen === undefined || seen.length < 2) continue;
      out.push({
        kind: `\`&str\` constants of the same name with different values (${seen.map((o) => `\`${o.value}\` in ${o.file}`).join(", ")}); rename one, the check resolves constants by name`,
        name,
        where: seen[seen.length - 1].file,
      });
    }
    return out;
  }
}

/**
 * The `&str` constants of all files in one map (constants resolve by name).
 * @param {{ file: string, src: string }[]} files
 * @returns {ConstMap}
 */
export function collectStrConsts(files) {
  const consts = new ConstMap();
  for (const { file, src } of files) for (const [k, v] of strConstItems(src)) consts.add(k, v, file);
  return consts;
}

const LITERAL_RE = /^"([^"\\]*)"$/;
const CONST_PATH_RE = /^(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Z][A-Z0-9_]*)$/;

/**
 * Resolves a Rust expression that is a string literal or a (path to a) `&str`
 * constant. @returns {string | null} the code, or null for any other expression.
 * Fails when the expression names a constant that is not a `&str` constant.
 */
function resolveCode(expr, consts, where) {
  const lit = LITERAL_RE.exec(expr);
  if (lit) return lit[1];
  const id = CONST_PATH_RE.exec(expr);
  if (!id) return null;
  const value = consts.resolve(id[1]);
  if (value === undefined) fail(`${where}: constant \`${id[1]}\` is not a \`&str\` constant of the crates`);
  return value;
}

/** Items of a Rust list body: string literals and (paths to) constants. */
function listItems(body, consts, file, baseLine) {
  const out = [];
  let offset = 0;
  for (const raw of body.split(",")) {
    const start = offset + (raw.length - raw.trimStart().length);
    offset += raw.length + 1;
    const item = raw.trim();
    if (item === "") continue;
    const where = `${file}:${baseLine + (body.slice(0, start).match(/\n/g)?.length ?? 0)}`;
    const code = resolveCode(item, consts, where);
    if (code === null) fail(`${where}: unreadable item in a code list: ${JSON.stringify(item)}`);
    out.push({ code, where });
  }
  return out;
}

/**
 * Codes of all `CODES` lists in one Rust file. Only `const … CODES: &[…] = &[ … ]`
 * is read; any other `const`/`static` item named `…CODES` (an array type, a
 * `static`) fails instead of being skipped.
 * @returns {{ code: string, where: string }[]}
 */
export function parseCodeLists(src, consts, file) {
  const body = stripRustComments(src);
  const supported = /\bconst\s+[A-Z_]*CODES\s*:\s*&[^=;]*?=\s*&\s*\[([^\]]*)\]/y;
  const out = [];
  const decl = /\b(?:const|static)\s+(?:mut\s+)?[A-Z_]*CODES\s*:/g;
  let d;
  while ((d = decl.exec(body)) !== null) {
    supported.lastIndex = d.index;
    const m = supported.exec(body);
    // A plain `&str` item named `…CODES` is not a list.
    if (m === null && !/^[^=;]*\[/.test(body.slice(d.index + d[0].length))) continue;
    if (m === null) {
      fail(`${file}:${lineOf(body, d.index)}: unsupported \`CODES\` item; write it as \`const CODES: &[&str] = &[ … ]\` so the check can read it`);
    }
    const start = m.index + m[0].indexOf("[") + 1;
    out.push(...listItems(m[1], consts, file, lineOf(body, start)));
  }
  return out;
}

/** Literal and constant codes in the uniqueness test. @returns {{ code: string, where: string }[]} */
export function parseTestCodes(src, consts, file = TEST_FILE) {
  const body = stripRustComments(src);
  const start = body.indexOf(`fn ${TEST_FN}`);
  if (start === -1) fail(`${file}: test \`${TEST_FN}\` not found`);
  const end = body.indexOf("fn assert_unique", start);
  if (end === -1) fail(`${file}: \`assert_unique\` not found after \`${TEST_FN}\``);
  const fn = body.slice(start, end);
  const out = [];
  const re = /"([A-Z][A-Z0-9_]*)"|(?:\bsuper|\b[a-z_][a-z0-9_]*)::([A-Z][A-Z0-9_]*)\b(?!\s*::)/g;
  let m;
  while ((m = re.exec(fn)) !== null) {
    const where = `${file}:${lineOf(body, start + m.index)}`;
    const code = m[1] ?? consts.resolve(m[2]) ?? null;
    if (code !== null) out.push({ code, where });
  }
  if (out.length === 0) fail(`${file}: no codes found in \`${TEST_FN}\``);
  return out;
}

/** Entries of `const KNOWN_ERROR_CODES = new Set<string>([ … ])`. @returns {{ code: string, where: string }[]} */
export function parseFrontendCodes(src, file = FRONTEND_FILE) {
  const code = stripJsComments(src);
  const m = /\bconst\s+KNOWN_ERROR_CODES\s*=\s*new\s+Set<string>\(\s*\[/.exec(code);
  if (!m) fail(`${file}: \`KNOWN_ERROR_CODES\` not found`);
  const start = m.index + m[0].length;
  const end = code.indexOf("]", start);
  if (end === -1) fail(`${file}: \`KNOWN_ERROR_CODES\` is not closed`);
  const out = [];
  const body = code.slice(start, end);
  const re = /[^,\s][^,]*/g;
  let e;
  while ((e = re.exec(body)) !== null) {
    const entry = e[0].trim();
    const lit = /^"([^"\\]*)"$/.exec(entry);
    if (!lit || !CODE_RE.test(lit[1])) fail(`${file}:${lineOf(code, start + e.index)}: entry not readable: ${JSON.stringify(entry)}`);
    out.push({ code: lit[1], where: `${file}:${lineOf(code, start + e.index)}` });
  }
  return out;
}

/**
 * @param {{
 *   rust: { code: string, where: string }[],   // all Rust codes: code lists, uniqueness test, with_code/or_code calls
 *   mentioned: Set<string>,                     // every code literal in non-test Rust files
 *   frontend: { code: string, where: string }[],
 *   frontendOnly?: Record<string, string>,
 *   rustOnly?: Record<string, string>,
 * }} input
 * @returns {{ kind: string, name: string, where: string }[]}
 */
export function findMismatches({ rust, mentioned, frontend, frontendOnly = FRONTEND_ONLY, rustOnly = RUST_ONLY }) {
  const problems = [];
  const rustBy = new Map();
  for (const r of rust) if (!rustBy.has(r.code)) rustBy.set(r.code, r);
  const frontBy = new Map();
  for (const f of frontend) {
    if (frontBy.has(f.code)) problems.push({ kind: "listed twice in KNOWN_ERROR_CODES", name: f.code, where: f.where });
    else frontBy.set(f.code, f);
  }
  for (const r of rustBy.values()) {
    if (!frontBy.has(r.code) && !(r.code in rustOnly)) {
      problems.push({
        kind: `Rust code is missing in KNOWN_ERROR_CODES (add it to ${FRONTEND_FILE} with texts in the locales, or list it in RUST_ONLY with a reason)`,
        name: r.code,
        where: r.where,
      });
    }
  }
  for (const f of frontBy.values()) {
    if (!mentioned.has(f.code) && !(f.code in frontendOnly)) {
      problems.push({
        kind: `frontend code is not named by any Rust file (remove it from ${FRONTEND_FILE}, or list it in FRONTEND_ONLY with a reason)`,
        name: f.code,
        where: f.where,
      });
    }
  }
  for (const code of Object.keys(frontendOnly)) {
    if (!frontBy.has(code)) problems.push({ kind: "stale FRONTEND_ONLY entry (not in KNOWN_ERROR_CODES)", name: code, where: SELF });
    else if (mentioned.has(code)) problems.push({ kind: "stale FRONTEND_ONLY entry (Rust names it)", name: code, where: SELF });
  }
  for (const code of Object.keys(rustOnly)) {
    if (!rustBy.has(code)) problems.push({ kind: "stale RUST_ONLY entry (no such Rust code)", name: code, where: SELF });
    else if (frontBy.has(code)) problems.push({ kind: "stale RUST_ONLY entry (the frontend knows it)", name: code, where: SELF });
  }
  return problems;
}

/**
 * Rust source without its `#[cfg(test)] mod name { … }` blocks (blanked, so
 * line numbers stay). Production code after a test-only `use` or helper still
 * counts. Blocks are located on a copy whose string contents are blanked, so
 * braces inside strings cannot confuse the bracket matching.
 * @param {string} src raw Rust source
 */
function blankTestModules(src, file) {
  const body = stripRustComments(src);
  // Raw strings lose their closing quote when blanked; with all string
  // contents gone, dropping every quote keeps matchingClose in step.
  const shape = stripRustComments(src, { blankStrings: true }).replace(/"/g, " ");
  const re = /#\[cfg\(test\)\]\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*\{/g;
  let out = "";
  let last = 0;
  let m;
  while ((m = re.exec(shape)) !== null) {
    const open = m.index + m[0].length - 1;
    const end = matchingClose(shape, open);
    if (end === -1) fail(`${file}:${lineOf(body, m.index)}: unclosed \`#[cfg(test)] mod\` block`);
    out += body.slice(last, m.index) + body.slice(m.index, end).replace(/[^\n]/g, " ");
    last = end;
    re.lastIndex = end;
  }
  return out + body.slice(last);
}

/** Splits a call's argument text at top-level commas (strings, brackets respected). */
function splitArgs(text) {
  const args = [];
  let depth = 0;
  let cur = "";
  let inStr = false;
  for (let i = 0; i < text.length; i++) {
    const c = text[i];
    if (inStr) {
      cur += c;
      if (c === "\\") cur += text[++i] ?? "";
      else if (c === '"') inStr = false;
      continue;
    }
    if (c === '"') inStr = true;
    else if ("([{".includes(c)) depth++;
    else if (")]}".includes(c)) depth--;
    else if (c === "," && depth === 0) {
      args.push(cur);
      cur = "";
      continue;
    }
    cur += c;
  }
  args.push(cur);
  return args;
}

/** Source text with every string's content blanked (same length), for bracket matching. */
function shapeOf(src) {
  return stripRustComments(src, { blankStrings: true }).replace(/"/g, " ");
}

/** `[start, end)` of the body of every `fn <name>` with a body. */
function fnBodies(src, name, file) {
  const shape = shapeOf(src);
  const re = new RegExp(`\\bfn\\s+${name}\\b[^;{]*\\{`, "g");
  const out = [];
  let m;
  while ((m = re.exec(shape)) !== null) {
    const open = m.index + m[0].length - 1;
    const end = matchingClose(shape, open);
    if (end === -1) fail(`${file}:${lineOf(shape, m.index)}: unclosed body of \`fn ${name}\``);
    out.push([open, end]);
  }
  return out;
}

/**
 * Fails on a `match` arm of a mapping function whose result is neither a string
 * literal nor a `&str` constant (e.g. `E::X => inner.code()`): such an arm
 * hands out codes this check cannot see. `shape` is the function body with
 * strings blanked, `text` the same body with its strings; `source` is the whole
 * file (comments stripped) and `offset` where the body starts in it, so reported
 * lines are file lines.
 */
function checkArms(shape, text, source, offset, fnName, consts, file) {
  const re = /=>/g;
  let m;
  while ((m = re.exec(shape)) !== null) {
    let i = m.index + 2;
    while (/\s/.test(text[i] ?? "")) i++; // `shape` has blanked strings, so skip on `text`
    let from = i;
    let to;
    if (shape[i] === "{") {
      const end = matchingClose(shape, i);
      if (end === -1) fail(`${file}: unclosed block in an arm of \`fn ${fnName}\``);
      from = i + 1;
      to = end - 1;
      re.lastIndex = end;
    } else {
      let depth = 0;
      for (to = i; to < shape.length; to++) {
        const c = shape[to];
        if ("([{".includes(c)) depth++;
        else if (")]}".includes(c)) {
          if (depth === 0) break;
          depth--;
        } else if (c === "," && depth === 0) break;
      }
      re.lastIndex = to;
    }
    const arm = text.slice(from, to).trim();
    const where = `${file}:${lineOf(source, offset + from)}`;
    if (resolveCode(arm, consts, where) === null) {
      fail(`${where}: an arm of \`fn ${fnName}\` hands out \`${arm.replace(/\s+/g, " ")}\`, which is neither a string literal nor a \`&str\` constant; the check cannot see its codes (give the mapped type its own \`CODES\` list, or return literals here)`);
    }
  }
}

/**
 * Codes a mapping function can hand out: its string literals that look like a
 * code (`SOME_CODE`, `some_code`) and the `&str` constants it names.
 * Fails when the function is missing or not unique in the file.
 * @returns {Set<string>}
 */
export function parseMappedCodes(src, fnName, consts, file) {
  const bodies = fnBodies(src, fnName, file);
  if (bodies.length !== 1) fail(`${file}: expected exactly one \`fn ${fnName}\` with a body, found ${bodies.length}`);
  const source = stripRustComments(src);
  const text = source.slice(bodies[0][0], bodies[0][1]);
  checkArms(shapeOf(src).slice(bodies[0][0], bodies[0][1]), text, source, bodies[0][0], fnName, consts, file);
  const out = new Set();
  for (const m of text.matchAll(/"([A-Za-z][A-Za-z0-9]*(?:_[A-Za-z0-9]+)+)"|\b([A-Z][A-Z0-9_]*)\b/g)) {
    if (m[1] !== undefined) out.add(m[1]);
    else {
      const value = consts.resolve(m[2]);
      if (value !== undefined) out.add(value);
    }
  }
  return out;
}

/**
 * Calls of the functions matching `nameRe` (a regex source) in `body`, with the
 * text of their arguments; `fn <name>(` definitions are skipped.
 * @returns {{ name: string, index: number, where: string, args: string[] }[]}
 */
function scanCalls(body, nameRe, file) {
  const out = [];
  const re = new RegExp(`\\b(${nameRe})\\s*\\(`, "g");
  let m;
  while ((m = re.exec(body)) !== null) {
    if (/\bfn\s+$/.test(body.slice(Math.max(0, m.index - 20), m.index))) continue;
    const where = `${file}:${lineOf(body, m.index)}`;
    const open = m.index + m[0].length - 1;
    const end = matchingClose(body, open);
    if (end === -1) fail(`${where}: unclosed \`${m[1]}(\``);
    out.push({ name: m[1], index: m.index, where, args: splitArgs(body.slice(open + 1, end - 1)).map((a) => a.trim()) });
  }
  return out;
}

/**
 * Codes passed as the second argument of `with_code(message, CODE)` and the
 * argument of `.or_code(CODE)` in non-test code. A call whose argument is
 * neither a literal nor a constant path fails unless `file::argument` is in
 * `computedSites`, whose `codes` are returned in its place. The definitions
 * (`fn with_code`, `fn or_code`) and the `with_code` call inside the body of
 * `or_code` are skipped. Listed sites that matched are added to `usedSites`.
 * @returns {{ code: string, where: string }[]}
 */
export function parseWithCodeCalls(src, consts, file, computedSites = COMPUTED_CODE_SITES, usedSites = null) {
  const body = blankTestModules(src, file);
  const out = [];
  const used = usedSites ?? new Set();
  const helperBodies = fnBodies(src, "or_code", file);
  for (const call of scanCalls(body, "with_code|or_code", file)) {
    if (helperBodies.some(([from, to]) => call.index > from && call.index < to)) continue;
    const arg = call.args[call.name === "with_code" ? 1 : 0];
    if (arg === undefined) continue;
    const code = resolveCode(arg, consts, call.where);
    if (code !== null) out.push({ code, where: call.where });
    else {
      const key = `${file}::${arg}`;
      const site = computedSites[key];
      if (!site) {
        fail(`${call.where}: \`${call.name}\` gets a computed code (\`${arg}\`); list \`${key}\` in COMPUTED_CODE_SITES with a reason and the codes it can hand out`);
      }
      used.add(key);
      for (const c of site.codes) out.push({ code: c, where: call.where });
    }
  }
  return out;
}

/**
 * Codes passed as the `arg`-th argument (0-based) of the calls of `fn <fnName>`
 * in non-test code. A call whose argument is not a literal or constant fails.
 * Fails when there is no call at all. @returns {Set<string>}
 */
export function parseCallerCodes(src, fnName, arg, consts, file) {
  const calls = scanCalls(blankTestModules(src, file), fnName, file);
  if (calls.length === 0) fail(`${file}: no call of \`${fnName}\` found`);
  const out = new Set();
  for (const call of calls) {
    const code = call.args[arg] === undefined ? null : resolveCode(call.args[arg], consts, call.where);
    if (code === null) fail(`${call.where}: argument ${arg} of \`${fnName}\` is not a string literal or \`&str\` constant`);
    out.add(code);
  }
  return out;
}

/**
 * Compares each COMPUTED_CODE_SITES `codes` list with its mapping function or
 * the code arguments of its callers.
 * @param {{ file: string, src: string }[]} files
 * @returns {{ kind: string, name: string, where: string }[]}
 */
export function checkMappings(files, consts, computedSites = COMPUTED_CODE_SITES) {
  const problems = [];
  for (const [key, site] of Object.entries(computedSites)) {
    if (!site.mapping && !site.callers) {
      if (site.codes.length > 0) {
        problems.push({ kind: `COMPUTED_CODE_SITES entry \`${key}\` has neither \`mapping\` nor \`callers\` but lists codes (nothing checks them; add one of the two, or use \`codes: []\`)`, name: site.codes.join(", "), where: SELF });
      }
      continue;
    }
    const file = site.mapping ? site.mapping.file : key.slice(0, key.indexOf("::"));
    const fn = site.mapping ? site.mapping.fn : site.callers.fn;
    const src = files.find((f) => f.file === file)?.src;
    if (src === undefined) fail(`${SELF}: COMPUTED_CODE_SITES entry \`${key}\` names the missing file \`${file}\``);
    const actual = site.mapping ? parseMappedCodes(src, fn, consts, file) : parseCallerCodes(src, fn, site.callers.arg, consts, file);
    const listed = new Set(site.codes);
    const source = site.mapping ? `\`${fn}\` hands out this code` : `a call of \`${fn}\` passes this code`;
    const gone = site.mapping ? `\`${fn}\` does not hand out` : `no call of \`${fn}\` passes`;
    for (const c of actual) {
      if (!listed.has(c)) problems.push({ kind: `${source} but the COMPUTED_CODE_SITES entry \`${key}\` does not list it`, name: c, where: file });
    }
    for (const c of listed) {
      if (!actual.has(c)) problems.push({ kind: `COMPUTED_CODE_SITES entry \`${key}\` lists a code that ${gone}`, name: c, where: SELF });
    }
  }
  return problems;
}

/** Every `"CODE"` string literal outside comments. @returns {Set<string>} */
export function parseCodeLiterals(src) {
  const out = new Set();
  const re = /"([A-Z][A-Z0-9_]*)"/g;
  const body = stripRustComments(src);
  let m;
  while ((m = re.exec(body)) !== null) out.add(m[1]);
  return out;
}

function walkRust(dir) {
  const out = [];
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    if (entry.name === "target" || entry.name === "node_modules") continue;
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) out.push(...walkRust(full));
    else if (entry.name.endsWith(".rs")) out.push(full);
  }
  return out.sort();
}

/** Reads the repo under `root` and returns all problems. */
export function checkRepo(root = REPO_ROOT) {
  const files = walkRust(path.join(root, "crates")).map((full) => ({
    file: path.relative(root, full).split(path.sep).join("/"),
    src: fs.readFileSync(full, "utf8"),
  }));
  const consts = collectStrConsts(files);
  const rust = [];
  const usedSites = new Set();
  for (const { file, src } of files) {
    rust.push(...parseCodeLists(src, consts, file));
    // Test files per the shared helper (test-files.mjs) are not production call sites.
    if (!isTestFile(file)) rust.push(...parseWithCodeCalls(src, consts, file, COMPUTED_CODE_SITES, usedSites));
  }
  const testSrc = files.find((f) => f.file === TEST_FILE)?.src ?? fail(`${TEST_FILE} not found`);
  rust.push(...parseTestCodes(testSrc, consts));
  const frontend = parseFrontendCodes(fs.readFileSync(path.join(root, FRONTEND_FILE), "utf8"));
  const mentioned = new Set();
  for (const { file, src } of files) {
    if (isTestFile(file)) continue;
    for (const c of parseCodeLiterals(src)) mentioned.add(c);
  }
  const distinct = new Set(rust.map((r) => r.code));
  const problems = [...findMismatches({ rust, mentioned, frontend }), ...checkMappings(files, consts)];
  for (const key of Object.keys(COMPUTED_CODE_SITES)) {
    if (!usedSites.has(key)) problems.push({ kind: "stale COMPUTED_CODE_SITES entry (no such `with_code`/`or_code` call)", name: key, where: SELF });
  }
  problems.push(...consts.clashes());
  return { problems, counts: { rust: distinct.size, frontend: frontend.length } };
}

function main() {
  try {
    const i = process.argv.indexOf("--root");
    const root = i === -1 ? REPO_ROOT : path.resolve(process.argv[i + 1] ?? fail("`--root` without a directory"));
    const { problems, counts } = checkRepo(root);
    if (problems.length > 0) {
      console.error(`Error codes do not match (${problems.length} problem(s)):`);
      for (const p of problems) console.error(`  - ${p.name}: ${p.kind} [${p.where}]`);
      process.exitCode = 1;
      return;
    }
    console.log(`Error codes ok: ${counts.rust} in Rust, ${counts.frontend} in the frontend.`);
  } catch (err) {
    console.error(`Error code check failed: ${err instanceof ParseError ? err.message : (err.stack ?? err)}`);
    process.exitCode = 1;
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main();
}
