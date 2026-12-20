-- ZEO Phase 4.5.4: Private formula cell metadata and explicit revision+plan cache approvals.
-- Additive only: never rewrite applied migrations 0001..0003.

CREATE TABLE formula_cells (
    id                TEXT PRIMARY KEY NOT NULL,
    revision_id       TEXT NOT NULL,
    owner_id          TEXT NOT NULL,
    sheet_id          TEXT NOT NULL,
    cell_ref          TEXT NOT NULL,
    column_id         TEXT,
    formula_text      TEXT NOT NULL,
    has_cached_value  INTEGER NOT NULL CHECK (has_cached_value IN (0, 1)),
    dependencies_json TEXT NOT NULL DEFAULT '[]',
    eval_status       TEXT NOT NULL CHECK (
        eval_status IN (
            'recalculated',
            'recalculated_mismatch',
            'unsupported_eligible_cached',
            'blocked_cycle',
            'blocked_hidden_dependency',
            'blocked_external_reference',
            'blocked_forbidden_function',
            'blocked_missing_cache',
            'blocked_eval_error'
        )
    ),
    discrepancy       INTEGER NOT NULL DEFAULT 0 CHECK (discrepancy IN (0, 1)),
    warning_code      TEXT,
    created_at        TEXT NOT NULL,
    UNIQUE (revision_id, sheet_id, cell_ref),
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE TABLE formula_approvals (
    id                    TEXT PRIMARY KEY NOT NULL,
    owner_id              TEXT NOT NULL REFERENCES owners(id) ON DELETE CASCADE,
    document_id           TEXT NOT NULL,
    revision_id           TEXT NOT NULL,
    plan_hash             TEXT NOT NULL,
    approved_columns_json TEXT NOT NULL DEFAULT '[]',
    created_at            TEXT NOT NULL,
    UNIQUE (owner_id, revision_id, plan_hash),
    FOREIGN KEY (document_id, owner_id) REFERENCES documents(id, owner_id) ON DELETE CASCADE,
    FOREIGN KEY (revision_id, owner_id) REFERENCES revisions(id, owner_id) ON DELETE CASCADE
);

CREATE INDEX idx_formula_cells_owner_rev ON formula_cells(owner_id, revision_id, sheet_id);
CREATE INDEX idx_formula_approvals_lookup ON formula_approvals(owner_id, revision_id, plan_hash);
