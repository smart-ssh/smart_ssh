// Issue #1772: keeps the frontend's `KNOWN_ERROR_CODES` and the error codes the
// Rust side emits in sync.
//
//   Rust     — (a) every `const … CODES: &[&str] = &[ … ]` list under `crates/`
//              (the `ErrorCode` types' own lists, `STORE_ERROR_CODES`), (b) the
//              literals and `path::CONST` items of the uniqueness test
//              `test_command_error_with_code_values_are_unique` in
//              `crates/app-logic/src/error.rs`, (c) the second argument of
//              every `with_code(message, CODE)` call in non-test Rust code.
//              Constants resolve through the `const X: &str = "…";` items of
//              all crates (one map; names are expected to be unique).
//   Mentioned — every `"CODE"` string literal in the crates' non-test Rust files
//              (many codes are handed out directly by `CommandError::with_code`
//              in app-shell). Only used to detect a frontend code that no Rust
//              file names any more; it does not demand a frontend entry.
//   Frontend — the `KNOWN_ERROR_CODES` set in
//              `apps/smart-ssh-community/frontend/src/api/errorCodes.ts`.
//
// Fails when (a) a Rust code is missing in the frontend set and not in
// RUST_ONLY, (b) a frontend code is not mentioned in Rust and is not in
// FRONTEND_ONLY, (c) an allow list entry is stale. Text based, no dependencies, like `check-event-names.mjs`.
//
// Usage: `npm run check-error-codes` in the frontend (part of `npm run lint`).
// No shebang, a frontend test imports this file.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { isTestFile } from "./check-threat-model-note.mjs";
import { stripJsComments, stripRustComments } from "./check-tauri-commands.mjs";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
const REPO_ROOT = path.resolve(SCRIPT_DIR, "..");

const FRONTEND_FILE = "apps/smart-ssh-community/frontend/src/api/errorCodes.ts";
const TEST_FILE = "crates/app-logic/src/error.rs";
const TEST_FN = "test_command_error_with_code_values_are_unique";
const SELF = "scripts/check-error-codes.mjs";

/** Frontend codes that no Rust file names. Each needs a reason. */
export const FRONTEND_ONLY = {};

const OWN_HANDLING = "the frontend handles it itself and does not translate it";
const BACKEND_TEXT = "no translation; the UI shows the backend's own message";

/** Codes in a Rust code list that the frontend does not translate. Each needs a reason. */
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
  BACKUP_FILE_REQUIRED: BACKEND_TEXT,
  BACKUP_FAILED: BACKEND_TEXT,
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
  SETTINGS_STORE_UNREADABLE: BACKEND_TEXT,
  SETTINGS_STORE_FAILED: BACKEND_TEXT,
  SPEECH_MODELS_DIR_UNAVAILABLE: BACKEND_TEXT,
  "speech_model_unknown": BACKEND_TEXT,
  SSH_CONFIG_IS_BACKUP: OWN_HANDLING + " (matched in components/SshConfigImportDialog.tsx)",
  SSH_CONFIG_IMPORT_ABORTED: BACKEND_TEXT,
  SSH_CONFIG_NO_IMPORT_PREVIEW: BACKEND_TEXT,
  SSH_CONFIG_EXPORT_USER_CONFIG: BACKEND_TEXT,
  "speech_language_invalid": BACKEND_TEXT,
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

