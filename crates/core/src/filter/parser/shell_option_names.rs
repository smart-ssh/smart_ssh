//! The option names a shell takes behind `-o`/`+o`, and what a name means
//! for where the shell reads its program from.

use super::program_options::OptionSpec;

/// Option names (normalised: lower case, without `-`/`_`) that zsh and the
/// ksh family accept for `-o`/`+o` and that do not change where the shell
/// reads its program from. Any other multi-letter name makes the call
/// [`ProgramSource::Opaque`](super::program_options::ProgramSource::Opaque) (fail closed): the shell might read it as a
/// short option (ksh93 ignores `-`/`_` in names, so `-o c_` means `-c`),
/// as an abbreviation, or as a name this list does not know yet.
const KNOWN_SHELL_OPTION_NAMES: &[&str] = &[
    // ksh93, mksh and the POSIX `set -o` names.
    "allexport",
    "bgnice",
    "braceexpand",
    "emacs",
    "errexit",
    "errtrace",
    "functrace",
    "globstar",
    "gmacs",
    "hashall",
    "histexpand",
    "history",
    "ignoreeof",
    "inheritxtrace",
    "interactive",
    "keyword",
    "letoctal",
    "login",
    "markdirs",
    "monitor",
    "multiline",
    "noclobber",
    "noexec",
    "noglob",
    "nohup",
    "nolog",
    "notify",
    "nounset",
    "physical",
    "pipefail",
    "posix",
    "privileged",
    "restricted",
    "sh",
    "showme",
    "trackall",
    "utf8mode",
    "verbose",
    "vi",
    "viesccomplete",
    "viraw",
    "vitabcomplete",
    "xtrace",
    // zsh (names that are not already listed above).
    "aliases",
    "alwayslastprompt",
    "alwaystoend",
    "appendhistory",
    "autocd",
    "autolist",
    "automenu",
    "autonamedirs",
    "autoparamkeys",
    "autoparamslash",
    "autopushd",
    "autoremoveslash",
    "autoresume",
    "badpattern",
    "banghist",
    "bareglobqual",
    "bashautolist",
    "bashrematch",
    "beep",
    "braceccl",
    "bsdecho",
    "caseglob",
    "casematch",
    "cbases",
    "cdablevars",
    "chasedots",
    "chaselinks",
    "checkjobs",
    "checkrunningjobs",
    "clobber",
    "combiningchars",
    "completealiases",
    "completeinword",
    "correct",
    "correctall",
    "cprecedences",
    "cshjunkiehistory",
    "cshjunkieloops",
    "cshjunkiequotes",
    "cshnullcmd",
    "cshnullglob",
    "equals",
    "errreturn",
    "evallineno",
    "exec",
    "extendedglob",
    "extendedhistory",
    "flowcontrol",
    "functionargzero",
    "glob",
    "globalexport",
    "globalrcs",
    "globassign",
    "globcomplete",
    "globdots",
    "globsubst",
    "hashcmds",
    "hashdirs",
    "hashexecutablesonly",
    "hashlistall",
    "histallowclobber",
    "histbeep",
    "histexpiredupsfirst",
    "histfcntllock",
    "histfindnodups",
    "histignorealldups",
    "histignoredups",
    "histignorespace",
    "histlexwords",
    "histnofunctions",
    "histnostore",
    "histreduceblanks",
    "histsavebycopy",
    "histsavenodups",
    "histsubstpattern",
    "histverify",
    "hup",
    "ignorebraces",
    "ignoreclosebraces",
    "incappendhistory",
    "incappendhistorytime",
    "interactivecomments",
    "ksharrays",
    "kshautoload",
    "kshglob",
    "kshoptionprint",
    "kshtypeset",
    "kshzerosubscript",
    "listambiguous",
    "listbeep",
    "listpacked",
    "listrowsfirst",
    "listtypes",
    "localloops",
    "localoptions",
    "localpatterns",
    "localtraps",
    "longlistjobs",
    "magicequalsubst",
    "mailwarning",
    "menucomplete",
    "multibyte",
    "multifuncdef",
    "multios",
    "nomatch",
    "nullglob",
    "numericglobsort",
    "octalzeroes",
    "overstrike",
    "pathdirs",
    "pathscript",
    "posixaliases",
    "posixargzero",
    "posixbuiltins",
    "posixcd",
    "posixidentifiers",
    "posixjobs",
    "posixstrings",
    "posixtraps",
    "printeightbit",
    "printexitvalue",
    "promptbang",
    "promptcr",
    "promptpercent",
    "promptsp",
    "promptsubst",
    "pushdignoredups",
    "pushdminus",
    "pushdsilent",
    "pushdtohome",
    "rcexpandparam",
    "rcquotes",
    "rcs",
    "recexact",
    "rematchpcre",
    "rmstarsilent",
    "rmstarwait",
    "sharehistory",
    "shfileexpansion",
    "shglob",
    "shnullcmd",
    "shoptionletters",
    "shortloops",
    "shortrepeat",
    "shwordsplit",
    "singlecommand",
    "singlelinezle",
    "sourcetrace",
    "sunkeyboardhack",
    "transientrprompt",
    "trapsasync",
    "typesetsilent",
    "typesettounset",
    "unset",
    "warncreateglobal",
    "warnnestedvar",
    "zle",
];

