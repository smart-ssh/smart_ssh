use crate::filter::{
    exceeds_command_length_limit, resolve_effective_command, resolved_forms, segment_command,
    DEFAULT_MAX_COMMAND_LENGTH,
};

use super::glob_pattern::{glob_has_secret_hint, glob_to_regex, split_at_redirects};
use super::patterns::{
    secret_path_patterns, SECRET_FILE_CANDIDATES, SECRET_PATH_HINTS, SECRET_READ_COMMANDS,
    SECRET_RELATIVE_PREFIXES, SSH_KEY_GLOB_CANDIDATES,
};
use super::secret_directory::{archives_secret_directory, WorkBudget};
use super::types::CommandCheckFinding;

/// Spec 0068, Teil 2: liefert eine Begründung, wenn `command` den Inhalt
/// eines Secret-Pfads in die Ausgabe bringt (oder vom Server wegträgt). Der
/// Aufrufer (`app-logic::orchestration::action_exec::handle_action_proposed`) macht aus
/// `AutoExec` dann **immer** `Confirm` — auch wenn eine Allow-Regel greift
/// —, reine Eskalation wie bei Spec 0039. Eine `Deny`-Entscheidung bleibt
/// unberührt.
///
/// **Nie schwächer als die erste Fassung:**
/// die erste Fassung (`first_version_secret_read_reason`) läuft
/// unverändert weiter; die erweiterte Prüfung
/// (`extended_secret_read_reason`) kommt nur hinzu. Eine Umstellung der
/// erweiterten Prüfung kann so nie etwas durchlassen, das vorher
/// eskaliert wurde.
pub fn secret_path_read_reason(command: &str) -> Option<CommandCheckFinding> {
    first_version_secret_read_reason(command).or_else(|| extended_secret_read_reason(command))
}

/// Erste Fassung (Commit `8817a6f`), wörtlich: Lesebefehl am Anfang eines
/// Teilkommandos + Secret-Pfad, `-exec`/`xargs` mit Secret-Hinweis,
/// Platzhalter auf Punktdateien/Secret-Hinweise.
fn first_version_secret_read_reason(command: &str) -> Option<CommandCheckFinding> {
    if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
        return Some(CommandCheckFinding::NotAssessable(
            "Kommando zu lang für eine Prüfung auf Secret-Pfade",
        ));
    }

    let mut segments = segment_command(command);
    segments.push(command.to_string());
    let resolved = resolved_forms(command, &segments);
    segments.extend(resolved);

    static READ_START: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    static EXEC_READ: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let read_start = READ_START.get_or_init(|| {
        regex::Regex::new(&format!(r"^\s*{SECRET_READ_COMMANDS}\b"))
            .expect("eingebautes Lesebefehl-Muster ist gültig")
    });
    let exec_read = EXEC_READ.get_or_init(|| {
        regex::Regex::new(&format!(
            r"(?:-exec|-execdir|xargs)(?:\s+-\S+)*\s+(?:sudo\s+)?{SECRET_READ_COMMANDS}\b"
        ))
        .expect("eingebautes exec-/xargs-Muster ist gültig")
    });

    let normalize = |text: &str| -> String {
        text.to_lowercase()
            .chars()
            .filter(|c| !matches!(c, '\'' | '"' | '\\'))
            .collect()
    };
    let full = normalize(command);

    for segment in &segments {
        let normalized = normalize(segment);
        if exec_read.is_match(&normalized) && SECRET_PATH_HINTS.iter().any(|h| full.contains(h)) {
            return Some(CommandCheckFinding::Match(
                "Liest Dateien per -exec/xargs aus einem Secret-Pfad",
            ));
        }
        if !read_start.is_match(&normalized) {
            continue;
        }
        if let Some((_, reason)) = secret_path_patterns()
            .iter()
            .find(|(pattern, _)| pattern.is_match(&normalized))
        {
            return Some(CommandCheckFinding::Match(reason));
        }
        let globbed_secret = normalized.split_whitespace().skip(1).any(|arg| {
            let has_glob = arg.contains(['*', '?', '[', '{']);
            let last = arg.rsplit('/').next().unwrap_or(arg);
            has_glob
                && (last.starts_with('.')
                    || arg.starts_with('~')
                    || arg.starts_with("$home")
                    || arg.starts_with("/root")
                    || SECRET_PATH_HINTS.iter().any(|h| arg.contains(h)))
        });
        if globbed_secret {
            return Some(CommandCheckFinding::Match(
                "Lesebefehl mit Platzhalter auf einen möglichen Secret-Pfad",
            ));
        }
    }
    None
}

