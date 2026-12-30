//! Which characters the tokenizer flags (see [`crate::token::FlagKind`]).

use crate::token::FlagKind;

/// A control character in ASCII other than tab and newline (also DEL).
pub(super) fn is_flagged_ascii(byte: u8) -> bool {
    (byte < 0x20 && byte != b'\t' && byte != b'\n') || byte == 0x7f
}

/// A byte that some shell accepts in a variable or descriptor name: ASCII
/// letters, digits and `_`, plus the `.` of ksh93 compound names and every
/// byte of a non-ASCII character (zsh and ksh93 take letters of the locale).
pub(crate) fn is_name_byte(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.') || !byte.is_ascii()
}

/// Whether a name of [`is_name_byte`] bytes holds one that bash does not take,
/// so that the shells read the word differently.
pub(crate) fn has_foreign_name_byte(name: &[u8]) -> bool {
    name.iter().any(|&b| b == b'.' || !b.is_ascii())
}

/// The flag of a non-ASCII character, if any.
pub(super) fn flag_of(c: char) -> Option<FlagKind> {
    if c.is_control() {
        Some(FlagKind::Control)
    } else if c.is_whitespace() {
        Some(FlagKind::NonAsciiWhitespace)
    } else if is_invisible_format(c) {
        Some(FlagKind::InvisibleFormat)
    } else {
        None
    }
}

/// Characters that change how text reads without showing up in it: at least
/// everything the filter flags (`is_deceptive_unicode` in
/// `crates/core/src/filter/parser.rs`, including the blank braille pattern
/// U+2800, the object replacement character U+FFFC, U+16FE4, U+1D159 and U+1BCA0–U+1BCA3), the
/// Unicode property
/// `Default_Ignorable_Code_Point` and the format characters (category Cf) of
/// the scripts that have them.
fn is_invisible_format(c: char) -> bool {
    matches!(
        c as u32,
        0x00AD
            | 0x034F
            | 0x0600..=0x0605
            | 0x061C
            | 0x06DD
            | 0x070F
            | 0x0890..=0x0891
            | 0x08E2
            | 0x115F..=0x1160
            | 0x17B4..=0x17B5
            | 0x180B..=0x180F
            | 0x200B..=0x200F
            | 0x202A..=0x202E
            | 0x2060..=0x206F
            | 0x2800
            | 0x3164
            | 0xFE00..=0xFE0F
            | 0xFEFF
            | 0xFFA0
            | 0xFFF0..=0xFFFB
            | 0xFFFC
            | 0x110BD
            | 0x110CD
            | 0x13430..=0x1343F
            | 0x16FE4
            | 0x1BCA0..=0x1BCA3
            | 0x1D159
            | 0x1D173..=0x1D17A
            | 0xE0000..=0xE0FFF
    )
}
