### Security
- Deny rules and the hard blacklist now also apply to commands that cannot be
  split safely (for example with a control character or a here-doc) and to
  commands over the length limit; there a deny rule was weakened to a
  confirmation before. A quoted `<<` (as in `echo "<<"`) no longer counts as a
  here-doc.
