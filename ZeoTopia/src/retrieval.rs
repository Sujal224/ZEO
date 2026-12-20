//! Pure adaptive retrieval planning, lexical BM25 scoring, Reciprocal Rank Fusion (RRF),
//! stratified document coverage sampling, and neighbor-chunk expansion helpers.
//!
//! Architectural rules:
//! - Pure deterministic Rust with zero I/O, zero SQL, and zero provider dependencies.
//! - Raw cosine similarity scores and raw BM25 scores are NEVER added directly;
//!   hybrid ranking uses rank-only Reciprocal Rank Fusion (`Agent.md` §9).
//! - BM25 only emits candidates with strictly positive match scores so unrelated
//!   queries never inject random passages that defeat abstention.

use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

use crate::rag::{IndexedEvidence, RagConfig, RetrievedEvidence};
use crate::types::SourceRevisionRef;

/// Maximum pinned sources that trigger per-source dense fan-out calls.
/// Above this threshold, retrieval falls back to a combined dense query + round-robin.
pub const MAX_PER_SOURCE_DENSE_FANOUT: usize = 12;

/// Okapi BM25 term-frequency saturation constant.
const BM25_K1: f64 = 1.2;
/// Okapi BM25 document-length normalization constant.
const BM25_B: f64 = 0.75;
/// Exact quoted-phrase match bonus added to BM25 score.
const QUOTED_PHRASE_BOOST: f64 = 3.0;

/// Adaptive retrieval strategy chosen for a grounded user question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RetrievalStrategy {
    /// Standard factual lookup combining dense vectors, BM25 via RRF, and neighbor context.
    FocusedHybrid,
    /// Exact identifiers, codes, numbers, or quoted phrases boosting lexical RRF weight.
    ExactLexical,
    /// Multi-document comparison allocating dense + lexical coverage across every source.
    Comparison,
    /// Whole-document summary, overview, outline, or exhaustive listing combining
    /// stratified ordinal sampling with top hybrid hits.
    BroadCoverage,
}

/// Deterministic retrieval execution plan computed before querying storage.
#[derive(Debug, Clone, PartialEq)]
pub struct RetrievalPlan {
    pub strategy: RetrievalStrategy,
    pub dense_limit: u32,
    pub target_passages: usize,
    /// Slots reserved for stratified ordinal sampling during `BroadCoverage` runs.
    pub coverage_slots: usize,
    pub dense_weight: f32,
    pub lexical_weight: f32,
    pub neighbor_window: u32,
    pub max_neighbor_seeds: usize,
    pub per_source_dense: bool,
    pub order_by_ordinal: bool,
}

/// Classify a question deterministically into an adaptive retrieval strategy.
#[must_use]
pub fn classify_query_strategy(
    question: &str,
    source_count: usize,
    adaptive_enabled: bool,
) -> RetrievalStrategy {
    if !adaptive_enabled {
        return RetrievalStrategy::FocusedHybrid;
    }

    let trimmed = question.trim();
    let lower = trimmed.to_ascii_lowercase();

    if is_broad_coverage_query(&lower) {
        return RetrievalStrategy::BroadCoverage;
    }

    if source_count >= 2 && is_comparison_query(&lower) {
        return RetrievalStrategy::Comparison;
    }

    if is_exact_lexical_query(trimmed, &lower) {
        return RetrievalStrategy::ExactLexical;
    }

    if source_count >= 2 {
        return RetrievalStrategy::Comparison;
    }

    RetrievalStrategy::FocusedHybrid
}

