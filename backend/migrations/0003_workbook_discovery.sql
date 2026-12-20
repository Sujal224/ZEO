-- ZEO Phase 4.5.1: Multi-sheet workbook discovery, sealed workbook snapshot metadata,
-- and versioned legacy snapshot upgrade support.
-- Additive only: never rewrite applied migrations 0001 or 0002.

CREATE TABLE workbooks (
    id                 TEXT PRIMARY KEY NOT NULL,
    revision_id        TEXT NOT NULL,
    owner_id           TEXT NOT NULL,
    schema_version     INTEGER NOT NULL DEFAULT 1 CHECK (schema_version >= 1),
    snapshot_format    TEXT NOT NULL CHECK (snapshot_format IN ('legacy-single-sheet-v1', 'workbook-sqlite-v1')),
    snapshot_key       TEXT,
    snapshot_hash      TEXT,
    date_system        TEXT NOT NULL,
    sheet_count        INTEGER NOT NULL CHECK (sheet_count >= 0),
    hidden_sheet_count INTEGER NOT NULL DEFAULT 0 CHECK (hidden_sheet_count >= 0),
    total_row_count    INTEGER NOT NULL CHECK (total_row_count >= 0),
    has_formulas       INTEGER NOT NULL DEFAULT 0 CHECK (has_formulas IN (0, 1)),
    warnings_json      TEXT NOT NULL DEFAULT '[]',
    manifest_json      TEXT NOT NULL DEFAULT '{}',
    created_at         TEXT NOT NULL,
    UNIQUE (revision_id),
    UNIQUE (id, owner_id),
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

-- Additive columns linking datasets to their workbook revision and sealed snapshot format.
-- Legacy rows default cleanly to workbook_id = NULL, sheet_index = 0, legacy-single-sheet-v1.
ALTER TABLE datasets ADD COLUMN workbook_id TEXT;
ALTER TABLE datasets ADD COLUMN sheet_index INTEGER NOT NULL DEFAULT 0 CHECK (sheet_index >= 0);
ALTER TABLE datasets ADD COLUMN snapshot_format TEXT NOT NULL DEFAULT 'legacy-single-sheet-v1'
    CHECK (snapshot_format IN ('legacy-single-sheet-v1', 'workbook-sqlite-v1'));

CREATE INDEX idx_workbooks_owner_revision ON workbooks(owner_id, revision_id);
CREATE INDEX idx_datasets_workbook_order ON datasets(workbook_id, sheet_index);
CREATE INDEX idx_datasets_revision_order ON datasets(revision_id, sheet_index, sheet_id);
