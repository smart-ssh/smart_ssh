### Security
- An AI file read or write now runs without confirmation only for a plain absolute path; a relative path, or one with spaces or other characters than letters, digits and `/ . _ - + , : @`, always asks.
- Deny and confirm rules now also match an AI file path as a whole, so spaces or characters such as `;` in a path no longer slip past them.