/// Build the concrete retrieval plan for `question` and `pinned_sources`.
#[must_use]
pub fn plan_retrieval(
    question: &str,
    pinned_sources: &[SourceRevisionRef],
    config: &RagConfig,
) -> RetrievalPlan {
    let source_count = pinned_sources.len();
    let strategy = classify_query_strategy(question, source_count, config.adaptive_enabled);
    let base_candidates = config.max_candidates.clamp(1, 100);
    let base_passages = config.max_passages.max(1);
    let per_source_dense = (2..=MAX_PER_SOURCE_DENSE_FANOUT).contains(&source_count);

    match strategy {
        RetrievalStrategy::BroadCoverage => {
            let target_passages = config.broad_max_passages.max(1);
            // Reserve ~2/3 for stratified start-to-end coverage and ~1/3 for topical hybrid hits;
            // unused hybrid slots automatically backfill from stratified coverage.
            let coverage_slots = (target_passages.saturating_mul(2)).div_ceil(3).max(1);
            RetrievalPlan {
                strategy,
                dense_limit: base_candidates,
                target_passages,
                coverage_slots,
                dense_weight: 0.9,
                lexical_weight: 0.8,
                neighbor_window: 0,
                max_neighbor_seeds: 0,
                per_source_dense,
                order_by_ordinal: true,
            }
        }
        RetrievalStrategy::Comparison => RetrievalPlan {
            strategy,
            dense_limit: base_candidates.clamp(30, 100),
            target_passages: base_passages.max(source_count.min(16)),
            coverage_slots: 0,
            dense_weight: 1.0,
            lexical_weight: 0.9,
            neighbor_window: config.neighbor_window,
            max_neighbor_seeds: config.max_neighbor_seeds,
            per_source_dense,
            order_by_ordinal: false,
        },
        RetrievalStrategy::ExactLexical => RetrievalPlan {
            strategy,
            dense_limit: base_candidates,
            target_passages: base_passages,
            coverage_slots: 0,
            dense_weight: 0.85,
            lexical_weight: 1.5,
            neighbor_window: config.neighbor_window,
            max_neighbor_seeds: config.max_neighbor_seeds,
            per_source_dense,
            order_by_ordinal: false,
        },
        RetrievalStrategy::FocusedHybrid => RetrievalPlan {
            strategy,
            dense_limit: base_candidates,
            target_passages: base_passages,
            coverage_slots: 0,
            dense_weight: 1.0,
            lexical_weight: 0.85,
            neighbor_window: config.neighbor_window,
            max_neighbor_seeds: config.max_neighbor_seeds,
            per_source_dense,
            order_by_ordinal: false,
        },
    }
}

fn is_broad_coverage_query(lower: &str) -> bool {
    const PHRASES: &[&str] = &[
        "summarize",
        "summarise",
        "summary",
        "overview",
        "tldr",
        "tl;dr",
        "high-level",
        "high level",
        "table of contents",
        "outline",
        "walk me through",
        "walk through",
        "walkthrough",
        "key takeaways",
        "key points",
        "main points",
        "key themes",
        "main themes",
        "major topics",
        "all sections",
        "all chapters",
        "all topics",
        "all requirements",
        "all rules",
        "all clauses",
        "all items",
        "list all",
        "list every",
        "every section",
        "everything in",
        "entire document",
        "whole document",
        "full document",
        "full summary",
        "full review",
        "comprehensive summary",
        "executive summary",
        "what is this document about",
        "what is this pdf about",
        "what is this file about",
        "what is the document about",
        "what is the pdf about",
        "what is the file about",
        "what are these documents about",
        "what does this document cover",
        "what does this pdf cover",
        "what does this file cover",
        "explain the whole",
        "cover everything",
        "everything this",
        "all details",
        "full overview",
        "entire file",
        "whole file",
        "whole pdf",
        "entire pdf",
        "full pdf",
        "all pages",
        "every page",
        "every chapter",
        "every requirement",
        "every clause",
        "briefing on",
        "gist of",
    ];
    PHRASES.iter().any(|p| contains_phrase_boundary(lower, p))
}

fn is_comparison_query(lower: &str) -> bool {
    const PHRASES: &[&str] = &[
        "compare",
        "comparison",
        "difference",
        "differences",
        "versus",
        "vs.",
        "contrast",
        "consistent with",
        "conflict",
        "conflicts",
        "contradict",
        "contradicts",
        "both documents",
        "each document",
        "all documents",
        "across documents",
        "across sources",
        "across the",
    ];
    PHRASES.iter().any(|p| contains_phrase_boundary(lower, p))
        || contains_phrase_boundary(lower, "vs")
}

