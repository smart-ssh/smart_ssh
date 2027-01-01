# Smart SSH — Threat model

This document states, as plainly as we can, what the AI copilot in Smart SSH
can and cannot see, where your data lives, which network connections the app
makes, which actions always need your confirmation, and which risks remain.
Every statement links the spec, ADR or code that backs it. Specs and ADRs are
written in German; file and section references are given so you can check
each claim.

If a statement here disagrees with the code, the code is wrong or this
document is wrong — please open an issue. To report a vulnerability, do not
open an issue; follow [`SECURITY.md`](SECURITY.md).

**Scope.** The Community edition in this repository: the desktop app, its
local database, its connections to SSH servers and to the AI providers you
configure, and the optional local MCP server. Out of scope: the security of
your SSH servers themselves, of the AI provider you choose, and of the
operating system account Smart SSH runs under. Anyone who controls your OS
account (or can read process memory while the app is unlocked) is outside
what this app can defend against.

---

## 1. What the AI sees — and what it never sees

### What is sent to the AI provider

When you chat in a session, the active AI provider receives:

- **A system prompt** with the server's display name, the allow rules that
  apply to this server, and the server and group notes. Hostname, user name
  and tags of the profile are not part of the prompt.
  ([`crates/app-logic/src/system_prompt.rs`](crates/app-logic/src/system_prompt.rs),
  [`crates/app-shell/src/commands/connect/mod.rs`](crates/app-shell/src/commands/connect/mod.rs),
  [`crates/app-logic/src/compaction.rs`](crates/app-logic/src/compaction.rs))
- **The remote OS banner** (`uname -a`) read at connect time, as fenced
  untrusted content.
- **Your chat messages and the chat history** of the session (redacted before
  sending, see section 2).
- **Output of commands that ran** (stdout/stderr) and **contents of remote
  files the AI asked to read** — both redacted, then fenced as untrusted
  content.