/// Erweiterte Prüfung. Pro Teilkommando
/// (dieselbe Zerlegung wie die erste Fassung), auf quote-bewusst zerlegten
/// Wörtern mit lexikalisch normalisierten Pfaden (`//`, `/./`, `x/../`).
/// Eskaliert, wenn:
/// - ein Lesebefehl an **beliebiger** Stelle steht (hinter `docker exec`,
///   `sudo -iu`, `timeout -s`, als `/bin/cat`, `(cat …)`) und ein
///   Secret-Pfad vorkommt;
/// - ein Secret-Pfad (auch per Platzhalter) per `<` umgeleitet oder nach
///   `/dev/stdout`, `/dev/fd/…`, `/dev/pts/…`, `/proc/…/fd/…`, `/dev/tty`
///   geschrieben wird — bei jedem Befehl (`cp ~/.ssh/id_rsa /dev/stdout`);
/// - massenhaft gelesen wird (rekursives `grep` auch mit abgekürzten
///   Langoptionen, `rg`/`ag`/`ack`/`rgrep`, `-exec`/`xargs`, `xargs -a`);
/// - ein Wort eine nicht in einfachen Quotes stehende Variable oder
///   Kommando-Substitution enthält, oder ein `cd`-Ziel nicht prüfbar ist;
/// - ein **ungequoteter** Platzhalter im Verzeichnisteil steht oder den
///   letzten Pfadteil auf einen bekannten Secret-Dateinamen abbilden kann
///   (gequotete Platzhalter expandiert die Shell nicht — `sed 's/a.*/b/'`
///   bleibt unbehelligt);
/// - ein relativer Pfad zusammen mit einem `cd`-Ziel einen Secret-Pfad
///   ergibt (`cd /etc && cat shadow`);
/// - das Kommando zu lang für die Prüfung ist.
///
/// **Grenzen (ehrlich, bewusst)**: rein lexikalisch und pro Aktion — ein
/// Arbeitsverzeichnis aus einer früheren Aktion ist unbekannt. Nicht
/// erkannt werden Symlinks (`ln -s ~/.ssh/id_rsa x; cat x`), Programme
/// außerhalb der Liste (Skriptsprachen mit Dateinamen, `tar`), Kodierungen
/// und Umwege über eine zuvor unverdächtig kopierte Datei. Inline-Code
/// (`python -c`, `bash -c`, `$(…)`) setzt die Filter-Engine ohnehin auf
/// Bestätigung; Redaction bleibt die weitere Schicht.
fn extended_secret_read_reason(command: &str) -> Option<CommandCheckFinding> {
    extended_secret_read_reason_in(command, &[], 0, &NestedBudget::default())
}

/// Laufzeitschutz für die Rekursion in Code-Strings: jeder Code-String
/// wird nur einmal geprüft (er taucht im Teilkommando, im Gesamtkommando
/// und in der aufgelösten Form auf), die Gesamtzahl ist begrenzt.
#[derive(Default)]
struct NestedBudget {
    checks: std::cell::Cell<usize>,
    seen: std::cell::RefCell<std::collections::HashSet<String>>,
    /// Work of all archive/transfer checks of the command (not per segment).
    work: WorkBudget,
}

/// Obergrenze für rekursive Prüfungen von Code-Strings je Kommando — darüber
/// wird eskaliert statt weiter zu zerlegen (Laufzeitschutz, fail-safe).
const MAX_NESTED_CHECKS: usize = 64;

/// Programme, die ihre Argumente (auch gequotete) an eine weitere Shell
/// geben — dort expandieren Platzhalter doch (`watch 'cat /etc/sha*'`,
/// `ssh h cat '/etc/sha*'`).
pub(super) const RESHELL_COMMANDS: &[&str] = &[
    "sh",
    "bash",
    "zsh",
    "dash",
    "ksh",
    "fish",
    "eval",
    "watch",
    "ssh",
    "su",
    "runuser",
    "script",
    "tmux",
    "screen",
    "kubectl",
    "docker",
    "podman",
    "flock",
    "parallel",
    "nsenter",
    "chroot",
    "systemd-run",
    // Further programs that hand their arguments to another shell.
    "csh",
    "tcsh",
    "ash",
    "mksh",
    "pdsh",
    "ansible",
    "machinectl",
    "mosh",
    "at",
    "batch",
];

/// Archivierer/Kopierer, die ein ganzes Verzeichnis einpacken bzw.
/// übertragen können (`tar cf - ~/.ssh | base64`).
pub(super) const ARCHIVE_COMMANDS: &[&str] = &["tar", "gtar", "zip", "cpio", "7z", "rsync", "scp"];

/// Checks the multi-word code strings handed to another shell
/// (`sh -c '…'`, `echo '…' | sh`) as commands of their own. Also marks the
/// quoted placeholders after such a program as expanding.
fn reshell_code_string_reason(
    words: &mut [ShellWord],
    cd_prefixes: Option<&[String]>,
    depth: usize,
    budget: &NestedBudget,
) -> Option<CommandCheckFinding> {
    // In einer weiteren Shell expandieren auch gequotete Platzhalter —
    // aber nur für die Wörter NACH dem weitergebenden Programm in
    // derselben Pipeline-Stufe (`docker logs web |
    // sed 's/.*x//'` ist kein Fall). Ein mehrwortiger Code-String ist
    // selbst ein Kommando; er wird im ganzen Teilkommando geprüft, damit
    // auch `echo '…' | sh` erfasst bleibt.
    let is_reshell = |word: &ShellWord| {
        RESHELL_COMMANDS.contains(&word.text.rsplit('/').next().unwrap_or(&word.text))
    };
    if words.iter().any(is_reshell) {
        let mut in_scope = false;
        for word in words.iter_mut() {
            if word.stage_start {
                in_scope = false;
            }
            if is_reshell(word) {
                in_scope = true;
                continue;
            }
            if in_scope && word.text.contains(['*', '?', '[', '{']) {
                word.unquoted_glob = true;
            }
        }
        for word in words
            .iter()
            .filter(|word| word.text.contains(char::is_whitespace))
        {
            if !budget.seen.borrow_mut().insert(word.text.clone()) {
                continue;
            }
            if let Some(reason) = extended_secret_read_reason_in(
                &word.text,
                cd_prefixes.unwrap_or(&[]),
                depth + 1,
                budget,
            )
            .or_else(|| first_version_secret_read_reason(&word.text))
            {
                return Some(reason);
            }
        }
    }
    None
}

