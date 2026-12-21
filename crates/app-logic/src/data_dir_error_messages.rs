//! Startup dialog text and the single stderr line for an unusable data
//! directory (issues #1313, #1794, #1901).

use crate::startup_error_messages::{
    sanitize_path_for_display, sanitize_text_for_display, DialogText, Language,
};
use crate::startup_texts::{plain, render};

/// Names where the data directory was chosen, with the pointer file path
/// sanitised. Shared by the dialog and the stderr line.
fn source_text(err: &persistence_sqlite::DataDirError, language: Language) -> String {
    match (err.source, &err.pointer_file) {
        (persistence_sqlite::DataDirSource::PointerFile, Some(file)) => render(
            language,
            "data_dir.source_pointer_file",
            &[("file", &sanitize_path_for_display(file))],
        ),
        (persistence_sqlite::DataDirSource::Flag, _) => plain(language, "data_dir.source_flag"),
        _ => plain(language, "data_dir.source_env"),
    }
}

/// Issue #1313: the chosen data directory (flag, environment variable or
/// pointer file) is unusable. Names the path and where it came from, and
/// says that the default data directory was **not** used instead.
pub fn data_dir_failure_text(
    err: &persistence_sqlite::DataDirError,
    language: Language,
) -> DialogText {
    let path = sanitize_path_for_display(&err.path);
    let source = source_text(err, language);
    let reason = sanitize_text_for_display(&err.reason);
    DialogText {
        title: plain(language, "data_dir.title"),
        message: render(
            language,
            "data_dir.message",
            &[("path", &path), ("source", &source), ("reason", &reason)],
        ),
    }
}

/// Issue #1794: one stderr line for a refused data directory, written before
/// the dialog while no log file exists yet. Path, source (including the
/// pointer file path) and reason are sanitised like in the dialog, so control
/// and direction characters cannot forge or hide output. The line is English
/// regardless of the dialog language.
pub fn data_dir_refusal_log_line(err: &persistence_sqlite::DataDirError) -> String {
    format!(
        "smart-ssh: cannot use data directory {} (chosen by {}): {}",
        sanitize_path_for_display(&err.path),
        source_text(err, Language::En),
        sanitize_text_for_display(&err.reason)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_refusal_log_line_replaces_control_and_direction_characters() {
        let err = persistence_sqlite::DataDirError {
            path: std::path::PathBuf::from("/tmp/a\nb\u{1b}[31m\u{202e}c"),
            source: persistence_sqlite::DataDirSource::Flag,
            pointer_file: None,
            reason: "not writable\nfake".to_owned(),
        };
        let line = data_dir_refusal_log_line(&err);
        assert!(!line.chars().any(|c| c.is_control() || c == '\u{202e}'));
        assert_eq!(line.lines().count(), 1);
        assert!(line.contains("/tmp/a?b?[31m?c"), "{line}");
        assert!(line.contains("not writable?fake"), "{line}");
    }

    fn err_from(
        source: persistence_sqlite::DataDirSource,
        pointer_file: Option<&str>,
    ) -> persistence_sqlite::DataDirError {
        persistence_sqlite::DataDirError {
            path: "/nope/dir".into(),
            source,
            pointer_file: pointer_file.map(Into::into),
            reason: "denied".into(),
        }
    }

    #[test]
    fn test_refusal_log_line_names_each_source() {
        use persistence_sqlite::DataDirSource::{Flag, PointerFile};
        let flag = data_dir_refusal_log_line(&err_from(Flag, None));
        assert!(flag.contains("--data-dir"), "{flag}");
        let env =
            data_dir_refusal_log_line(&err_from(persistence_sqlite::DataDirSource::Env, None));
        assert!(env.contains("SMART_SSH_DATA_DIR"), "{env}");
        let ptr = data_dir_refusal_log_line(&err_from(PointerFile, Some("/apps/Test.data-dir")));
        assert!(ptr.contains("/apps/Test.data-dir"), "{ptr}");
        assert!(ptr.contains("/nope/dir") && ptr.contains("denied"), "{ptr}");
    }

    #[test]
    fn test_refusal_log_line_sanitises_pointer_file_path() {
        let err = err_from(
            persistence_sqlite::DataDirSource::PointerFile,
            Some("/a\nb\u{1b}[0m\u{202e}c.data-dir"),
        );
        let line = data_dir_refusal_log_line(&err);
        assert!(!line.chars().any(|c| c.is_control() || c == '\u{202e}'));
        assert_eq!(line.lines().count(), 1);
        assert!(line.contains("/a?b?[0m?c.data-dir"), "{line}");
    }

    #[test]
    fn test_data_dir_failure_text_names_path_and_source_in_both_languages() {
        let err = persistence_sqlite::DataDirError {
            path: "/nope/dir".into(),
            source: persistence_sqlite::DataDirSource::PointerFile,
            pointer_file: Some("/apps/Test.data-dir".into()),
            reason: "cannot create it: denied".into(),
        };
        for language in [Language::En, Language::De] {
            let text = data_dir_failure_text(&err, language);
            assert!(text.message.contains("/nope/dir"), "{}", text.message);
            assert!(
                text.message.contains("/apps/Test.data-dir"),
                "{}",
                text.message
            );
            assert!(text.message.contains("denied"));
        }
        let flag = persistence_sqlite::DataDirError {
            source: persistence_sqlite::DataDirSource::Flag,
            pointer_file: None,
            ..err
        };
        assert!(data_dir_failure_text(&flag, Language::En)
            .message
            .contains("--data-dir"));
    }
}
