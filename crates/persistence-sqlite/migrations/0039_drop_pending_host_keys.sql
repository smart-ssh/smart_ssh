-- Issue #2036: a backup import now replaces the trusted host keys in its own
-- transaction, so the "pending host keys" marker (a row in `secrets`) is no
-- longer written or read. A marker left by an earlier version is removed; the
-- keys it held were never applied, so the device keeps its current trusted
-- keys and asks again for the others.
DELETE FROM secrets WHERE ref = 'app:pending_host_keys';
