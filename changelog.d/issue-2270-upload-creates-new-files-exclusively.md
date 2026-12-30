### Fixed
- Uploading a file no longer overwrites a file that appeared under the same name after the check; the overwrite preview is shown instead.
- If the check whether a file already exists fails (for example for missing permissions), the upload now reports the error instead of treating the name as free.
- A failed upload that leaves an incomplete file on the server now names it in the transfer row; with elevated rights it is never removed automatically.
- With elevated rights, a folder is no longer uploaded into a place another user can write to.
- A folder upload no longer writes through a link at a folder's path; the link counts as a conflict.
