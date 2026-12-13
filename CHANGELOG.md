# Changelog

All notable changes to Smart SSH are documented here. The format is based
on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this
project adheres to [Semantic Versioning](https://semver.org/).

Features that are only available in a paid edition are marked with
**(Pro)**.

## [Unreleased]

## [0.8.1] — 2026-12-13

### Highlights
- Commands are now checked more strictly: carriage returns, variable expansions, parentheses and unusual shells ask for confirmation.
- Links in AI answers open in your browser only after a dialog shows the full address.
- The local MCP server is hardened: it renews its access token after a failed start, limits connections and closes stalled ones.
- A stored sudo password is used only by a single simple sudo command and works again on fish and other login shells.
- Recursive file browser actions stop when a folder is replaced by a link, and a host key of a different type triggers the red warning.

### Changed
- The edit field of a proposed command now explains that hidden characters shown as escapes are sent as typed text once you edit the command.

### Fixed
- A stored sudo password is used again for simple `sudo` commands on fish. On fish and other non-POSIX login shells the cached sudo credentials stay until sudo's own timeout.
- The local MCP server now closes connections that never finish their request, limits open connections, and always stops promptly when switched off.
- The "folder changed while the action ran" message is shown in your language.

### Security
- An unencrypted database found where the encrypted one is expected is now converted only after you confirm it in a start-up dialog; quitting changes nothing.
- An MCP token in `settings.json` is no longer taken over outside that one-time upgrade step.
- Malformed or very deeply nested JSON from AI providers or other external sources can no longer crash the app.
- The MCP server no longer starts with an access token that may have been captured after a failed start, not even after restarting the app or losing the settings file; on Windows it also binds its port exclusively.
- Existing installations renew their MCP access token once on the first start after the update, so MCP clients need the new token once.
- If the MCP server cannot start because another program holds its port, the token is renewed at once and again
  before the next successful start, it is shown only while the server runs, and the server does not start without a
  renewed token. The settings (and, at app start, the activity center) warn that this program could capture the token.
  This is a partial fix; an endpoint protected by the operating system is planned for a later version.
- Regenerating the MCP token, deleting a past conversation and closing a tab with a pending
  confirmation now wait for your answer in the confirmation dialog; Cancel stops the action.
- A command that contains a carriage return now always requires confirmation,
  and the confirmation card shows control and invisible characters visibly
  (for example as `\r`) instead of as a line break.
- Commands with parameter expansions other than `$name`/`${name}` (e.g. `${VAR:-default}`), with `$[...]`,
  or with builtins that evaluate variable values as numbers (`let`, `declare -i`, ...) now ask for confirmation.
- Commands that hide an evaluating option of `printf`, `wait`, `compgen`, `complete` or `mapfile` behind an unquoted `$?`/`$!`/`$#`, a redirection or a `--` that is an option's value now ask for confirmation.
- Commands on a server whose shell is not sh, bash, dash, ksh, ash (also BusyBox), mksh or posh (for example
  zsh, fish or Windows `cmd.exe`, also the local server on Windows), or whose
  shell could not be determined when connecting, now always require
  confirmation, even if an allow rule matches.
- A command with an unquoted parenthesis inside or as an argument now
  requires confirmation.
- A known server that presents a host key of a different type now gets the
  red "host key changed" warning, which lists the keys trusted so far.
- Connections to a known server prefer the host key type already trusted for it.
- A web link in an AI answer or generated document opens in your browser after a dialog shows its full address;
  other link types are shown as plain text. The app window always stays on the app.
- Recursive delete, permission and owner changes in the file browser stop when a folder in the tree is replaced by a link; with elevated rights they run as one server command where the tools are safe.
- Error messages from the server (for example a failed file read) now reach the AI marked as untrusted
  server content, and later actions are checked as carefully as after any other server output.
- The stored sudo password is handed only to sudo's own password prompt of a single, simple `sudo` command,
  never to the command it starts or to other parts of a command line.
- Writing a file with the stored sudo password now works the same with every
  common login shell on the server (sh, bash, zsh, csh/tcsh, fish): file paths reach
  `cp` and `install` unchanged. A path with control characters is refused.
  The start folder of the terminal is quoted the same way.

## [0.8.0] — 2026-12-05

### Highlights
- A new look: angular design, new app icon, redesigned title bar, chat, file browser, settings and dialogs.
- Smart SSH now runs on Android and fits narrow windows, with a touch key row, background sessions and system file picking.
- Encrypted backup of all your data to one file, restorable with a recovery code or passphrase.
- File transfers show progress, speed and remaining time and can be cancelled; an activity center tracks long-running work.
- Servers can now ask for passwords, one-time codes or other login input in a dialog, and outdated SSH algorithms are supported with a notice.
- Deny rules and risk rating now see commands hidden behind sudo, wrappers, subshells, comments and more.

### Added
- Android: open SSH sessions keep running in the background with a notification
  and a "Disconnect all" action. The database key is kept in the Android Keystore,
  with a master password as fallback.
- Android: files can be uploaded, downloaded, edited and imported through the
  system file picker, and exports use its save dialog.
- Voice input on Android is transcribed locally on the device; the microphone
  permission is requested on first use.
- On touch devices the terminal shows an extra key row (Esc, Ctrl, Alt, Tab,
  arrows and common symbols) and resizes when the on-screen keyboard opens.
- In a narrow window (under 640 px) the title bar shows a menu button with the
  current title; the menu holds Connect, Manage, Rules, Settings and the open sessions.
- Settings → "Data and backup": export all your data to one encrypted file and
  restore it again, with a one-time recovery code or a passphrase.
- When restoring a backup you can choose the folder for the safety backup of
  your current data; it applies to that restore only.
- Servers and groups that a backup import moved into "Previous data" show a
  "Copy" badge; "Keep as regular entry" in their context menu removes it.
- Saving a server with key-file login asks whether to import the key into Smart
  SSH (it then travels with backups) or keep using the file path. A key file
  missing on this device is shown as "Key file not found on this device".
- A dialog shows the questions of a server that asks for a password, a one-time
  code or other login input, and connecting continues after you answer.
- You can connect to servers that only support outdated SSH algorithms; a notice
  names them, because such a connection is less secure.
- The connection log shows the login banner a server sends before authentication.
- The password is optional: servers that allow login without one can be saved
  with an empty field. The app tries "none", then an empty password.
- The file browser's elevated rights also work with the sudo password stored in
  the server profile, without a passwordless sudoers rule.
- The file browser switches elevated rights off after a period without activity
  (default 15 minutes; 5, 15, 30, 60 minutes or never in Settings) and tells you.
- New per-server setting "Allow elevated rights in the file browser" (on by
  default). The first time you switch to elevated rights on a server, a notice
  explains what that means and offers a safer alternative.
- File browser uploads and downloads show progress, speed and remaining time
  (also for whole folders) and have a cancel button per transfer; large files no
  longer load into memory.
- Deleting a folder or changing permissions recursively shows "x of y entries"
  with a progress bar and a cancel button.
- Click a column header in the file browser to sort by it; click again to reverse.
  Folders stay on top and the choice is remembered.
- The file list has an Owner column (`user:group`). Right-click the header to
  show or hide any column except Name.
- "Change owner…" in the file browser changes user and group of a file or
  folder, optionally for all contents, also with elevated rights.
- "New session" in the right-click menu of a server or its tab opens an
  additional session to the same server. Tabs of one server are numbered.
- A saved server's settings have a "Connect" button next to Save, disabled
  until your changes are saved.
- Saved AI providers can be edited (name, model, base URL, key, headers) and
  their credentials tested, without deleting and re-adding them.
- A command that ran automatically shows which allow rule let it run, with a
  link that opens the rule in the filter rules.
- Every code block in an AI answer or generated document has a copy button.
- Voice input can use NVIDIA's Parakeet TDT 0.6B v3 as an additional local
  speech model on desktop and Android; it detects the spoken language itself.
  Settings → Voice input lists it with its size, source and license.
- A second copy of the app can use its own data directory via `--data-dir
  <path>` or a `<app name>.data-dir` file next to the app; the header shows
  which directory is in use.
- A small activity icon in the header shows long-running work such as downloads,
  with progress, size and a cancel button, even after the starting dialog is closed.
- Quitting while a download or other activity is running asks for confirmation.
  A speech-model download interrupted by quitting shows up after the next start
  as "Interrupted" and can be resumed or discarded.
- New appearance setting in Settings → Display & Language: System (default),
  Light or Dark. The terminal, window frame and form controls follow it.
- **(Pro)** Delete the activity record of a single session, a server or a group
  from the history, with confirmation.
- Extensions and integrations get more to work with: group, AI provider, chat
  session and recorded-session listings, composer action types, toast
  notifications, withdrawing Manage views and composer actions, re-attaching to
  a running activity, observers for session activity (redacted text only; the
  Community edition registers none) and applying a change set only if the data
  is unchanged since it was read.

### Changed
- New look: graphite and signal-cyan colours in dark and light theme, square
  corners, flat 1 px rules instead of shadows, uppercase condensed labels,
  square status markers, and one flat angular icon set instead of emoji and
  text symbols.
- New app icon on every platform and a new browser tab icon: the "Trace" mark.
- The title bar is a single bar with the logo, the main navigation (Connect,
  Manage, Filter Rules), flat session tabs with status markers and a "Pending"
  badge, and icon buttons for activities and settings. The Overview tile is
  replaced by the Connect tab and a "+" button.
- The session header shows the server's user, host, port and group, with the
  Terminal/Files switch built in and Reconnect in a "More actions" menu.
- The Connect and Manage server trees use flat rows with connector lines and
  counts. Manage has "+ Group" and "+ Server", "Import …" / "Export …" in the
  footer and collapsible groups. Connect has larger arrows and no "+" / "⋯"
  buttons on rows; create and move servers in Manage.
- The chat uses the new flat look: a header with the AI model, a segmented
  context meter and "New chat", a labelled message box with a toolbar row, and
  command cards showing the allowing rule and exit code.
- Long command output in the chat shows the first 8 lines with a "Show all" /
  "Show less" toggle.
- The file browser has a redesigned toolbar, an editable breadcrumb path bar, a
  columns button and a tidier table that shows link targets inline. Symbolic
  links are marked, and a link to a folder opens like a folder.
- The filter rules view shows rules as tables per scope with a rule count, a red
  hard-blacklist block and the rule tester as a side panel on wide windows.
- Settings open as a full window below the title bar with a numbered category
  list; the AI provider, master password, backup, display, diagnostics, file
  types, voice input, about and MCP server settings use the new look.
- The server form, group form and notes have the new look: a Connection tab with
  two columns on wide windows, a segmented authentication choice, key-file
  findings and a test result badge such as "OK · 142 ms".
- The activity center shows a status label, progress bar, size, speed and
  remaining time per activity; the quit confirmation shows an icon for each.
- The unlock screen, start-up questions, error screen, host key dialog (a
  changed key is a red security dialog), login prompt, connecting tab, toasts,
  move/import dialogs and file browser dialogs use the new design.
- The session tab strip fades at an edge that hides tabs, and the mouse wheel
  scrolls it sideways. Screen readers announce the title-bar navigation as
  "Main navigation".
- The host key dialog shows the name of the saved server as its first line.
- Narrow windows: dialogs and start-up screens fill the window; a connected
  session shows AI, Terminal and Files as tabs with the session name and
  actions in the title bar; the server list, chat session picker, connecting
  tab and Manage use the full width, with a "Move to…" button; the chat has a
  compact composer with extra actions behind a "+" menu; the file browser has
  two-line rows, a ⋯ button per row, a bottom bar with "+ Folder" and "Upload",
  and menus open as a sheet; Settings and filter rules fit the width.
- The touch key row is two fixed rows of eight keys that fit any phone width,
  and the terminal fills its area with the terminal colours.
- The server settings in Manage are split into General, Connection, Security
  and Notes tabs. Adding an AI provider and adding or editing a filter rule
  open in a dialog; the provider name is filled from the chosen model.
- In the confirmation dialog, each part of a command that still needs a rule can
  be expanded to pick an allow rule and its scope; picked rules are saved
  together with "Save rules". "Accept + Rule" is gone.
- The chat's automatic continuation stops after 10 steps without your
  confirmation; every decision on a confirmation prompt restarts the count.
- Commands up to 16384 bytes are fully checked (before: 4096); longer commands
  still always ask for confirmation.
- Long chats with Anthropic models use far fewer input tokens, and chat
  compaction and the context-size indicator use the real prompt size for
  OpenAI-compatible providers that report token usage.
- Voice input runs the Whisper models (`base`, `small`) on the same engine as
  Parakeet; previously downloaded Whisper models are removed once on update and
  have to be downloaded again. Model downloads appear in the activity center and
  keep running when their dialog is closed.
- Elevated file operations are also written to the server's own auth log; the
  suggested sudoers line includes the logging arguments. Existing rules keep working.
- Ending elevated rights while elevated transfers, deletes or permission
  changes are still running asks first and stops them if you confirm.
- Uploading a locally edited file that fails shows the error once, in the edit
  bar. The "no diff" hint says why a file could not be compared.
- In the ssh_config import preview, keywords that match an existing Allow rule
  start selected like all others.
- Risk badges with an explanation show an "ⓘ" marker; the explanation appears
  on hover and keyboard focus and is read by screen readers.
- With the injected-instructions check on, a spinner shows while it runs, and a
  warning with the checking AI's reason stays if it suspects an attempt.
- The "Always confirm on red risk" and risk second-opinion settings are saved
  by the app's backend, which rejects an unknown or missing AI provider.
- Context and dropdown menus can be navigated with the arrow keys, Home and End.
  The close ✕ on session tabs shows a clear frame on hover and keyboard focus.
- Changing the file browser sort order in one panel updates all other open panels.
- Android: the status and navigation bars follow the appearance setting.
- Smart SSH no longer keeps its own record of session activity on disk; an
  existing, never-shown record is removed on update. Chats and notes are unchanged.
- Smart SSH is now licensed under GPL-3.0-only; versions up to 0.7.0 remain Apache-2.0.
- Integrations can wrap the AI providers the app builds, and editions can
  refuse a connection before anything is opened; the refusal message is shown.

### Fixed
- Android: the app installs and starts on devices with 16 KB memory pages and no
  longer aborts after the splash screen; connecting and AI or model-download
  requests no longer fail with a TLS panic, and a TLS setup failure is reported.
- Android: data is stored correctly for secondary user profiles, the header,
  menu and bottom buttons are no longer hidden behind system bars or the
  keyboard, the Smart SSH logo is the launcher icon, and the starting window is
  light on light-theme devices.
- Android: when the database or its key cannot be used at launch, the app shows
  the same recovery choices as on desktop. The diagnostics line explains that the
  Keystore is unavailable and suggests a master password.
- Android: encrypted backups work with files from the system file picker, a
  failed file choice stays visible with "Choose file again", the restore dialog
  no longer offers a safety-backup "Change…" button, commands in the terminal
  keep the device awake while active, and returning from the background brings
  every open chat up to date.
- A confirmation card shows as expired, without buttons, when a reconnect or
  timeout discarded the request; after a reconnect the AI is told so, not that
  you rejected it. The note suggestion card can always be closed and shows
  "Expired — not applied" after its one-hour window.
- After you confirm a note update proposed by the AI, the AI sees that it was applied.
- Error cards and similar notices in a chat no longer disappear when the app
  returns from the background.
- Summarizing a note warns you when some secret values could not be loaded and
  may not be masked.
- A command killed by a signal shows a shell-style exit code (128 + signal).
  Opening a terminal on a server that refuses terminals now fails with a clear error.
- When two connections ask for login input at the same time, the dialogs appear
  one after another.
- SSH login: the agent tries all its keys and offers OpenSSH certificates, and
  a login banner with invalid text characters no longer fails the login.
- When a jump host refuses to forward the connection, the log and error name
  that jump host. Opening the SFTP browser on a server without SFTP fails within
  a second with a clear message.
- Deny rules, the hard blacklist and the risk rating see the command behind
  every `sudo` or `doas` option that takes a value, also with quoted spaces.
- A command that starts `sftp-server` behind a wrapper such as `timeout 5m` or
  `nice -n 10`, quoted arguments or `sudo` options is rated red and asks for
  confirmation again.
- The server list updates by itself when servers or groups change elsewhere.
- Settings sections contributed to a built-in category appear in that category.
- A data-directory pointer file starting with `~` no longer silently falls back
  to the default directory when the home directory is unknown.
- Discarding an interrupted model download no longer deletes a model that is
  installed again, and the same download is no longer listed twice.
- Cancelling an activity from the activity center at the same moment as its
  owner or an extension starts it is no longer missed or misreported.
- A stalled transfer no longer keeps showing its last speed and remaining time,
  even if the system clock steps back.
- A local session tab keeps its local marker colour even if the server list
  failed to load at startup, and a reconnecting session shows the same warning
  marker in the server list as in its tab.
- The "exit code" text on command cards is translated, and screen readers no
  longer read the `$` prompt. The rule dialog announces a rejected pattern on the
  pattern field, and the on/off switch stays readable in Windows high-contrast mode.
- In the file browser, a mistyped path stays in the path field so you can correct it.
- The ssh_config import button counts only the servers that will be created.
- Resuming a saved chat that no longer exists shows a clear message, and Retry
  connects normally.
- A failed save of the AI second-opinion settings shows the previous switch and
  provider again, and the "Always confirm on red risk" switch keeps keyboard focus.
- The "redaction incomplete" marker on activity events stays correct after a
  reconnect or overlapping secret reloads.
- Commands started by an MCP client no longer count as your own activity.
- When the AI proposes to overwrite a file larger than 1 MiB, the card says it
  is too large for a text comparison instead of calling it binary.
- "Open locally" works for remote files whose name starts with a dot, such as
  `.env.local`. The upload comparison preview, "Open locally" and the backup
  before a file write no longer load a huge remote file into memory.
- The third-party licenses list includes ONNX Runtime and its bundled libraries.
- Applying permissions recursively no longer locks you out of folders or copies
  setuid/setgid/sticky bits onto files; a folder without the execute bit says so.
- Confirming "Overwrite" when renaming or moving a file onto an existing file
  works instead of failing. A folder as target is reported and never replaced.
- "Copy file content" reliably puts the text into the clipboard on macOS.
- Context menus, dropdowns and popups stay fully inside the window. Right-clicking
  no longer shows the browser-style menu with "Reload"; the file browser's
  empty-space menu offers "Refresh".
- When an AI provider rejects requests because a usage or spending limit was
  reached, the chat says so, including the date access returns if named. When
  the model declines a request, the chat says so.
- Connection details no longer show a DNS lookup for IP addresses, label a TCP
  timeout as such, and show failed steps with a readable reason. "Test
  connection" shows the steps live in a dialog and can be cancelled.
- The context usage indicator resets to 0 when you start a new chat.
- Voice input no longer inserts markers such as "[BLANK_AUDIO]" or "(music)".
- The file list header stays opaque while scrolling.
- Keyboard focus in the chat is no longer lost when "Jump to latest message"
  disappears; the key import prompt keeps focus inside it and closes with Escape.
- On narrow screens, "Keep as regular entry" is reachable from the "⋯" dialog.
- Restoring a backup ignores additional optional fields in server and group
  entries instead of rejecting the file. Importing a backup while an AI command
  runs cancels it and fully closes the affected sessions.
- Changing the AI second opinion setting while an answer streams no longer
  risks losing part of the answer.
- Editing a file locally after the elevated mode changed user offers "Upload as
  <user>" instead of a dead end.
- A faulty extension contribution no longer blanks the window: only that item
  disappears, and an unexpected error shows a recovery screen with a Reload button.
- Closing a session stops everything still running for it in the background,
  and a late background task for a closed session is refused.
- Using a session that is no longer open shows a message in your language
  instead of a German error text.
- Chat messages and history entries written at the same moment can no longer
  end up with a duplicated order number or an over-full history.
- Notices and "requires Pro" dialogs raised during startup are no longer lost.
- The German hint for loading an Ollama model shows `ollama pull <model>` correctly.
- A running download or upload no longer blocks browsing, previews or AI file
  reads of the same server, and disconnecting during the elevated-access check
  no longer waits for it.
- Commands and terminals that print a lot of output no longer make memory grow
  without limit; the live view may stop with a size notice while the result stays complete.

### Security
- Deny rules and the built-in blacklist now also apply to commands hidden behind
  a backslash, a `#` comment or a line continuation, inside substitutions,
  subshells and `{ ...; }` groups, and to commands that cannot be fully analysed
  or exceed the length limit; comments and continuations ask for confirmation.
- An option word of `sudo`, `doas` or a wrapper with an expansion in it now
  always needs confirmation, and the command behind such prefixes is checked
  past comments, no-break spaces, `$'…'` escapes and in `eval`, `trap` and `alias`.
- Deny rules, the hard blacklist and the risk rating also see the command that
  programs such as `watch`, `su -c`, `find -exec`, `ssh host`, `tmux`, `screen`,
  `parallel`, `systemd-run`, `cmd /C` and PowerShell run, and behind quoted
  variable assignments and more option forms of `env` and `sudo`. A Deny rule
  such as `rm *` also applies to `find … -delete`. Where that command cannot be
  read, or a command name contains `=`, confirmation is required.
- Commands starting `sftp-server` through `sudo`/`doas`, `su root -c` and
  similar forms are rated red or high risk and ask for confirmation.
- Reading a renamed private SSH key such as `backup_id_rsa`, also through a
  wildcard (`cat ~/.ssh/id_*`), is rated high or red data risk. Public keys and
  `known_hosts` are not affected.
- Secrets in command output with terminal colour or cursor codes are masked
  before the text reaches the AI, the chat or logs. Passwords in `.netrc`
  entries are masked in every valid layout.
- A command into which stored secret values would be inserted right before
  sending always asks for confirmation, and a prepared command that changes the
  approved structure is not sent.
- If the filter rules cannot be loaded, commands always ask for confirmation. If
  the app cannot fully load which secrets or server tags apply, it keeps masking
  what it knew, asks for confirmation and shows a notice.
- The diff preview of a proposed file write no longer reads a huge or endless
  file into memory, and a denied write reads nothing. The note-update
  suggestion on disconnect follows the same redaction checks as chat messages.
- The app window can no longer write the settings file directly; the backend
  accepts only known settings with valid values.
- On Android, app data is excluded from the system cloud backup and
  device-to-device transfer; use the encrypted backup export instead.
- The bundled database engine is updated to SQLite 3.54, fixing a flaw in how
  SQLite reads a crafted write-ahead log file.
- An instance with its own data directory keeps its keychain entries under a
  separate service and cannot touch your normal instance's secrets; a data
  directory override is refused at start-up when other users can modify it.
- A connection refused by a session extension can no longer be bypassed by reconnecting.
- Closing an edit session only removes files inside its edit folder.
- Changing permissions recursively leaves symbolic links untouched instead of
  changing what they point to.

## [0.7.0] — 2026-10-23

### Highlights
- Voice input in the AI chat with local speech recognition; audio stays on your computer.
- The interface is now available in many more languages, from French and Spanish to Japanese and Hindi.
- Automatic reconnect after a connection loss, with chat history and AI context kept.
- Whole-folder upload in the file browser, plus copying remote files to the clipboard.
- Commands now show their output live in the chat, and a hung command can be stopped.
- The AI can ask clarifying questions with answer options, and connecting shows its steps live in its own tab.

### Added
- Voice input in the AI chat: a microphone button next to “Send” (or
  Ctrl+Shift+M) dictates text into the input field. Recognition runs locally
  with a Whisper model; a dialog asks before the speech model is downloaded.
  Model and language can be chosen under “Voice input” in the settings.
- The interface is now also available in French, Spanish, Italian, Portuguese
  (Brazil), Dutch, Swedish, Danish, Norwegian (Bokmål), Finnish, Polish,
  Czech, Ukrainian, Russian, Japanese, Simplified Chinese, Korean, Turkish,
  Greek, Hungarian, Romanian, Indonesian, Vietnamese and Hindi. The language
  can be chosen in the settings or follows the system.
- After a connection loss, the tab can be reconnected with “Reconnect” or the
  R key; chat history and AI context are kept.
- Smart SSH can reconnect automatically (off, 30 s, 60 s or 5 min; default
  60 s). If an AI step was running, the AI continues by itself afterwards.
- The file browser uploads whole folders including subfolders, via “Upload
  folder” or drag and drop. Existing files are listed and confirmed once;
  symbolic links are skipped, and a summary lists skipped and failed files.
- In the file browser, “Copy file” puts a remote file (up to 50 MB) on the
  clipboard so it can be pasted in the file manager.
- The output of a running command appears live, line by line, in the chat,
  separated into standard and error output and redacted like the result.
- If a running command is probably waiting for input (e.g. “Continue?
  [Y/n]”), the chat shows a notice next to the stop button; after stopping,
  the AI suggests a non-interactive variant.
- “New chat” in a connected session starts a fresh conversation without
  disconnecting SSH. The old chat stays in the list.
- AI web research is now also available with the official OpenAI provider
  (“Web research” switch in the AI settings).
- The server settings show the stored host keys (algorithm and fingerprint)
  so they can be compared against a second source.
- The AI can ask one clarifying question with 2–4 answer options. The chat
  shows a question card: click an option, tick several and send, or type your
  own answer.
- Connecting to a server, or resuming a saved chat, opens a tab right away
  that shows the connection steps live. On failure it keeps the failed step,
  the reason, and “Retry” and “Close”; closing it cancels the attempt.
- Right-click on empty space in the file browser opens a menu with “New
  folder”, “New file” and “Paste”. Paste uploads files copied in your file
  manager after you confirm them; existing names are never overwritten.
- “Accept + Rule” suggests rules for each part of a pipeline or chain, bare
  subcommands and git-style global options, plus rules limited to the same
  directory or leaving only the last argument open. Labels are translated.
- The confirmation card for chained commands shows which parts existing rules
  already cover, offers rules only for the rest, and says whether a rule makes
  the command run automatically next time, or why a command still asks.
- AI errors in the chat have a collapsible “Details” section with the
  provider's original message and a “Try again” button for temporary errors;
  while the provider is overloaded, a countdown shows the next automatic retry.
- The log records why an automatically allowed command asked for confirmation,
  and the verdict of the injected-instructions check, without any content.

### Changed
- macOS 10.15 (Catalina) or later is now required.
- The AI answers in the interface language by default; session titles,
  closing notes and summaries follow it. Date and time follow the selected
  language instead of the system setting, and the language picker shows each
  language under its own name.
- The AI proposes independent commands together in one reply and uses
  non-interactive options (e.g. `-y`) so commands do not hang.
- While an AI command is running, the file browser, terminal and disconnect
  of the same session remain usable; disconnecting cancels the command.
- A dead SSH connection is detected after about a minute and shown as
  “disconnected”, even on a silent network outage.
- “Copy file content” works for text files up to 50 MB (previously 256 KB);
  from 5 MB on, progress is shown and the copy can be cancelled.
- The AI keeps server notes short and in fixed sections and stores lasting
  facts instead of events. Existing notes are rewritten at the next suggestion.
- After entering the API key, the provider form loads the model list when you
  leave the field; a rejected key is clearly shown in red.
- If a local Ollama model without tool support causes an error, the app shows
  “This model does not support tool calling” with a hint to untick “Supports
  native tool calling” in the provider settings.
- The host key prompt also shows the key type of the offered key (e.g.
  `ssh-ed25519`), including during the connection test.
- Muted text and labels on accent surfaces are easier to read in the dark
  theme (contrast per WCAG AA).
- Keyboard use and focus were improved across the interface: consistent
  buttons and visible focus rings; dialogs and menus close with Escape and
  return focus; the session tab bar and the server tree are operated with
  the arrow keys and Home/End (Delete closes the focused tab); more readable
  hint texts and labeled fields.
- In the startup dialogs and the host key dialog, the primary action is now
  on the right, before it “Quit”/“Cancel” or “Reject”.
- The file browser toolbar separates file actions and elevated privileges
  into two groups and wraps in small windows.
- Notifications appear at the top right instead of the bottom left and no
  longer cover the chat input field in small windows.
- Chats in which nothing was exchanged are no longer kept in the saved chat
  list when you disconnect or start a new chat.
- The file browser no longer offers “Elevated rights” when you are logged in
  as root; the target user choice moved into a labelled menu next to the button.
- Connection errors appear in the connection tab instead of above the server list.
- Redirections that write nothing (`2>/dev/null`, `>/dev/null`, `&>/dev/null`,
  `2>&1`, `>&2`) no longer force a confirmation. Other redirections still do.
- The rule test panel shows, for each part of a chained or piped command,
  which rule matched and which checks require confirmation.
- Voice input shows the recognised words in the chat input while you speak;
  stopping replaces them with the final, more accurate text.
- Long chats compact earlier when the AI provider reports a larger context
  than estimated. The chat shows the context size and when parts were summarized.
- While waiting for an AI reply, the chat shows which provider it waits for
  and for how long, with a Stop button.

### Fixed
- Settings close with Escape again on macOS after a category was clicked.
- In narrow windows the version text no longer crowds the tab bar: below
  1024 px only the dev marker remains; version and edition are shown under
  Settings > About.
- While a connection is being established, server entries stay reachable by
  keyboard; after closing the host key dialog, focus returns to the server.
- “Owner”, “Group” and “Others” in the file browser's permissions dialog are
  labeled in the selected language.
- A prompt sent in the open chat is immediately reachable with the Up arrow
  key.
- The “Continue” button after a truncated AI reply sends its instruction in
  the interface language instead of always in German; English sessions
  receive all AI tool descriptions in English.
- Risk classification rates a command with trailing spaces inside a chain
  (`;`, `&&`, `|`) as strictly as the command on its own.
- Password keywords with decomposed accents (e.g. `contraseña` from the
  clipboard) and with a typographic apostrophe (`clé d’accès`) are masked.
- The automatic note suggestion after disconnecting affects only the
  server's note, never the group's.
- A running AI command on localhost can be cancelled; it is terminated with
  its pipelines and the output so far is kept. When a local command reaches
  the output limit, its pipeline members and background processes are
  terminated too.
- A message you send exactly while “New chat” is in progress is rejected and
  stays in the input field instead of ending up in the new chat.
- Queued messages and command results are merged into one message when sent
  to the AI; strict OpenAI-compatible servers no longer reject them.
- A chat session can no longer be deleted while it is being resumed.
- Allow rules with an invalid pattern are no longer described to the AI as
  runnable without confirmation; such rules are logged once per connection.
- Moving a filter rule in priority is atomic and can no longer leave two
  rules with the same priority. Arrows next to a rule with an invalid
  pattern are disabled and give the reason.
- If saving settings fails or the settings file is corrupted, the app reports
  the error and no longer overwrites the file.
- “Try again” on the startup screen also works when registering the startup
  events failed.
- “Test connection” reports an empty key file path as a missing required
  field, even if it consists only of whitespace or invisible characters.
- The elevated file browser finds `sftp-server` on servers whose login shell
  is csh, tcsh or fish.
- The keychain-unreachable message says that only the key of the encrypted
  database is stored there and that the database cannot be opened without it.
- Unusable servers (unreadable login method) count as existing servers when
  importing an SSH configuration and appear in a group's delete preview.
- On macOS the window content no longer bounces on a two-finger swipe, and
  scrollable areas stop at their ends.
- The chat no longer jumps to the bottom while an answer streams in if you
  have scrolled up; a “Jump to latest message” button brings you back.
- The text line in the AI chat input is vertically centred with the buttons.
- Chat sessions get a title right after the first AI answer instead of staying
  “Untitled conversation”; older untitled sessions are titled once at start.
- After an automatic reconnect the terminal opens a new shell again, and a
  later connection loss is detected and handled like the first one.
- The file browser's elevation menu and target user form close when you click
  elsewhere, switch the elevation or leave the Files view.
- Files dragged into the window go only to the area under the pointer (file
  browser or chat), and only that area is highlighted. Dropping files onto the
  file browser works again on macOS Retina displays.
- AI provider overload is retried automatically, and exhausted credit or a
  rejected request shows its own message. An AI request that never answers
  stops after 120 s of silence or 10 min in total, with a “Try again” button.
- An unknown or invalid tool call from the AI no longer ends the chat turn
  with “Unexpected response”; valid calls in the same answer still run.
- Attachments in a chat are available again after the app restarts and the
  saved chat is resumed.
- A file transfer no longer stays at “Downloading” when elevated rights are
  switched off during it; the row shows the result.
- Reading a public SSH key (`id_*.pub`) no longer shows a red data-risk badge
  or asks for confirmation under an allow rule. All private SSH keys (e.g.
  `id_ecdsa`, `id_deploy`, host keys) are rated red.
- A command you confirmed despite a hard-blacklist warning is now sent instead
  of being dropped when a command-preparation extension is active.

### Security
- If the optional AI second opinion or the AI check for injected instructions
  fails (e.g. expired key, rate limit, provider unreachable), this is shown
  instead of being silently skipped, and the affected or next action requires
  confirmation. If the second opinion cannot be set up on connect, or the
  injection check is enabled but not active, the session shows a notice.
- If a reply is stopped or aborted by an error after a web research, the
  session still counts as “has read untrusted content”; following actions
  are escalated accordingly.
- Content that an edition attaches to a chat message is always redacted,
  fenced as untrusted and size-checked before it reaches the AI; attachments
  over 20 MiB per request or of unsupported types are rejected.
- Updated the TLS library (rustls) to fix four published advisories affecting
  outbound HTTPS connections.
- Fork bombs, including renamed ones (e.g. `b(){ b|b& };b`) and ones embedded
  in a longer command, are rated high risk. A command with an incomplete
  here-doc suffix (e.g. `rm;<<`) is no longer rated lower than the command
  alone.
- Credentials are redacted for German keywords (`Passwort:`, `Schlüssel=`),
  also in decomposed Unicode form, and for password keywords in the newly
  supported languages. More password forms are recognized: `mysqlsh`,
  `mysqlpump`, `mysql5`, `mariadb-*`, `openssl -K`, Drupal 7 hashes and quoted
  passwords spanning a line break.
- The elevated file browser no longer suggests a sudo rule if `sftp-server`,
  a parent directory or a symlink on the way is not owned by root or is
  writable by others; a warning is shown instead.
- Paths and file names in startup dialogs, and rejected input in server
  forms, are no longer broken up or reversed by line separators or
  text-direction control characters.
- If the app cannot restrict the permissions of a sensitive file (database,
  host keys, logs, settings), a warning is written to the log file.
- The master password file is checked more strictly: a link at its
  intermediate location is not followed, and an unreadable location is no
  longer interpreted as “no master password”.
- The MCP token in the settings is hidden by default and can be shown with a
  button; “Copy configuration” still copies the real token.

## [0.6.0] — 2026-10-09

### Highlights
- The local database is now fully encrypted, and all credentials move from the OS keychain into it.
- Optional master password with an unlock screen, as an alternative to the OS keychain.
- MCP requests run in their own session and tab per server and tool, with at most one pending confirmation.
- The AI can search the web and read pages, showing every search and the cited sources in the chat.
- Step-by-step connection log for connection tests and failed connections, per hop for jump hosts.
- Servers get an optional start directory and can be moved between groups by drag and drop.

### Added
- The local database is now **fully encrypted** (SQLCipher) — including server,
  host and user names, filter rules and provider headers.
- An existing database is converted automatically, with verification, on first
  start; if a step fails, the previous file is left unchanged.
- **All credentials** (passwords, keys, passphrases, certificates, sudo
  passwords, API keys, provider headers) move from the keychain into the
  encrypted database on first start. An old keychain entry is only deleted once
  the secret in the database is verifiably identical.
- **Master password** as an alternative to the keychain, e.g. for Linux without
  a Secret Service: it can be set up, changed and removed again in Settings;
  the section shows where the database key is stored.
- **Unlock screen at startup:** with a master password, nothing is reachable
  until you unlock — no server, no setting, no MCP server.
- After three failed attempts, the unlock screen offers “Start over”. Your
  existing data is lost in the process (the files are only renamed), and you
  are asked once more beforehand.
- Servers can have an optional start directory; the terminal and the file
  browser start there. If it is missing, both start in the home directory with
  a notice. AI commands still run in the home directory.
- Servers and groups can be moved to another group or to the top level by
  drag and drop, in the server list and in “Manage”.
- “+ Server” and “+ Group” create the new item in the selected group; in the
  server list, every group row has a “+” for a new server.
- The group picker in the forms shows the hierarchy as an indented path (e.g.
  “Prod / Web”).
- When answering, the AI can search the web and read web pages (text only, via
  the provider's web tools, currently Anthropic). The chat shows every search
  and page along with its sources; the “Web research” setting is on by default
  for each provider. Your computer opens no additional connection for this.
- “Test Connection” and connection errors in the server list offer an
  expandable step-by-step log (DNS, TCP, handshake, host key, login, per
  jump-host hop) with the failed step highlighted and a “Copy” button. It is
  not stored anywhere.
- Settings → Diagnostics shows where Smart SSH keeps its data (database, logs,
  host keys, key file, MCP settings), copyable and with “Open folder”.
- The MCP example configuration in Settings has a “Copy configuration” button
  and is now displayed in full.

### Changed
- **Important:** Older versions can no longer open the database after the
  switch and report it as “possibly corrupted” — this is not true. Do not
  restore a backup; use the new version instead.
- **Important:** Without the database key (or with a forgotten master
  password), the data cannot be recovered, not even from a backup. This is
  confirmed when you set up a master password.
- **Important:** The old, unencrypted file is removed; however, older copies
  may still exist in backups, snapshots or an earlier keychain backup.
- The database key is derived from the existing key in the keychain; no second
  entry is added.
- Without this key, Smart SSH no longer starts in a restricted mode but asks
  “Try again” or “Quit”; your data is not changed.
- If the key is missing or does not match, a new one is **never** created
  silently. If you deliberately start over, the old file is kept under a new
  name.
- Chat history, execution log, input history and summaries are now protected
  solely by the encrypted file. Old entries that can no longer be read are
  removed during the conversion; a notice states how many.
- The MCP token is now stored in the encrypted database instead of in plain
  text in `settings.json`; existing MCP clients keep working.
- Actions of an external tool via MCP run in their own session, with their own
  connection and their own tab per server and tool (“Claude Code @ web-01”).
  Your own tab, terminal and chat are left untouched; the MCP tab does not take
  focus and shows a pending confirmation as a badge.
- If the provider account has web search disabled, the chat shows a notice and
  sends requests without web research for the rest of the session, instead of
  failing on every message.
- The AI system prompt exists in German and English; it follows the UI
  language, as do the notices when long sessions are shortened.
- The AI second opinion and the check for injected instructions no longer
  trigger an unnecessary prompt because of quoted configuration lines (e.g.
  `PermitRootLogin yes`).
- If no AI provider is active yet, a newly created provider is set active
  right away. An already active provider is never replaced, even if the
  provider list was not loaded when saving.
- The SSH connection setup has its own time limits for each server in the
  chain: 10 s for connection and handshake, 60 s for login — enough for
  hardware keys requiring a touch or agent confirmation.
- If a host-key prompt times out in the background (e.g. for a connection
  started via MCP), it closes, and a notice says that the connection was not
  established and the key was not trusted.
- If a server's sudo password cannot be read from the credential store, a
  warning appears in the log (without the secret).
- Groups and servers in the Manage sidebar can be selected with the keyboard;
  empty column headers and the command field in the confirmation dialog now
  have names for screen readers.

### Fixed
- The host-key prompt now also appears while “Manage” or “Filter Rules” is
  open; previously, the connection there ran into a rejection without asking.
- A damaged or foreign key file no longer locks you out permanently: “Start
  over” is then offered before unlocking, but only if no password can possibly
  match anymore.
- If the key file cannot be read at the moment (permissions, read error, in
  use), nothing is changed and no “Start over” is offered.
- When changing the master password, the old password stays in effect if an
  error occurs; switching back to the keychain does not overwrite a foreign key
  without confirmation.
- While the app is locked, settings files and system services are also
  unreachable.
- Startup error messages name the state and the affected file correctly; an
  invisible prompt ends with a message instead of hanging.
- Smart SSH can no longer be started twice with the same data directory; a
  second start brings the open window to the front. Instances with different
  data directories run side by side.
- If startup fails because of a database from a newer version, no `-wal`/`-shm`
  files are left behind, and on Windows the file can be renamed immediately.
- A server whose login method this version cannot read (e.g. after a
  downgrade) no longer empties the server list: it appears as “unusable” with a
  reason and can be deleted.
- If a running SSH session breaks (command, shell or file browser), the app
  reports “The connection to the server was interrupted” instead of a
  misleading setup or SFTP channel error.
- The file browser of the local pseudo-server and local commands start in the
  home directory instead of the app's working directory.
- A drag-and-drop upload always uses the channel and the directory shown at the
  time of the drop, even right after elevated mode.
- Moving by drag and drop no longer discards unsaved input in an open server or
  group form.
- When the active tab is closed, one of your own tabs (otherwise the overview)
  becomes active next — never an MCP tab automatically.
- With the English UI, the file browser, chat notices, the note field and its
  suggestions, the session header and other dialogs no longer show German text.
- The window can be dragged by the title bar and zoomed or maximized by
  double-click even while a dialog is open and on the unlock screen.
- Technical input fields (host, user name, paths, patterns …) turn off
  autocorrect and automatic capitalization; `root` stays `root`.
- A resumed chat shows the real exit code again for command results instead of
  “—”.
- If the AI summary of a large note is truncated, the note suggestion clearly
  warns that it is incomplete.
- An error in an extension of the notice shown before the first connection only
  hides that part instead of the whole interface.
- If a command is too long or too deeply nested for the check, the confirmation
  dialog says exactly that instead of claiming a secret path.

### Security
- The filter engine detects more evasion attempts and requires confirmation for
  them despite an allow rule: invisible and special Unicode characters,
  homoglyphs, `$'\x..'` quoting, variables or globs as the command name,
  subshells and shell constructs, shells reading from standard input, and
  `eval`.
- Deny rules now also apply behind `eval`, here-strings (`bash <<<`), `-c` of
  further shells and shell variants (`ksh`, `fish`, `bash5`, `zsh-5.9` …), `-c`
  after other options, in later chain elements, behind wrappers with a path or
  different spelling, and behind `exec`/`builtin`.
- Unknown programs on `sh` that are invoked with `-c`/`-s` (e.g. `pwsh -c …`)
  require at least a confirmation.
- The risk indicator rates the code behind `-c` of every recognized shell (also
  behind `sudo`/`env`): `bash -c 'shutdown -h now'` now shows red.
- `trap` handlers and alias definitions always require confirmation, even with
  an allow rule; if the stored code matches a deny rule, it is blocked.
- The command length limit is now measured in bytes everywhere; long commands
  with multibyte characters no longer pass through an allow rule.
- MCP output does not reach the AI history of your own session, and your own
  chat does not reach the MCP session.
- In an MCP session, at most one action waits for confirmation; further ones
  are rejected immediately with a reference to the open confirmation.
- External tools (MCP) can open at most 4 sessions of their own per server;
  tool names are shortened to 64 characters in the tab and notification.
- If a tab with a pending confirmation is closed — also an MCP tab or after a
  reload — the action is rejected immediately.
- Command output, files read and server notes that an MCP client receives are
  redacted or fenced as untrusted, as with the built-in AI. Clients that parse
  the text literally will see a changed format.
- An empty MCP token is no longer accepted and is replaced at startup; tools
  set up with it need the new token from Settings.
- Linux: the MCP settings file `settings.json` now actually gets the
  permissions `0600` (existing ones on the next save of an MCP setting).
- Web content from web research is treated as untrusted: it is redacted,
  fenced, and turns on escalation after being read.
- `ssh_config` import: imported tags that match a tag allow rule (also via
  pattern) are deselected by default in the preview — unless they also match a
  deny rule.
- The file browser only reads local files that were chosen for the session or
  dragged into the window; other paths (also via `..` or symlinks) are
  rejected.
- Copies of server files left behind by “Open locally” are removed on the next
  start instead of remaining in the cache in plain text.

## [0.5.2] — 2026-10-01

### Added
- Server profiles can be exported to an OpenSSH `ssh_config` — for switching to
  another tool or simply as a readable backup. The generated file is accepted
  by `ssh` itself (verified with `ssh -G`). After the export, a message shows
  the path, any renamed server names (if a name did not yield a valid `Host`
  alias) and the line to include the file in your own `~/.ssh/config`.
- What cannot be mapped — groups, tags, notes, filter rules, security settings
  and the login method — does not disappear silently: for every affected
  server, a comment sits directly above its entry in the file.
- Server profiles can be imported from an OpenSSH `ssh_config`. A preview first
  shows in full what would be created — fields with their origin, the files
  read with their full path, the resulting folder structure, name conflicts and
  every line that is **not** imported. Individual entries can be deselected;
  if you cancel, nothing is created. A second import of the same file creates
  no duplicates.
- `Include` is read as well, and every included file becomes a subfolder.
  `ProxyJump` is mapped to the jump-host chain; a chain that loops back on
  itself is rejected at import time instead of only being noticed when
  connecting.
- For an `IdentityFile` line, the user decides what should happen: adopt the
  path as a key file (the default — the file is not opened in the process),
  read the key and store it in the keychain, or skip the line. If a path points
  to nothing, only that one entry falls back; the import continues and says
  why.
- New setting “Always ask on red risk” in the risk classifier section, **on by
  default**. When on, every AI suggestion that the risk indicator rates red on
  the server or the data axis always requires a confirmation — even against an
  allow rule. Takes effect from the next connection.
- The About section of Settings now has a “Third-party licenses” entry that
  shows the license texts of all Rust and npm dependencies, of build tools with
  shipped code and of the bundled fonts in a scrollable view. The list is
  regenerated with every release build and readable offline; a development
  build shows a notice instead that it is only included in release builds.

### Changed
- “Open locally” in the file browser rejects files over 50 MB and points to
  “Download”. No local copy is created in the process.
- The automatically generated title of a chat session is redacted before it is
  stored. The title is the only part of a session stored in plain text in the
  database — if the AI had taken a password from the conversation into the
  title, it was previously readable there. If the title then consists only of
  placeholders, no title is stored at all.
- When the AI proposes a note, its proposal is redacted **before** it appears
  in the comparison dialog — in the chat, when disconnecting, and for a
  proposal via MCP. The same version is displayed, confirmed and stored. If the
  proposal consisted exclusively of detected credentials, no proposal is
  created, and the app says so.
- “Add to note” is unchanged: what you yourself take from the chat into a note
  is not touched.

### Fixed
- When switching the login method, the previous credentials were lost if saving
  failed. If you switched a server from password to “Certificate” and left the
  fields empty, you correctly got an error message — but the password had been
  removed from the keychain afterwards, while the server was still stored as a
  password login. It could no longer connect, and nothing indicated why. The
  same applied if the keychain, the sudo password or the saving itself failed.
  Credentials of the previous login method are now only removed after the new
  ones have been saved successfully.
- A self-hosted AI server with a small context window previously returned an
  error instead of an answer when the response budget was too large. The app
  now recognizes this case from the server's error message and repeats the
  request once with a smaller budget.
- The error message “Context too large for the AI provider” now names the
  remedy: lower the “Max. response length (tokens)” setting or start a new
  chat.
- With Anthropic, the automatic retry after a truncated response no longer
  goes below a “Max. response length” you set yourself.
- The `ssh_config` import on Windows now follows every `Include`. Previously,
  every included file was silently skipped because the prefix that Windows
  prepends to canonical paths was mistaken for a wildcard character.
- If access to the system keychain fails although it was reachable at startup
  — because it is locked or access was denied — an explanatory message now
  appears in the app's language instead of the raw English text of the keychain
  library (“No default store has been set …”). This affects saving and reading
  API keys, server passwords, passphrases and sudo passwords.
- When connecting and when testing a connection, such an error is no longer
  shown as “Network error” or “Credentials could not be resolved” but names the
  keychain as the cause. This also applies to a chain via jump hosts.
- A single failed access no longer counts as “keychain unavailable”. The
  message no longer claims that, and the next access succeeds again as soon as
  the keychain responds. If the entry is simply missing from the keychain, the
  previous message “no entry found” remains — that is not a keychain failure.

### Security
- No export ever writes a password, a passphrase or key contents — only, for
  the matching login method, the path to a key file. A server whose key is in
  the keychain does not silently lose any information: the comment above its
  entry says that the key is missing and why.
- The export rejects your own `~/.ssh/config` as a target — even if it is
  explicitly chosen in the save dialog and an overwrite is confirmed. That file
  is never touched.
- The local pseudo-server never appears in the exported file.
- The import by itself opens only `ssh_config` files. A key file is only read
  if you explicitly ask for it, only when confirming, and only the files that
  the preview named beforehand.
- No content from a file that was read reaches the screen: an included file
  that is not an `ssh_config` is reported with its path and skipped; for a line
  that was not imported, only the name of the directive with its line number
  appears, never its value.
- An imported file cannot set any security setting of a profile — escalation
  based on server content and the AI check always stay at the product
  defaults.
- Excessively large, deeply nested or self-including configurations lead to an
  understandable message instead of a hanging or crashing program.
- If you turn off the elevated file browser mode during a running action (e.g.
  recursive delete or changing permissions), that action now aborts
  immediately.
- The 256 KB limit of “Copy file content” in the file browser now also holds
  if the file grows between the size check and reading, or if its size cannot
  be determined.
- The TLS library for connections to AI providers (`rustls`) is updated to
  0.23.45, fixing RUSTSEC-2026-0285 (TLS 1.3 handshake messages were accepted
  across encryption levels).
- If the optional AI second opinion raises the data risk to red afterwards —
  that is, only after a suggestion was already announced as “runs
  automatically” —, the action no longer runs automatically but requires a
  click like any other confirmation.
- At the default level, the log file no longer contains any content: no
  command, no command output, no chat, note or prompt text, no tool arguments
  and no error message from an AI or SSH connection. Only content-free details
  remain — IDs, decision, rule that applied, lengths, exit code, error codes.
  This holds regardless of whether a password is written in a form that the
  automatic suppression recognizes. If you need the contents for
  troubleshooting, start the app with `RUST_LOG=debug`; there, they still pass
  through the suppression. The only exception remains an AI provider's response
  to an error — it is needed to detect a misconfiguration, and appears in the
  log suppressed and truncated to 512 characters.
- Passwords passed as an argument to a command-line program are now redacted
  before a command or its output goes into the AI context, the log, the chat or
  to an MCP client: `mysql`/`mariadb`/`mysqldump`/`mysqladmin` with an attached
  `-p`, `sshpass -p`, `curl -u user:password`, `htpasswd -b`, `redis-cli -a`,
  `smbclient -U user%password`, and `openssl -pass pass:…` and `openssl -k`.
  Program, switch and user name remain readable — only the value disappears.
- Additionally detected: Twilio API keys, SendGrid keys, the keys in Azure
  connection strings (`AccountKey=`, `SharedAccessKey=`), Argon2 and phpass
  password hashes, and JSON Web Tokens without a `Bearer` prefix.
- The prompt for an unknown or changed host key can now be operated entirely
  with the keyboard: on opening, focus is on the reject button, Tab no longer
  leaves the dialog, and Escape rejects the connection (never “trust”). An
  Enter key held down from a previous dialog no longer decides anything
  automatically. Screen readers now announce the dialog as modal.

## [0.5.1] — 2026-09-25

### Added
- File browser with elevated rights: an “Elevated rights” switch opens the
  file browser as root (or another user) by starting the SFTP server through
  `sudo -n` — like WinSCP. This requires a passwordless sudo rule for
  `sftp-server` on the server; the app never asks for a sudo password. If the
  rule is missing, the app shows the matching sudoers line to copy, along with
  a note on what it means. The mode is never on by default, is not saved, is
  impossible to miss thanks to a frame and a banner, and confirmations name it
  (“Delete … as root?”). The AI and MCP clients have no access to this
  channel. The app detects the path to `sftp-server` automatically; it can be
  overridden in the server profile under “Advanced”.
- Every file browser action now reports its result: success is shown briefly
  (“datei.conf” downloaded to ~/Downloads”, with “Show in Finder”), errors
  stay visible with the reason. Folder, recursive and multi-item actions
  summarize the result in a single message with a count.
- The About dialog now also shows whether a dev or a release build is running
  (e.g. “0.5.0 (d887019) · Community · Dev build”); the title bar marks dev
  builds with “· Dev”. Both use separate data directories — so it is
  immediately clear which data you are looking at. “Copy” takes the whole line
  for bug reports.
- The chat can now be used at any time, even while the AI is working: a message
  written in the meantime interrupts nothing, but is queued and sent to the AI
  with the next request (or right afterwards, if no further round follows) —
  handy for making corrections without waiting for the answer to finish. The
  “Stop” button appears for every running answer and immediately aborts the
  running request to the AI provider, instead of only preventing further
  automatic rounds. A command that is currently running on the server runs to
  completion; an open confirmation dialog stays open.
- The AI is now instructed to avoid reading passwords, private keys, tokens and
  similar secrets where possible: existence is checked via metadata (e.g. file
  size), and such files are copied directly on the server (`cp`, pipe) instead
  of being read and rewritten — so secrets never end up in the chat history in
  the first place.
- The app now uses Anthropic's prompt caching for the system prompt, tool
  definitions and server note — these barely change within a session, but so
  far were re-sent with **every** request and counted fully against the
  input-token rate limit. For most Claude models, cached tokens do **not**
  count against the rate limit, so this noticeably reduces costs and
  **rate-limit load** (Anthropic gives 80% cache hit rate = effectively 5× more
  input throughput per minute as an example). The `uname` system banner of the
  connected server, previously embedded directly in the system prompt, moves
  into a separate message marked like command output (it could otherwise have
  invalidated the cache in every session).
- New “Create diagnostics package” button in Settings (Diagnostics) next to
  “Open log path”: creates a single, redacted text package (version + build
  hash, operating system/architecture, data paths, configured AI provider
  **types**, server **count**, the last up to 500 log lines) to pass on to
  support or attach to a GitHub issue. Contains **no** credentials, passwords,
  host keys, server addresses or note/chat contents; embedded log lines
  additionally go through the same redaction as elsewhere in the app. It is
  shown as a preview before saving — nothing is saved or sent automatically.
- The app now reads the AI provider's rate-limit headers (Anthropic:
  `anthropic-ratelimit-{requests,input-tokens,output-tokens,tokens}-
  {remaining,reset}`) and throttles proactively instead of running blindly into
  the limit: if the known remaining budget drops below ~15% (or an estimated
  request would exceed the remaining token budget), the app waits until the
  known reset time before sending the request — the chat shows “Waiting for AI
  budget — next attempt in Xs…” in the meantime, and the request is sent
  automatically afterwards. All AI calls (main chat, optional second
  opinion/injection check, summary, auto-title, note suggestion/shortening)
  that use the same API key/endpoint/model share one common budget. Providers
  without these headers (e.g. a local Ollama endpoint) remain unchanged — no
  proactive waiting, only the existing reactive retry after a 429.
- The app now shows an understandable message on startup errors instead of a
  silent crash: if the database cannot be opened (e.g. created by a newer
  program version, corrupted, or the data directory is not writable) or the
  host key store cannot be loaded, a dialog with the cause now appears instead
  of an unexplained crash before the first window. If the system keychain is
  locked or unavailable at startup, the app still starts as before (chat
  history and note summaries are then disabled for this program run), but now
  also shows this visibly instead of only logging it silently.
- If a server's saved note is very large, the app now offers to summarize it
  with the AI (or shorten it yourself) when you disconnect — as with every AI
  note suggestion, the summary is only actually saved after confirmation in the
  diff comparison (old/new), never automatically. This suggestion now also
  appears for the local pseudo-server (localhost).
- When editing a very large note, the note editor now shows an unobtrusive
  hint with a direct link to have it summarized by the AI right away (same
  confirmation flow as the suggestion on disconnect).

- The AI's maximum response length now depends on the model instead of being
  fixed at ~4000 tokens (up to 128K for current Claude models) — a limit that
  was too tight occasionally caused the response to break off in the middle of
  a sentence/command. If a response still breaks off at the length limit, the
  text so far stays visible and a “Continue” button resumes the response
  exactly where it ended. In addition, the AI provider form has an optional
  “Max. response length (tokens)” field under “Advanced” for providers with an
  unknown output maximum (e.g. a self-hosted model) — the default is still
  “Automatic”.
- If you open the AI provider settings without a configured Ollama provider,
  the app searches once for a locally running Ollama (`127.0.0.1:11434`) and
  offers to adopt it — including model selection. If no Ollama is found, a
  compact guide shows how to install it. No network call without this action or
  a click on “Search again”.
- If no server of your own has been created yet, the server list now actively
  leads to the creation dialog with “Create first server”, instead of only
  showing a developer text.
- When creating a server with key login, a hint recommends Ed25519 keys
  (`ssh-keygen -t ed25519`) — RSA remains supported.
- For Ollama, the API key is no longer required in the form.
- The diagnostics view shows a line “System keychain: available / unavailable
  (reason)” along with the next step — available for lookup even after the
  startup dialog has already been dismissed.
- The “Load models” button is now also available for Anthropic providers — it
  was missing there entirely before.
- When creating and editing a server, a fifth login method is now available
  alongside password, private key, SSH agent and certificate: “Key file” — a
  path instead of content stored in the keychain, like `IdentityFile` in
  `ssh_config`. Before saving, the interface shows whether the file exists,
  whether the permissions are right, whether it looks like an OpenSSH key and
  whether it is encrypted. The server list and details show the path the login
  depends on.
- A button “Move to keychain” stores the content of such a key file in the
  system keychain once and switches the login method to “Private key” — the
  original file is left unchanged. Beforehand, a dialog shows which file will
  be read and what changes.

### Changed
- Smart SSH is now open source under the **Apache License 2.0** (previously
  Functional Source License 1.1, FSL-1.1-MIT). This applies retroactively: all
  already published versions may also be used under the Apache License 2.0.
- The system prompt now explicitly instructs the AI to actually propose an
  announced command via `suggest_command`, instead of only announcing it in
  running text and stopping there — an observed pattern in which automatic
  continuation stalled for no apparent reason. Short explanations before a
  command remain explicitly welcome.
- Error messages on the path “set up provider → create server → test
  connection → connect” now consistently name the cause **and** the next step,
  in German and English — among others for a wrong API key, unknown model,
  unreachable local AI service, rejected SSH connection, unknown host,
  unreachable host and rejected/not confirmed in time host key.
- Establishing the SSH connection now aborts after 10 seconds without a
  response with a clear message, instead of waiting for the operating system
  for minutes.
- The startup dialogs (database, host key and keychain errors) now speak German
  or English, depending on `LC_ALL`/`LC_MESSAGES`/`LANG`. The default remains
  German if no usable language setting is set.
- A mistyped model name for Anthropic now correctly shows “Model not found”
  instead of “Provider unreachable”.
- The placeholder text in the Manage view without a selected group/server is
  now also translated into English (previously it appeared in German in the
  English interface as well).
- API key, server password, passphrase and sudo password are now trimmed at
  the edges by the same rule. Only the edges: what is inside a value stays
  untouched — even an unusual character that might belong there.
- The same rule applies to a self-set path to `sftp-server` (elevated file
  browser): an invisible character at the edge is removed instead of rejecting
  the path as invalid. Such a character **inside** the path still leads to
  rejection, unchanged.
- As a consequence, the check for injected instructions can now trigger more
  often — for example when the model quotes an ordinary configuration line
  such as `PermitRootLogin yes` in its reasoning. The next action then
  requires a confirmation instead of running automatically. This is the safe
  direction: one question too many is visible and settled with a click, a
  swallowed warning is not.
- An already saved rule with such a pattern — for example from an older
  program version — is visibly marked in the rule list, with a note that the
  pattern is invalid and the location within it. Editing and deleting remain
  possible; saving then requires a valid pattern. In addition, such a rule is
  noted in the log on every evaluation (with the rule ID, never with the
  command).
- If the rule form reports an invalid pattern, it now shows an understandable
  sentence in the selected language and, below it, the exact location in the
  pattern — previously only the English text of the underlying library.
- The priority of a rule marked this way can no longer be moved with the arrow
  keys; the arrows are disabled and state the reason.
- The suggestion to summarize a very large note with the AI now has a ✕ button
  to close it and a “Later” button, after which it does not appear again for
  this server until the app is next started.
- This suggestion and the hint when editing a large note in the note editor
  now only appear from 10,000 characters instead of the previous 8,000 bytes.
- AI responses without text no longer disappear silently. If a reasoning
  model's response breaks off empty because of the output limit, it is
  automatically retried once with more budget; if a response to a message
  still ends up with no text and no suggestion at all, the chat now shows a
  hint with the tip to raise the output limit in the provider settings.

### Fixed
- “I'll do it myself” in the shortening suggestion now scrolls straight to the
  note field and focuses it, instead of only opening the server form.
- An AI provider (or an intermediate proxy) that answered an error status
  immediately but then left the response body hanging could block a chat turn
  indefinitely and without any error message (chat no longer responds, no log
  entry). The call now aborts after 90 seconds at the latest with a visible
  error message.
- A very long chat session or a very large server note could make an AI request
  so large that it exceeded the model's context window — the chat then hung
  without a response/error message. Before every request, the app now
  estimates the actual size and shortens automatically if needed: older
  conversation rounds are replaced by a continuously updated summary created
  by the AI (if this summarization call fails, the app truncates instead as
  before — the chat remains functional in any case), then, if necessary,
  overly long individual command outputs and finally the note are shortened —
  the saved note and the complete session history remain untouched.
- An AI provider call could hang indefinitely without any error message after
  a brief network dropout (the chat then simply stopped responding). The
  connection to the AI provider now uses active TCP keepalive, so that a
  connection that “silently died” through the dropout is detected faster.
- Linux without a system keychain: instead of the English library text “No
  default store has been set, so cannot search or create entries”, Smart SSH
  now names the actual state, the features blocked by it and the package that
  fixes it — depending on whether no Secret Service provider is running
  (`sudo apt install gnome-keyring`, also under KDE), no D-Bus session bus is
  reachable (`sudo apt install dbus-user-session`) or the keychain is merely
  locked. A locked keychain never leads to an installation suggestion. Users
  who use KWallet or KeePassXC anyway are told that their Secret Service
  integration must be running or enabled — installing additional packages
  alone is not enough there.
- The startup dialog used to claim that without a keychain everything except
  the chat history works normally. That was not true: without a keychain, AI
  providers, server passwords, passphrases and sudo passwords can neither be
  saved nor read. The dialog now lists what is actually blocked — and what
  still works (SSH agent, keys without a passphrase).
- The server form reported “no sudo password stored” when the keychain could
  not respond at all. It now shows a neutral state instead of claiming
  something it cannot know.
- “Remove stored sudo password” reported success even if the keychain could not
  delete the entry — the password would have continued to be fed in at the
  next `sudo`. The operation now visibly fails.
- Deleting a server still works even when the keychain is stuck. New: Smart SSH
  then states explicitly which entries were left behind in the keychain, that
  they are now orphaned there and how to remove them by hand.
- “Test connection” now evaluates empty and pasted credentials exactly like
  “Save”. When creating a new server and leaving the password, key or
  certificate field empty, the test reports the error message instead of
  logging in with an empty value — on a server that allows empty passwords, it
  could previously report success even though the same server could not be
  saved afterwards. When editing, an empty field still means “use the stored
  credential”. The message is the same as when saving (and in the selected
  language), such as “Password is required”.
- “Test connection” now treats the passphrase of a key file or private key
  exactly like “Save”. Previously, the same pasted value could make the
  connection test fail and then still be saved correctly — so the test said
  something different from the server that resulted from it.
- A pasted API key or password now also works when an invisible character
  ended up at the edge while copying — such as a BOM from a text file or a
  zero-width space from a web page. Previously, such a value was saved
  unchanged, the login failed, and the key still looked correct in the
  interface.
- A filter rule whose pattern cannot be compiled is now rejected on creation
  and on change, instead of being saved and then sitting uselessly in the
  list. Previously this applied to every action — including a deny or confirm
  rule that silently did nothing as a result. This applies to the rule form and
  to the quick rule from the confirmation dialog.
- The confirmation dialog no longer suggests a quick rule whose pattern cannot
  be compiled. Previously, such a suggestion arose from a command with a
  bracket in an argument and could be selected, but did not result in an
  effective rule.
- Credentials in a connection URL are now fully redacted even if the password
  or user name contains an unencoded `@` (such as
  `postgres://app:Xy9@kLm2@db/prod` or the `user@tenant` notation required by
  several hosted databases). This applies to everything sent to the AI model
  and to everything stored in the conversation history.
- A password parameter in the query string of a connection URL without a path
  (`redis://cache:6379?password=…`) is likewise fully redacted.
- “Test credentials” for an Anthropic provider wrongly failed with “Provider
  unreachable” although the key was valid — the probe sent no system prompt,
  and Anthropic rejects an empty system text block with a caching marker.

### Security
- Glob `*` in path-shaped allow/deny rules (patterns with a file-path-like
  argument, e.g. `Allow: cat /var/log/*`) no longer crosses directory
  boundaries, not even when hidden via shell quoting/escaping (`\..`, `".."`,
  `'..'`, brace/bracket tricks). Previously, a harmlessly granted allow rule
  such as `cat /var/log/*` could also automatically allow
  `cat /var/log/../../../etc/shadow`, because the glob `*` went across `/`
  boundaries — the filter engine thereby “allowed” something that was never
  meant to be approved. **Behavior change**: an existing path-shaped rule with
  a single `*` now covers only one directory level (e.g. `/etc/*` still
  matches `/etc/passwd`, but no longer `/etc/nginx/nginx.conf`). For
  **deny/confirm** rules needing multi-level protection, use `**`
  (`/etc/**`) — existing deny rules never lose protection scope in the process
  (old and new matching both apply). For **allow** rules, `**` is NOT
  recommended: in an allow rule, `**` can also allow additional, unintended
  command parts beyond the argument actually meant — for multi-level allow
  needs, create several specific, single-level allow rules instead. Command
  argument globs without path character (e.g. via a URL) are unchanged.
- A command proposed by the AI whose response was cut off mid-proposal by the
  length limit could, in a rare case, still get through to the confirmation
  dialog — with content that by chance looked complete but was in fact
  truncated. Such a truncated proposal is now never shown or executed again;
  the app instead retries once automatically with more room before, in the
  exceptional case, showing a visible error instead of an incomplete command.
- API keys of AI providers and code hosts are now redacted even without a
  recognizable keyword in front of them, before text goes to the AI or is
  stored: Anthropic (`sk-ant-…`), OpenAI (`sk-proj-…` and others), OpenRouter
  (`sk-or-v1-…`), GitLab (`glpat-…`, `glrt-…`, `gldt-…`), Hugging Face
  (`hf_…`), Groq (`gsk_…`) and xAI (`xai-…`). The same applies to headers such
  as `x-api-key`, `api-key`, `x-goog-api-key`, `Authorization: Basic …` and
  `Authorization: Token …`, passwords in arbitrary addresses of the form
  `scheme://user:password@host` (the user name stays readable) and the
  credentials from `.netrc`, `.pgpass`, Docker and kubeconfig files.
- If an AI suggestion reads a typical secrets file (private SSH and host keys,
  `*.pem`, `*.key`, `*.p12`/`*.pfx`/`*.jks`, `.env`/`.envrc`, `/etc/shadow`,
  `~/.aws/credentials`, `~/.docker/config.json`, `~/.kube/config`, `.netrc`,
  `.pgpass`, `.git-credentials`, `~/.gnupg`, `/etc/ssl/private`, `~/.npmrc`,
  `~/.pypirc`, `~/.my.cnf`, shell histories, process environments,
  `wp-config.php`, Kubernetes admin configurations and others), the app now
  always asks — even if an allow rule would otherwise approve the command
  automatically. This also applies to requests from external MCP clients and
  to reading a file directly, and it cannot be bypassed via path tricks,
  directory changes, wildcards or prepended commands. **Behavior change:**
  recursive searching (`grep -r`, `rg`) and reading via `find -exec`/`xargs`
  also always asks, because the content cannot be checked beforehand.
- If the AI proposes a call to `sftp-server` (for example via `sudo -n`), the
  risk assessment now shows red and the app always asks — even if an allow
  rule would otherwise approve the command: with the sudo rule for the
  elevated file browser, this means file access with root rights.
- If you reject one of several actions of an AI response (or a rule blocks it),
  the remaining actions of the same response no longer run automatically but
  ask as well — they could build on the rejected one.
- The confirmation dialog for writing a file now says up front if the app would
  write with the stored sudo password when permissions are missing. Previously
  this was only visible in the result.
- A host key dialog that is never answered (e.g. because the window was
  reloaded) no longer makes the connection setup wait forever. After one hour
  the app aborts and the prompt counts as rejected; a host key is never trusted
  through the passage of time. “Load models” and the attestation query also
  no longer hang on a provider that does not respond, but report an error
  after 90 seconds.
- The AI second opinion on data risk and the check for injected instructions
  now read their verdict reliably from the response: if a response contains
  several verdict words, the warning one counts. Previously the one named first
  counted — a response that quoted the checked text and contained a “no”/
  “none” in it could thereby swallow a warning given afterwards. For the check
  for injected instructions, this could be exploited deliberately, because the
  checked text there comes from an untrusted source. A warning can no longer
  get lost through word order.

## [0.5.0] — 2026-09-11

### Added
- The chat input field now allows multi-line input: Enter sends, Shift+Enter
  inserts a line break, and the field grows with its content up to a maximum
  height and then scrolls internally.
- Chat: "Add to note"/"Export as Markdown" are still available on every
  answer (also reachable by keyboard), but now appear only on hover/keyboard
  focus instead of being permanently visible — an export or note transfer that
  is running, has failed or has just succeeded always stays visible,
  regardless of hover/focus.
- Settings: the AI provider section has been reworked — configured providers,
  the optional risk second opinion and the form for a new provider now sit in
  clearly outlined, grouped cards instead of a low-contrast, unstructured
  list; all form fields have a visible focus outline, and the format hint for
  the API key and the test result appear as separate, clearly recognizable
  notice boxes.

### Fixed
- Chat input field: pressing Enter during an ongoing IME composition (e.g.
  candidate selection with East Asian input, accent input via dead keys) no
  longer sends an unfinished input prematurely.
- Settings: some categories ("Display & Language", "Sessions & Data", "MCP
  Server") showed their title twice (once from the settings navigation, once
  as a heading in the content).
- Settings: the navigation entries "Sessions & Data" and "MCP Server" were
  always shown in German regardless of the UI language — they now appear
  translated into English when the UI language is English.

### Security
- Command output containing Unix password hashes (e.g. `/etc/shadow`, Apache
  `.htpasswd`) was previously passed on unredacted to the AI provider or a
  connected MCP client if the user let the underlying command run (after the
  usual confirmation dialog) — the redaction simply did not know their hash
  format. It now detects common crypt hash formats (MD5, SHA-256, SHA-512,
  yescrypt, scrypt and bcrypt hashes) and replaces only the hash part; the
  user name and other fields remain readable.
- For the same reason, DB connection strings (Postgres/MySQL/MariaDB/MongoDB/
  Redis/AMQP, password between `:` and `@`) as well as provider tokens with a
  distinctive prefix (Slack, Stripe, Google API, npm) were previously passed
  on unredacted. These are now detected as well — for connection strings only
  the password segment is replaced; scheme/user name/host/database remain
  readable.

## [0.4.6] — 2026-09-10

### Added
- File manager: column widths (Name, Size, Permissions, Modified) can now be
  adjusted by dragging (minimum widths; Name remains the flexible remainder).
- The split between the AI area and the SSH/SFTP area (terminal/file manager)
  can be adjusted by dragging the divider (minimum sizes for both areas,
  fallback to the default split in very small windows). Both settings survive
  a restart.
- File manager: right-click now opens the same context menu as the three-dot
  icon, with new actions — download directly to the default download
  directory or via dialog to a chosen location (also for folders,
  recursively), copy file content, copy path, properties (size, permissions
  numeric + symbolic, owner/group, modification date) and refresh.
- File manager: actions that modify the server — edit permissions (chmod,
  checkbox matrix + numeric, optionally recursive for folders), delete now
  also for folders (recursive, with the file/folder count in the
  confirmation), rename with collision warning, move via cut/paste (also with
  collision warning) and upload with a diff preview when overwriting an
  existing file. No confirmation except for irreversible/overwriting actions
  — manual file browser actions (like the terminal) do not pass through the
  filter engine.
- Settings: new category "Files" — set a local default program per file
  extension (fallback: operating system default). Purely local, with no
  server involvement.
- File manager: "Open locally…" downloads a file to a controlled temp
  directory, opens it with the configured (or the operating system default)
  program, and automatically offers the upload after a local change is
  detected — including a diff preview and a warning if the file on the server
  has also changed since the download. The editing copy is cleaned up when
  editing ends or, at the latest, when the connection is closed.
- File diff previews (note/file write operations, file overwrite on upload)
  now show the line number before each added or removed line.

### Fixed
- File manager: the three-dot menu on an entry often could not be opened, or
  immediately closed a menu of another entry that had just been opened —
  caused by an internal "click outside closes" mechanism that collided with
  every further click.

## [0.4.5] — 2026-09-09

### Fixed
- **Critical regression from 0.4.4 fixed**: 0.4.4 no longer started at all on
  Windows (`Migrate(VersionMismatch(1))` crash on every start, confirmed by a
  tester log). The cause was a side effect of the CI fix in 0.4.4 itself
  (`.gitattributes`) — as a result, the Windows CI checked out the SQL
  migration files with different line endings than in 0.4.1–0.4.3, which
  changed the checksum of the first migration embedded at compile time and
  made it invalid against the existing databases of existing Windows
  installations. Narrowed down to what was actually affected (Rust source
  files) — SQL migrations keep their original checkout behavior.

## [0.4.4] — 2026-09-09

### Fixed
- Title bar buttons on Windows/Linux were visible the whole time, but with
  very poor contrast (barely visible gray icons, only "Close" visibly reacted
  to hover): `tauri-plugin-decoration` by default tints its controls for a
  **light** title bar and only switches to light icons when the operating
  system is set to dark mode — but our app is always dark, regardless of the
  Windows theme. Now enforces the dark color scheme unconditionally —
  confirmed fixed on Windows 11.

## [0.4.3] — 2026-09-09

### Fixed
- Two CSS variables required by `tauri-plugin-decoration` according to its own
  documentation (`--tauri-plugin-decoration-titlebar-height`/`-z-index`) were
  never set — now set. Ultimately this was not the cause of the reported
  visibility problems (see 0.4.4), but a correct addition in its own right
  according to the plugin documentation.

## [0.4.2] — 2026-09-09

### Added
- Version + commit hash (`0.4.2 (a5b3e01)`) are now visible at a glance: in
  the first log line, copyable in a new "About" category of the settings, and
  (only during the 0.x test phase, easy to switch off) additionally in the
  title bar — identifies a bug report/log unambiguously, even when several
  builds carry the same version.

## [0.4.1] — 2026-09-09

### Added
- Settings restructured: navigation on the left, content on the right
  (instead of one long, unstructured list) — categories for AI providers,
  Display & Language, Diagnostics, Sessions & Data and MCP Server.
- AI provider form: immediate, purely local hint if an entered API key does
  not match the expected format of the selected provider (only a hint, never
  blocks saving).
- AI provider form: "Test credentials" button checks the credentials just
  entered, not yet saved, with a real mini request and shows whether they are
  valid, authentication fails, or the provider is unreachable.

### Fixed
- A pasted API key, server password/sudo password or key passphrase with a
  trailing line break/space (e.g. from a copy-paste on Windows) is now trimmed
  on saving, instead of letting authentication fail with "Invalid
  credentials".
- Windows: the title bar now falls back cleanly to the full native title bar
  (including working minimize/maximize/close controls and window dragging) on
  an activation error, instead of getting stuck in a broken intermediate
  state.
- A rate limit (HTTP 429) reported by the AI provider — previously the most
  common reason why the AI stopped answering in the middle of a session
  without any message — is now retried automatically with backoff and
  `Retry-After` handling; the multiple AI requests per message (main answer,
  risk second opinion, injection check) are spread out over time instead of
  being sent as a burst. If it still fails, the chat now shows a dedicated,
  actionable message ("please wait a moment and send again") instead of the
  generic "Check provider configuration" message.

### Security
- When an AI provider fails (wrong API key, rate limit, network error, model
  not found), the provider's error response is now written to the log in
  redacted form, in addition to the existing UI message — makes diagnosis
  easier without ever revealing a secret.

## [0.4.0] — 2026-09-07

First public test version.

### Added
- Word export as the first Pro module **(Pro)**.
- License entry UI with live activation **(Pro)**.

### Security
- Resource caps against hostile/faulty servers: an output cap that previously
  only took effect after complete buffering now limits already during
  streaming; an explicit recursion cap against nested command substitution.
- Integrity of the fencing markers for untrusted content in the AI context
  secured.

### Fixed
- Hardening round for the test phase: orphaned keychain entries after a failed
  server creation are now reliably rolled back, error messages (wrong API key,
  host unreachable, provider not started, …) now name the next step instead
  of raw technical details, and a crash at startup is now guaranteed to end up
  in the log file instead of disappearing without a trace.

## [0.3.0] — Initial Early Access

First coherent version: SSH client with AI copilot and filter/policy engine
with a confirmation workflow for every suggested command, server/group/rule/
note management, MCP server integration, persistent chat sessions, risk
indicators, multi-provider AI integration (Anthropic, OpenAI, Ollama, generic
OpenAI-compatible) with redaction of sensitive content, macOS build signed
and notarized.
