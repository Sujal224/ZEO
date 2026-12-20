//! Streaming citation validator and structural grounding checker (`Agent.md` §9 Step 8).
//!
//! Security & accuracy invariants:
//! - Buffers incomplete `[...` sequences across arbitrary chunk splits so `[S` + `99]`
//!   cannot bypass validation.
//! - Rejects fabricated, unauthorized, or malformed citation markers fail-closed
//!   (e.g. `[S99]`, `[S0]`, `[S]`, `[Sabc]`, truncated `[S1` at EOF).
//! - Structural citation validity does NOT prove factual entailment — this module
//!   never claims "verified truth"; it flags uncited substantive claims honestly.

use std::collections::BTreeSet;

use thiserror::Error;

const MAX_BUFFERED_BRACKET_CHARS: usize = 64;

/// Validation errors raised when streamed model output emits invalid citation markers.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CitationError {
    #[error("fabricated or unauthorized citation reference: [{source_ref}]")]
    UnauthorizedOrFabricated { source_ref: String },

    #[error("malformed citation marker: {marker}")]
    MalformedMarker { marker: String },

    #[error("truncated citation marker at end of stream: {marker}")]
    TruncatedMarker { marker: String },
}

/// Final summary emitted after flushing a stream through `CitationStreamValidator`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CitationFinish {
    /// Trailing safe text flushed at EOF.
    pub tail_text: String,
    /// Distinct authorized source refs cited in sorted order (`S1`, `S2`, ...).
    pub cited_refs: Vec<String>,
}

/// Incremental validator checking citation markers across arbitrary streaming delta splits.
#[derive(Debug, Clone)]
pub struct CitationStreamValidator {
    allowed_refs: BTreeSet<String>,
    pending: String,
    cited_refs: BTreeSet<String>,
}

impl CitationStreamValidator {
    /// Construct a validator accepting only exact authorized refs (e.g. `["S1", "S2"]`).
    #[must_use]
    pub fn new(allowed_refs: impl IntoIterator<Item = String>) -> Self {
        Self {
            allowed_refs: allowed_refs.into_iter().collect(),
            pending: String::new(),
            cited_refs: BTreeSet::new(),
        }
    }

    /// Consume one streamed text chunk and return safe validated text ready for immediate SSE output.
    pub fn push(&mut self, delta: &str) -> Result<String, CitationError> {
        self.pending.push_str(delta);
        let mut out = String::new();

        loop {
            let Some(open_idx) = self.pending.find('[') else {
                out.push_str(&self.pending);
                self.pending.clear();
                break;
            };

            // Safe literal prefix before '[' can emit immediately.
            out.push_str(&self.pending[..open_idx]);
            self.pending.drain(..open_idx);

            if let Some(close_idx) = self.pending.find(']') {
                let candidate = self.pending[..=close_idx].to_owned();
                let inner = &candidate[1..candidate.len() - 1];
                if looks_like_citation_attempt(inner) {
                    let refs = parse_and_validate_citation(inner, &self.allowed_refs)?;
                    for r in refs {
                        self.cited_refs.insert(r);
                    }
                }
                out.push_str(&candidate);
                self.pending.drain(..=close_idx);
            } else {
                // No closing ']' yet: only flush if clearly NOT a citation prefix or buffer grows huge.
                let inner_so_far = &self.pending[1..];
                if !inner_so_far.is_empty() && !could_be_citation_prefix(inner_so_far) {
                    // Emit '[' as plain markdown text (e.g. `[link text...`) and continue scanning.
                    out.push('[');
                    self.pending.drain(..1);
                    continue;
                }
                if self.pending.chars().count() > MAX_BUFFERED_BRACKET_CHARS {
                    return Err(CitationError::MalformedMarker {
                        marker: self.pending.chars().take(32).collect(),
                    });
                }
                // Wait for more bytes.
                break;
            }
        }

        Ok(out)
    }

    /// Flush trailing buffered text at end-of-stream and return validated citation references.
    pub fn finish(mut self) -> Result<CitationFinish, CitationError> {
        if self.pending.is_empty() {
            return Ok(CitationFinish {
                tail_text: String::new(),
                cited_refs: self.cited_refs.into_iter().collect(),
            });
        }

        if self.pending.starts_with('[') && could_be_citation_prefix(&self.pending[1..]) {
            return Err(CitationError::TruncatedMarker {
                marker: self.pending,
            });
        }

        let tail = std::mem::take(&mut self.pending);
        Ok(CitationFinish {
            tail_text: tail,
            cited_refs: self.cited_refs.into_iter().collect(),
        })
    }

    /// Distinct authorized refs cited so far.
    #[must_use]
    pub fn cited_refs(&self) -> Vec<String> {
        self.cited_refs.iter().cloned().collect()
    }
}

/// Returns true if `inner` (between `[` and `]`) appears to be a source-reference marker.
///
/// Ordinary markdown like `[Return Policy]` is left untouched; citation-shaped tokens like
/// `S1`, `S99`, `S1, S2`, `S0`, `S`, or `Sabc` are strictly checked.
fn looks_like_citation_attempt(inner: &str) -> bool {
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        return false;
    }
    let parts: Vec<&str> = trimmed.split(',').map(str::trim).collect();
    if parts.is_empty() {
        return false;
    }
    // Single-token citation check: "S", "S1", "S0", "S99", "S12a", "s1".
    if parts.len() == 1 {
        let tok = parts[0];
        if tok == "S" {
            return true;
        }
        if let Some(rest) = tok.strip_prefix('S').or_else(|| tok.strip_prefix('s')) {
            return !rest.is_empty()
                && rest.chars().all(|c| c.is_ascii_alphanumeric())
                && rest.chars().any(|c| c.is_ascii_digit());
        }
        return false;
    }
    // Multi-ref list like `S1, S2` or `S1, S99` — check if every item starts with S/s + digit/empty.
    parts.iter().all(|tok| {
        tok.strip_prefix('S')
            .or_else(|| tok.strip_prefix('s'))
            .is_some_and(|rest| rest.chars().all(|c| c.is_ascii_alphanumeric()))
    })
}

