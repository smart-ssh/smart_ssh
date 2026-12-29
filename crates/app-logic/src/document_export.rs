//! Dateinamens-Ableitung für KI-generierte Dokumente (Spec 0012, Abschnitt
//! 3/4). Bewusst reine, IO-freie Funktion — der native Speichern-Dialog und
//! das eigentliche Schreiben auf die Festplatte passieren erst im
//! `export_document`-Command, damit diese Ableitung ohne Tauri-Laufzeit
//! getestet werden kann. Exportiert wird ausschließlich Markdown
//! (Spec 0037, Abschnitt 4).

use crate::dto::DocumentFormat;

/// Leitet aus dem KI-gelieferten Dokumenttitel einen vorbelegten Dateinamen
/// für den Speichern-Dialog ab (Spec 0012, Abschnitt 3: "vorbelegt mit
/// einem aus `title` abgeleiteten Dateinamen"). Entfernt Zeichen, die in
/// Dateinamen auf keinem der unterstützten Betriebssysteme zuverlässig
/// funktionieren; ein leerer/nur aus solchen Zeichen bestehender Titel
/// fällt auf "Dokument" zurück statt einen leeren Dateinamen zu erzeugen.
///
/// `format` bestimmt die Dateiendung. `DocumentFormat` hat derzeit nur die
/// Variante `Markdown`; die Signatur bleibt so, damit `export_document` und
/// der Frontend-Aufruf formatunabhängig sind.
pub fn default_export_file_name(title: &str, format: DocumentFormat) -> String {
    let extension = format.extension();
    let sanitized: String = title
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || c == ' ' || c == '-' || c == '_' {
                c
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let base = if sanitized.is_empty() {
        "Dokument".to_string()
    } else {
        sanitized
    };
    format!("{base}.{extension}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_markdown_format_extension_is_md() {
        assert_eq!(DocumentFormat::Markdown.extension(), "md");
    }

    #[test]
    fn test_default_export_file_name_uses_markdown_extension() {
        let name = default_export_file_name("Kurze Analyse", DocumentFormat::Markdown);

        assert_eq!(name, "Kurze Analyse.md");
    }

    #[test]
    fn test_default_export_file_name_sanitizes_path_unsafe_characters() {
        let name =
            default_export_file_name("Bericht: Server/Log \"prod\"", DocumentFormat::Markdown);

        assert_eq!(name, "Bericht Server Log prod.md");
    }

    #[test]
    fn test_default_export_file_name_falls_back_for_empty_title() {
        let name = default_export_file_name("   ", DocumentFormat::Markdown);

        assert_eq!(name, "Dokument.md");
    }
}
