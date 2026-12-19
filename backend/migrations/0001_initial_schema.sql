-- ZEO Phase 03.2: Initial SQLite control-plane schema.
-- Rules enforced on every connection (see backend/src/db.rs):
--   PRAGMA journal_mode = WAL;
--   PRAGMA foreign_keys = ON;
--   PRAGMA busy_timeout = 5000;
--
-- Design invariants (Agent.md Section 7):
-- - All private records carry owner_id with owner-consistent composite FKs.
-- - All timestamps are UTC ISO-8601 TEXT strings.
-- - Raw file/snapshot paths are never stored; use opaque blob_key / snapshot_key IDs.
-- - Session and CSRF tokens are stored hashed, never in plaintext.

CREATE TABLE owners (
    id               TEXT PRIMARY KEY NOT NULL,
    external_subject TEXT NOT NULL UNIQUE,
    display_name     TEXT NOT NULL,
    created_at       TEXT NOT NULL
);

CREATE TABLE sessions (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    token_hash      TEXT NOT NULL UNIQUE,
    csrf_token_hash TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    revoked_at      TEXT,
    last_seen_at    TEXT NOT NULL,
    created_at      TEXT NOT NULL
);

CREATE TABLE documents (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    kind            TEXT NOT NULL CHECK (kind IN ('pdf', 'docx', 'txt', 'csv', 'xlsx')),
    display_name    TEXT NOT NULL,
    active_revision INTEGER CHECK (active_revision IS NULL OR active_revision > 0),
    visibility      TEXT NOT NULL DEFAULT 'active' CHECK (visibility IN ('active', 'tombstoned')),
    deleted_at      TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    UNIQUE (id, owner_id)
);

