### Fixed
- Uploading a file no longer overwrites a file that appeared under the same name after the check; the overwrite preview is shown instead.
- If the check whether a file already exists fails (for example for missing permissions), the upload now reports the error instead of treating the name as free.
- A failed upload that leaves an incomplete file on the server now names it in the transfer row; the partial file is removed only if no other user can have swapped a folder above it in the meantime.
- A folder upload no longer writes through a link at a folder's path; the link counts as a conflict.
