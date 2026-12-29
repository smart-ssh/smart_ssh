-- Issue #2080: deleting a group used to leave the note revisions of the group
-- and of its child groups behind (`target_id` also holds server ids, so no
-- foreign key can cascade). Backup validation rejects them as dangling. Remove
-- the existing orphans, comparing ids like a parsed UUID as migration 0035 does;
-- values that do not read as a 32-digit hex id are left for validation.
DELETE FROM note_revisions
WHERE target_type = 'group'
  AND length(lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))) = 32
  AND lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) NOT GLOB '*[^0-9a-f]*'
  AND lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))
      NOT IN (SELECT lower(replace(replace(replace(replace(id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) FROM groups);