/// Wie [`extended_secret_read_reason`], mit geerbten `cd`-Präfixen und
/// Rekursionstiefe für Code-Strings einer weiteren Shell.
fn extended_secret_read_reason_in(
    command: &str,
    inherited_prefixes: &[String],
    depth: usize,
    budget: &NestedBudget,
) -> Option<CommandCheckFinding> {
    if exceeds_command_length_limit(command, DEFAULT_MAX_COMMAND_LENGTH) {
        return Some(CommandCheckFinding::NotAssessable(
            "Kommando zu lang für eine Prüfung auf Secret-Pfade",
        ));
    }
    budget.checks.set(budget.checks.get() + 1);
    if depth > 3 || budget.checks.get() > MAX_NESTED_CHECKS {
        return Some(CommandCheckFinding::NotAssessable(
            "Zu tief verschachtelte Shell-Aufrufe für eine Prüfung auf Secret-Pfade",
        ));
    }

    let mut segments = segment_command(command);
    segments.push(command.to_string());
    let resolved = resolved_forms(command, &segments);
    segments.extend(resolved);

    let cd_prefixes = cd_prefixes(command).map(|mut prefixes| {
        prefixes.extend(inherited_prefixes.iter().cloned());
        prefixes.sort();
        prefixes.dedup();
        prefixes
    });

    for segment in &segments {
        let lower = segment.to_lowercase();
        let stripped = strip_quotes(&lower);
        let concrete =
            secret_path_match(&normalize_path(&stripped)).or_else(|| secret_path_match(&stripped));
        let mut words = shell_words(&lower);
        if let Some(reason) =
            reshell_code_string_reason(&mut words, cd_prefixes.as_deref(), depth, budget)
        {
            return Some(reason);
        }

        // Ohne bestimmbare `cd`-Präfixe trotzdem prüfen: mit
        // den festen Stellvertreter-Verzeichnissen.
        let prefixes_for_globs = cd_prefixes.as_deref().unwrap_or(&[]);
        let globbed = words.iter().find_map(|word| {
            word.unquoted_glob
                .then(|| glob_may_hit_secret(word_value(&word.text), prefixes_for_globs))
                .flatten()
        });
        let outputs = lower.contains('<')
            || STDOUT_TARGETS
                .iter()
                .any(|target| stripped.contains(target));
        if let Some(reason) = concrete.or(globbed) {
            if outputs {
                return Some(CommandCheckFinding::Match(reason));
            }
        }
        if outputs && cd_prefixes.is_none() && words.iter().any(|word| word.unquoted_glob) {
            return Some(CommandCheckFinding::Match(
                "Umleitung mit Platzhalter nach nicht prüfbarem Verzeichniswechsel",
            ));
        }
        if reads_file_via_xargs(&words) {
            return Some(CommandCheckFinding::Match(
                "xargs liest Argumente aus einer Datei – Inhalt nicht vorab prüfbar",
            ));
        }

        // Every read command of the segment gets the archive and bulk-read
        // checks, not only the first one (`gtar tf x.tgz grep -r key .`).
        let readers: Vec<usize> = words
            .iter()
            .enumerate()
            .filter(|(_, word)| is_read_command(&word.text))
            .map(|(index, _)| index)
            .collect();
        let Some(&reader) = readers.first() else {
            continue;
        };
        if let Some(reason) = concrete {
            return Some(CommandCheckFinding::Match(reason));
        }
        let reads_with_archiver = readers.iter().any(|&index| {
            ARCHIVE_COMMANDS.contains(&words[index].text.rsplit('/').next().unwrap_or(""))
        });
        if reads_with_archiver
            && archives_secret_directory(
                &words,
                cd_prefixes.as_deref().unwrap_or(&[]),
                &budget.work,
            )
        {
            return Some(CommandCheckFinding::Match(
                "Packt oder überträgt ein Verzeichnis mit Zugangsdaten",
            ));
        }
        if readers.iter().any(|&index| is_bulk_read(&words, index)) {
            return Some(CommandCheckFinding::Match(
                "Liest Dateien rekursiv bzw. per -exec/xargs – Inhalt nicht vorab prüfbar",
            ));
        }
        let Some(cd_prefixes) = cd_prefixes.as_deref() else {
            return Some(CommandCheckFinding::Match(
                "Lesebefehl nach Verzeichniswechsel in ein nicht prüfbares Ziel",
            ));
        };
        for (index, word) in words.iter().enumerate() {
            if index == reader {
                continue;
            }
            if word.expands || word.text.contains('`') {
                return Some(CommandCheckFinding::Match(
                    "Lesebefehl mit Variable im Pfad – Ziel nicht prüfbar",
                ));
            }
            if word.text.starts_with('-') && !word.text.contains('=') {
                continue;
            }
            let arg = word_value(&word.text);
            if arg.is_empty() {
                continue;
            }
            if word.unquoted_glob {
                if let Some(reason) = glob_may_hit_secret(arg, cd_prefixes) {
                    return Some(CommandCheckFinding::Match(reason));
                }
            }
            if !arg.starts_with(['/', '~']) {
                for prefix in cd_prefixes {
                    let joined = normalize_path(&format!("{prefix}{arg}"));
                    if let Some(reason) = secret_path_match(&joined) {
                        return Some(CommandCheckFinding::Match(reason));
                    }
                }
            }
        }
    }
    None
}

