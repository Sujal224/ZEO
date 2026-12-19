//! Deterministic segment-local chunking and point-ID derivation (`Agent.md` §8).

use uuid::Uuid;
use zeo_security::OwnerId;

use crate::ingestion::{ExtractedSegment, IngestionLimits};
use crate::util::sha256_hex;

/// Chunk ready for embedding and Qdrant upsert.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreparedChunk {
    pub point_id: Uuid,
    pub chunk_id: String,
    pub ordinal: u32,
    pub content_text: String,
    pub locator_json: String,
    pub normalized_hash: String,
    pub token_count: u32,
}

/// Derive a deterministic UUID point ID scoped to `(owner, revision, profile, ordinal)`
/// so retrying a failed batch overwrites the exact same point in Qdrant.
#[must_use]
pub fn deterministic_point_id(
    owner_id: OwnerId,
    revision_id: &str,
    profile_id: &str,
    ordinal: u32,
) -> Uuid {
    let input = format!("zeo-point-v1:{owner_id}:{revision_id}:{profile_id}:{ordinal}");
    let hex_digest = sha256_hex(input.as_bytes());
    let raw = hex::decode(hex_digest).unwrap_or_default();
    let mut bytes = [0u8; 16];
    if raw.len() >= 16 {
        bytes.copy_from_slice(&raw[..16]);
    }
    // Mark as RFC 4122 version 5 / variant 1 for UUID compatibility.
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

/// Conservatively normalize line endings and repeated blank lines without altering
/// numbers, punctuation, signs, lists, or code tokens.
#[must_use]
pub fn normalize_text(raw: &str) -> String {
    let unified = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out_lines: Vec<String> = Vec::new();
    let mut prev_blank = false;

    for line in unified.split('\n') {
        let trimmed_end = line.trim_end();
        let is_blank = trimmed_end.trim().is_empty();
        if is_blank {
            if !prev_blank && !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            prev_blank = true;
        } else {
            out_lines.push(trimmed_end.to_owned());
            prev_blank = false;
        }
    }

    while out_lines.last().is_some_and(String::is_empty) {
        out_lines.pop();
    }

    out_lines.join("\n")
}

/// Split extracted segments into deterministic, page/segment-local chunks
/// targeting `limits.target_chunk_tokens` with `limits.chunk_overlap_tokens` overlap.
#[must_use]
pub fn chunk_segments(
    owner_id: OwnerId,
    revision_id: &str,
    profile_id: &str,
    segments: &[ExtractedSegment],
    limits: &IngestionLimits,
) -> Vec<PreparedChunk> {
    let target = limits.target_chunk_tokens.max(1);
    let overlap = limits.chunk_overlap_tokens.min(target.saturating_sub(1));
    let step = target.saturating_sub(overlap).max(1);

    let mut chunks = Vec::new();
    let mut ordinal: u32 = 0;

    for seg in segments {
        let normalized = normalize_text(&seg.text);
        if normalized.is_empty() {
            continue;
        }

        let words: Vec<&str> = normalized.split_whitespace().collect();
        let word_count = words.len();
        if word_count == 0 {
            continue;
        }

        if word_count <= target {
            chunks.push(build_chunk(
                owner_id,
                revision_id,
                profile_id,
                ordinal,
                normalized,
                seg.locator_json.clone(),
                word_count,
            ));
            ordinal = ordinal.saturating_add(1);
            continue;
        }

        // Slide forward across oversized segments by at least one new token.
        let mut start = 0usize;
        while start < words.len() {
            let end = (start + target).min(words.len());
            let piece = words[start..end].join(" ");
            chunks.push(build_chunk(
                owner_id,
                revision_id,
                profile_id,
                ordinal,
                piece,
                seg.locator_json.clone(),
                end - start,
            ));
            ordinal = ordinal.saturating_add(1);
            if end == words.len() {
                break;
            }
            start = start.saturating_add(step);
        }
    }

    chunks
}

/// Compute a stable manifest hash across all ordered chunk hashes.
#[must_use]
pub fn manifest_hash(chunks: &[PreparedChunk]) -> String {
    let mut joined = String::new();
    for chunk in chunks {
        joined.push_str(&chunk.normalized_hash);
        joined.push('\n');
    }
    sha256_hex(joined.as_bytes())
}

fn build_chunk(
    owner_id: OwnerId,
    revision_id: &str,
    profile_id: &str,
    ordinal: u32,
    content_text: String,
    locator_json: String,
    token_count: usize,
) -> PreparedChunk {
    let point_id = deterministic_point_id(owner_id, revision_id, profile_id, ordinal);
    let chunk_id = format!("chk_{}_{}", revision_id, ordinal);
    let normalized_hash = sha256_hex(content_text.as_bytes());
    let token_count_u32 = u32::try_from(token_count).unwrap_or(u32::MAX);

    PreparedChunk {
        point_id,
        chunk_id,
        ordinal,
        content_text,
        locator_json,
        normalized_hash,
        token_count: token_count_u32,
    }
}