fn is_exact_lexical_query(original: &str, lower: &str) -> bool {
    if !extract_quoted_phrases(original).is_empty() {
        return true;
    }

    const EXACT_PHRASES: &[&str] = &[
        "exact",
        "verbatim",
        "word for word",
        "error code",
        "status code",
        "promo code",
        "discount code",
        "access code",
        "reference code",
        "postal code",
        "zip code",
        "country code",
        "area code",
        "policy number",
        "invoice number",
        "ticket number",
        "reference number",
        "part number",
        "section",
        "clause",
        "article",
        "sku",
        "identifier",
        "id",
    ];
    if EXACT_PHRASES
        .iter()
        .any(|p| contains_phrase_boundary(lower, p))
    {
        return true;
    }

    // Look for identifier-like tokens, codes, currencies, or numbers.
    original.split_whitespace().any(|raw| {
        let trimmed = raw.trim_matches(|c: char| {
            !c.is_alphanumeric()
                && c != '_'
                && c != '-'
                && c != '/'
                && c != '.'
                && c != '$'
                && c != '€'
                && c != '£'
                && c != '₹'
                && c != '%'
        });
        if trimmed.is_empty() {
            return false;
        }
        let has_digit = trimmed.chars().any(|c| c.is_ascii_digit());
        let has_alpha = trimmed.chars().any(char::is_alphabetic);
        let has_id_sep = trimmed.contains('_')
            || ((trimmed.contains('/') || trimmed.contains('-')) && has_alpha && has_digit);
        let has_currency = trimmed.starts_with(['$', '€', '£', '₹']) && has_digit;
        let has_percent = trimmed.ends_with('%') && has_digit;
        let is_code_number = trimmed.chars().filter(char::is_ascii_digit).count() >= 3;
        (has_alpha && has_digit) || has_id_sep || has_currency || has_percent || is_code_number
    })
}

fn contains_phrase_boundary(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(needle) {
        let idx = start + rel;
        let end = idx + needle.len();
        let before_ok = haystack[..idx]
            .chars()
            .next_back()
            .is_none_or(|c| !c.is_alphanumeric());
        let after_ok = haystack[end..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_alphanumeric());
        if before_ok && after_ok {
            return true;
        }
        start = idx + haystack[idx..].chars().next().map_or(1, char::len_utf8);
        if start >= haystack.len() {
            break;
        }
    }
    false
}

/// Extract double-quoted phrases of at least 2 characters for exact-match boosting.
#[must_use]
pub fn extract_quoted_phrases(query: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut in_quote = false;
    let mut current = String::new();

    for ch in query.chars() {
        if ch == '"' || ch == '“' || ch == '”' {
            if in_quote {
                let normalized = normalize_whitespace_lower(&current);
                if normalized.chars().count() >= 2 {
                    out.push(normalized);
                }
                current.clear();
                in_quote = false;
            } else {
                in_quote = true;
            }
        } else if in_quote {
            current.push(ch);
        }
    }

    out
}

fn normalize_whitespace_lower(text: &str) -> String {
    text.split_whitespace()
        .map(str::to_lowercase)
        .collect::<Vec<_>>()
        .join(" ")
}

/// Tokenize text for lexical BM25 retrieval.
///
/// Preserves numbers, negation terms, currency values, short acronyms, and joined
/// identifier tokens (e.g. `inv-2026-04`, `max_candidates`) alongside their sub-tokens.
/// Returns an empty vector for stopword-only input so unrelated queries never bypass abstention.
#[must_use]
pub fn tokenize_lexical(text: &str) -> Vec<String> {
    extract_raw_tokens(text)
        .into_iter()
        .filter(|tok| !is_stopword(tok))
        .collect()
}

fn is_thousands_comma(chars: &[char], idx: usize) -> bool {
    if idx == 0 || chars[idx] != ',' || !chars[idx - 1].is_ascii_digit() {
        return false;
    }
    let after = &chars[idx + 1..];
    after.len() >= 3
        && after[0].is_ascii_digit()
        && after[1].is_ascii_digit()
        && after[2].is_ascii_digit()
        && !after.get(3).is_some_and(char::is_ascii_digit)
}

fn extract_raw_tokens(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut current = String::new();

    let flush = |buf: &mut String, out: &mut Vec<String>| {
        let trimmed = buf.trim_matches(|c: char| !c.is_alphanumeric());
        if !trimmed.is_empty() {
            let lower = trimmed.to_lowercase();
            let has_sep = lower.contains(['_', '-', '/', '.']);
            if has_sep {
                out.push(lower.clone());
                for part in lower.split(|c: char| !c.is_alphanumeric()) {
                    if !part.is_empty() {
                        out.push(part.to_owned());
                    }
                }
            } else {
                out.push(lower);
            }
        }
        buf.clear();
    };

    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        if ch.is_alphanumeric() || matches!(ch, '_' | '-' | '/' | '.') {
            current.push(ch);
            i += 1;
        } else if is_thousands_comma(&chars, i) {
            // Collapse thousands-separator commas (e.g. "$5,000" -> "5000") without merging lists.
            i += 1;
        } else if matches!(ch, '\'' | '’')
            && !current.is_empty()
            && chars
                .get(i + 1)
                .is_some_and(|c| c.is_ascii_alphabetic() && c.is_ascii_lowercase())
            && !chars.get(i + 2).is_some_and(|c| c.is_alphanumeric())
        {
            // Drop single-letter contraction suffixes such as "'s" or "'t".
            flush(&mut current, &mut tokens);
            i += 2;
        } else {
            flush(&mut current, &mut tokens);
            i += 1;
        }
    }
    flush(&mut current, &mut tokens);
    tokens
}