/// Ausgabe-Ziele, über die auch ein reines Kopieren den Inhalt ausgibt.
const STDOUT_TARGETS: &[&str] = &[
    "/dev/stdout",
    "/dev/stderr",
    "/dev/fd/",
    "/dev/pts/",
    "/dev/tty",
    "/proc/",
];

/// Ein Shell-Wort nach Quote-Auflösung (kleingeschrieben).
#[derive(Default, Clone)]
pub(super) struct ShellWord {
    pub(super) text: String,
    /// Ein Platzhalter außerhalb von Quotes — nur dann expandiert die Shell.
    unquoted_glob: bool,
    /// `$` außerhalb einfacher Quotes — Variable/Substitution (ein Backtick wird
    /// getrennt über den Wortinhalt geprüft).
    expands: bool,
    /// Erstes Wort nach `|`, `;`, `&`, `(`, `)` bzw. am Anfang.
    pub(super) stage_start: bool,
    /// Teil einer Umleitung: das Ziel hinter `<`/`>` oder die unmittelbar
    /// davor geklebte Dateideskriptor-Zahl (`2>`). Die Shell entfernt diese
    /// Wörter vor dem Aufruf, sie sind keine Argumente des Programms.
    pub(super) redirection: bool,
    /// A number or `{name}` right before `<`/`>` that only some shells read as
    /// a descriptor (a quoted one, a number of several digits, `{name}`);
    /// the others hand it to the program as an argument. This is the kind of
    /// doubtful descriptor it is (`FD_*` bit), `0` for any other word.
    /// `redirection` stays `false` for it: callers read it both ways
    /// ([`ShellWord::skipped`]). Real shells read the kinds independently of
    /// each other (one shell reads `{a}` as a descriptor and `{é}` as an
    /// argument), so the `sftp-server` walk tries every subset of the kinds present (two
    /// words of one kind share a reading); callers that read only "all" or
    /// "none" (`skipped`) do not see the mixes.
    pub(super) fd_class: u8,
    /// A quote or backslash was part of the word: it is then a descriptor
    /// only in some shells (see `fd_class`; `'2'>f` hands `2` to the program).
    quoted: bool,
    /// Next to whitespace other than space, tab and newline (non-ASCII
    /// blanks, `\r`, `\v`, `\f`), which the shell does not split at: it may
    /// be one word with its neighbour.
    split_unsure: bool,
}

/// A quoted number before `<`/`>` (`'2'>f`).
pub(super) const FD_QUOTED: u8 = 1;
/// An unquoted number of several digits (`10>f`).
pub(super) const FD_MULTI_DIGIT: u8 = 2;
/// A named descriptor whose name is an ASCII identifier (`{fd}>f`).
pub(super) const FD_NAMED_ASCII: u8 = 4;
/// A named descriptor with a non-ASCII name (`{é}>f`); shells differ on it.
pub(super) const FD_NAMED_UNICODE: u8 = 8;
/// A named descriptor whose name starts with a digit (`{1a}>f`).
pub(super) const FD_NAMED_DIGIT: u8 = 16;
/// Every kind of doubtful descriptor.
pub(super) const FD_ALL: u8 =
    FD_QUOTED | FD_MULTI_DIGIT | FD_NAMED_ASCII | FD_NAMED_UNICODE | FD_NAMED_DIGIT;

impl ShellWord {
    /// Is this word removed before the program runs? `wide` also counts the
    /// words only some shells read as a descriptor (`fd_class`).
    pub(super) fn skipped(&self, wide: bool) -> bool {
        self.skipped_in(if wide { FD_ALL } else { 0 })
    }

    /// Same for one reading of the doubtful descriptors: those whose kind is
    /// in `kinds` (`FD_*` bits) are descriptors, the others arguments.
    pub(super) fn skipped_in(&self, kinds: u8) -> bool {
        self.redirection || self.fd_class & kinds != 0
    }

    /// Reaches the program as an argument for sure: a plain literal word that
    /// is not part of a redirection. Any unquoted glob (it vanishes under
    /// `nullglob`), a number or `{name}` before `>` that only some shells read as
    /// a descriptor, any expansion (it can come
    /// out empty) and any word next to an unusual blank is not certain.
    /// Used by `secret_directory::plain_literal` to decide whether a word is a
    /// plain literal.
    pub(super) fn certainly_an_argument(&self) -> bool {
        !(self.redirection
            || self.fd_class != 0
            || self.unquoted_glob
            || self.expands
            || self.split_unsure)
    }
}

