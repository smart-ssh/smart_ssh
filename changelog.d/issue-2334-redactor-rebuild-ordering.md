### Fixed
- A secret added during a redactor rebuild or while a session is still connecting is now masked, an older secret set no longer replaces a newer one, and a failed sudo read keeps the known passwords masked.
- Known secret values that overlap each other are now masked completely.
