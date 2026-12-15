//! Archive/transfer commands that pack a whole directory with credentials
//! (issue #1725): the directory names and how arguments are resolved
//! against `cd` targets and `tar -C`.

use super::classifier::{normalize_path, ShellWord};
use super::patterns::SECRET_DIRECTORY_NAMES;

/// Ein ganzes Verzeichnis mit Zugangsdaten (`~/.ssh`, `.gnupg`, `.aws`,
/// `.kube`, `.docker`, `.azure`, `.terraform.d`, `.config/gcloud`,
/// `/etc/ssl/private`).
fn is_secret_directory(word: &str) -> bool {
    let trimmed = word.trim_end_matches('/');
    SECRET_DIRECTORY_NAMES
        .iter()
        .any(|dir| trimmed == *dir || trimmed.ends_with(&format!("/{dir}")))
        || trimmed.ends_with("/etc/ssl/private")
}

/// Does an archive/transfer command name a whole secret directory, either
/// literally or relative to a `cd` target of the command or its `-C` /
/// `--directory` option (`cd ~/.config && tar c gcloud`,
/// `tar -C /etc/ssl c private`)? Words are lower-cased, so `-C` shows as
/// `-c`; reading every word after `-c` as a directory only errs towards
/// asking.
pub(super) fn archives_secret_directory(words: &[ShellWord], cd_prefixes: &[String]) -> bool {
    let mut bases: Vec<String> = cd_prefixes.to_vec();
    for (index, word) in words.iter().enumerate() {
        let dir = match word.text.as_str() {
            "-c" | "--directory" => words.get(index + 1).map(|next| next.text.as_str()),
            text => text.strip_prefix("--directory="),
        };
        if let Some(dir) = dir.filter(|dir| !dir.is_empty()) {
            let dir = normalize_path(dir.trim_end_matches('/'));
            let nested: Vec<String> = cd_prefixes
                .iter()
                .filter(|_| !dir.starts_with(['/', '~']))
                .map(|prefix| format!("{prefix}{dir}/"))
                .collect();
            bases.extend(nested);
            bases.push(format!("{dir}/"));
        }
    }
    words.iter().any(|word| {
        is_secret_directory(&normalize_path(&word.text))
            || (!word.text.starts_with(['/', '~', '-'])
                && bases.iter().any(|base| {
                    is_secret_directory(&normalize_path(&format!("{base}{}", word.text)))
                }))
    })
}