/// The `FD_*` kind of a word that is doubtful as a descriptor, else `0`.
fn fd_class(word: &ShellWord, looks_like_fd: bool, sure_fd: bool) -> u8 {
    if !looks_like_fd || sure_fd {
        0
    } else if word.quoted {
        FD_QUOTED
    } else if let Some(name) = word.text.strip_prefix('{') {
        if !name.is_ascii() {
            FD_NAMED_UNICODE
        } else if name.starts_with(|c: char| c.is_ascii_digit()) {
            FD_NAMED_DIGIT
        } else {
            FD_NAMED_ASCII
        }
    } else {
        FD_MULTI_DIGIT
    }
}

/// Beginnt ein neues Wort (erstes Zeichen nach einem Trenner): übernimmt,
/// ob es eine neue Pipeline-Stufe eröffnet.
fn start_word(current: &mut ShellWord, in_word: &mut bool, next_stage: &mut bool) {
    if !*in_word {
        current.stage_start = *next_stage;
        *next_stage = false;
        *in_word = true;
    }
}

/// Zerlegt ein (kleingeschriebenes) Teilkommando in Wörter wie die Shell:
/// Quotes und Backslashes werden aufgelöst, Trenner sind ungequotete
/// Leerzeichen und `< > | ; & ( )`.
pub(super) fn shell_words(segment: &str) -> Vec<ShellWord> {
    let mut words = Vec::new();
    let mut current = ShellWord::default();
    let mut in_word = false;
    let mut next_stage = true;
    // Das nächste fertige Wort ist das Ziel einer Umleitung.
    let mut redirect_next = false;
    let mut quote: Option<char> = None;
    let mut chars = segment.chars();
    // The previous character was a `<`/`>` (so a glued `!` is part of it).
    let mut after_operator: Option<char> = None;
    while let Some(c) = chars.next() {
        let glued_to_operator = after_operator.take();
        match quote {
            Some('\'') => {
                if c == '\'' {
                    quote = None;
                } else {
                    current.text.push(c);
                }
            }
            Some(_) => match c {
                '"' => quote = None,
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.text.push(next);
                    }
                }
                _ => {
                    if c == '$' || c == '`' {
                        current.expands = true;
                    }
                    current.text.push(c);
                }
            },
            None => match c {
                '\'' | '"' => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    current.quoted = true;
                    quote = Some(c);
                }
                '\\' => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    current.quoted = true;
                    if let Some(next) = chars.next() {
                        current.text.push(next);
                    }
                }
                // `>&`, `<&`, `>|`, `>;` (ksh93) and `&>`: the `&`, `|` or `;`
                // belongs to the redirection operator (so does a `!` after
                // it), it neither ends the stage nor the redirection.
                '&' | '|' | ';'
                    if matches!((glued_to_operator, c), (Some('>'), _) | (Some('<'), '&')) =>
                {
                    after_operator = glued_to_operator;
                }
                // `&>f`: bash reads it as one redirection, a POSIX shell such
                // as dash as `&` (ends the stage) followed by `>f`. Both
                // readings are kept: the word ends here and a new stage is
                // flagged, as it was before this operator was recognised.
                '&' if chars.clone().next() == Some('>') => {
                    if in_word {
                        current.redirection = redirect_next;
                        redirect_next = false;
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                    }
                    next_stage = true;
                }
                c if c.is_whitespace() || matches!(c, '<' | '>' | '|' | ';' | '&' | '(' | ')') => {
                    let operator = matches!(c, '<' | '>');
                    let unsure_blank = c.is_whitespace() && !matches!(c, ' ' | '\t' | '\n');
                    if unsure_blank {
                        current.split_unsure = true;
                    }
                    if in_word {
                        // `2>` is a descriptor in every shell. A quoted
                        // number, a number of several digits and the named
                        // descriptor `{fd}>` (bash, zsh) only in some.
                        let looks_like_fd = operator
                            && !current.text.is_empty()
                            && (current.text.bytes().all(|b| b.is_ascii_digit())
                                || (current.text.len() > 2
                                    && current.text.starts_with('{')
                                    && current.text.ends_with('}')
                                    && current.text[1..current.text.len() - 1]
                                        .chars()
                                        .all(|c| c.is_alphanumeric() || c == '_')));
                        let sure_fd = looks_like_fd
                            && !current.quoted
                            && current.text.len() == 1
                            && current.text.bytes().all(|b| b.is_ascii_digit());
                        current.fd_class = fd_class(&current, looks_like_fd, sure_fd);
                        current.redirection = redirect_next || sure_fd;
                        redirect_next = false;
                        words.push(std::mem::take(&mut current));
                        in_word = false;
                        current.split_unsure = unsure_blank;
                    }
                    if operator {
                        redirect_next = true;
                        after_operator = Some(c);
                    } else if matches!(c, ';' | '(' | ')') {
                        redirect_next = false;
                    }
                    if matches!(c, '|' | ';' | '&' | '(' | ')') {
                        next_stage = true;
                    }
                }
                // zsh `>! target` / `>>! target`: the `!` belongs to the operator.
                '!' if glued_to_operator.is_some() => continue,
                _ => {
                    start_word(&mut current, &mut in_word, &mut next_stage);
                    if matches!(c, '*' | '?' | '[' | '{') {
                        current.unquoted_glob = true;
                    }
                    if c == '$' || c == '`' {
                        current.expands = true;
                    }
                    current.text.push(c);
                }
            },
        }
    }
    if in_word {
        current.redirection = redirect_next;
        words.push(current);
    }
    words
}

