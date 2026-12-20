-- ZEO Phase 4.5.7: Persisted analytics plans, result provenance, and workbook relationships.
-- Additive only: never rewrite applied migrations 0001..0004.

CREATE TABLE analytics_plans (
    id               TEXT PRIMARY KEY NOT NULL,
    owner_id         TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    conversation_id  TEXT,
    run_id           TEXT,
    document_id      TEXT NOT NULL,
    revision_id      TEXT NOT NULL,
    dataset_id       TEXT NOT NULL,
    sheet_id         TEXT NOT NULL,
    revision_number  INTEGER NOT NULL CHECK (revision_number >= 1),
    plan_hash        TEXT NOT NULL,
    compiler_version TEXT NOT NULL,
    plan_json        TEXT NOT NULL,
    assumptions_json TEXT NOT NULL DEFAULT '[]',
    warnings_json    TEXT NOT NULL DEFAULT '[]',
    formula_status   TEXT NOT NULL DEFAULT 'none',
    created_at       TEXT NOT NULL,
    FOREIGN KEY (document_id, owner_id) REFERENCES documents(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE analytics_result_provenance (
    result_id               TEXT PRIMARY KEY NOT NULL,
    owner_id                TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    run_id                  TEXT NOT NULL,
    document_id             TEXT NOT NULL,
    revision_id             TEXT NOT NULL,
    plan_id                 TEXT REFERENCES analytics_plans(id) ON DELETE SET NULL,
    sheet_id                TEXT NOT NULL,
    sheet_range             TEXT,
    plan_hash               TEXT NOT NULL,
    compiler_version        TEXT NOT NULL,
    formula_status          TEXT NOT NULL DEFAULT 'none',
    rows_matched            INTEGER NOT NULL DEFAULT 0 CHECK (rows_matched >= 0),
    excluded_subtotals      INTEGER NOT NULL DEFAULT 0 CHECK (excluded_subtotals >= 0),
    missing_values_excluded INTEGER NOT NULL DEFAULT 0 CHECK (missing_values_excluded >= 0),
    warnings_json           TEXT NOT NULL DEFAULT '[]',
    provenance_json         TEXT NOT NULL,
    created_at              TEXT NOT NULL,
    FOREIGN KEY (result_id) REFERENCES results(id) ON DELETE CASCADE,
    FOREIGN KEY (document_id, owner_id) REFERENCES documents(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE workbook_relationships (
    id              TEXT PRIMARY KEY NOT NULL,
    owner_id        TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    workbook_id     TEXT NOT NULL,
    revision_id     TEXT NOT NULL,
    left_sheet_id   TEXT NOT NULL,
    right_sheet_id  TEXT NOT NULL,
    key_pairs_json  TEXT NOT NULL DEFAULT '[]',
    cardinality     TEXT NOT NULL,
    unmatched_left  INTEGER NOT NULL DEFAULT 0 CHECK (unmatched_left >= 0),
    unmatched_right INTEGER NOT NULL DEFAULT 0 CHECK (unmatched_right >= 0),
    duplication_risk INTEGER NOT NULL DEFAULT 0 CHECK (duplication_risk IN (0, 1)),
    confirmed       INTEGER NOT NULL DEFAULT 0 CHECK (confirmed IN (0, 1)),
    created_at      TEXT NOT NULL,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE INDEX idx_analytics_plans_owner_doc_rev
    ON analytics_plans(owner_id, document_id, revision_id);
CREATE INDEX idx_analytics_plans_owner_hash
    ON analytics_plans(owner_id, plan_hash);
CREATE INDEX idx_analytics_provenance_owner_run
    ON analytics_result_provenance(owner_id, run_id);
CREATE INDEX idx_analytics_provenance_owner_doc
    ON analytics_result_provenance(owner_id, document_id);
CREATE INDEX idx_workbook_relationships_owner_wb
    ON workbook_relationships(owner_id, workbook_id, revision_id);