/// Option names (normalised as above) that make the shell read its program
/// from stdin, like `-s`: zsh's `SHIN_STDIN`, mksh's `stdin`.
const STDIN_SHELL_OPTION_NAMES: &[&str] = &["shinstdin", "stdin"];

/// What an option name given to `-o` means (see
/// [`OptionSpec::letter_name_value`]).
pub(super) enum LetterOption {
    CodeOperand,
    Stdin,
    Opaque,
}

/// Reads `name`, the value of an `-o`-style option (`minus` is false for
/// `+o`). The name is normalised first, the way ksh93 and zsh compare
/// option names: `-`/`_` are dropped (`no-c`, `c_` → `noc`, `c`) and a
/// leading `no` negates.
///
/// - A known option name ([`KNOWN_SHELL_OPTION_NAMES`]) or a harmless
///   single letter (`x`) gives `None`.
/// - A name meaning "read from stdin" ([`STDIN_SHELL_OPTION_NAMES`]) or the
///   letter of a stdin option gives `Stdin`, the letter of the code option
///   gives `CodeOperand`.
/// - Everything else fails closed (`Opaque`): an unknown multi-letter name,
///   an empty name, or a negated (`+o c`, `-o no-c`), case-folded (`-o C`)
///   or value-taking (`-o o`) dangerous letter.
pub(super) fn letter_option(spec: &OptionSpec, name: &str, minus: bool) -> Option<LetterOption> {
    let normalised: String = name.chars().filter(|&c| c != '-' && c != '_').collect();
    let lower = normalised.to_ascii_lowercase();
    let (negated, stripped) = match lower.strip_prefix("no") {
        Some(rest) => (true, rest),
        None => (false, lower.as_str()),
    };
    if STDIN_SHELL_OPTION_NAMES.contains(&lower.as_str()) {
        return Some(if minus {
            LetterOption::Stdin
        } else {
            LetterOption::Opaque
        });
    }
    if negated && STDIN_SHELL_OPTION_NAMES.contains(&stripped) {
        return Some(LetterOption::Opaque);
    }
    if KNOWN_SHELL_OPTION_NAMES.contains(&lower.as_str())
        || (negated && KNOWN_SHELL_OPTION_NAMES.contains(&stripped))
    {
        return None;
    }
    // Single letter, case kept (ksh93 option letters are case-sensitive).
    let letter = if normalised.chars().count() == 1 {
        normalised.as_str()
    } else if negated && stripped.chars().count() == 1 {
        &normalised[2..]
    } else {
        return Some(LetterOption::Opaque);
    };
    let negated = letter.len() < normalised.len();
    let c = letter.chars().next()?;
    let dangerous = |d: char| {
        spec.code_operand.contains(d)
            || spec.stdin_flag.contains(d)
            || spec.code_value.contains(d)
            || spec.script_value.contains(d)
            || spec.value.contains(d)
            || spec.next_word_value.contains(d)
            || spec.attached_value.contains(d)
            || spec.digit_value.contains(d)
    };
    let folded = |d: char| dangerous(d.to_ascii_lowercase()) || dangerous(d.to_ascii_uppercase());
    if !dangerous(c) {
        return folded(c).then_some(LetterOption::Opaque);
    }
    if negated || !minus {
        return Some(LetterOption::Opaque);
    }
    if spec.code_operand.contains(c) {
        Some(LetterOption::CodeOperand)
    } else if spec.stdin_flag.contains(c) {
        Some(LetterOption::Stdin)
    } else {
        Some(LetterOption::Opaque)
    }
}