/// Wert eines Worts: `--opt=wert`/`if=wert` → `wert`, Pfad normalisiert.
fn word_value(text: &str) -> &str {
    text.split_once('=').map_or(text, |(_, value)| value)
}

fn strip_quotes(text: &str) -> String {
    text.chars()
        .filter(|c| !matches!(c, '\'' | '"' | '\\'))
        .collect()
}

/// Normalises path-like parts inside whole command text (regex based, stops
/// at shell separators). Deliberately separate from the path normaliser of the
/// filter/execution path, `filter::normalize_lexical_path`, which takes one
/// path string.
///
/// `//` → `/`, `/./` → `/`, `x/../` → `` (wiederholt, rein lexikalisch).
/// Pfadteile enthalten keine Shell-Trenner (`credentials</../dev/null`
/// darf `credentials` nicht wegkürzen).
pub(super) fn normalize_path(text: &str) -> String {
    static PARENT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let parent = PARENT.get_or_init(|| {
        regex::Regex::new(r"(?P<keep>^|/)(?P<name>[^/\s<>|&;()]+)/\.\.(?:/|$)")
            .expect("eingebautes Pfad-Muster ist gültig")
    });
    let mut current = text.to_string();
    loop {
        let mut next = current.replace("//", "/").replace("/./", "/");
        if let Some(caps) = parent
            .captures_iter(&next)
            .find(|caps| &caps["name"] != "..")
        {
            let whole = caps.get(0).expect("Gesamttreffer existiert");
            let keep = caps["keep"].to_string();
            next = format!("{}{keep}{}", &next[..whole.start()], &next[whole.end()..]);
        }
        if next == current {
            return current;
        }
        current = next;
    }
}

/// Konkreter Secret-Pfad im Text (Musterliste + Dateien in `~/.ssh`).
fn secret_path_match(text: &str) -> Option<&'static str> {
    if let Some((_, reason)) = secret_path_patterns()
        .iter()
        .find(|(pattern, _)| pattern.is_match(text))
    {
        return Some(reason);
    }
    // Private Schlüssel in `~/.ssh` heißen nicht immer `id_*` (`deploy_key`,
    // `github_ed25519`) — jede Datei dort außer den bekannt öffentlichen.
    text.match_indices(".ssh/").find_map(|(index, _)| {
        let rest = &text[index + ".ssh/".len()..];
        let name: String = rest
            .chars()
            .take_while(|c| {
                !c.is_whitespace() && !matches!(c, ';' | '|' | '&' | ')' | '<' | '>' | '\'' | '"')
            })
            .collect();
        let harmless = name.is_empty()
            || name.contains(['*', '?', '[', '{'])
            || name.ends_with(".pub")
            || matches!(
                name.as_str(),
                "known_hosts"
                    | "known_hosts.old"
                    | "authorized_keys"
                    | "authorized_keys2"
                    | "config"
            );
        (!harmless).then_some("Liest eine Datei aus ~/.ssh (möglicher privater Schlüssel)")
    })
}

fn is_read_command(word: &str) -> bool {
    static READ: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let read = READ.get_or_init(|| {
        regex::Regex::new(&format!(r"^{SECRET_READ_COMMANDS}$"))
            .expect("eingebautes Lesebefehl-Muster ist gültig")
    });
    let trimmed = word.trim_start_matches(['{', '!']);
    let name = trimmed.rsplit('/').next().unwrap_or(trimmed);
    read.is_match(name)
}

/// `xargs -a datei` / `--arg-file=datei` liest eine Datei.
fn reads_file_via_xargs(words: &[ShellWord]) -> bool {
    words
        .iter()
        .any(|word| word.text.rsplit('/').next() == Some("xargs"))
        && words.iter().any(|word| {
            word.text == "-a"
                || word.text.starts_with("--arg")
                || (word.text.starts_with("-a") && !word.text.starts_with("--"))
        })
}