fn could_be_citation_prefix(inner_so_far: &str) -> bool {
    let trimmed = inner_so_far.trim_start();
    if trimmed.is_empty() {
        return true;
    }
    let Some(first) = trimmed.chars().next() else {
        return true;
    };
    if first != 'S' && first != 's' {
        return false;
    }
    trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == ',' || c.is_ascii_whitespace())
}

fn parse_and_validate_citation(
    inner: &str,
    allowed_refs: &BTreeSet<String>,
) -> Result<Vec<String>, CitationError> {
    let mut validated = Vec::new();
    for raw in inner.split(',') {
        let tok = raw.trim();
        let Some(digits) = tok.strip_prefix('S') else {
            return Err(CitationError::MalformedMarker {
                marker: format!("[{inner}]"),
            });
        };
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(CitationError::MalformedMarker {
                marker: format!("[{inner}]"),
            });
        }
        let num: u32 = digits.parse().map_err(|_| CitationError::MalformedMarker {
            marker: format!("[{inner}]"),
        })?;
        if num == 0 {
            return Err(CitationError::MalformedMarker {
                marker: format!("[{inner}]"),
            });
        }
        let canonical = format!("S{num}");
        if canonical != tok {
            return Err(CitationError::MalformedMarker {
                marker: format!("[{inner}]"),
            });
        }
        if !allowed_refs.contains(&canonical) {
            return Err(CitationError::UnauthorizedOrFabricated {
                source_ref: canonical,
            });
        }
        validated.push(canonical);
    }
    Ok(validated)
}

/// Honest structural classification distinguishing supported, abstained, and uncited answers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GroundingStatus {
    /// Model clearly stated the supplied evidence does not answer the question.
    Abstention,
    /// Every substantive sentence/numeric claim carries a valid authorized citation ref.
    Supported,
    /// Some citations exist, but at least one substantive/numeric claim lacks a citation.
    PartiallySupported,
    /// Evidence was provided, yet substantive claims have zero valid citations.
    Unsupported,
}

/// Structural grounding report (never pretends citation syntax alone proves truth).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroundingReport {
    pub status: GroundingStatus,
    pub uncited_claim_count: usize,
}

/// Analyze whether a completed response cites authorized sources or honestly abstains.
#[must_use]
pub fn assess_grounding(
    answer_text: &str,
    had_evidence: bool,
    cited_refs: &[String],
) -> GroundingReport {
    let trimmed = answer_text.trim();
    if trimmed.is_empty() || looks_like_abstention(trimmed) {
        return GroundingReport {
            status: GroundingStatus::Abstention,
            uncited_claim_count: 0,
        };
    }

    if !had_evidence {
        return GroundingReport {
            status: GroundingStatus::Unsupported,
            uncited_claim_count: 1,
        };
    }

    let allowed: BTreeSet<&str> = cited_refs.iter().map(String::as_str).collect();
    let uncited = count_uncited_substantive_sentences(trimmed, &allowed);
    if cited_refs.is_empty() {
        return GroundingReport {
            status: GroundingStatus::Unsupported,
            uncited_claim_count: uncited.max(1),
        };
    }

    if uncited > 0 {
        GroundingReport {
            status: GroundingStatus::PartiallySupported,
            uncited_claim_count: uncited,
        }
    } else {
        GroundingReport {
            status: GroundingStatus::Supported,
            uncited_claim_count: 0,
        }
    }
}

/// Detect conservative abstention statements when sources omit requested facts.
#[must_use]
pub fn looks_like_abstention(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let markers = [
        "does not specify",
        "do not specify",
        "does not mention",
        "do not mention",
        "does not state",
        "do not state",
        "does not contain sufficient evidence",
        "do not contain sufficient evidence",
        "not specified in the provided",
        "not mentioned in the provided",
        "no information in the provided",
        "cannot determine from the provided",
        "unable to determine from the provided",
        "insufficient evidence",
    ];
    markers.iter().any(|m| lower.contains(m))
}

fn count_uncited_substantive_sentences(text: &str, cited_refs: &BTreeSet<&str>) -> usize {
    let mut uncited = 0usize;
    for raw in text.split(['.', '!', '?', '\n']) {
        let sentence = raw.trim();
        let word_count = sentence.split_whitespace().count();
        if word_count < 4 {
            continue;
        }
        let has_citation = sentence_contains_valid_ref(sentence, cited_refs);
        if !has_citation && !looks_like_abstention(sentence) {
            uncited += 1;
        }
    }
    uncited
}

fn sentence_contains_valid_ref(sentence: &str, cited_refs: &BTreeSet<&str>) -> bool {
    let mut rest = sentence;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        let Some(close) = after.find(']') else {
            break;
        };
        let inner = &after[..close];
        if inner
            .split(',')
            .map(str::trim)
            .any(|tok| cited_refs.contains(tok))
        {
            return true;
        }
        rest = &after[close + 1..];
    }
    false
}
