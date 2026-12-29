-- Issue #1952: deleting a server used to leave its server-scoped filter rules
-- and its note revisions behind (neither table can have a foreign key to the
-- server: `scope_value` also holds tag names, `target_id` also holds group
-- ids). Backup validation rejects such rows as dangling, so every later backup
-- of the data set could not be imported. Remove the existing orphans.
--
-- Ids are compared the way a parsed UUID is: case-insensitive, without
-- hyphens, braces or the `urn:uuid:` prefix. A row whose id merely spells an
-- existing server differently is therefore kept (it still applies to that
-- server). Only values that read as a 32-digit hex id are candidates; global
-- and tag-scoped rules never are. The all-zero id is the local pseudo-server,
-- which has no `servers` row and keeps its rules and notes.
DELETE FROM filter_rules
WHERE scope_type = 'server'
  AND scope_value IS NOT NULL
  AND length(lower(replace(replace(replace(replace(scope_value, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))) = 32
  AND lower(replace(replace(replace(replace(scope_value, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) NOT GLOB '*[^0-9a-f]*'
  AND lower(replace(replace(replace(replace(scope_value, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) <> '00000000000000000000000000000000'
  AND lower(replace(replace(replace(replace(scope_value, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))
      NOT IN (SELECT lower(replace(replace(replace(replace(id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) FROM servers);

DELETE FROM note_revisions
WHERE target_type = 'server'
  AND length(lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))) = 32
  AND lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) NOT GLOB '*[^0-9a-f]*'
  AND lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) <> '00000000000000000000000000000000'
  AND lower(replace(replace(replace(replace(target_id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', ''))
      NOT IN (SELECT lower(replace(replace(replace(replace(id, 'urn:uuid:', ''), '{', ''), '}', ''), '-', '')) FROM servers);
