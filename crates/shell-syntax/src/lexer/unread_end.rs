//! Where a shell ends a construct when it looks for the end without reading
//! the commands in it: bash 3.2 a `$(…)` (it counts parentheses and skips
//! quotes, and knows neither comments, here-documents nor `case` patterns),
//! the shells without function substitutions a `${ …;}`. A `${` end that
//! differs from the parser's refuses the text for every shell.

use super::{Lexer, Res};
use crate::dialect::{ends_substitutions_unread, Divergence, Reading};
use crate::token::LexError;

impl Lexer<'_> {
    /// Where bash 3.2 ends the `(` at `open`, if it is one of the dialects
    /// followed (parser mode). Asked before the substitution is read, so that
    /// the scan of the outermost one serves those inside.
    pub(super) fn bash32_substitution_end(&mut self, open: usize) -> Option<Option<usize>> {
        (self.parse.is_some() && ends_substitutions_unread(self.dialects))
            .then(|| self.unread_end(open))
    }

    /// Fails for bash 3.2 when it would end the substitution just read
    /// elsewhere than at the cursor: what it runs after that end is unknown,
    /// so its reading refuses the rest.
    pub(super) fn check_bash32_end(&mut self, found: Option<Option<usize>>) -> Res<()> {
        if found.is_none_or(|end| end == Some(self.pos)) {
            return Ok(());
        }
        match self.variant(Divergence::SubstitutionEnd)? {
            Reading::SyntaxError => Err(LexError::AmbiguousConstruct),
            _ => Ok(()),
        }
    }

    /// The offset behind the `)` or `}` that closes the `(`, or the `{` of a
    /// `${`, at `open` for a shell that does not read the commands inside: it
    /// pairs them up and skips quotes. One scan also answers for every one of
    /// the same kind opened inside, so that the scans of nested constructs add
    /// up to at most one pass over the text per kind.
    pub(super) fn unread_end(&mut self, open: usize) -> Option<usize> {
        if let Some(end) = self.unread_ends.get(&open) {
            return *end;
        }
        let bytes = &self.input.as_bytes()[..self.limit];
        let braces = bytes.get(open) == Some(&b'{');
        let (opener, closer) = if braces { (b'{', b'}') } else { (b'(', b')') };
        // The open ones, and `None` for an open double quote.
        let mut stack = vec![Some(open)];
        let mut at = open + 1;
        while let (Some(&byte), Some(top)) = (bytes.get(at), stack.last()) {
            let quoted = top.is_none();
            let after_dollar = bytes[at - 1] == b'$';
            match byte {
                b'\\' => at += 1,
                b'"' if quoted => {
                    stack.pop();
                }
                b'"' => stack.push(None),
                b'\'' if !quoted => at = closing(bytes, at, b'\'', after_dollar),
                b'`' => at = closing(bytes, at, b'`', true),
                _ if byte == opener && (after_dollar || (!braces && !quoted)) => {
                    stack.push(Some(at));
                }
                _ if byte == closer && !quoted => {
                    if let Some(Some(opened)) = stack.pop() {
                        self.unread_ends.insert(opened, Some(at + 1));
                    }
                }
                _ => {}
            }
            at += 1;
        }
        for opened in stack.into_iter().flatten() {
            self.unread_ends.insert(opened, None);
        }
        self.work += at.min(bytes.len()) - open;
        self.unread_ends.get(&open).copied().flatten()
    }
}

/// The offset of the `quote` that closes the one at `from`, or the end.
fn closing(bytes: &[u8], from: usize, quote: u8, escapes: bool) -> usize {
    let mut at = from + 1;
    while let Some(&byte) = bytes.get(at) {
        if byte == quote {
            break;
        }
        at += if escapes && byte == b'\\' { 2 } else { 1 };
    }
    at
}