CREATE TABLE revisions (
    id                TEXT PRIMARY KEY NOT NULL,
    document_id       TEXT NOT NULL,
    owner_id          TEXT NOT NULL,
    revision_number   INTEGER NOT NULL CHECK (revision_number > 0),
    content_hash      TEXT NOT NULL,
    parser_profile    TEXT NOT NULL,
    embedding_profile TEXT,
    blob_key          TEXT NOT NULL,
    import_state      TEXT NOT NULL DEFAULT 'queued' CHECK (
        import_state IN (
            'queued',
            'validating',
            'extracting',
            'indexing',
            'verifying',
            'ready',
            'needs_input',
            'failed'
        )
    ),
    manifest_hash     TEXT,
    page_or_row_count INTEGER CHECK (page_or_row_count IS NULL OR page_or_row_count >= 0),
    error_code        TEXT,
    created_at        TEXT NOT NULL,
    updated_at        TEXT NOT NULL,
    UNIQUE (document_id, revision_number),
    UNIQUE (id, owner_id),
    FOREIGN KEY (document_id, owner_id) REFERENCES documents(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE chunks (
    id              TEXT PRIMARY KEY NOT NULL,
    revision_id     TEXT NOT NULL,
    owner_id        TEXT NOT NULL,
    ordinal         INTEGER NOT NULL CHECK (ordinal >= 0),
    content_text    TEXT NOT NULL,
    locator_json    TEXT NOT NULL,
    normalized_hash TEXT NOT NULL,
    token_count     INTEGER NOT NULL CHECK (token_count >= 0),
    created_at      TEXT NOT NULL,
    UNIQUE (revision_id, ordinal),
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE datasets (
    id            TEXT PRIMARY KEY NOT NULL,
    revision_id   TEXT NOT NULL,
    owner_id      TEXT NOT NULL,
    sheet_id      TEXT NOT NULL,
    sheet_name    TEXT NOT NULL,
    schema_json   TEXT NOT NULL,
    snapshot_key  TEXT NOT NULL,
    snapshot_hash TEXT NOT NULL,
    row_count     INTEGER NOT NULL CHECK (row_count >= 0),
    warnings_json TEXT NOT NULL DEFAULT '[]',
    created_at    TEXT NOT NULL,
    UNIQUE (revision_id, sheet_id),
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE jobs (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    job_type        TEXT NOT NULL,
    revision_id     TEXT,
    stage           TEXT NOT NULL DEFAULT 'queued' CHECK (
        stage IN ('queued', 'running', 'completed', 'failed', 'cancelled')
    ),
    attempts        INTEGER NOT NULL DEFAULT 0 CHECK (attempts >= 0),
    max_attempts    INTEGER NOT NULL DEFAULT 3 CHECK (max_attempts > 0),
    lease_token     TEXT,
    lease_expires_at TEXT,
    next_attempt_at TEXT NOT NULL,
    error_code      TEXT,
    created_at      TEXT NOT NULL,
    updated_at      TEXT NOT NULL,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE conversations (
    id         TEXT PRIMARY KEY NOT NULL,
    owner_id   TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    title      TEXT,
    created_at TEXT NOT NULL,
    updated_at TEXT NOT NULL,
    UNIQUE (id, owner_id)
);

CREATE TABLE runs (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    request_hash    TEXT NOT NULL,
    model_alias     TEXT NOT NULL,
    mode            TEXT NOT NULL CHECK (
        mode IN ('auto', 'chat', 'documents', 'analytics', 'mixed', 'image')
    ),
    state           TEXT NOT NULL DEFAULT 'accepted' CHECK (
        state IN (
            'accepted',
            'authorizing',
            'planning',
            'executing',
            'generating',
            'validating',
            'completed',
            'failed',
            'cancelled',
            'interrupted'
        )
    ),
    outcome         TEXT CHECK (
        outcome IS NULL OR outcome IN ('answer', 'clarification', 'abstention', 'partial')
    ),
    lease_token     TEXT,
    lease_expires_at TEXT,
    input_tokens    INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
    output_tokens   INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
    cost_micro_usd  INTEGER CHECK (cost_micro_usd IS NULL OR cost_micro_usd >= 0),
    failure_code    TEXT,
    created_at      TEXT NOT NULL,
    started_at      TEXT,
    finished_at     TEXT,
    UNIQUE (id, owner_id),
    FOREIGN KEY (conversation_id, owner_id) REFERENCES conversations(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE messages (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL,
    conversation_id TEXT NOT NULL,
    sequence_number INTEGER NOT NULL CHECK (sequence_number > 0),
    role            TEXT NOT NULL CHECK (role IN ('user', 'assistant')),
    content         TEXT NOT NULL,
    outcome         TEXT CHECK (
        outcome IS NULL OR outcome IN ('answer', 'clarification', 'abstention', 'partial')
    ),
    status          TEXT NOT NULL DEFAULT 'complete' CHECK (
        status IN ('provisional', 'complete', 'interrupted', 'cancelled')
    ),
    run_id          TEXT,
    hidden_reason   TEXT,
    created_at      TEXT NOT NULL,
    UNIQUE (conversation_id, sequence_number),
    FOREIGN KEY (conversation_id, owner_id) REFERENCES conversations(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (run_id, owner_id) REFERENCES runs(id, owner_id) ON DELETE SET NULL
);

CREATE TABLE results (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL,
    run_id          TEXT NOT NULL,
    result_type     TEXT NOT NULL,
    blob_key        TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    provenance_json TEXT NOT NULL,
    expires_at      TEXT,
    created_at      TEXT NOT NULL,
    UNIQUE (id, owner_id),
    FOREIGN KEY (run_id, owner_id) REFERENCES runs(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE run_sources (
    id            TEXT PRIMARY KEY NOT NULL,
    owner_id      TEXT NOT NULL,
    run_id        TEXT NOT NULL,
    source_ref    TEXT NOT NULL,
    document_id   TEXT NOT NULL,
    revision_id   TEXT NOT NULL,
    chunk_id      TEXT,
    result_id     TEXT,
    locator_json  TEXT NOT NULL,
    evidence_hash TEXT NOT NULL,
    created_at    TEXT NOT NULL,
    UNIQUE (run_id, source_ref),
    FOREIGN KEY (run_id, owner_id) REFERENCES runs(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (document_id, owner_id) REFERENCES documents(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (result_id, owner_id) REFERENCES results(id, owner_id) ON DELETE SET NULL
);

CREATE TABLE assets (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL,
    run_id          TEXT NOT NULL,
    asset_mime      TEXT NOT NULL,
    blob_key        TEXT NOT NULL,
    content_hash    TEXT NOT NULL,
    alt_text        TEXT NOT NULL,
    provenance_json TEXT NOT NULL,
    expires_at      TEXT,
    created_at      TEXT NOT NULL,
    FOREIGN KEY (run_id, owner_id) REFERENCES runs(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE usage_records (
    id                     TEXT PRIMARY KEY NOT NULL,
    owner_id               TEXT NOT NULL,
    run_id                 TEXT NOT NULL,
    provider_alias         TEXT NOT NULL,
    model_version          TEXT,
    input_tokens           INTEGER CHECK (input_tokens IS NULL OR input_tokens >= 0),
    cached_tokens          INTEGER CHECK (cached_tokens IS NULL OR cached_tokens >= 0),
    output_tokens          INTEGER CHECK (output_tokens IS NULL OR output_tokens >= 0),
    image_units            INTEGER CHECK (image_units IS NULL OR image_units >= 0),
    estimated_cost_micro_usd INTEGER CHECK (
        estimated_cost_micro_usd IS NULL OR estimated_cost_micro_usd >= 0
    ),
    created_at             TEXT NOT NULL,
    FOREIGN KEY (run_id, owner_id) REFERENCES runs(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE idempotency (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    route           TEXT NOT NULL,
    idempotency_key TEXT NOT NULL,
    request_digest  TEXT NOT NULL,
    target_id       TEXT NOT NULL,
    expires_at      TEXT NOT NULL,
    created_at      TEXT NOT NULL,
    UNIQUE (owner_id, route, idempotency_key)
);

CREATE TABLE audit_events (
    id            TEXT PRIMARY KEY NOT NULL,
    owner_id      TEXT REFERENCES owners(id) ON DELETE SET NULL,
    request_id    TEXT,
    event_type    TEXT NOT NULL,
    resource_type TEXT,
    resource_id   TEXT,
    outcome       TEXT NOT NULL,
    metadata_json TEXT NOT NULL DEFAULT '{}',
    created_at    TEXT NOT NULL
);

-- Operational & authorization indexes (Agent.md Section 7)
CREATE INDEX idx_sessions_owner_expires ON sessions(owner_id, expires_at);
CREATE INDEX idx_documents_owner_visibility ON documents(owner_id, visibility);
CREATE INDEX idx_revisions_document_state ON revisions(document_id, import_state);
CREATE INDEX idx_chunks_revision_ordinal ON chunks(revision_id, ordinal);
CREATE INDEX idx_jobs_stage_due ON jobs(stage, next_attempt_at);
CREATE INDEX idx_runs_owner_created ON runs(owner_id, created_at);
CREATE INDEX idx_messages_conversation_seq ON messages(conversation_id, sequence_number);
CREATE INDEX idx_run_sources_document ON run_sources(document_id);
CREATE INDEX idx_run_sources_revision ON run_sources(revision_id);
CREATE INDEX idx_idempotency_expires ON idempotency(expires_at);
CREATE INDEX idx_audit_events_owner_created ON audit_events(owner_id, created_at);
