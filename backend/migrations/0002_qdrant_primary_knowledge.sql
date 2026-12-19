-- ZEO Phase 03.2b: Shift primary knowledge & chunk retrieval storage to Qdrant.
-- SQLite remains the lightweight supporting operational database (ownership,
-- sessions, active revision pointers, tombstones, jobs, runs, citations, audits).

-- Remove bulky chunk text storage from SQLite; Qdrant holds vector + chunk payloads.
-- (run_sources.chunk_id is a plain opaque reference with no FK on chunks.)
DROP INDEX IF EXISTS idx_chunks_revision_ordinal;
DROP TABLE IF EXISTS chunks;

-- Track the exact Qdrant collection and verified point count per document revision.
ALTER TABLE revisions ADD COLUMN qdrant_collection TEXT;
ALTER TABLE revisions ADD COLUMN vector_count INTEGER CHECK (vector_count IS NULL OR vector_count >= 0);

-- Trace citations directly back to Qdrant point IDs alongside owner/revision checks.
ALTER TABLE run_sources ADD COLUMN qdrant_point_id TEXT;
CREATE INDEX idx_run_sources_qdrant_point ON run_sources(qdrant_point_id);