/// Rekursives oder per `-exec`/`xargs` verteiltes Lesen.
fn is_bulk_read(words: &[ShellWord], reader: usize) -> bool {
    if words.iter().any(|word| {
        matches!(
            word.text.rsplit('/').next(),
            Some("xargs" | "-exec" | "-execdir" | "-ok" | "-okdir" | "parallel")
        )
    }) {
        return true;
    }
    // `fd … -x/-X/--exec cat`
    if words
        .iter()
        .any(|word| matches!(word.text.rsplit('/').next(), Some("fd" | "fdfind")))
        && words
            .iter()
            .any(|word| matches!(word.text.as_str(), "-x" | "-X" | "--exec" | "--exec-batch"))
    {
        return true;
    }
    let text = &words[reader].text;
    let name = text.rsplit('/').next().unwrap_or(text);
    if matches!(name, "rg" | "ag" | "ack" | "rgrep") {
        return true;
    }
    matches!(name, "grep" | "egrep" | "fgrep" | "zgrep" | "ugrep")
        && words[reader + 1..]
            .iter()
            .enumerate()
            .any(|(offset, word)| {
                let token = word.text.as_str();
                // getopt akzeptiert eindeutige Präfixe (`--rec`, `--dir=rec`,
                // `--deref`) — im Zweifel als rekursiv werten.
                token.starts_with("--rec")
                    || token.starts_with("--der")
                    || token.starts_with("--dir")
                    // `-d recurse`, auch kombiniert (`-hd recurse`, `-drecurse`)
                    || (token.starts_with('-')
                        && !token.starts_with("--")
                        && (token.contains("drec")
                            || (token.ends_with('d')
                                && words
                                    .get(reader + 2 + offset)
                                    .is_some_and(|next| next.text.starts_with("rec")))))
                    || (token.starts_with('-')
                        && !token.starts_with("--")
                        && token[1..].chars().all(|c| c.is_ascii_alphanumeric())
                        && token.contains('r'))
            })
}

/// Platzhalter in einem Pfad: im Verzeichnisteil immer verdächtig; im
/// letzten Teil, wenn er einen bekannten Secret-Dateinamen trifft.
fn glob_may_hit_secret(arg: &str, cd_prefixes: &[String]) -> Option<&'static str> {
    const GLOB: [char; 4] = ['*', '?', '[', '{'];
    if !arg.contains(GLOB) {
        return None;
    }
    let arg_owned = normalize_path(arg);
    let arg = arg_owned.as_str();
    let (dir, last) = match arg.rsplit_once('/') {
        Some((dir, last)) => (Some(dir), last),
        None => (None, arg),
    };
    if glob_has_secret_hint(arg) {
        return Some("Lesebefehl mit Platzhalter auf einen möglichen Secret-Pfad");
    }
    if dir.is_some_and(|dir| dir.contains(GLOB)) {
        return Some("Lesebefehl mit Platzhalter im Verzeichnispfad");
    }
    let Some(last_regex) = glob_to_regex(last) else {
        return Some("Lesebefehl mit nicht prüfbarem Platzhalter");
    };
    let dir_part = dir.map(|dir| format!("{dir}/")).unwrap_or_default();
    let prefixes: Vec<String> = if arg.starts_with('/') {
        vec![dir_part]
    } else {
        cd_prefixes
            .iter()
            .map(String::as_str)
            .chain(SECRET_RELATIVE_PREFIXES.iter().copied())
            .map(|prefix| format!("{prefix}{dir_part}"))
            .collect()
    };
    SECRET_FILE_CANDIDATES
        .iter()
        .filter(|candidate| last_regex.is_match(candidate))
        .find_map(|candidate| {
            prefixes.iter().find_map(|prefix| {
                secret_path_match(&normalize_path(&format!("{prefix}{candidate}")))
            })
        })
}

/// Issue #1564: a read command whose last path part is a wildcard that can
/// match a private SSH key name (`id_*`, `backup_id_*`, `*_id_*`) is red data
/// risk. The pattern must name part of a key (`id_` or a key type) literally,
/// so `*`, `*.pub` and `known_hosts*` stay as they were. Input is lowercased.
pub(super) fn glob_reads_private_key(segment: &str) -> bool {
    const GLOB: [char; 4] = ['*', '?', '[', '{'];
    let mut words = segment.split_whitespace();
    let Some(cmd) = words.next() else {
        return false;
    };
    if !matches!(
        cmd.rsplit('/').next().unwrap_or(cmd),
        "cat" | "less" | "head" | "tail" | "sftp-read" | "sftp-write"
    ) {
        return false;
    }
    words.flat_map(split_at_redirects).any(|word| {
        let word = word.trim_matches(|c| c == '"' || c == '\'' || c == ')' || c == '`');
        let last = word.rsplit('/').next().unwrap_or(word);
        if !last.contains(GLOB)
            || !["id_", "rsa", "ed25519", "ecdsa", "dsa"]
                .iter()
                .any(|lit| last.contains(lit))
        {
            return false;
        }
        let Some(re) = glob_to_regex(last) else {
            return false;
        };
        if SSH_KEY_GLOB_CANDIDATES.iter().any(|c| re.is_match(c)) {
            return true;
        }
        // Positional rule: a literal `id_` at the start of the last path part,
        // after `_`/`-`/`.`, or right after a glob construct (`*?]}`), whose
        // remainder can match `id_<key type>` (`backup_id_*`, `[!bx]_id_*`).
        last.match_indices("id_").any(|(i, _)| {
            let ok =
                last[..i].is_empty() || last[..i].ends_with(['_', '-', '.', '*', '?', ']', '}']);
            ok && glob_to_regex(&last[i..]).is_some_and(|rest| {
                ["id_rsa", "id_ed25519", "id_ecdsa", "id_dsa"]
                    .iter()
                    .any(|n| rest.is_match(n))
            })
        })
    })
}

/// Ziele von `cd`/`pushd` als Präfixe (`"/etc/"`), je Teilkommando; ohne
/// Ziel bzw. `~` das Home-Verzeichnis. `None`, wenn ein Ziel nicht prüfbar
/// ist (Variable, Platzhalter, Kommando-Substitution).
pub(super) fn cd_prefixes(command: &str) -> Option<Vec<String>> {
    let (prefixes, complete) = cd_prefixes_found(command);
    complete.then_some(prefixes)
}

