-- Issue #1669, Spec 0003: per-server "File transfer only" switch (no terminal,
-- no command probes). Additive; 0 = off (existing servers keep the behaviour).
ALTER TABLE servers ADD COLUMN file_transfer_only INTEGER NOT NULL DEFAULT 0;