fn is_stopword(token: &str) -> bool {
    matches!(
        token,
        "a" | "an"
            | "the"
            | "is"
            | "are"
            | "am"
            | "was"
            | "were"
            | "be"
            | "been"
            | "being"
            | "of"
            | "to"
            | "in"
            | "on"
            | "for"
            | "with"
            | "and"
            | "or"
            | "by"
            | "at"
            | "from"
            | "this"
            | "that"
            | "these"
            | "those"
            | "it"
            | "its"
            | "as"
            | "into"
            | "about"
            | "what"
            | "how"
            | "why"
            | "when"
            | "where"
            | "who"
            | "which"
            | "do"
            | "does"
            | "did"
            | "have"
            | "has"
            | "had"
            | "can"
            | "could"
            | "would"
            | "should"
            | "will"
            | "shall"
            | "may"
            | "might"
            | "i"
            | "we"
            | "you"
            | "me"
            | "my"
            | "our"
            | "your"
            | "they"
            | "their"
            | "them"
            | "please"
            | "tell"
            | "give"
            | "show"
    )
}

/// Execute Okapi BM25 (with non-negative Lucene IDF) over authorized `corpus` chunks.
///
/// Only chunks with strictly positive score are returned, so unrelated queries
/// never inject arbitrary chunks into RRF fusion.
#[must_use]
pub fn bm25_search(query: &str, corpus: &[IndexedEvidence], limit: usize) -> Vec<IndexedEvidence> {
    if limit == 0 || corpus.is_empty() {
        return Vec::new();
    }

    let query_terms: BTreeSet<String> = tokenize_lexical(query).into_iter().collect();
    let quoted_phrases = extract_quoted_phrases(query);
    if query_terms.is_empty() && quoted_phrases.is_empty() {
        return Vec::new();
    }

    // Deduplicate corpus by canonical chunk identity before computing IDF/avgdl.
    let deduped = dedup_by_chunk_identity(corpus);
    let doc_count = deduped.len();
    if doc_count == 0 {
        return Vec::new();
    }

    let mut term_freqs: Vec<HashMap<String, usize>> = Vec::with_capacity(doc_count);
    let mut doc_lens: Vec<usize> = Vec::with_capacity(doc_count);
    let mut doc_freq: HashMap<String, usize> = HashMap::new();
    let mut total_len = 0usize;

    for item in &deduped {
        let tokens = tokenize_lexical(&item.evidence.content_text);
        doc_lens.push(tokens.len());
        total_len = total_len.saturating_add(tokens.len());
        let mut tf: HashMap<String, usize> = HashMap::new();
        for tok in tokens {
            *tf.entry(tok).or_insert(0) += 1;
        }
        for term in &query_terms {
            if tf.contains_key(term) {
                *doc_freq.entry(term.clone()).or_insert(0) += 1;
            }
        }
        term_freqs.push(tf);
    }

    let n = doc_count as f64;
    let avgdl = if total_len == 0 {
        1.0
    } else {
        (total_len as f64) / n
    };

    let mut scored: Vec<(f64, IndexedEvidence)> = Vec::new();
    for (idx, item) in deduped.into_iter().enumerate() {
        let dl = doc_lens[idx] as f64;
        let tf_map = &term_freqs[idx];
        let mut score = 0.0_f64;

        for term in &query_terms {
            let Some(&tf_raw) = tf_map.get(term) else {
                continue;
            };
            let df = doc_freq.get(term).copied().unwrap_or(0) as f64;
            // Lucene-style non-negative BM25 IDF keeps common terms > 0 on tiny corpora.
            let idf = (1.0 + (n - df + 0.5) / (df + 0.5)).ln();
            let tf = tf_raw as f64;
            let denom = tf + BM25_K1 * (1.0 - BM25_B + BM25_B * (dl / avgdl));
            if denom > 0.0 {
                score += idf * (tf * (BM25_K1 + 1.0)) / denom;
            }
        }

        if !quoted_phrases.is_empty() {
            let norm_text = normalize_whitespace_lower(&item.evidence.content_text);
            for phrase in &quoted_phrases {
                if norm_text.contains(phrase) {
                    score += QUOTED_PHRASE_BOOST;
                }
            }
        }

        if score > 0.0 && score.is_finite() {
            let mut ranked = item;
            ranked.evidence.score = score as f32;
            scored.push((score, ranked));
        }
    }

    scored.sort_by(|(sa, a), (sb, b)| {
        sb.total_cmp(sa)
            .then_with(|| a.evidence.source_id.cmp(&b.evidence.source_id))
            .then_with(|| compare_optional_ordinal(a.ordinal, b.ordinal))
            .then_with(|| a.evidence.chunk_id.cmp(&b.evidence.chunk_id))
    });

    let mut seen_content = BTreeSet::new();
    let mut out = Vec::with_capacity(limit.min(scored.len()));
    for (_, item) in scored {
        if out.len() >= limit {
            break;
        }
        if seen_content.insert(content_dedup_key(&item.evidence)) {
            out.push(item);
        }
    }
    out
}