- **Error results of actions**: the app's own description of what failed
  stays plain and names the path or command only inside the fence; any
  text from the server or transport in the error (an SFTP
  status message, sudo's error output, a connection error) is redacted and
  fenced like command output, marks the session as having read untrusted
  content and goes through the optional injection check. External MCP
  tools receive the error in the same fenced form. The error texts of
  file actions without server text (file too large, no sudo password stored)
  name no path for the AI; the app's message shows the path redacted.
- **The commands themselves** that the AI proposed or that you approved.

Structurally, a provider only accepts a `RedactedContext`
([`crates/core/src/ai/redacted_context.rs`](crates/core/src/ai/redacted_context.rs)):
it has private fields and can only be built by `RedactedContext::seal` (seals
extension content, then redacts the whole history again, as the last step
before sending; its variant `seal_with_text_boundary` runs the same steps and
only redacts a text in two parts at a given split point) or by one named exception, the risk second opinion, which
sends the command or path text as is (see above). A new request path cannot
skip redaction without failing to compile.

Content that comes from the server is treated as untrusted data, never as
instructions: it is wrapped in tagged fences with `<`, `>` and `&` escaped,
and the system prompt tells the model not to follow instructions inside them
([Spec 0039](docs/specs/0039-untrusted-content-fencing.md),
[ADR 0027](docs/adr/0027-post-ingest-policy-scope-and-injection-check-timing.md),
[ADR 0034](docs/adr/0034-redact-before-fence-marker-splitting.md),
[`crates/core/src/ai/fencing.rs`](crates/core/src/ai/fencing.rs)).
Fencing makes prompt injection harder; it does not make it impossible —
which is why the confirmation boundaries in section 5 exist.

Besides the chat itself, the app makes further AI calls inside a session you
started, only to providers you configured: history compaction, session
title, note suggestion, note shortening, and — if you enable them — a risk
second opinion and an injection check. The full list with triggers is in
[docs/netzwerkverbindungen.md](docs/netzwerkverbindungen.md). Compaction,
title, note suggestion and note shortening send redacted history; the
injection check receives redacted output (head and tail of long output, stdout and stderr each with their own share; the two streams are redacted separately, so no pattern spans the boundary, and a text that changes under the second redaction pass counts as suspected injection). The rolling conversation summary is fenced as untrusted content when it re-enters the context; the send-time re-redaction of the history also redacts an entity-decoded view (`&amp;`, `&lt;`, `&gt;`, up to three levels) of every message text, action error and question (command output, web research and extension labels are redacted as stored), read from the unredacted text and whatever other markup it holds, so a secret learned later that contains `&`, `<` or `>` is still masked in a stored summary or an entry fenced at ingest, also when a built-in rule masks only part of its escaped form; where the view shows more than the plain pass, everything either of the two masks is masked and the rest keeps its stored form. Not covered: deeper escaping, and other spellings of these characters (upper-case, numeric or hex entities). The system context is not re-redacted at send. It is built at connect and again with each user message: extension sections are redacted then, and file-backup entries the redactor would change are left out. Server and group notes are sent as written, fenced but not redacted. The **risk second opinion receives
the proposed command or path text as is**, without redaction
([`crates/app-logic/src/second_opinion.rs`](crates/app-logic/src/second_opinion.rs)).

### What the AI never sees

- **Credentials from the credential store**: SSH passwords, private keys,
  key passphrases, certificates, stored sudo passwords, AI provider API keys
  and the MCP token are never put into a prompt. The prompt is built from the
  server name, rules, notes and session content only
  ([`crates/app-logic/src/system_prompt.rs`](crates/app-logic/src/system_prompt.rs)).
- **Identity files on disk**: a key file referenced by path is read only to
  authenticate, its buffer is zeroed afterwards
  ([Spec 0076](docs/specs/0076-identity-file-auth.md),
  [`crates/app-logic/src/key_files.rs`](crates/app-logic/src/key_files.rs)).
- **A stored sudo password**: four callers use it, each only for a
  command of a form fixed in advance. The AI command path feeds it to a
  command that is exactly one simple
  `sudo` call, judged by the filter parser with POSIX rules (no chain, pipe,
  substitution, redirection or further command; not `doas`; no own `-S`,
  `-A`, `-p` or `-n`), and never when the login user is root. The elevated
  `sftp-server` start (Spec 0067) builds its command itself and feeds it in
  the forms described below; the recursive delete, chmod and chown of the
  file browser (Spec 0054, part 3) use the single-prompt form. The
  file-write sudo fallback (Spec 0020) is different: it runs
  `sudo -S cp` / `sudo -S install` and writes the password to its stdin
  before the command starts, with no prompt marker, and only after the
  user confirmed it in the dialog (Spec 0020 §4.3). It is not covered by
  the prompt-only guarantees below and has no root exception.
  The AI path's command is rewritten so that `sudo -v` first checks the credentials with a
  random prompt marker, a second random marker follows on stdout without
  any redirection, and only then the command runs with `sudo -n`;
  a command containing `$'…'` or `$"…"` quoting, or a parameter expansion beyond a plain `$name` or special parameter (`${a:-b}`, `${a[1]}`, `$[…]`; bash and dash read or evaluate these differently), is never fed the password;
  afterwards `sudo -k` drops the cached credentials, but only on a login shell that the app classes
  as POSIX (sh, bash, dash, ksh, ash, mksh, posh), where the whole form runs under `/bin/sh -c` and
  starts with `set +eu` (status quoted as `"$s"`), so rc-file state of the login shell (a read-only
  variable, `set -e`, an inherited `errexit` or `IFS`) cannot skip `sudo -k` or change the exit
  code; on a login shell recognised as fish,
  csh, tcsh or zsh the command has no `sudo -k` and the credentials stay cached until
  sudo's own timeout. On any other
  shell the password is not sent. The decision is bound to the shell kind the
  confirmation notice was made under: if the login shell is probed differently
  by the time the command runs (a reconnect), the password is not sent, and no command at all is run: with the command slot and the
  transport lock held, right before the exec request, the decided shell kind is compared with the current one, and a difference (or none decided) ends the
  command with a note instead (fail closed; the check can only stop a run). The AI command path
  binds the feed to the decision the same way (Spec 0018, section 7): the decision records whether
  a stored password was handed to the command, and the run feeds it only then, so a password loaded
  by a reconnect after the confirmation (or the automatic-run check) is not handed to a command
  that was judged without it; the binding can only withhold the password. On a recognised non-POSIX login shell
  (fish, csh, tcsh, zsh), only a call with none of the characters such a
  shell may read as syntax or expand after `sudo` (`& | ; \ # ( ) $ < > ! ^ %
  = ~`, a backtick, a line break), even inside quotes, gets the password.
  fish is recognised only from an empty shell name plus a version number reported by the server,
  never from a shell that names itself. The transport writes the password once, only if the prompt
  marker is the whole last line of stderr (a shell echoing or tracing the command line prints it
  after other text on the same line, after `-p `, a space or a quote, never at a line start, so that
  never counts, however it chunks its writes) before anything on stdout, and closes stdin right
  after it; after the first stdout byte nothing is written in that run. So within a run the
  password reaches only sudo's own prompt, never the started program or
  another part of the command line. The second marker is removed from the
  output before it is logged or given to the AI. Residual: these guarantees
  hold per run, and the account on the server is trusted. Its shell startup
  files, search path and running processes are part of the account; a
  command confirmed earlier can change them so that a later run gives the
  password away, which is why every command that gets it needs
  confirmation. Hosts whose PAM module asks with its own prompt, that print
  to stdout before the prompt, or whose sudo does not keep the credentials
  between the two calls do not get the password and the command fails. The
  interactive terminal never gets the password. The two file-browser callers (the elevated `sftp-server` start and the
  recursive command) are not chat commands and are bound to the elevated
  channel's target user. The file-write fallback belongs to the AI's and MCP's
  file-write action and runs as sudo's default target user on the session's
  own connection. The
  command text that reaches the result, log and AI context contains the
  rewritten form but not the password. The session's redactor additionally
  knows the password as an extra pattern, so if the server echoes it, it is
  masked. The privileged backup copy of the sudo write fallback runs as
  `sudo -S sh -c 'ulimit -f <blocks> && cp -p "$1" "$2"; exit $?' sh '<path>' '<copy>'`
  with the limit derived from the file's reported size (paths single-quoted,
  password on stdin only), so a file that grows or is endless cannot fill the
  server disk; a hit limit aborts the write and removes the partial copy
  (the copy is then linked to the backup name with `sudo -S ln -n`, without `-f`
  and without `-T`; an SFTP `lstat` must show the name free before and, after,
  a regular file matching the copy in size, mode, owner, group and mtime; a
  missing size, type, owner, group or mtime fails the check, and then the write
  aborts and the copy and any link left inside a directory are removed on a
  best-effort basis; since `ln` runs without `-T`, it can create the link as an
  entry inside a directory at the backup name if that directory appears after
  the free-name check, or if the check cannot see it)
  ([`crates/app-logic/src/orchestration/remote_files.rs`](crates/app-logic/src/orchestration/remote_files.rs),
  [`crates/app-logic/src/orchestration/action_exec.rs`](crates/app-logic/src/orchestration/action_exec.rs),
  [`crates/app-logic/src/server_redaction.rs`](crates/app-logic/src/server_redaction.rs)).
  The elevated file browser ([Spec 0067](docs/specs/0067-sftp-elevated-and-toasts.md))
  uses it too, but only when `sudo -n -l` says a password is required: the
  channel runs `sudo -S -k -p '<random marker>' …`, and the password is
  written once, and only when the marker is the whole last line of stderr. If the marker does not
  arrive as the whole last line of stderr in time, the channel is closed with nothing written, so
  the password cannot reach `sftp-server`. The password is not in the command,
  log, audit line or any error; the audit line records only `sudo_auth` and
  `server_logging`. The elevated `sftp-server` runs with the fixed arguments
  `-l INFO -f AUTHPRIV` (the suggested sudoers rule allows exactly these, or
  none for older rules), so the server's own auth log records every file
  request; the arguments are a constant, never user input.
  Before the elevated channel opens, a read-only check (never run with sudo)
  verifies that `sftp-server`, its parent directories and every symlink on its
  path are owned by root and not writable by group or others; a failed or
  unreadable check counts as unsafe. With an unsafe path, whoever can replace
  the binary becomes root when the mode starts, so neither sudo path (a rule
  that already allows the command, or the stored sudo password) starts the
  channel on its own: after the read-only `sudo -n -l` checks, the call returns
  "confirmation needed" with the unsafe path, no `sudo` start command is sent
  and the stored password is not used. Only an explicit "Start anyway" repeats
  the call, and the consent is that very path started with that very sudo
  authentication (passwordless or stored password) for that very kind of
  result (the check failed or was unreadable vs. it found an unsafe entry; a
  consent for one never covers the other, though both can name the same
  path): the checks run again, and the channel starts only if they report the
  same path, authentication and kind (or a safe result); any other unsafe
  path (a reported path that fails validation counts as an unsafe entry and is bound in escaped form), a switch between passwordless and password start (e.g. the sudo rule
  changed in between), another kind, or a consent missing one of the three
  parts, asks again before the stored password is sent. When elevated
  operations are still running, these read-only checks and the consent question
  come before the question about stopping them, so cancelling the unsafe
  question stops nothing. The consent is not stored anywhere and a
  pending dialog is dropped on a connection or mode change. Without a usable
  sudo rule or stored password an unsafe path still refuses with no sudoers
  line, and a started unsafe channel keeps its warning in the file browser.
  Elevated rights end on their own as well: a per-channel idle timer
  (default 15 minutes, `elevatedIdleTimeoutMinutes` ∈ 5/15/30/60/0 = never,
  a security setting only changeable through its own validated command)
  revokes the channel exactly like the manual switch-off. An invalid or
  missing stored value falls back to 15 minutes, never to "never"; a running
  elevated operation postpones the switch-off. The webview is told by an
  event and shows a toast; the audit line records `reason = "inactivity"`.
  A per-server switch (`elevation_allowed`, default on, issue #1194) can
  forbid the mode altogether: enabling is refused before any probe or sudo
  call, an unreadable profile counts as forbidden, and turning the switch off
  revokes a running channel at once. It only restricts; it never lifts a check.
  Commands the app itself builds and runs over the exec channel either
  contain only values from a fixed safe character set (the sudo check, the
  start of `sftp-server`) or run under `/bin/sh -c`. The probes of the elevated file
  browser quote every value so that sh, bash, zsh, csh/tcsh and fish read it
  the same way. The sudo write fallback passes its file paths as octal digits
  after a fixed script, which `/bin/sh` decodes into positional arguments, so
  no path text reaches the login shell at all (newlines and `!` stay data
  for csh/tcsh/fish) and a path starting with `-` follows `--`. Only a path
  with a NUL byte is refused before the fallback runs
  ([Spec 0020](docs/specs/0020-sftp-file-transfer.md), §4.3).

- **Connect-time capability probes (issue #1666).** Without an SFTP
  subsystem the connect and the reconnect start a non-elevated `sftp-server`
  over exec (never an AI file action: its lazy open uses the subsystem only); exec and
  shell are probed at connect (the shell only when the server offers neither
  exec nor SFTP and the profile is not "File transfer only"; never on a
  reconnect) with fixed, harmless text (no user or AI
  input, 10 s limit). Nothing is written to a probed shell channel, which is
  dropped at once. The shell check opens a real shell (and PTY) on the
  server, so the server's `ForceCommand` and login hooks (e.g. `sshrc`,
  `/etc/profile`, `.bash_profile`) run in that case, as for any login;
  only the server's own configuration decides what they do, the app sends
  nothing into them.

### What the AI can still see

"Never sees credentials from the credential store" does **not** mean "never
sees a secret". The AI sees whatever the server prints and whatever you type
into the chat, minus what the redactor recognises (section 2). Examples:

- a secret in a configuration file the AI reads, if its format is not one the
  redactor knows;
- a password you paste into a chat message;
- a secret you wrote into a server or group note (notes in the system prompt are
  sent as written, fenced but not redacted, because you authored them).

A changed note reaches the model as a history entry (Spec 0064 Part 8, ADR 0185):
the text of the note update you confirmed, or the current effective notes after
a change made elsewhere. Unlike the notes in the system prompt, both are redacted
before they are fenced; both set the untrusted-content flag. A note changed before
the provider first answered in a session or chat goes into the system prompt
instead, as written, and note entries already in the history are then sent without
their note text. These entries are
part of the chat, so the redacted, fenced note text is also stored in the
encrypted chat history like other action results; only an entry inserted in front of the
last user text (retry, or the follow-up for a message not yet sent) is kept in memory. When a chat is resumed, the note text of
stored entries is left out of the requests to the provider, so that an older note cannot
override the current one.

---

## 2. Redaction — and its limits

Before content leaves the app towards an AI provider, it passes through the
output redactor
([`crates/core/src/ai/redactor.rs`](crates/core/src/ai/redactor.rs)).
Redaction also runs before note suggestions are stored and before an activity event reaches an observer (the core keeps no activity record of its own, [ADR 0161](docs/adr/0161-no-activity-record-in-the-core.md)); MCP-driven actions reach observers with source `mcp-agent` and the same redaction; the MCP client name from the handshake is only a label in the session-start event, shortened to 64 characters, and is never used as an instruction or put into a prompt,
and before server notes are returned to an MCP client
([ADR 0103](docs/adr/0103-mcp-server-notes-redact-and-fence.md)).

### What is redacted

The redactor recognises a **finite list of known secret formats**:

- private key blocks (`-----BEGIN … PRIVATE KEY-----`);
- `password=`, `token=`, `api_key=`-style assignments, also for longer key
  names (`SECRET_KEY=`, `db_password=`, `"apiKey":`) and with the whole
  value of a multi-word passphrase or YAML block scalar
  ([Spec 0095](docs/specs/0095-redactor-command-line-passwords-and-tokens.md));
- well-known token formats: AWS, GitHub, GitLab, Slack, Stripe, Google, npm,
  Anthropic, OpenAI, OpenRouter, Hugging Face, Twilio, SendGrid, JWTs,
  Azure `AccountKey=`;
- `Authorization: Bearer/Basic` and `x-api-key` headers;
- credentials in URLs and database connection strings, including `@` inside
  the password and credentials as query parameters
  ([Spec 0078](docs/specs/0078-redactor-at-in-url-password.md),
  [ADR 0069](docs/adr/0069-redactor-at-in-url-credentials-decisions.md));
- password hashes (crypt/shadow formats, Argon2, phpass);
- the formats of common secret files: `.netrc` entries (any field order,
  quoted values, also a single entry line), `.pgpass` lines, Docker `auth`
  values, kubeconfig `client-key-data`;
- passwords on common command lines: `mysql -p…`, `sshpass -p`, `curl -u`,
  `htpasswd -b`, `redis-cli -a`, `smbclient -U`, `openssl -pass`
  ([Spec 0095](docs/specs/0095-redactor-command-line-passwords-and-tokens.md),
  [ADR 0087](docs/adr/0087-command-line-password-redaction-boundaries.md));
- the stored sudo password of the current server, if one exists.

Limits that stay for key names: a name without a credential keyword and
without a secret stem in front of `key` (`credential_blob`) is not masked; for
names that only the newer rules know (a keyword with a suffix, `…_KEY` stems)
only a value on the line of the key is masked; in the live view a block scalar
longer than the hold limit ends the live display of that stream
([Spec 0095](docs/specs/0095-redactor-command-line-passwords-and-tokens.md) §5).

New patterns were added in
[Spec 0068](docs/specs/0068-security-hardening-prelaunch.md),
[Spec 0078](docs/specs/0078-redactor-at-in-url-password.md) and
[Spec 0095](docs/specs/0095-redactor-command-line-passwords-and-tokens.md).

### When the secrets to mask cannot be fully loaded

If the profile store fails while the app determines which extension secrets
apply to a server (server or group lookup), or the stored sudo password
cannot be read, or a secret cannot be compiled into a pattern, the session
keeps masking what it already knew (a rebuild extends the set instead of
replacing it), masks at least the server-level secrets, and shows one chat
notice `REDACTION_INCOMPLETE`. The sessionless note summary uses the same
lookup and shows the same notice once (via the note-shrink failure toast). If
the profile store fails while the server
tags are read for rule evaluation, the rules run on the tags from connect
time and an action that would run automatically asks for confirmation
(`FILTER_SERVER_TAGS_UNAVAILABLE`) — never the other way. The same holds when
the session's server row is gone (the server was deleted during the session and
took its server-scoped rules with it); only the local pseudo-server has no row
by design. The same check runs twice more before an automatic run: after a waiting
second opinion, and right before sending, with the command slot and transport
lock (or the SFTP lock for a file read) held, after the last wait: a server
that was deleted or whose tags changed in the meantime sends nothing and turns
the run into a confirmation (it only escalates)
([`crates/app-logic/src/session_extension.rs`](crates/app-logic/src/session_extension.rs),
[`crates/app-logic/src/orchestration/escalation.rs`](crates/app-logic/src/orchestration/escalation.rs)).

A registered session extension can also refuse a connection before any
transport, host-key prompt or credential read (`SessionExtension::check_connect`).
The same check runs before the reconnect of an existing session (manual and
automatic), so a refusal cannot be bypassed by connecting first and
reconnecting later; a refused automatic attempt is not retried.
It only restricts: it runs outside the filter engine, cannot change a filter,
risk or confirmation result, and fails closed (an unresolved or incomplete
server scope refuses the connect or reconnect). Without an extension nothing changes.

