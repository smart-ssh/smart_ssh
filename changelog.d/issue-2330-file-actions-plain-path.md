### Security
- An AI file read or write now runs without confirmation only for a plain absolute path; a relative path or one with whitespace, control or shell characters always asks, even under an allow rule.
