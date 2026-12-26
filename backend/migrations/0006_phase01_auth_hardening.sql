-- Phase 01: Atomic replay protection for one-use signed edge assertions.
CREATE TABLE IF NOT EXISTS used_edge_assertions (
    assertion_id TEXT PRIMARY KEY,
    subject TEXT NOT NULL,
    expires_at TEXT NOT NULL,
    created_at TEXT NOT NULL
);

CREATE INDEX IF NOT EXISTS idx_used_edge_assertions_expires
    ON used_edge_assertions(expires_at);