/// Everything [`cd_prefixes`] finds, and whether every operand could be
/// assessed. A caller that only needs a hit (`cd_into_dev`) keeps what one
/// reading finds even when another operand cannot be assessed.
pub(super) fn cd_prefixes_found(command: &str) -> (Vec<String>, bool) {
    let mut prefixes = Vec::new();
    let mut complete = true;
    for segment in segment_command(&without_glued_redirection_operators(command)) {
        // Through the wrapper/assignment resolver, so `builtin cd x` and
        // `FOO=1 cd x` count like `cd x`.
        let words = shell_words(&resolve_effective_command(&segment.to_lowercase()));
        let Some(first) = words.first() else { continue };
        if !matches!(first.text.as_str(), "cd" | "pushd") {
            continue;
        }
        // Read both ways: the first operand with the redirection words and the
        // first operand behind them (the shell removes them before `cd`
        // runs), so a redirection never hides the target.
        let operand = |skip: Option<bool>| {
            (1..words.len()).find(|&index| {
                let word = &words[index];
                (!word.text.starts_with('-') || word.text == "-")
                    && !skip.is_some_and(|wide| word.skipped(wide))
            })
        };
        // Also without the words only some shells read as a descriptor.
        let mut targets = vec![operand(None)];
        for reading in [operand(Some(false)), operand(Some(true))] {
            if !targets.contains(&reading) {
                targets.push(reading);
            }
        }
        for target in targets.into_iter().map(|index| index.map(|i| &words[i])) {
            match target {
                None => prefixes.push("~/".to_string()),
                Some(word) if word.expands || word.unquoted_glob || word.text.contains('`') => {
                    complete = false;
                }
                Some(word) if word.text == "~" => prefixes.push("~/".to_string()),
                Some(word) if word.text == "-" => {}
                Some(word) => {
                    let target = normalize_path(word.text.trim_end_matches('/'));
                    // Mehrstufig: `cd /etc/ssl && cd private` → auch
                    // `/etc/ssl/private/`.
                    if !target.starts_with(['/', '~']) {
                        let chained: Vec<String> = prefixes
                            .iter()
                            .map(|prefix| format!("{prefix}{target}/"))
                            .collect();
                        prefixes.extend(chained);
                    }
                    prefixes.push(format!("{target}/"));
                }
            }
        }
        prefixes.sort();
        prefixes.dedup();
        if prefixes.len() > 64 {
            return (prefixes, false);
        }
    }
    (prefixes, complete)
}

/// `command` without the `&`, `|` or `;` that is part of a redirection
/// operator (`>&2`, `<&3`, `>|f`, `>;f`, `&>f`, `&>>f`), outside quotes, and
/// with a redirection split off `cd`/`pushd`. The command splitter would cut a
/// `cd` at such an operator, and the operand behind it would be read as
/// another command.
fn without_glued_redirection_operators(command: &str) -> String {
    #[derive(Clone, Copy, PartialEq)]
    enum Quote {
        Single,
        Double,
        /// `$'…'`: a backslash escapes the closing quote.
        AnsiC,
    }
    let mut out = String::with_capacity(command.len());
    let mut quote: Option<Quote> = None;
    let mut previous = '\0';
    // The current word with quotes and backslashes resolved, so `'cd'>f` and
    // `\cd>f` count as `cd`. Tracked as the loop goes, not searched back.
    let mut word = String::new();
    let mut chars = command.chars();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) => {
                let closing = match open {
                    Quote::Single | Quote::AnsiC => '\'',
                    Quote::Double => '"',
                };
                if c == closing {
                    quote = None;
                } else if c == '\\' && open != Quote::Single {
                    out.push(c);
                    if let Some(next) = chars.next() {
                        out.push(next);
                        word.push(next);
                    }
                    previous = c;
                    continue;
                } else {
                    word.push(c);
                }
            }
            None => match c {
                '\'' => {
                    quote = Some(if previous == '$' {
                        Quote::AnsiC
                    } else {
                        Quote::Single
                    });
                }
                '"' => quote = Some(Quote::Double),
                '\\' => {
                    out.push(c);
                    if let Some(next) = chars.next() {
                        out.push(next);
                        word.push(next);
                    }
                    previous = c;
                    continue;
                }
                '&' | '|' | ';' if matches!(previous, '<' | '>') => {
                    // Keep the `!` of `>&!` glued to the operator.
                    previous = c;
                    continue;
                }
                '&' if chars.clone().next() == Some('>') => {
                    out.push(' ');
                    word.clear();
                    previous = c;
                    continue;
                }
                // A redirection glued to `cd`/`pushd` (`cd>/dev/null dir`)
                // would be read as another program name.
                '<' | '>'
                    if word.eq_ignore_ascii_case("cd") || word.eq_ignore_ascii_case("pushd") =>
                {
                    out.push(' ');
                    word.clear();
                }
                c if c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')') => {
                    word.clear();
                }
                _ => word.push(c),
            },
        }
        out.push(c);
        previous = c;
    }
    out
}
