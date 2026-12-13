//! Byte ranges into the input text.

/// A half-open byte range `start..end` into the parsed text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Self {
        Self { start, end }
    }

    /// Number of bytes covered; 0 when `end <= start`.
    pub fn len(&self) -> usize {
        self.end.saturating_sub(self.start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The covered part of `input`, or `None` when the range is out of bounds
    /// or does not fall on character boundaries.
    pub fn slice<'a>(&self, input: &'a str) -> Option<&'a str> {
        input.get(self.start..self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn len_and_slice() {
        let s = "echo hi";
        let sp = Span::new(5, 7);
        assert_eq!(sp.len(), 2);
        assert_eq!(sp.slice(s), Some("hi"));
    }

    #[test]
    fn empty_span() {
        let sp = Span::new(3, 3);
        assert_eq!(sp.len(), 0);
        assert!(sp.is_empty());
        assert_eq!(sp.slice("abcdef"), Some(""));
    }

    #[test]
    fn span_at_end_of_input() {
        let s = "abc";
        assert_eq!(Span::new(3, 3).slice(s), Some(""));
        assert_eq!(Span::new(2, 3).slice(s), Some("c"));
        assert_eq!(Span::new(2, 4).slice(s), None);
    }

    #[test]
    fn reversed_or_mid_char_is_none_or_zero() {
        assert_eq!(Span::new(3, 1).len(), 0);
        assert_eq!(Span::new(3, 1).slice("abcd"), None);
        assert_eq!(Span::new(0, 1).slice("é"), None);
    }
}
