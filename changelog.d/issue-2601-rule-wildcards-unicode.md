### Security
- In `Deny` and `Confirm` glob rules, `?` and character classes such as `[é]` now also match one
  non-ASCII character, so a rule for a name with an umlaut or accent works as written.
