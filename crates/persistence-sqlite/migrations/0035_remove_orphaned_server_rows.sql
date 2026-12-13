-- Issue #1952: deleting a server used to leave its server-scoped filter rules
-- and its note revisions behind (neither table can have a foreign key to the
-- server: `scope_value` also holds tag names, `target_id` also holds group
-- ids). Backup validation rejects such rows as dangling, so every later backup
-- of the data set could not be imported. Remove the existing orphans.
--
-- Only rules whose scope is exactly a server are touched; global and
-- tag-scoped rules stay. The all-zero id is the local pseudo-server, which has
-- no `servers` row and keeps its rules and notes.
DELETE FROM filter_rules
WHERE scope_type = 'server'
  AND scope_value IS NOT NULL
  AND scope_value <> '00000000-0000-0000-0000-000000000000'
  AND scope_value NOT IN (SELECT id FROM servers);

DELETE FROM note_revisions
WHERE target_type = 'server'
  AND target_id <> '00000000-0000-0000-0000-000000000000'
  AND target_id NOT IN (SELECT id FROM servers);