### The explicit limit

> **We redact known secret formats. Unusual formats can slip through. Do not
> connect production servers with unusual secret layouts to external AI
> providers.**

Concretely, the following can reach the AI provider in plaintext:

- proprietary or in-house token formats the redactor has no pattern for;
- connection strings or config lines that carry a secret without a
  recognisable key such as `password=`;
- unusual hash layouts;
- an ad-hoc password that appears on its own, without a recognisable
  context.

A generic "high-entropy string" fallback was considered and **rejected**
([Spec 0068](docs/specs/0068-security-hardening-prelaunch.md);
see the comments in
[`crates/core/src/ai/redactor.rs`](crates/core/src/ai/redactor.rs)): it
would mask commit hashes, checksums, IDs and similar values the copilot
needs to do its job, while still not reliably catching short or low-entropy
secrets. Known edge cases of individual patterns are documented, e.g.
values that stop at `,`, `;` or `"`
([Spec 0078](docs/specs/0078-redactor-at-in-url-password.md)), one URL
shape where a password prefix stays visible
([ADR 0069](docs/adr/0069-redactor-at-in-url-credentials-decisions.md), §6),
and chains of three or more command-line secrets in one line
([ADR 0087](docs/adr/0087-command-line-password-redaction-boundaries.md)).

If you need the AI on such a server, use a **local** OpenAI-compatible
provider (e.g. Ollama on `127.0.0.1`): then nothing leaves your machine
([docs/netzwerkverbindungen.md](docs/netzwerkverbindungen.md)).

### What is deliberately not redacted

- **Commands** are shown, stored and sent as they are, so you always see
  exactly what runs. A secret the AI writes into a proposed command is
  visible to you in the confirmation dialog.
- **Filter decisions** in activity events contain only text generated by the
  filter engine. The free-text reason of the AI second opinion is never
  stored for that reason
  ([ADR 0084](docs/adr/0084-red-risk-requires-confirm.md), §3). When an
  answer of the second opinion or the injection check names several verdict
  fields with different values, the highest one wins; the parser can only
  raise the verdict ([Spec 0074](docs/specs/0074-verdict-parser-escalation-wins.md), A6).
- **File reads and writes by the AI** appear in activity events as path, size, SHA-256
  and (for writes) backup path only — never the file content or a diff. Paths
  are redacted like command text. A SHA-256 of very short or low-entropy
  content (a PIN file, a single-token line) can be recovered by brute force,
  so the hash is not a secrecy boundary: the protection is the extension
  that stores the event, not the hash
  ([ADR 0161](docs/adr/0161-no-activity-record-in-the-core.md)).
- **Your own chat messages** are stored as you typed them (inside the
  encrypted database, section 3) and redacted only when they are sent.

---

## 3. Where data lives, and what is encrypted

