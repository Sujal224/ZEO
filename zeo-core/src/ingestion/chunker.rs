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

const MAX_CHUNK_CHARS: usize = 1_200;
const MAX_EST_SUBWORD_TOKENS: usize = 360;

/// Conservative WordPiece/BPE token estimator guarding 512-token embedding models
/// (splits punctuation symbols and counts digits/long identifiers conservatively).
fn estimate_subword_tokens(token: &str) -> usize {
    let mut est = 0usize;
    let mut alpha_run = 0usize;
    let mut digit_run = 0usize;

    let flush_runs = |est: &mut usize, alpha_run: &mut usize, digit_run: &mut usize| {
        if *alpha_run > 0 {
            *est += (*alpha_run).div_ceil(4);
            *alpha_run = 0;
        }
        if *digit_run > 0 {
            *est += (*digit_run).div_ceil(2);
            *digit_run = 0;
        }
    };

    for ch in token.chars() {
        if ch.is_ascii_alphabetic() {
            if digit_run > 0 {
                est += digit_run.div_ceil(2);
                digit_run = 0;
            }
            alpha_run += 1;
        } else if ch.is_ascii_digit() {
            if alpha_run > 0 {
                est += alpha_run.div_ceil(4);
                alpha_run = 0;
            }
            digit_run += 1;
        } else {
            flush_runs(&mut est, &mut alpha_run, &mut digit_run);
            // Punctuation, symbols, and non-ASCII characters frequently become standalone tokens.
            est += 1;
        }
    }
    flush_runs(&mut est, &mut alpha_run, &mut digit_run);
    est.max(1)
}

/// Split an unusually long whitespace-free token cleanly along UTF-8 boundaries.
fn split_oversized_token(token: &str) -> Vec<&str> {
    if token.len() <= MAX_CHUNK_CHARS {
        return vec![token];
    }
    let mut pieces = Vec::new();
    let mut start = 0usize;
    let mut acc_bytes = 0usize;
    for (idx, ch) in token.char_indices() {
        let ch_len = ch.len_utf8();
        if acc_bytes > 0 && acc_bytes + ch_len > MAX_CHUNK_CHARS / 2 {
            pieces.push(&token[start..idx]);
            start = idx;
            acc_bytes = 0;
        }
        acc_bytes += ch_len;
    }
    if start < token.len() {
        pieces.push(&token[start..]);
    }
    pieces
}

/// Split extracted segments into deterministic, page/segment-local chunks
/// respecting `limits.target_chunk_tokens`, `limits.chunk_overlap_tokens`,
/// and conservative subword/character caps so 512-token embedding models do not reject dense text.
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

        let mut words: Vec<&str> = Vec::new();
        for raw in normalized.split_whitespace() {
            words.extend(split_oversized_token(raw));
        }
        if words.is_empty() {
            continue;
        }

        let mut start = 0usize;
        while start < words.len() {
            let mut end = start;
            let mut char_len = 0usize;
            let mut est_tokens = 0usize;

            while end < words.len() && (end - start) < target {
                let w = words[end];
                let sep = usize::from(end > start);
                let w_est = estimate_subword_tokens(w);
                if end > start
                    && (char_len + sep + w.len() > MAX_CHUNK_CHARS
                        || est_tokens + w_est > MAX_EST_SUBWORD_TOKENS)
                {
                    break;
                }
                char_len += sep + w.len();
                est_tokens += w_est;
                end += 1;
            }

            if end == start {
                end = start + 1;
            }

            let piece = if start == 0 && end == words.len() && normalized.len() <= MAX_CHUNK_CHARS {
                normalized.clone()
            } else {
                words[start..end].join(" ")
            };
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

            // Advance by configured overlap when word-limited, or by ~15% when char/subword-capped.
            let chunk_words = end - start;
            let next_start = if chunk_words >= target {
                start.saturating_add(step)
            } else {
                let back = overlap.min(chunk_words / 4);
                end.saturating_sub(back)
            };
            start = next_start.max(start + 1);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dense_technical_text_is_capped_for_512_token_embedders() {
        let dense = (0..300)
            .map(|i| format!("api_v2/auth/token_{i}"))
            .collect::<Vec<_>>()
            .join(" ");
        let seg = ExtractedSegment {
            text: dense,
            locator_json: "{\"kind\":\"pdf\",\"page\":1}".to_owned(),
        };
        let chunks = chunk_segments(
            OwnerId::generate(),
            "rev_dense",
            "bge-base-en-v1.5-768d",
            &[seg],
            &IngestionLimits::default(),
        );
        assert!(chunks.len() >= 3);
        for chunk in &chunks {
            assert!(chunk.content_text.len() <= MAX_CHUNK_CHARS);
            let est: usize = chunk
                .content_text
                .split_whitespace()
                .map(estimate_subword_tokens)
                .sum();
            assert!(est <= MAX_EST_SUBWORD_TOKENS);
        }
    }

    #[test]
    fn oversized_single_token_splits_safely_on_utf8_boundary() {
        let huge = "a".repeat(3_000);
        let seg = ExtractedSegment {
            text: huge,
            locator_json: "{\"kind\":\"txt\",\"line_start\":1,\"line_end\":1}".to_owned(),
        };
        let chunks = chunk_segments(
            OwnerId::generate(),
            "rev_huge",
            "bge-base-en-v1.5-768d",
            &[seg],
            &IngestionLimits::default(),
        );
        assert!(chunks.len() >= 4);
        for chunk in &chunks {
            assert!(chunk.content_text.len() <= MAX_CHUNK_CHARS);
        }
    }
}
