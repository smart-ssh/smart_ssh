//! The words behind a Python module (`python -m`): which of them a module
//! that runs a script file can take as that script, and which modules read
//! code from stdin.

use super::program_options::OptionSpec;
use super::stdin_path::is_stdin_path;

/// What a word behind a module is to a module that runs a script file.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum ModuleOperand {
    /// The value of an option that is known to take one.
    Value,
    /// An option, the script, or a word that may be the script.
    Script,
    /// The module that `cProfile -m` or `profile -m` runs.
    Module,
}

/// The words behind `module` up to its script, if `module` runs a script file
/// (`cProfile`, `profile`, `trace`); else none. These are read like a script
/// word, the ones behind the script are its arguments. An option that is not
/// listed may or may not take a value, so the word behind it may be the script
/// and the next one as well.
pub(super) fn module_operands(module: &str, args: &[String]) -> Vec<ModuleOperand> {
    let (flags, values, runs_modules): (&[&str], &[&str], bool) =
        match module.split('.').next().unwrap_or(module) {
            "cProfile" | "profile" => (&[], &["-o", "--outfile", "-s", "--sort"], true),
            "trace" => (
                &[
                    "-c",
                    "--count",
                    "-t",
                    "--trace",
                    "-l",
                    "--listfuncs",
                    "-T",
                    "--trackcalls",
                    "-r",
                    "--report",
                    "-R",
                    "--no-report",
                    "-s",
                    "--summary",
                    "-m",
                    "--missing",
                    "-g",
                    "--timing",
                ],
                &[
                    "-f",
                    "--file",
                    "-C",
                    "--coverdir",
                    "--ignore-module",
                    "--ignore-dir",
                ],
                false,
            ),
            _ => return Vec::new(),
        };
    let mut operands = Vec::new();
    // What the option before says about the next word.
    let mut next: Option<ModuleOperand> = None;
    let mut may_be_value = false;
    for word in args {
        let word = word.as_str();
        if let Some(kind) = next.take() {
            operands.push(kind);
        } else if runs_modules && word.starts_with("-m") {
            if word == "-m" {
                next = Some(ModuleOperand::Module);
                operands.push(ModuleOperand::Script);
            } else {
                operands.push(ModuleOperand::Module);
            }
        } else if word.len() > 1 && word.starts_with('-') {
            operands.push(ModuleOperand::Script);
            if values.contains(&word) {
                next = Some(ModuleOperand::Value);
            } else {
                may_be_value = !flags.contains(&word) && !word.contains('=') && word != "--";
            }
        } else {
            operands.push(ModuleOperand::Script);
            if !std::mem::take(&mut may_be_value) {
                break;
            }
        }
    }
    operands
}

/// Whether a module that runs a script file gets stdin as that script, or
/// runs a module that reads stdin.
pub(super) fn module_reads_stdin(spec: &OptionSpec, module: &str, args: &[String]) -> bool {
    module_operands(module, args)
        .iter()
        .zip(args)
        .any(|(operand, word)| match operand {
            ModuleOperand::Value => false,
            ModuleOperand::Script => is_stdin_path(word),
            ModuleOperand::Module => is_stdin_module(spec, word.trim_start_matches("-m")),
        })
}

/// Whether `python -m module` may read code from stdin. A name with an
/// expansion can stand for any module.
pub(super) fn is_stdin_module(spec: &OptionSpec, module: &str) -> bool {
    let package = module.split('.').next().unwrap_or(module);
    spec.stdin_modules.contains(&package)
        || (!spec.stdin_modules.is_empty() && module.contains(['$', '`', '{', '*', '?', '[']))
}
