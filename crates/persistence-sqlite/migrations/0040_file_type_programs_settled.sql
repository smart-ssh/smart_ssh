-- Issue #2111: "the program per file type is settled" (Spec 0054, part 5).
-- A database created empty by the encrypted start-up path gets this table with
-- its row before the first migration, in the same transaction as the move
-- markers, hence IF NOT EXISTS: whatever `settings.json` holds for the
-- programs was written without this database's key and is never adopted. An
-- existing database gets the empty table; its start-up takes over the legacy
-- value once and stores it, after which the stored value is the settled state.
-- The same definition is in `mark_programs_settled`
-- (security_store.rs); a test compares the two.
CREATE TABLE IF NOT EXISTS security_programs_settled (id INTEGER PRIMARY KEY CHECK (id = 1));