/// Fuse multiple ranked candidate lists via rank-only Reciprocal Rank Fusion (RRF).
///
/// Each element of `rank_lists` is `(weight, ordered_candidates_best_first)`.
/// Never mixes raw scores across unrelated retrieval models.
#[must_use]
pub fn reciprocal_rank_fusion(
    rank_lists: &[(f32, Vec<IndexedEvidence>)],
    rrf_k: f32,
) -> Vec<IndexedEvidence> {
    let k = if rrf_k.is_finite() && rrf_k > 0.0 {
        f64::from(rrf_k)
    } else {
        60.0
    };

    struct Entry {
        rrf_score: f64,
        item: IndexedEvidence,
    }

    let mut fused: HashMap<(String, String, String), Entry> = HashMap::new();

    for (weight, list) in rank_lists {
        if !weight.is_finite() || *weight <= 0.0 {
            continue;
        }
        let w = f64::from(*weight);
        let mut seen_in_list: BTreeSet<(String, String, String)> = BTreeSet::new();
        let mut rank = 0usize;

        for candidate in list {
            let key = chunk_identity(&candidate.evidence);
            if !seen_in_list.insert(key.clone()) {
                continue;
            }
            rank += 1;
            let contribution = w / (k + (rank as f64));
            fused
                .entry(key)
                .and_modify(|e| {
                    e.rrf_score += contribution;
                    if e.ordinal_missing() && candidate.ordinal.is_some() {
                        e.item.ordinal = candidate.ordinal;
                    }
                })
                .or_insert_with(|| Entry {
                    rrf_score: contribution,
                    item: candidate.clone(),
                });
        }
    }

    impl Entry {
        fn ordinal_missing(&self) -> bool {
            self.item.ordinal.is_none()
        }
    }

    let mut out: Vec<(f64, IndexedEvidence)> = fused
        .into_values()
        .map(|mut e| {
            e.item.evidence.score = e.rrf_score as f32;
            (e.rrf_score, e.item)
        })
        .collect();

    out.sort_by(|(sa, a), (sb, b)| {
        sb.total_cmp(sa)
            .then_with(|| a.evidence.source_id.cmp(&b.evidence.source_id))
            .then_with(|| compare_optional_ordinal(a.ordinal, b.ordinal))
            .then_with(|| a.evidence.chunk_id.cmp(&b.evidence.chunk_id))
    });

    out.into_iter().map(|(_, item)| item).collect()
}