The exact paths per platform are listed in
[docs/datenpfade.md](docs/datenpfade.md); the running app shows them under
**Settings → Diagnostics → Data paths**. A second instance can be pointed at its own
directory with `--data-dir`, `SMART_SSH_DATA_DIR` or a pointer file next to the
app (Spec 0115); then every file of that instance lives there, and an unusable
directory stops the start instead of falling back to the default one. The
pointer file only names a path and holds no secret, but whoever can replace it
could point the instance at a directory they control. An override therefore only
takes effect when other local users cannot modify the files: the pointer file
must be owned by the current user or root and not group- or world-writable (not
a symbolic link or other non-regular file; on Windows the pointer file is opened without following reparse points, a reparse point is refused, and its owner and ACL are read from the opened handle, so it cannot be swapped after the check; the data directory is opened (links followed) with backup semantics and its owner and ACL are read from that opened handle, so the object judged is the object opened, but the app later uses the directory by path, so this narrows and does not eliminate the window between check and use; both must be owned by
the current user, Administrators, SYSTEM or TrustedInstaller, and the ACL must
grant no write rights to Everyone, Authenticated Users, BUILTIN\\Users, Guests,
Anonymous or INTERACTIVE, including conditional and object ACEs), and an existing data
directory (any override source) must be owned by the current user and not
world-writable (Windows: see above; group-writable is accepted with a
logged warning). On Linux and macOS the resolved chain of parent directories of the pointer file and of the data directory is checked up to the root as well: every directory holding a symbolic link on the way is checked too, a followed link must be owned by the current user or root, and the app uses the resolved path (no links, no `..`) afterwards; an ancestor not owned by the current user or root, or writable by group or others without the sticky bit, is refused (another user could rename it and substitute their own content), except a root-owned one writable only by the platform administrator group (ADR 0170); on Windows the chain is checked the same way (reparse points resolved, the folder holding one checked too, the resolved path used afterwards): every folder must be owned by the current user, Administrators, SYSTEM or TrustedInstaller and must not give Everyone, Authenticated Users, BUILTIN\Users, Guests, Anonymous or INTERACTIVE a delete, change-permissions, take-ownership or generic write right (creating entries, as Users may on `C:\`, and inherit-only entries do not count); an access entry of an unknown type, or one granting those rights to any named principal other than the current user, Administrators, SYSTEM or TrustedInstaller, is a refusal, as are reserved device names, NTFS stream names, drive-relative link targets and `subst`/network drives in the path, and a write-attributes grant to a broad principal on the data directory itself; the existing part of the chain of a missing data directory is checked before the app creates anything; an unreadable ACL is a refusal (ADR 0170). On Linux the access ACL (`system.posix_acl_access`) of the pointer file, the data directory and the checked ancestors other than sticky ones is read as well, and any named user or group entry with effective write permission is refused (an unreadable ACL is refused too); where the filesystem has no POSIX ACLs (`ENOTSUP`, e.g. NFS) the NFSv4 ACL (`system.nfs4_acl`) is read instead and an ALLOW entry granting write, append, delete-child, delete, write-ACL or write-owner to any principal other than `OWNER@` is refused (an unreadable or unparsable value is refused too); the data directory's default ACL (`system.posix_acl_default`, inherited by files created inside it) is judged by the POSIX rule for named entries and, because its base entries replace the umask for everything created inside, also for those (an `other::` entry with write is refused, a `group::` entry with write that the mask does not cut back counts as group-writable); ACL entries on content already inside the directory are not judged (`setfacl -R -b <dir>` removes them), while default ACLs of ancestors and of the pointer file are not read (nothing is inherited from them into the app's data); on macOS extended ACLs are not evaluated, so only owner and mode bits count there. A directory the app creates is owner-only (`0700`) on Linux and macOS (missing parents too, each created with mode `0700` and only after the existing part of the chain passed the ancestor check, so the umask cannot leave group-writable folders that the app would then refuse), is created on Windows in one step with a protected DACL that grants full control to the current user only (so no other user can plant an entry while it still carries its parent's ACL), and is then checked like an existing one. Otherwise
the start stops with the data directory error dialog. An instance with such an override keeps its keychain entries under its own service `Smart SSH (<id>)` (id = first 12 hex characters of the SHA-256 of the canonical data-directory path, Spec 0101 A25), so it cannot read, replace or delete the secrets of the default instance.

| Data | Location | Protection |
|---|---|---|
| Server profiles, groups, notes, rules, chat sessions, AI provider settings | Database `smart-ssh.db` | Whole file encrypted with SQLCipher |
| Secrets: SSH passwords, private keys, passphrases, certificates, sudo passwords, AI API keys, MCP token | Database `smart-ssh.db`, table `secrets` | Whole file encrypted with SQLCipher |
| Database key (root key) | OS keychain (macOS Keychain, Windows Credential Manager, Linux Secret Service) — **or**, if you set a master password, a key file `smart-ssh.db.master-key` next to the database | Keychain: protected by the OS. Key file: root key wrapped with ChaCha20-Poly1305 under a key derived from your master password with Argon2id |
| Known host keys | Database `smart-ssh.db`, table `known_host_keys` | Whole file encrypted with SQLCipher (a former `host_keys.json` is moved in once and removed) |
| Security settings (always confirm red-risk commands, risk second opinion, MCP on/off, shared servers and confirmation timeout, elevated idle timeout, tags of the local pseudo-server, program per file type for "Open locally") | Database `smart-ssh.db`, table `security_settings` | Whole file encrypted with SQLCipher; a value of these keys left in `settings.json` is ignored and removed; the encrypted backup carries them (without the MCP token and without the program per file type, which is a path on this device: an import leaves it as it is and refuses a file that carries it) as an optional, strictly validated section; an import replaces them wholesale (entries of the shared-servers list without a server are dropped at every start, when the settings move adopts a list, after every import, and before an import without a settings section or a change set that adds servers; a change set also drops the ids it deletes; so a server restored under the same id is never shared without a new decision), so it first lists every changed setting (weakening ones marked; a local shared-servers entry without a server does not count as already shared) and always asks for confirmation when one changes or the local settings cannot be read to compare, even into empty local data; when the local section cannot be read, every key the import changes or removes is listed as possibly weaker; a second opinion that stays on without a usable provider (none selected, or an id with no provider in the file) is marked weaker; the provider name in the confirmation comes from the file and is untrusted (control, invisible, quotation and combining characters removed, capped, shown as labelled data in its own element); the import transaction refuses when the local data differs from what the safety backup holds, so settings and data saved while the backup is written are never replaced unsaved (the host keys are replaced inside the same transaction; a store that cannot show its keys counts as changed, so the import is refused, and starting an import is refused while the host-key store needs a restart, see #2036) ([Spec 0109](docs/specs/0109-verschluesseltes-backup.md), I3a) |
| Other app settings (language, layout, …) | `settings.json` | Plaintext, no secrets and nothing that changes a confirmation; the MCP token is not stored here, only a marker bound to it that cannot be made without a key from the encrypted store |
| Logs | Log directory | Plaintext; no content at the default level (see below) |
| Edit copies of remote files you open in a local editor | User cache directory, one folder per data directory and session | Plaintext; owner-only permissions on Unix; removed when editing ends, the session disconnects, and at startup |
| Exports you save (e.g. diagnostics) | Wherever you save them | Plaintext, as you chose |

**Duplicating a server** (`duplicate_server`) reads every stored secret of
the source server and writes it under the new server's own entries, inside the
backend; the values are never returned, logged or formatted, and the command
returns only the server profile. It also copies the source's server-scoped
filter rules as new rules for the copy (it only adds rules; the filter engine
is unchanged). If a step fails, the copy's server row, secrets and rules are
removed again and the source is untouched. It opens no network connection and
trusts the same caller as `create_server`.

Backing documents:

- **Database encryption**: the whole database file is encrypted with
  SQLCipher, keyed with HKDF-SHA256 of a random 32-byte root key. No file
  outside the database holds host names, user names, header values, secrets
  or the MCP token in plaintext
  ([Spec 0101](docs/specs/0101-database-encryption.md),
  [ADR 0093](docs/adr/0093-database-encryption-startup-decisions.md),
  [ADR 0095](docs/adr/0095-master-password-wrapping-decisions.md),
  [`crates/persistence-sqlite/src/encryption.rs`](crates/persistence-sqlite/src/encryption.rs)).
- **Secrets in the database**: credentials live in the encrypted database,
  the OS keychain holds only the root key
  ([Spec 0096](docs/specs/0096-db-secrets-at-rest.md),
  [ADR 0088](docs/adr/0088-db-secrets-at-rest-decisions.md),
  [ADR 0094](docs/adr/0094-mcp-token-in-the-database.md)).
- **Chat content**: stored in the encrypted database. The earlier
  additional per-field encryption was removed in favour of whole-file
  encryption
  ([Spec 0036](docs/specs/0036-chat-content-encryption.md),
  [ADR 0112](docs/adr/0112-rueckbau-feldweise-verschluesselung.md)).
- **Linux without a Secret Service**: the app cannot use the keychain, so it
  asks you to set up a master password instead
  ([Spec 0101](docs/specs/0101-database-encryption.md)).
- **Logs**: at the default level (`info`), log lines carry no content — no
  commands, output, chat text or secrets. Content is logged only at `debug`,
  which is off unless you enable it explicitly, and is redacted there too
  ([Spec 0094](docs/specs/0094-no-content-in-default-logs.md),
  [ADR 0086](docs/adr/0086-content-only-on-debug-in-logs.md)).
- **Edit copies**: [ADR 0114](docs/adr/0114-editier-kopien-je-datenverzeichnis.md).
- **Host keys**: [ADR 0012](docs/adr/0012-file-host-key-store-and-event-extensions.md).

What encryption at rest protects against: someone who gets a copy of the
data directory (backup, stolen disk) without access to your unlocked OS
account or your master password. It does not protect against malware
running as your user while the app is unlocked, nor against someone who can
write to the data directory (the ownership check on the directory is a
separate safeguard). Two start-up rules limit what a replaced file can do:
a plaintext database found where the encrypted one is expected is converted
and used only after the user confirms it in a start-up dialog, and an MCP
token found in `settings.json` is adopted only in the start in which that
conversion was confirmed (otherwise it is removed unused and a new one is
generated).

On Android the app data is excluded from system cloud backup and
device-to-device transfer; the encrypted backup export is the way to move data.

### Activity events and who receives them

**What the core stores.** Nothing: since issue #1506 the core keeps no
activity record. Earlier versions held a ledger and recorded sessions in the
database; migration 0030 drops them, so old command output no longer stays on
disk.

**Who receives events.** Extensions of an edition that register an observer.
An observer is trusted code inside the process (see section 5); it is not a
sandbox. What it stores, and for how long, is its own responsibility.

**Residual redaction risk.** An event holds what the redactor knew when it was
built. A secret that became known later cannot be removed from what an observer
already stored, and events marked "redaction incomplete" were built while a
secret lookup had failed. The generic patterns are heuristics (see the explicit
limit in section 2).

**Rule for anything that leaves the device.** Text that goes to a third party
(export, sync, upload, an AI provider) must be redacted again with
`redact_for_server`, which uses the server's current redactor including the
secrets session extensions contribute. For a deleted server only the generic
patterns apply, and the result says so ("generic only"); callers must treat
such text as less protected. A failed secret lookup is reported as "incomplete"
instead of being hidden.

**Activity observers.** An edition can register observers that receive each
event of a session as it happens (commands, decisions, AI messages, file reads
and writes, failed file writes, connection changes, session start and end,
and a content-free "user was active" tick at most once a minute per session).
Terminal input is never read for this: a keystroke only sets a flag, nothing of
what is typed is stored, counted or put into an event; connection events carry
no error text. The core builds these events from redacted
content; file events carry path, size and hashes, never content. Delivery runs on its own worker behind a bounded queue
and never blocks a command: a slow observer makes events drop (counted), a
panicking observer is caught. With no observer registered no event is built.
What an observer does with an event is outside the core; it is trusted code
inside the process, and the rule for anything that leaves the device above
applies to it.

---

## 4. Network connections

Smart SSH makes no network connection you did not trigger: no telemetry, no
update check, no license check, no fonts or scripts loaded from the
internet. The complete list — SSH, every AI provider call, the local Ollama
probe and the local MCP listener — with destination, trigger and whether
the connection leaves your machine is in
[docs/netzwerkverbindungen.md](docs/netzwerkverbindungen.md) (issue #14).

In short:

- **SSH** goes to the servers (and jump hosts) in your profiles, when you
  connect or test a connection. The app never requests X11, agent or port
  forwarding and refuses every channel a server opens on its own, so a
  server cannot make it hold channels or reach local services.
- **AI calls** go only to the base URL of providers you configured. With a
  local provider they stay on your machine.
- **Model discovery** in the provider form goes to the base URL entered
  there, triggered by leaving the API key or base URL field with a key
  entered, or by the click on "Modelle laden" (Load models).
- **The Ollama probe** goes to `127.0.0.1:11434` only, once when the AI
  settings open and no Ollama provider exists.
- **The MCP server** is off by default; when enabled, it listens on
  `127.0.0.1` only and requires a bearer token
  ([Spec 0028](docs/specs/0028-mcp-server-integration.md)). It needs no active
  AI provider: a session without AI runs actions through the same filter
  engine, risk classification, confirmation, second opinion, injection
  check, redaction and fencing. "Without AI" means without a chat provider:
  the second opinion and the injection check, when switched on, still use
  the provider configured for the second opinion and send it what they check.
  The token is held
  as a secret type and compared in constant time; input types that carry
  secrets have a redacting `Debug`, so they cannot leak through a `?value`
  log field. An edition may register MCP extensions (extra tools, a handle for
  approved commands): they run in the app process, never execute anything on
  a server, never skip the confirmation, and only receive redacted content
  (live output, final result) and the normalized client name. A client that
  announces MCP tasks may get a `propose_command` answered with a task by
  such an extension; the confirmation still decides, nothing runs without
  approval. The client name is self-declared (`clientInfo.name`, all clients
  share one token), so it separates but does not authorise: the core hands the
  client its own random task id (UUID v4, never the extension's id), and
  `tasks/get` / `tasks/cancel` reach a task only with that unguessable id
  and the same client name (other ids give not-found). The client name and
  server id a client supplies are logged only normalised (at most 64
  characters) or after they parsed; the MCP protocol library, which
  logs client-supplied strings itself (also in its `warn` events), is switched
  off in the default log filter. If the port cannot be bound
  (another program holds it), the app renews the token at once, renews it again before the next successful
  start accepts a connection, shows the token only while the server runs,
  and does not start without a renewed token. A token counts as safe only
  while a marker bound to it is in `settings.json`: an HMAC of the token
  under a random key that lives only in the encrypted store, compared in
  constant time. A successful start writes it; every bind attempt first
  replaces the key and removes the marker, and the server stays off when
  either fails. A missing, forged, replayed or foreign marker, e.g. after
  the file was lost or restored, renews the token. A failed bind warns in the
  settings and, at app start, in the activity center: a program on that port
  could capture the token clients send
  ([Spec 0028, §8a](docs/specs/0028-mcp-server-integration.md)). Restoring the
  whole data directory (database and settings together) brings back the old
  key, marker and token as one consistent set; the marker does not detect
  that. The marker is a partial fix, see the accepted risks.

This is enforced by tests: the webview's Content Security Policy allows only
`connect-src 'self' ipc:`, and only an allowlisted crate may depend on an
HTTP client
([`apps/smart-ssh-community/tests/network_boundary.rs`](apps/smart-ssh-community/tests/network_boundary.rs)).

**Host keys.** Unknown host keys are never accepted silently: the
connection pauses and shows the fingerprint until you confirm it. A changed
host key is a hard stop with a strong warning; for a host with stored keys,
a key of another type counts as changed, never as unknown, and the warning
names the stored keys. If the stored keys cannot be reloaded after a backup
import, every host is refused (never shown as unknown) and exports, safety
backups and the start of an import (preview, also into empty data) are refused,
until the app restarts. Algorithms of stored keys are
offered first ([Spec 0005](docs/specs/0005-ssh-module.md),
[Spec 0100](docs/specs/0100-host-key-dialog-keyboard.md)).

---

## 5. Trust boundaries that require your confirmation

### Who is trusted inside the app

The webview that renders Smart SSH's own user interface is part of the
trusted base. Code running in it acts with your authority: it can type into
terminals, answer pending confirmations, regenerate the MCP token and change
settings, including safety settings such as "Always confirm on red risk".
This is by design: the interface is your hand. Two facts make it so. The
app's own Tauri commands are not restricted per command; the main window's
capability file grants no per-command limits and also allows reading the
key-value store that holds `settings.json`
([`capabilities/default.json`](apps/smart-ssh-community/capabilities/default.json)).
The capability grants read access to that store only: the webview can read
`settings.json` but not write it. Every settings change goes through a backend
command. Security settings (red-risk confirmation, the AI risk second opinion,
the MCP settings) have their own commands
([`risk_second_opinion.rs`](crates/app-shell/src/risk_second_opinion.rs)); plain
UI preferences go through one command that accepts only registered keys and
value shapes and never a security key
([`ui_preferences.rs`](crates/app-shell/src/ui_preferences.rs)).

An embedding application can register AI provider kinds (`app_shell::Wiring`,
[`ai_provider_kind.rs`](crates/app-logic/src/ai_provider_kind.rs)). A kind is
code of that application and is trusted like the rest of it, but it only builds
an AI provider: the provider gets the same redacted context as every other one,
can only propose actions, and everything it proposes goes through the filter
engine and the confirmation flow. A kind's settings are stored as plain JSON in
the database, are included in backups and are shown in the interface, so a
secret must go through the credential instead. Extension configs cannot carry a
base URL, attestation URL or extra headers. The Community Edition registers no
kind.

The confirmation boundaries below protect you against the AI and against
external tools, not against code running in the webview.

What keeps foreign code out of the webview:

- **Content Security Policy.** `default-src 'self'; script-src 'self'`: only
  scripts bundled with the app run; no inline or remote scripts
  ([`tauri.conf.json`](apps/smart-ssh-community/tauri.conf.json)). A test
  fails if any directive or source in the policy changes
  ([`network_boundary.rs`](apps/smart-ssh-community/tests/network_boundary.rs)).
- **No remote content.** No scripts, fonts or other resources are loaded from
  the internet, and `connect-src` allows only the app itself and the Tauri
  IPC (section 4,
  [docs/netzwerkverbindungen.md](docs/netzwerkverbindungen.md)).
- **Server and AI content is not inserted as HTML.** At the time of writing
  the frontend sources contain no `dangerouslySetInnerHTML`, `innerHTML`,
  `outerHTML` or `insertAdjacentHTML` outside tests
  ([`frontend/src`](apps/smart-ssh-community/frontend/src)); the one place
  that renders longer external text, the third-party licenses dialog, shows
  it in a plain-text element
  ([`ThirdPartyLicensesDialog.tsx`](apps/smart-ssh-community/frontend/src/components/ThirdPartyLicensesDialog.tsx)).
  This is a property of the current code, not enforced by a test.
- **The window never leaves the app.** Every navigation of an app window to
  anything but the app's own origin is refused
  ([`navigation_guard.rs`](crates/app-shell/src/navigation_guard.rs)). Links
  in AI answers and documents are buttons without a link target: an
  `http(s)` link opens in the system browser only after a dialog showed the
  full address, other link targets are plain text
  ([Spec 0012](docs/specs/0012-ai-generated-documents.md),
  [`MarkdownLink.tsx`](apps/smart-ssh-community/frontend/src/components/chat/MarkdownLink.tsx)).
  A link the AI writes can still lead to a foreign site in the browser if
  you confirm it; the address carries whatever the AI put into it. Every
  message dialog is built in one place
  ([`native_dialog.rs`](crates/app-shell/src/native_dialog.rs)), which shows
  the text as plain text and keeps a `%` literal, so the address in the
  dialog is the address that opens. A clippy rule bans the message-dialog
  constructors and types of the dialog plugin and `rfd` (so `default()` and
  `clone()` are caught too) outside that module and the start-up dialogs.
  [`dialog_ban.rs`](crates/app-shell/tests/dialog_ban.rs) runs clippy over
  the workspace with that rule forced on, so no `allow`, lint table or
  crate-level clippy config can switch it off, and fails on any use outside
  those two files, both with its test fixtures compiled in and without them
  (the latter also for the library and binary targets alone). A build script
  could change clippy's settings for its own crate through the environment,
  so the test also fails when one sets a variable that configures clippy. It
  also checks that the root `clippy.toml` is the only one and that every
  workspace member inherits the workspace lints. The check sees only the
  workspace members, and of them only what is compiled where it runs, so the
  rest is left to review: crates in the repository that are not workspace
  members (none builds a dialog today), code for other systems (never Android; most
  pull requests run it on Linux only, Windows and macOS follow after the
  merge or nightly), release-only code (`cfg(not(debug_assertions))`), code
  behind a feature these runs do not turn on, and code excluded from clippy
  runs with `cfg(not(clippy))` or with a `cfg` that a build script sets only
  for them. A lint rule bans the plugin's message
  functions in the frontend, and the webview's capabilities grant the dialog plugin only the
  file picker (`dialog:allow-open`), so the webview cannot show a message
  dialog on its own (tested in `opener_capabilities.rs`, which reads the
  capability files and rejects the list form, a capability in the Tauri config
  and further config files; capabilities added at run time or through a config
  passed to the build are left to review).
  Tested by the unit tests in `navigation_guard.rs` and by
  [`MarkdownLink.test.tsx`](apps/smart-ssh-community/frontend/src/components/chat/MarkdownLink.test.tsx).

### Confirmation boundaries

Every action the AI proposes passes the filter engine first. Its decision is
`AutoExec`, `Confirm` or `Deny`. Without a matching allow rule the decision
is `Confirm`: **nothing the AI proposes runs automatically unless you
created an allow rule for it**
([`crates/core/src/filter/engine.rs`](crates/core/src/filter/engine.rs)).
Commands you type yourself in the terminal, and actions you trigger by hand
in the file browser, are yours and do not pass the filter
([Spec 0054](docs/specs/0054-sftp-browser-actions.md)).

File-browser uploads create a new remote file exclusively (SFTP create with
exclusive flag) and only replace an existing one after the user confirmed the
overwrite; the existence check uses `lstat`, so a link counts as taken and only
"no such file" counts as free. A confirmed overwrite goes one of four ways:

1. The content goes into a new file with a random name next to the target,
   readable only by the uploading user (the local
   pseudo-server on Windows gives it the permissions of the folder instead), which is checked before the first
   write. Whether owner and group can be kept is tried on a separate empty file. At the end it gets permissions
   (without set-uid and set-gid), owner
   and group of the old file through the open handle and replaces it in one
   step (`posix-rename@openssh.com`). After a stop or error it is removed, also
   with elevated rights, and the target is unchanged; a file that cannot be
   removed is named.
2. Without that extension the target is removed and the new file renamed. If the
   rename fails, the new content stays under the temporary name, which the
   message gives.
3. If the folder does not allow a new file, or owner and group cannot be kept,
   the app writes into the existing regular file, but only if the confirmation
   said that a stopped upload can leave it incomplete. With elevated rights
   there is no such fallback: the upload fails and the target is unchanged.
   For owner and group, only a refused or not applied change, or an
   unreported id where the two differ, leads here. The file is
   opened without truncating and emptied only if the handle still has the
   checked owner, group and mode.
4. For a link the confirmation names the file it leads to; that file is
   replaced and the link stays. A link that leads elsewhere afterwards, or
   whose target cannot be determined, ends the upload before anything is
   written.

Not kept by a replacement: hard links (they keep the old content), access
control lists and extended attributes, so an ACL that restricted the old file
no longer applies to the new one, which takes the folder's inherited entries.
Writing in place changes the content under every hard link. Folders and special files are never replaced.
The confirmation is bound to the resolved path (linked folders included) and to
owner, group and mode as the preview saw them; all requests use that path.
Both are checked again right before the exchange, and with elevated rights the
folder of the file must be free of links. What remains: the requests are made by
path, so whoever can write a folder on the way can still swap it in between; a
server without `expand-path@openssh.com` cannot tell where a linked folder
leads (without elevated rights the chosen path is then used as it is); and a
file replaced by another with the same owner, group and mode is not told apart,
also when writing in place. The local pseudo-server never renames over a
vanished target (it uses a hard link, and fails where there are none). Without elevated rights the confirmation creates an empty file
next to the target and removes it again, to learn which way is possible.

One writer handle serves the whole upload, and
the elevated channel re-checks its revocation before every write. A folder
the folder upload creates or reuses is checked with `lstat` and a link there is
a conflict.

With elevated rights, a folder is only uploaded where no user but root and the
target user can swap anything: the destination, the uploaded folder and every
existing subfolder must be owned by one of them and not be writable by group or
others; the folders above must be owned by one of them too and be either not
writable by group or others or sticky; and no link may lie on the way. An owner or mode the server does not report, or a target user that cannot
be resolved, refuses the upload. Each folder is checked again before something
is created in it. ACLs that do not show in the mode bits are not seen.
Single-file uploads are not restricted this way.

Without elevated rights the upload writes with the user's own rights. Before
every create inside the uploaded folder, that folder must still have the
canonical path derived from the
folder chosen as destination (or, where the server does not resolve links, be
reached without a link from the uploaded folder down). The create is a separate request, so a folder that is
replaced between the check and the create is not covered.

After a stop or failure an elevated upload of a new file never removes the
partial file; the transfer row names it. Without elevated rights it is removed only if the upload
created it, the name is still a regular file of the owner it had right after the
create, and every folder from `/` down is no link, is owned by root or that
owner, and is not writable by group or others (a sticky folder aside); otherwise
it stays and is named. A file whose open the server did not answer may have been
created or emptied and is named too; a refused open names none, and neither
does one whose request never left the app (elevated mode ended right before it,
or the client refused to send it). An elevated
upload whose open was sent is audited under the user it was sent for, whatever
the outcome.

An AI file read or write runs without confirmation only for a plain absolute
path: one starting with `/` and made only of ASCII letters, digits and
`/ . _ - + , : @`. The filter reads the `sftp-read`/`sftp-write` pseudo command
word by word (it collapses whitespace runs, normalises each word on its own and
splits at shell operator characters) while SFTP opens the path as one string, so
any other path (relative, with whitespace, control or format characters, quotes,
operators or expansion characters) is raised to `Confirm` even under a matching
allow rule or allow-all (the card then names this reason). `Deny` and `Confirm`
rules are additionally matched against the pseudo command as one unsplit string,
so a rule that covers the path as SFTP opens it applies (the `.` of a regex rule
covers line breaks there, and the path written in a glob rule is also normalised
as one string); `Allow` rules are not. A file-action path with a NUL character is
refused, because a server may read it only up to that character.
A relative path is not resolved against the login directory, so a rule written
for an absolute path does not match it and it is only confirmed
([`risk.rs`](crates/app-logic/src/orchestration/action_exec/risk.rs),
[`file_action.rs`](crates/core/src/filter/engine/file_action.rs),
[Spec 0020](docs/specs/0020-sftp-file-transfer.md) section 4).

An extension of an embedding application has one more server-mutating path
outside the filter, of the same class as a manual file-browser action: it can
remove one backup file the chat made before an AI overwrite
([`chat_backups.rs`](crates/app-shell/src/chat_backups.rs)). The caller passes
only the session and the id of a stored entry; the path comes from the entry,
which must belong to the session's current saved chat, so a caller cannot name
a path. The entry is checked with `lstat` (symlinks are not followed) and
removed with a single SFTP remove: never recursive, never a directory, a
symlink or other type is left alone. It is not an AI action, not an app command
and not reachable through MCP. With `elevated` it uses only an already active
elevated channel (never enables it, never uses the sudo password) and leaves the
same audit line as the file browser. The AI itself has no remove action; to
delete a backup it proposes a normal command, which passes the filter engine,
the hard blacklist and the confirmation. The list of the chat's backups in the
AI context holds paths derived from the AI's file choice and the server,
fenced as untrusted content (`file_backups`); a non-empty list sets the
untrusted-content flag like notes (Spec 0039 §5), and entries the session's
redactor would change are left out. A session only records, lists and removes
entries of a chat of its own server, and a removal reports "already gone" only
on the server's typed "no such file". The entries are in the chat tables, not in the encrypted backup export.

The following cases require confirmation **even when an allow rule
matches**. Escalation only goes one way: these checks can turn `AutoExec`
into `Confirm`, never `Confirm` into `AutoExec`, and never lift a `Deny`
([`crates/app-logic/src/orchestration/action_exec.rs`](crates/app-logic/src/orchestration/action_exec.rs)).

| Boundary | Always? | Backed by |
|---|---|---|
| **MCP / external tools**: every action an external MCP client requests (run command, read/write file, note update). MCP is the interface for external tools | Always; not configurable | [Spec 0028](docs/specs/0028-mcp-server-integration.md), [Spec 0104](docs/specs/0104-mcp-sessions.md), [Spec 0039](docs/specs/0039-untrusted-content-fencing.md) |
| **File writes proposed by the AI** (SFTP write) | Always | [Spec 0020](docs/specs/0020-sftp-file-transfer.md), §4.2 |
| **Overwrite or delete in the file browser** (your own action) | Always | [Spec 0054](docs/specs/0054-sftp-browser-actions.md) |
| **Removing a backup the chat remembers** (extension API, same class as a manual file-browser action): not an AI action and not reachable through MCP or as an app command; the caller confirms | By the caller | [Spec 0020](docs/specs/0020-sftp-file-transfer.md), §7 |
| **Reading typical secret paths** (SSH keys, `.env`, …) | Always | [`action_exec.rs`](crates/app-logic/src/orchestration/action_exec.rs) |
| **Starting `sftp-server`** (elevated file browser) from an AI proposal | Always | [ADR 0058](docs/adr/0058-sftp-elevated-and-toasts-decisions.md), §8 |
| **Commands that use a stored sudo password** | Always | [`action_exec.rs`](crates/app-logic/src/orchestration/action_exec.rs) |
| **Commands into which stored secret values are inserted** right before sending (by an outgoing transform of the edition) | Always | [Spec 0038](docs/specs/0038-repository-app-shell-ci.md) |
| **Commands whose outgoing-transform preview** (the text with non-secret substitutions such as a path applied) matches a secret path, an `sftp-server` call, a red-risk command or a deny rule: the original and the preview are both evaluated, the stricter decision wins, and the card shows the preview (also for an automatic run and for an edited command; the risk badge, the rule-suggestion hint and the explanation use the stricter of both texts) ("Will run as:", redacted); the preview never goes to the AI provider; an edited command is approved only for the preview the card showed for it (a differing recomputed preview refuses the edit, `OUTGOING_PREVIEW_CHANGED`), and the explanation judges the stricter of both texts; at send time the preview is computed again with the current server scope and the command is not sent if it differs from the evaluated one, and nothing is sent when the preparation inserts a stored secret that the decision did not ask to confirm. File writes are bound the same way (server scope and the inserted-secret confirmation; they have no preview). An edited command is also evaluated with the same two server reads as a new proposal: if the rules or the server data cannot be read, or the server's tags change during the evaluation, the edit is refused (`EDIT_RULES_UNAVAILABLE` / `EDIT_SERVER_DATA_UNAVAILABLE`, each with its own text on the card; the engine reports an unreadable rule set as a check on every path, including the over-length one), recorded like a blocked edit, and the command can be proposed again. Editing a command in the card never counts as the confirmation for an inserted secret: only a confirmation the original decision asked for carries over to the edited text | Always | [Spec 0038](docs/specs/0038-repository-app-shell-ci.md), [Spec 0002](docs/specs/0002-filter-engine-spec.md), §7 |
| **Suspected prompt injection** in content just read (if the injection check is enabled) | Always for the next action | [Spec 0039](docs/specs/0039-untrusted-content-fencing.md), §5 |
| **Any action after you rejected an earlier one in the same answer** | Always | [`action_exec.rs`](crates/app-logic/src/orchestration/action_exec.rs) |
| **Commands too long, too nested or too opaque to check**, including line continuations, shell comments, backslashes inside backticks and control characters other than tab and newline, such as a carriage return (plain backslash escapes are resolved and checked against the rules; the confirmation card and its edit field show control and invisible characters as visible escapes like `\r`) | Always | [ADR 0107](docs/adr/0107-filter-fail-closed-on-opaque-input.md), [ADR 0162](docs/adr/0162-filter-shell-lexing-escapes-comments.md) |
| **Commands in which the shell may evaluate a variable's content as code**: any parameter expansion other than `$name`, `${name}` and special parameters, `$[...]` (also when brace expansion assembles them), builtins that run an argument as shell code (`compgen`/`complete -W/-C/-F`, `mapfile -C`), and builtins that evaluate an argument arithmetically or as a variable name with a subscript (`let`, `declare -i`/`-n`, `printf -v`, `read`, `test -v`, …, also when an option word only appears at run time), assignments to such names or to bash's integer variables, and turning on tracing (`set -x`). Variables a login profile on the server makes integer are not visible to the filter | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.5 |
| **Commands another program runs whose command line cannot be read for sure**: read from stdin or a file (`… \| ssh host`, `… \| sudo -i`, `at`), keys sent to a session (`tmux send-keys`), `cmd`/PowerShell command lines, encoded PowerShell, code of another language that starts commands. Where it can be read (`watch`, `su -c`, `find -exec`, `ssh host …`, …), deny rules, the hard blacklist and the risk rating apply to it as to the bare command | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.6; [ADR 0165](docs/adr/0165-filter-commands-run-by-other-programs.md) |
| **Programs that git starts** because of an option (`--upload-pack`, `rebase --exec`), a setting (`-c core.sshCommand=…`), an environment variable or a remote helper (`ext::…`), and the commands of `git submodule foreach` and `git bisect run`: an allow rule such as `git pull *` does not cover them | Unless an allow rule matches the started program itself | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.6; [ADR 0165](docs/adr/0165-filter-commands-run-by-other-programs.md) |
| **Programs that `find -exec`** (`-execdir`, `-ok`, `-okdir`) **and options of `ssh`** (`ProxyCommand`, `LocalCommand`, `KnownHostsCommand`, `XAuthLocation`) **and `mosh`** (`--ssh`, `--client`) start: an allow rule such as `find /srv *` or `ssh host *` does not cover them. The command `ssh` or `mosh` runs on the remote host stays covered by the rule for the call | Unless an allow rule matches the started program itself | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.6; [ADR 0165](docs/adr/0165-filter-commands-run-by-other-programs.md) |
| **`ssh` with settings or code from a file the filter cannot check**: another configuration file (`-F`), a library (`-I`, `PKCS11Provider`, `SecurityKeyProvider`) | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.6 |
| **Commands with further words behind `&>target`**, which some POSIX shells read as a command of their own: deny rules, the hard blacklist and the risk rating apply to both readings | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §4.1 |
| **Commands on a server whose shell is not `sh`, `bash`, `dash`, `ksh`, `ash` (also BusyBox), `mksh` or `posh`** (zsh, fish, csh, Windows `cmd.exe` or PowerShell, also the local pseudo-server on Windows), or whose shell could not be determined at connect: the filter reads commands as a POSIX shell does, another shell may read them differently | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §5 and §8 |
| **Filter rules that cannot be loaded** (unreadable rule store or failing rule source): all allow rules are ignored | Always | [Spec 0002](docs/specs/0002-filter-engine-spec.md), §3.4 |
| **Hard-blacklisted commands** (e.g. `rm -rf /`) | Always | [`engine.rs`](crates/core/src/filter/engine.rs) |
| **Content read from the server** (post-ingest policy) | Per server: `Strict` always, `Balanced` for modifying actions, `Standard` never | [Spec 0039](docs/specs/0039-untrusted-content-fencing.md), [ADR 0027](docs/adr/0027-post-ingest-policy-scope-and-injection-check-timing.md) |
| **Red risk**: the risk indicator rates the proposal red on the server or the data axis — also when only the AI second opinion raises it to red | Setting "Always confirm on red risk", **on by default** | [Spec 0092](docs/specs/0092-red-risk-requires-confirm.md), [ADR 0084](docs/adr/0084-red-risk-requires-confirm.md) |

A command prepared for sending must keep the structure of the approved one:
if it splits into a different number of top-level segments, nothing is sent.

**About red risk.** The setting is on by default, and a missing or
unreadable value counts as on. With it on, a red-rated proposal never runs
without your confirmation, even against an allow rule. You can switch it
off in the AI settings; then red is shown as a warning only, from the next
connection on. If you edit a command in the confirmation dialog and run it,
your click is the confirmation: the edited text passes the filter engine
again, but not the red-risk check
([ADR 0084](docs/adr/0084-red-risk-requires-confirm.md), §7–§8).

### Provider notices and provider confirmations

An AI provider contributed by the embedding application can show activity
notices in the chat and ask the user a question while its answer streams.
Both are untrusted display text: control characters (all but line break and tab)
are dropped and the text is redacted; then bidirectional formatting characters
are removed, the line and paragraph separators U+2028/U+2029 become a line break
(details) or a space (titles and option labels), and the result is redacted
again. Only control characters are cut, so the printable rest of an escape
sequence stays visible. What the redaction finds on the text as received and with
recognised escape sequences read as absent or as a space is masked on top of these
two passes, so such a sequence inside a secret does not hide it, unless several sequences in
it need different readings. These further
views only add masking. A secret split by something that is not recognised as an
escape sequence, or by a sequence whose printable rest no view removes, can stay
visible. Lengths are capped last, so the text
is redacted before it is shown or stored, and it is only rendered as plain text.
A confirmation counts as not fully visible when redaction or a length limit
changed what the user sees. Stored notices are never sent back to a model. A
provider confirmation is not an action proposal: it never reaches the filter
engine and cannot run anything on a server. Its answer (`answer_provider_confirmation`)
goes only to the provider that asked; unanswered, malformed, side-call or
orphaned requests (turn cancelled, session or provider gone) resolve as
cancelled, i.e. rejected. Ids are never rewritten: a notice with an empty,
over-long, control-character or redacted id is dropped, a request whose id or
option id breaks the same rule is refused as cancelled and never shown, and a
request that reuses the id of an open one — from the chat turn or from a side
call — is ignored, so the open one gets exactly one outcome. Towards the user
every shown request has its own registry-generated key (a per-session counter,
never reused): the card, the answer, the settled event and the re-sync list use
the key, and the provider's own id is used only when resolving. A provider that
reuses an id after settlement therefore cannot make an answer or settled event
meant for the earlier question touch the later one; an answer with an unknown
key is ignored. Providers must still use a fresh request id for every request
on one instance and treat the first outcome per id as final; a provider that
reuses ids can let an earlier outcome decide a later question inside the
provider. A provider can still phrase a question misleadingly;
what the answer unlocks inside the provider is the provider's responsibility.

### Notifications for waiting requests

When the window is in the background and something waits for the user, the
app shows an operating-system notification and asks for attention. The text
carries only the kind of request, the server name and, for MCP, the client
name — never a command, path, file content, note, question or prompt text, so
nothing sensitive reaches the notification centre or its history. The text is
built from fixed per-language templates plus those two names only. Names are
untrusted (the MCP client chooses its own) and cleaned with an allow-list:
only letters and digits of any script, the plain space and a few ASCII marks
(`-_.:@#+,/`) stay, so no quotation mark, bracket, combining mark, control,
invisible, bidi or noncharacter survives; letters that merely look like a quote
or bracket can still pass, so the client name is always the last thing of the
text (no closing quote or app text after it) and cannot imitate the end of its
own quote (ADR 0177); the length is capped, and on Linux, where the notification service renders markup,
`&`, `<` and `>` are escaped. A notification has no actions: it cannot approve,
deny or answer anything. On Linux, macOS and Windows the app removes a delivered
notification when its request ends or the window comes to the front, and a
click is routed to the app; it can only focus the window and show the
request's tab (the notification offers no other action). The Linux backend
talks to the freedesktop notification service on the user's session bus and
the Windows backend to the WinRT toast API and the macOS backend to the system
notification center (`UNUserNotificationCenter`, identifier derived from the
request id, a click is parsed as such an identifier and anything else is
ignored); all are local, add no network
connection and send only the cleaned text above. Without a usable service (or, on macOS, without an app bundle) the
plugin shows the notification as before (no removal, no click routing). On
Android a tap opens the app with the request id as
an extra of the launch intent (a `PendingIntent` that is immutable and
belongs to this app only); the id is parsed as a UUID and can only focus the
app and show the tab of a request that is still pending, an unknown id does
nothing. The notification is cancelled when its request ends and when the
activity resumes; it is marked private with a public version that carries only the
channel name: with the stock setting the lock screen shows the full text, with
"hide sensitive content" only the channel name. The text is never logged (Spec 0094). A notification that
cannot be shown changes nothing about the request it observes: the reports are
made by observers that run without registry locks and behind `catch_unwind`.
Residual exposure: the
existence of a request, its kind and the server name are visible (also in the
notification history) on a locked screen on desktop (on Android also, with the stock
lock-screen setting; with "hide sensitive content" only the channel name shows); the user can switch notifications
off in the settings. Also accepted: an MCP client name (cleaned, runs of
spaces collapsed, always last) can still read like a short sentence of its
own, since `.`, `,` and `:` stay; it cannot continue or close text of the app,
and a notification can never approve anything.

---

## 6. Known residual risks

Risks we know about and accept, with the reason.

- **Outdated SSH algorithms are negotiable
  ([Spec 0005](docs/specs/0005-ssh-module.md), issue #1173).** After all
  current algorithms the client also offers legacy ones (SHA-1 key
  exchange and MAC, CBC ciphers, `ssh-rsa`) so old servers stay reachable.
  A downgrade needs a server that offers nothing better: current algorithms
  are listed first, and the key exchange hash covers both algorithm lists, so
  a man in the middle cannot strip modern ones unnoticed. Every negotiated
  legacy algorithm, and a missing strict key exchange (Terrapin), is shown
  to the user as a warning; the connection is not refused. Accepted so
  that legacy devices work; mitigation: update the server.
- **Provider confirmation pre-registration window (issue #1921).** Between a
  provider emitting a question and the chat turn registering it, a side call
  on the session's own provider can get the same id and cancel it. The request
  is still shown, so the provider later gets a second outcome for that id (the
  user's answer, or a cancel). The first outcome is a refusal, so this fails
  closed as long as the provider uses fresh ids and treats the first outcome
  per id as final. No built-in provider asks questions.
- **Opening server files locally relies on a list of file types
  ([Spec 0054](docs/specs/0054-sftp-browser-actions.md), part 4).** A file
  from a server is content to edit, never a program to start. "Open locally"
  does not hand a type that the system would run, install or follow
  (executables, scripts, installers, shortcuts; per system, regardless of
  case, double extensions and trailing dots or spaces) to the system's
  default application; only an application the user set for that type in the
  settings opens it. The backend opens the copy itself, derives the type
  again from the name on disk and reads the application set for it from the
  settings. The webview names only the copy to this command and has no
  permission to open paths. It cannot write the stored program either
  (issue #2111): the programs live in the security settings of the encrypted
  database, not in `settings.json` (the store plugin lets the webview write
  that file, and it writes every store it has loaded when the app exits),
  `set_ui_preference` refuses `fileTypeDefaultApps`, and the
  program is set only by the backend command `pick_file_type_program`, which
  opens the native file dialog itself (the webview passes an extension and a
  title, never a path), applies the check below to the choice and stores only
  an accepted, resolved path. A program entered by hand before that change
  is moved from `settings.json` into the database once, at start-up, and the
  file is never read for it again. The move reads the file from disk, not the
  store plugin's cache. It runs in the setup before any backend reader
  (keychain mode; the webview may already be loading, so a write by the page
  in that window is judged like any other value) or, with a master password,
  before the gate opens and before the store plugin is registered (the file
  is then only read; the entries it still holds are removed once the plugin
  exists). If the move fails for an existing database, the marker stays unset and the
  move is retried at every start; until it succeeds the settings are unavailable (every reader
  takes its fail-safe direction) and `settings.json` stays the only source, so a value written
  there in that window is judged by the move like any other. A database created empty records, in the transaction that sets its
  move markers, that the programs are settled, so an interrupted first open
  cannot make the next start take anything from a file written without its
  key (a party that can write the
  file on disk before the first start of an existing database can still
  plant one, which the checks below judge like any other); the backend
  judges the program on every use too: a bare name is resolved through the search
  path, a symlink is followed, and the file it leads to is judged as well as
  the name that was set. The program is refused when it is a shell, script
  interpreter, scheduler, terminal, loader or launcher (including versioned
  names), when it passes the copy on to the default application (file
  managers, macOS launcher apps), when it cannot be found, when it lies in the
  app's own folders or the download folder, or when the file is not a plain
  program: on Windows only `.exe` and `.com` files count, on macOS only
  application bundles, on Linux only executable files; a script (`#!` line)
  counts too, as a wrapper script is an ordinary program, but only
  when its `#!` line (raw bytes, split on space and tab) is one absolute path
  that resolves to a listed shell which is not itself a script, or the
  absolute path of `env` plus exactly one bare name that the search path
  resolves to such a shell; every other script is refused, as is a line that
  does not end inside the kernel's window. The opener is given the resolved path, not the
  setting. The name check is a deny list and cannot be complete: a program
  that is not listed and that runs, installs or forwards what it is given
  (for example a plugin host or a custom wrapper binary) is accepted if the
  user chooses it in the picker; the list names programs by file name only, so
  a copy of a listed program under another name passes the name check.
  A class id as extension counts as a program type on Windows and
  WSL. An extension with characters outside ASCII
  counts as such a type on every system; under WSL the Windows list applies
  too. On Linux, `.js`, `.py` and `.sh` stay ordinary text on purpose.
  On Windows a server-supplied name is stored locally only if Windows keeps it
  as it is: a name with `:`, `/` or `\`, a name ending in a dot or a space, and
  a device name (`CON`, `PRN`, `AUX`, `NUL`, `CONIN$`, `CONOUT$`, `COM1`–`COM9`,
  `LPT1`–`LPT9`, also with `¹²³`, with or without an extension) is refused for
  download, folder download, "open locally" and "copy file", so the file the app
  checks and marks is the file on disk. Other names a Windows version may treat
  specially (such as `COM0`, `LPT0`) are not covered.
  A server-supplied file name with a control character is refused on every
  system for the same actions. Exception to both rules: "Download to…" for a
  single file does not run these checks; the server name is only the suggestion
  in the save dialog, where the user picks the target and name. On Linux and WSL a name that is no program type is also judged by
  the first bytes of the copy, whatever its extension (the desktop reads the
  content too, also for everyday names), with the signatures of the shared
  MIME database for executables and the Linux program types (ELF, AppImage,
  PE, Mach-O, Java class, a.out and COFF files, Debian, RPM and Flatpak
  packages, encoded Windows scripts, Windows shortcuts, desktop entries,
  internet shortcuts, Java Web Start and registry files). An ordinary file
  that happens to start like one of these is refused too; a program the user
  set for its type still opens it. Only the signatures listed are recognised,
  so a program format outside them still opens with the default application;
  a read error refuses the open; a file without any extension or leading dot
  cannot get a set program, so such content never opens (a dotfile such as
  `.bashrc` can: its whole name is the extension). Windows and macOS decide by
  the name only.
  The local copy is marked as downloaded (Windows
  `Zone.Identifier`, macOS quarantine), so the system treats it with the
  caution it applies to downloads. The list cannot cover every handler a user
  may have installed; a type missing from it still opens with its default
  application. Accepted because a list of safe types would block ordinary
  configuration and text files; mitigation: set an editor for such types.
- **Redaction is pattern-based.** Unknown secret formats reach the AI
  provider (section 2). Accepted because a generic entropy fallback would
  break the copilot's usefulness without closing the gap
  ([Spec 0068](docs/specs/0068-security-hardening-prelaunch.md)).
  Mitigation: use a local AI provider for sensitive servers.
- **Keyboard-interactive and multi-step SSH login (issue #1184).** The
  server can send arbitrary prompt texts and ask for several rounds of
  answers. The prompt texts are untrusted input: they are only ever displayed
  as plain text and never interpreted. A stored password is sent at most once,
  and only to a single prompt that does not echo its input, when the server
  does not offer `password` at all; it is never sent to a visible or
  multi-field prompt. Answers are not logged, not put in the connect step log
  and not in error messages. Rounds (10 per method) and partial-success steps
  (3 per hop) are capped so a hostile server cannot keep a login going forever;
  the login time limit pauses only while the user is asked and a 5-minute
  answer limit applies.
  The login dialog (issue #1185) shows those texts as plain text only. The
  answers are secrets: they travel from the dialog to the backend only in the
  one `answer_auth_prompt` command (never in an event, a log line or the
  connect step log), are read from uncontrolled fields that are cleared on
  submit, and are dropped by the transport right after sending. Answers whose
  count does not match the questions are not sent. Automatic reconnects and
  the connection test cannot be asked and fail instead of prompting.
- **RSA timing side channel (RUSTSEC-2023-0071, "Marvin attack").** The
  `rsa` crate, pulled in by the SSH library, has a known timing side channel
  with no fixed release. Accepted because Smart SSH is a local client: RSA
  signing happens on your machine, and an attacker cannot trigger and time
  it repeatedly from outside. Replacing the SSH library would be the larger
  risk. Re-evaluated whenever `russh` or `rsa` update
  ([ADR 0028](docs/adr/0028-rsa-marvin-attack-risk-acceptance.md),
  [`.cargo/audit.toml`](.cargo/audit.toml)).
- **The risk classifier is pattern-based.** Its pattern lists are starting
  points without a claim to completeness. A dangerous command that matches
  no pattern is not rated red and, with an allow rule, runs automatically.
  The filter engine's deny rules and hard blacklist are unaffected
  ([ADR 0084](docs/adr/0084-red-risk-requires-confirm.md), §4).
- **The webview is trusted.** A script-injection flaw in the app's own user
  interface would equal full control over connected sessions and the safety
  settings (section 5, "Who is trusted inside the app"). Accepted because
  the interface is your own and the protections listed there keep foreign
  code out. Hardened: the webview can read but not write the settings
  store. Security settings ("Always confirm on red risk", the AI risk second
  opinion) change only through backend commands that validate the value, and
  UI preferences only through a command with a registry of allowed keys. A
  script in the webview can still call those commands, so it can change the
  safety settings; it cannot write the store file directly.
- **The filter assumes a POSIX shell.** It reads a command as `sh`/`bash`
  do. On any other shell, or when the shell cannot be determined at connect,
  no command runs without confirmation; the shell is determined once per
  connection (again after a reconnect) by a fixed internal command
  ([Spec 0002](docs/specs/0002-filter-engine-spec.md), §5 and §8). A server
  that changes the shell during a session, or that reports a different shell
  than the one that runs commands, is outside what the filter can see.
  Code a command hands to a further shell (`ssh host '…'`, `su -c`,
  `runuser -c`, `sudo -i`/`-s`) or runs through `$SHELL` (`script -c`,
  `flock -c`, `tmux new-session '…'`; `$SHELL` can differ from the shell
  determined at connect) is also read as POSIX shell code, although that
  shell is not determined; an allow rule for such a command covers that
  code as before.
- **Allow rules are your decision.** An allow rule lets matching proposals
  run without asking (except for the boundaries in section 5). A rule that
  is broader than intended widens what the AI can do on its own.
- **Prompt injection is mitigated, not solved.** Fencing, the optional
  injection check and the post-ingest policy reduce the risk that content on
  a server steers the AI. They cannot rule it out; the confirmation
  boundaries are the last line
  ([Spec 0039](docs/specs/0039-untrusted-content-fencing.md)).
- **The AI provider sees your session content.** With a cloud provider,
  redacted output, your messages and notes leave your machine and are
  subject to that provider's terms. The risk second opinion receives
  command text without redaction (section 1).
- **Recursive file-browser actions on a tree that changes under them
  ([Spec 0054](docs/specs/0054-sftp-browser-actions.md)).** Recursive delete,
  chmod and chown re-check before every listing and change that the path
  still leads to the same place below the chosen folder and that no folder
  on the way has become a link; otherwise they stop. Over the elevated
  channel every operation also pins the folders above the selected entry
  before it changes anything: the server's canonical path of the root (or,
  for a single entry, of its parent) must be the selected path, otherwise
  the operation ends with the tree-changed error; a server that does not
  answer the canonical-path request is asked for each folder from `/` down
  with `lstat`, which must be a folder and no link. A canonical path that
  differs later in a walk, or a canonical-path request that stops being
  answered, is a change, not a reason to ask `lstat` below the root; if the
  server never answered it, every check of the walk walks the `lstat` chain
  from `/` again. A relative selected path (never the home folder itself, which is refused) is made absolute once, before the server
  command and the checks, by the canonical path of `.` (plain SFTP
  `REALPATH` of `.` on a server without the link-resolving extension; the
  folders above are then verified by the `lstat` chain from `/`); without
  any answer, or with one that is not absolute: tree-changed, with no server
  command and no per-step fallback on the unresolved path (this covers the
  default home view, whose entries have relative paths). With a link in the
  home path the server's answer decides: if it names the link's target, the
  action runs on the path below that target; if it still contains the link,
  the check of the folders above the selection (in the app, or the
  physical-path comparison of the server command) ends it as tree-changed.
  The check in the app assumes that the server's canonical-path answer
  resolves links or is missing: a server that reports the path with the link
  as canonical passes it. The path bar keeps showing the open folder and the
  operation row the selected entry, and the translated tree-changed message
  names no resolved path; other errors of the checked steps may name the resolved path. A
  chmod or chown on a single entry stops when the entry is a link now (the
  change would land on its target); a delete of a single entry only unlinks
  and follows nothing. The normal channel keeps its checks (the root's own
  `lstat` for a recursive change, the checks below the root) and does not
  pin the folders above. Check and action are separate requests, so a short
  window remains, and a folder another user renames onto the selected name
  inside the same parent is not detected (the listing carries no device and
  inode, [ADR 0183](docs/adr/0183-elevated-parent-pin-decisions.md)), so the
  action then runs on that folder. With elevated rights,
  recursive delete, chmod and chown run on the server as one sudo command
  (`rm -rf`, `chmod -R`, `chown -R -P -h`), but only when the command's own
  probe finds tools that walk the tree by open folder handles: GNU
  coreutils (`rm`, `chown`, `chmod`) or BSD/macOS (`rm` only). BusyBox
  and unknown tools walk by path and would follow a replaced folder, so
  there, and for a root that is a link or missing, a path that is not absolute (relative selections are made absolute before, so this does not arise from the file browser), or a name that is not
  valid UTF-8, the checked per-step path runs; a folder at or above the
  entered one that is replaced by a link (the physical path differs) ends
  the operation with the tree-changed error instead. Remaining window per
  family:
  `rm` and `chown` never follow a link below the root; `rm` enters the
  parent of the selected entry (`cd -P`, same physical-path comparison as
  below, so a link at or above the parent is rejected) and removes the entry
  by its name there; a parent replaced after that `cd` is not followed, and
  an entry replaced by a link between the existence check and `rm` is removed
  as the link itself; `chmod` and `chown` enter the root (`cd -P`), require that the
  physical working folder, read from the external kernel-backed `pwd`
  binary (not the shell built-in; a sentinel keeps trailing newlines; no
  such binary means the check fails with exit 72 and the operation ends
  with the tree-changed error), is the
  selected path and run on `.`, so
  a root (or a folder above it) replaced before the entry is rejected
  whatever its inode or filesystem, and one replaced after the `cd` is not
  an operand (a selected path with a `..` part, a `.` part in an absolute path, an empty path or a relative path of `.` parts only (the home folder itself) is refused with the tree-changed error before any check; other `.` parts of a relative path are dropped; an absolute path whose physical path differs because a folder above it is a link, or a doubled slash inside it for the server command (for delete: unless it sits right before the last name; a trailing slash is ignored; the per-step path accepts a doubled slash anywhere), ends the operation with it too); GNU `chmod` from 9.5
  follows no link, older versions change each entry by name and follow a link
  in the last component (an entry below the root replaced between the
  directory read and that entry's change; window: one entry's step); the per-step path keeps one
  request between check and change. Probes, root check and tool run in one
  shell under the same sudo with a fixed `PATH`
  (`/usr/sbin:/usr/bin:/sbin:/bin`), so neither the caller's nor sudo's search
  path picks the binary; a BSD/macOS `rm` must also resolve into those
  directories. A numeric owner reaches GNU `chown` as `+N`; on BSD/macOS
  every `chown` with an owner or a group stays with the per-step path (no shell-side
  lookup is bound to the one `chown` does), so a number is never read as a name. sudo's prompt
  counts only as the whole last line of stderr. A chmod with
  setuid, setgid or sticky bits keep the per-step checks, and so does the
  fallback when nothing ran (sudo refused before the shell under it
  printed its start marker, probe or root-check exit 70/71 of the started
  shell, or the server refused the exec request or the exec channel could not be
  opened; a missing marker counts as a sudo refusal only with an exit
  status, untruncated output and a channel the server closed; a refusal of
  the exec request counts only when no output, exit status or exit signal
  came before it; a shell that cannot print its start marker exits with
  its own code 73 before anything else runs, which is a failure, not a
  refusal). Any other failure, or a
  start error after the request was sent, when the tool may have started,
  ends the operation as partly done (`SSH_SFTP_TREE_CHANGED`) with no
  per-step continuation, so a failure cannot move the operation onto the
  path with the larger replacement window. The stored sudo password goes only to
  sudo's own prompt (the single-prompt form of Spec 0018, section 5). A stop
  or a revocation of the elevated channel closes the command's channel and
  ends the operation in the app. That is a request only: the tool runs in a
  shell without a terminal and is not replaced by `exec`, so it may run to
  completion on the server (best effort, not guaranteed); what it did stays
  done. The recursive command is one more caller of
  the stored sudo password (Spec 0018, sections 5 and 8).
  Accepted because only someone who can already write inside the tree can
  use it; mitigation: do not run recursive actions on folders that other
  users can write to without elevated rights.
- **Plaintext outside the database.** `settings.json` (UI preferences only),
  edit copies and exports are not encrypted (section 3). Trusted host keys
  and the security settings are inside the database, so writing the files
  next to it without the database key neither pre-trusts a host key nor
  weakens a confirmation. A new database starts with the one-time move
  marked done, so old files next to it are removed unread; every marker is
  checkpointed into the main database file when it is set, and the database
  is closed at exit. Residual risk: someone who can replace the database file
  or the files next to it has two routes, and the page encryption covers
  neither. (a) They restore an older encrypted copy of any age, also a
  partial one (for example only an older write-ahead log (`-wal`) file next
  to the current database file); it brings back the older host keys, settings
  and MCP token, and if it is from before the move, the move runs again and
  the plain files next to it are adopted. (b) They put in a plaintext
  database they built themselves. It can carry its own trusted host keys,
  security settings and MCP token, with no plain file at all; it can leave
  the move open and can keep planted values in force against the user's
  changes. Neither route needs the key. Route (a) needs only write access to
  the data directory (an older write-ahead log file can be kept there without
  the key); route (b) needs write access to the database file. Changes not
  yet checkpointed can be rolled back by removing the write-ahead log file;
  this includes a move marker whose checkpoint did not complete (a kill right
  after it was set, or another process holding the database open, also on a
  normal quit); then the move runs again from the plain files that are still
  next to it.
- **Unlocked app, compromised OS account.** While Smart SSH is running and
  unlocked, malware with your user's rights can read its memory or drive the
  UI. Encryption at rest does not help there.
- **Local MCP clients.** Any local process that has the MCP token can
  request actions on the servers you shared via MCP. Every such action still
  needs your confirmation (section 5)
  ([Spec 0028](docs/specs/0028-mcp-server-integration.md),
  [ADR 0094](docs/adr/0094-mcp-token-in-the-database.md)). The endpoint is a
  TCP port on `127.0.0.1` that any local program can take while the app
  does not hold it. The app notices this only when its own start fails. A
  program that holds the port briefly while the app is not running or is
  locked, and frees it before the app starts, can take the token of a
  client that connects meanwhile, and nothing warns about it. The full fix,
  an endpoint protected by the operating system (Unix socket or named pipe,
  reached through a stdio bridge), is planned for a later version.
  The listener bounds connections (64) before it checks the token and
  closes a connection after a 401, but a local process without the token
  can still keep the slots occupied by reconnecting, so legitimate clients
  may be refused. The token and the loopback bind protect command
  execution, not availability.