/** `pub const X: &str = "…";` items. @returns {Map<string, string>} */
export function parseStrConsts(src) {
  const body = stripRustComments(src);
  const map = new Map();
  const re = /\bconst\s+([A-Z][A-Z0-9_]*)\s*:\s*&(?:'static\s+)?str\s*=\s*"([^"\\]*)"\s*;/g;
  let m;
  while ((m = re.exec(body)) !== null) map.set(m[1], m[2]);
  return map;
}

/** Items of a Rust list body: string literals and (paths to) constants. */
function listItems(body, consts, file, baseLine, text) {
  const out = [];
  for (const raw of body.split(",")) {
    const item = raw.trim();
    if (item === "") continue;
    const line = baseLine + (text.slice(0, text.indexOf(raw)).match(/\n/g)?.length ?? 0);
    const lit = /^"([^"\\]*)"$/.exec(item);
    if (lit) {
      out.push({ code: lit[1], where: `${file}:${line}` });
      continue;
    }
    const id = /^(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Z][A-Z0-9_]*)$/.exec(item);
    if (!id) fail(`${file}:${line}: unreadable item in a code list: ${JSON.stringify(item)}`);
    const value = consts.get(id[1]);
    if (value === undefined) fail(`${file}:${line}: constant \`${id[1]}\` is not a \`&str\` constant of the crates`);
    out.push({ code: value, where: `${file}:${line}` });
  }
  return out;
}

/** Codes of all `CODES` lists in one Rust file. @returns {{ code: string, where: string }[]} */
export function parseCodeLists(src, consts, file) {
  const body = stripRustComments(src);
  const re = /\bconst\s+[A-Z_]*CODES\s*:\s*&[^=;]*?=\s*&\s*\[([^\]]*)\]/g;
  const out = [];
  let m;
  while ((m = re.exec(body)) !== null) {
    const start = m.index + m[0].indexOf("[") + 1;
    out.push(...listItems(m[1], consts, file, lineOf(body, start), m[1]));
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
    if (m[1]) out.push({ code: m[1], where });
    else if (consts.has(m[2])) out.push({ code: consts.get(m[2]), where });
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
 *   rust: { code: string, where: string }[],   // codes of the Rust code lists
 *   mentioned: Set<string>,                     // every code literal in the Rust crates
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

/** Production part of a Rust file: everything before the first `#[cfg(test)]`. */
function productionPart(src) {
  const i = src.indexOf("#[cfg(test)]");
  return i === -1 ? src : src.slice(0, i);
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

/** Codes passed as the second argument of `with_code(message, CODE)`. @returns {{ code: string, where: string }[]} */
export function parseWithCodeCalls(src, consts, file) {
  const body = stripRustComments(productionPart(src));
  const out = [];
  const re = /\bwith_code\s*\(/g;
  let m;
  while ((m = re.exec(body)) !== null) {
    let depth = 1;
    let i = re.lastIndex;
    let inStr = false;
    for (; i < body.length && depth > 0; i++) {
      const c = body[i];
      if (inStr) {
        if (c === "\\") i++;
        else if (c === '"') inStr = false;
      } else if (c === '"') inStr = true;
      else if ("([{".includes(c)) depth++;
      else if (")]}".includes(c)) depth--;
    }
    if (depth !== 0) fail(`${file}:${lineOf(body, m.index)}: unclosed \`with_code(\``);
    const arg = splitArgs(body.slice(re.lastIndex, i - 1))[1]?.trim();
    if (arg === undefined) continue;
    const where = `${file}:${lineOf(body, m.index)}`;
    const lit = /^"([^"\\]*)"$/.exec(arg);
    if (lit) {
      out.push({ code: lit[1], where });
      continue;
    }
    const id = /^(?:[A-Za-z_][A-Za-z0-9_]*::)*([A-Z][A-Z0-9_]*)$/.exec(arg);
    if (!id) continue; // the definition itself (`code: Option<…>`) or a computed value
    const value = consts.get(id[1]);
    if (value === undefined) fail(`${where}: constant \`${id[1]}\` is not a \`&str\` constant of the crates`);
    out.push({ code: value, where });
  }
  return out;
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
  const consts = new Map();
  for (const { src } of files) for (const [k, v] of parseStrConsts(src)) consts.set(k, v);
  const rust = [];
  for (const { file, src } of files) {
    rust.push(...parseCodeLists(src, consts, file));
    if (!isTestFile(file)) rust.push(...parseWithCodeCalls(src, consts, file));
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
  return { problems: findMismatches({ rust, mentioned, frontend }), counts: { rust: distinct.size, frontend: frontend.length } };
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