/// Deterministically sample up to `max_samples` chunks evenly spanning each source's
/// ordinal range (guaranteeing start, middle, and end coverage across all pinned sources).
#[must_use]
pub fn stratified_sample_chunks(
    corpus: &[IndexedEvidence],
    max_samples: usize,
) -> Vec<IndexedEvidence> {
    if max_samples == 0 || corpus.is_empty() {
        return Vec::new();
    }

    let mut by_source: BTreeMap<String, Vec<IndexedEvidence>> = BTreeMap::new();
    for item in dedup_by_chunk_identity(corpus) {
        by_source
            .entry(item.evidence.source_id.clone())
            .or_default()
            .push(item);
    }

    // Sort each source in natural reading order and dedup identical content keeping earliest ordinal.
    let mut cleaned: Vec<(String, Vec<IndexedEvidence>)> = Vec::with_capacity(by_source.len());
    for (source_id, mut items) in by_source {
        items.sort_by(|a, b| {
            compare_optional_ordinal(a.ordinal, b.ordinal)
                .then_with(|| a.evidence.chunk_id.cmp(&b.evidence.chunk_id))
        });
        let mut seen_hashes = BTreeSet::new();
        items.retain(|it| seen_hashes.insert(content_dedup_key(&it.evidence)));
        if !items.is_empty() {
            cleaned.push((source_id, items));
        }
    }

    if cleaned.is_empty() {
        return Vec::new();
    }

    // Allocate slots fairly: ensure small sources release unused slots to larger sources.
    let mut allocations = vec![0usize; cleaned.len()];
    let mut remaining = max_samples;
    loop {
        let eligible: Vec<usize> = cleaned
            .iter()
            .enumerate()
            .filter_map(|(idx, (_, items))| (allocations[idx] < items.len()).then_some(idx))
            .collect();
        if eligible.is_empty() || remaining == 0 {
            break;
        }
        let share = (remaining / eligible.len()).max(1);
        let mut progressed = false;
        for idx in eligible {
            if remaining == 0 {
                break;
            }
            let cap = cleaned[idx].1.len() - allocations[idx];
            let add = share.min(cap).min(remaining);
            allocations[idx] += add;
            remaining -= add;
            if add > 0 {
                progressed = true;
            }
        }
        if !progressed {
            break;
        }
    }

    let mut buckets: Vec<Vec<IndexedEvidence>> = Vec::with_capacity(cleaned.len());
    for ((_, items), alloc) in cleaned.into_iter().zip(allocations) {
        let mut bucket = Vec::with_capacity(alloc);
        for idx in evenly_spaced_indices(items.len(), alloc) {
            let mut chosen = items[idx].clone();
            chosen.evidence.score = 1.0;
            bucket.push(chosen);
        }
        buckets.push(bucket);
    }

    // Interleave round-robin across sources so any prefix (`..coverage_slots`)
    // preserves multi-source balance. Callers sort by `(source_id, ordinal)` for display.
    let mut sampled = Vec::new();
    let mut round = 0usize;
    loop {
        let mut added = false;
        for bucket in &buckets {
            if let Some(item) = bucket.get(round) {
                sampled.push(item.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
        round += 1;
    }

    sampled
}

/// Compute `k` strictly increasing indices spanning `[0, len - 1]` inclusive when `len > k`.
fn evenly_spaced_indices(len: usize, k: usize) -> Vec<usize> {
    if k == 0 || len == 0 {
        return Vec::new();
    }
    if k >= len {
        return (0..len).collect();
    }
    if k == 1 {
        return vec![0];
    }

    let mut out = Vec::with_capacity(k);
    let max_idx = (len - 1) as u128;
    let denom = (k - 1) as u128;
    for i in 0..k {
        let idx = ((i as u128) * max_idx + denom / 2) / denom;
        out.push(idx as usize);
    }
    out
}

/// Reorder each source's stratified picks endpoint-first (`[first, last, middle, 1/4, 3/4, ...]`)
/// and interleave round-robin across sources so token-budget truncation never drops the end
/// of a document.
fn prioritize_coverage_endpoints(items: Vec<IndexedEvidence>) -> Vec<IndexedEvidence> {
    let mut source_order: Vec<String> = Vec::new();
    let mut by_source: BTreeMap<String, Vec<IndexedEvidence>> = BTreeMap::new();
    for item in items {
        let sid = &item.evidence.source_id;
        if !by_source.contains_key(sid) {
            source_order.push(sid.clone());
        }
        by_source.entry(sid.clone()).or_default().push(item);
    }

    let mut buckets: Vec<Vec<IndexedEvidence>> = Vec::with_capacity(source_order.len());
    for sid in source_order {
        if let Some(bucket) = by_source.remove(&sid) {
            let ordered: Vec<IndexedEvidence> = bisection_indices(bucket.len())
                .into_iter()
                .map(|idx| bucket[idx].clone())
                .collect();
            buckets.push(ordered);
        }
    }

    let mut out = Vec::new();
    let mut round = 0usize;
    loop {
        let mut added = false;
        for bucket in &buckets {
            if let Some(item) = bucket.get(round) {
                out.push(item.clone());
                added = true;
            }
        }
        if !added {
            break;
        }
        round += 1;
    }
    out
}

fn bisection_indices(len: usize) -> Vec<usize> {
    if len == 0 {
        return Vec::new();
    }
    if len == 1 {
        return vec![0];
    }
    let mut out = Vec::with_capacity(len);
    out.push(0);
    out.push(len - 1);
    let mut queue = VecDeque::new();
    queue.push_back((0usize, len - 1));
    while let Some((lo, hi)) = queue.pop_front() {
        if lo + 1 < hi {
            let mid = lo + (hi - lo) / 2;
            out.push(mid);
            queue.push_back((lo, mid));
            queue.push_back((mid, hi));
        }
    }
    out
}

/// Combine stratified document coverage picks with top hybrid picks for `BroadCoverage`.
///
/// `primary_stratified` should be sampled at size `coverage_slots` so its picks span each
/// document from start to end even before hybrid hits are added. Endpoint-first ordering
/// ensures token-budget truncation retains start, middle, and end chunks.
/// `backfill_stratified` (sampled at `target_passages`) fills any slots left unused by
/// duplicate or sparse hybrid hits.
#[must_use]
pub fn select_coverage_and_hybrid(
    primary_stratified: Vec<IndexedEvidence>,
    backfill_stratified: Vec<IndexedEvidence>,
    hybrid: Vec<IndexedEvidence>,
    target_passages: usize,
) -> Vec<IndexedEvidence> {
    if target_passages == 0 {
        return Vec::new();
    }

    let mut selected = Vec::new();
    let mut seen_hashes = BTreeSet::new();

    for item in prioritize_coverage_endpoints(primary_stratified) {
        if selected.len() >= target_passages {
            break;
        }
        if seen_hashes.insert(content_dedup_key(&item.evidence)) {
            selected.push(item);
        }
    }

    for item in hybrid {
        if selected.len() >= target_passages {
            break;
        }
        if seen_hashes.insert(content_dedup_key(&item.evidence)) {
            selected.push(item);
        }
    }

    for item in prioritize_coverage_endpoints(backfill_stratified) {
        if selected.len() >= target_passages {
            break;
        }
        if seen_hashes.insert(content_dedup_key(&item.evidence)) {
            selected.push(item);
        }
    }

    selected
}

/// Select up to `max_seeds` primary seed hits balanced round-robin across sources,
/// prioritizing the highest-scoring sources first.
#[must_use]
pub fn select_seed_hits(ranked: &[IndexedEvidence], max_seeds: usize) -> Vec<IndexedEvidence> {
    if max_seeds == 0 || ranked.is_empty() {
        return Vec::new();
    }

    let mut by_source: BTreeMap<String, Vec<IndexedEvidence>> = BTreeMap::new();
    for item in ranked {
        by_source
            .entry(item.evidence.source_id.clone())
            .or_default()
            .push(item.clone());
    }

    let mut ranked_buckets: Vec<(String, Vec<IndexedEvidence>)> = by_source.into_iter().collect();
    ranked_buckets.sort_by(|(sa, a), (sb, b)| {
        let score_a = a.first().map_or(f32::NEG_INFINITY, |x| x.evidence.score);
        let score_b = b.first().map_or(f32::NEG_INFINITY, |x| x.evidence.score);
        score_b.total_cmp(&score_a).then_with(|| sa.cmp(sb))
    });

    let mut seeds = Vec::with_capacity(max_seeds.min(ranked.len()));
    let mut round = 0usize;
    while seeds.len() < max_seeds {
        let mut added = false;
        for (_, bucket) in &ranked_buckets {
            if let Some(hit) = bucket.get(round) {
                seeds.push(hit.clone());
                added = true;
                if seeds.len() >= max_seeds {
                    break;
                }
            }
        }
        if !added {
            break;
        }
        round += 1;
    }

    seeds
}

/// Compute missing adjacent `(revision_id -> sorted ordinals)` not yet present in memory.
#[must_use]
pub fn compute_missing_neighbors(
    seeds: &[IndexedEvidence],
    known_ordinals: &BTreeMap<String, BTreeSet<u32>>,
    window: u32,
) -> BTreeMap<String, Vec<u32>> {
    if window == 0 || seeds.is_empty() {
        return BTreeMap::new();
    }

    let mut missing: BTreeMap<String, BTreeSet<u32>> = BTreeMap::new();
    for seed in seeds {
        let Some(ord) = seed.ordinal else {
            continue;
        };
        let rev_id = &seed.evidence.revision_id;
        let known = known_ordinals.get(rev_id);
        for neighbor_ord in adjacent_ordinals(ord, window) {
            if known.is_none_or(|set| !set.contains(&neighbor_ord)) {
                missing
                    .entry(rev_id.clone())
                    .or_default()
                    .insert(neighbor_ord);
            }
        }
    }

    missing
        .into_iter()
        .map(|(rev, set)| (rev, set.into_iter().collect()))
        .collect()
}

/// Gather adjacent neighbor chunks already available in `corpus` without extra network calls,
/// ordered by distance then seed priority so top seeds' immediate context survives budget caps.
#[must_use]
pub fn collect_local_neighbors(
    seeds: &[IndexedEvidence],
    corpus: &[IndexedEvidence],
    window: u32,
) -> Vec<IndexedEvidence> {
    order_neighbors_by_seed_priority(seeds, corpus, &[], &BTreeSet::new(), window)
}

/// Resolve and order adjacent neighbor chunks from local `corpus` (preferred) and fetched
/// `remote` results by `(distance, seed priority)` (`ord - dist` before `ord + dist`),
/// excluding any chunk identity already present in `excluded_primary`.
#[must_use]
pub fn order_neighbors_by_seed_priority(
    seeds: &[IndexedEvidence],
    corpus: &[IndexedEvidence],
    remote: &[IndexedEvidence],
    excluded_primary: &BTreeSet<(String, String, String)>,
    window: u32,
) -> Vec<IndexedEvidence> {
    if window == 0 || seeds.is_empty() || (corpus.is_empty() && remote.is_empty()) {
        return Vec::new();
    }

    let mut local_map: HashMap<(&str, u32), &IndexedEvidence> = HashMap::new();
    for item in corpus {
        if let Some(ord) = item.ordinal {
            local_map
                .entry((item.evidence.revision_id.as_str(), ord))
                .or_insert(item);
        }
    }

    let mut remote_map: HashMap<(&str, u32), &IndexedEvidence> = HashMap::new();
    for item in remote {
        if let Some(ord) = item.ordinal {
            remote_map
                .entry((item.evidence.revision_id.as_str(), ord))
                .or_insert(item);
        }
    }

    let mut out = Vec::new();
    let mut seen_ids = BTreeSet::new();
    for dist in 1..=window {
        for seed in seeds {
            let Some(ord) = seed.ordinal else {
                continue;
            };
            let rev_id = seed.evidence.revision_id.as_str();
            let candidates = [ord.checked_sub(dist), ord.checked_add(dist)];
            for neighbor_ord in candidates.into_iter().flatten() {
                if let Some(found) = local_map
                    .get(&(rev_id, neighbor_ord))
                    .or_else(|| remote_map.get(&(rev_id, neighbor_ord)))
                {
                    let key = chunk_identity(&found.evidence);
                    if !excluded_primary.contains(&key) && seen_ids.insert(key) {
                        out.push((*found).clone());
                    }
                }
            }
        }
    }
    out
}

/// Count unique content chunks represented in `corpus` (deduped by source + content hash).
#[must_use]
pub fn count_unique_chunks(corpus: &[IndexedEvidence]) -> usize {
    let mut seen = BTreeSet::new();
    for item in corpus {
        seen.insert((
            item.evidence.source_id.as_str(),
            content_dedup_key(&item.evidence),
        ));
    }
    seen.len()
}

/// Deduplicate indexed evidence by canonical chunk identity `(source_id, revision_id, chunk_id)`.
#[must_use]
pub fn dedup_by_chunk_identity(items: &[IndexedEvidence]) -> Vec<IndexedEvidence> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        if seen.insert(chunk_identity(&item.evidence)) {
            out.push(item.clone());
        }
    }
    out
}

fn adjacent_ordinals(ord: u32, window: u32) -> Vec<u32> {
    let lo = ord.saturating_sub(window);
    let hi = ord.saturating_add(window);
    (lo..=hi).filter(|&candidate| candidate != ord).collect()
}

pub(crate) fn chunk_identity(ev: &RetrievedEvidence) -> (String, String, String) {
    (
        ev.source_id.clone(),
        ev.revision_id.clone(),
        ev.chunk_id.clone(),
    )
}

pub(crate) fn content_dedup_key(ev: &RetrievedEvidence) -> String {
    if ev.normalized_hash.trim().is_empty() {
        ev.content_text.trim().to_owned()
    } else {
        ev.normalized_hash.clone()
    }
}

pub(crate) fn compare_optional_ordinal(a: Option<u32>, b: Option<u32>) -> std::cmp::Ordering {
    match (a, b) {
        (Some(x), Some(y)) => x.cmp(&y),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => std::cmp::Ordering::Equal,
    }
}
