//! Bounded document extraction and deterministic chunking (`Agent.md` §8).

pub mod chunker;
pub mod parsers;

use thiserror::Error;

/// Default ingestion limits matching `Agent.md` Section 8.
#[derive(Debug, Clone)]
pub struct IngestionLimits {
    pub max_file_bytes: u64,
    pub max_expanded_bytes: u64,
    pub max_archive_entries: usize,
    pub max_pdf_pages: usize,
    pub max_xml_depth: usize,
    pub target_chunk_tokens: usize,
    pub chunk_overlap_tokens: usize,
    pub embed_batch_size: usize,
    pub job_lease_secs: u64,
    pub max_concurrent_jobs: usize,
}

impl Default for IngestionLimits {
    fn default() -> Self {
        Self {
            max_file_bytes: 25 * 1024 * 1024,      // 25 MiB
            max_expanded_bytes: 100 * 1024 * 1024, // 100 MiB
            max_archive_entries: 2_000,
            max_pdf_pages: 300,
            max_xml_depth: 64,
            target_chunk_tokens: 512,
            chunk_overlap_tokens: 64,
            embed_batch_size: 16,
            job_lease_secs: 60,
            max_concurrent_jobs: 2,
        }
    }
}

/// Supported document & spreadsheet formats for Phase 03.4 + 03.5.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IngestionKind {
    Pdf,
    Txt,
    Docx,
    Csv,
    Xlsx,
}

impl IngestionKind {
    /// Parse a stored DB `documents.kind` string into a supported ingestion format.
    pub fn parse(raw: &str) -> Result<Self, IngestionError> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "pdf" => Ok(Self::Pdf),
            "txt" => Ok(Self::Txt),
            "docx" => Ok(Self::Docx),
            "csv" => Ok(Self::Csv),
            "xlsx" => Ok(Self::Xlsx),
            _ => Err(IngestionError::UnsupportedFormat),
        }
    }

    /// Infer and lightly sniff format from filename extension and magic bytes.
    pub fn sniff(filename: &str, bytes: &[u8]) -> Result<Self, IngestionError> {
        let lower = filename.trim().to_ascii_lowercase();
        if lower.ends_with(".pdf") {
            if !bytes.starts_with(b"%PDF-") {
                return Err(IngestionError::MalformedDocument {
                    reason: "PDF magic header missing".to_owned(),
                });
            }
            return Ok(Self::Pdf);
        }
        if lower.ends_with(".docx") {
            if !bytes.starts_with(b"PK\x03\x04") {
                return Err(IngestionError::MalformedDocument {
                    reason: "DOCX ZIP header missing".to_owned(),
                });
            }
            return Ok(Self::Docx);
        }
        if lower.ends_with(".xlsx") {
            if !bytes.starts_with(b"PK\x03\x04") {
                return Err(IngestionError::MalformedDocument {
                    reason: "XLSX ZIP header missing".to_owned(),
                });
            }
            return Ok(Self::Xlsx);
        }
        if lower.ends_with(".csv") {
            return Ok(Self::Csv);
        }
        if lower.ends_with(".txt") {
            return Ok(Self::Txt);
        }
        Err(IngestionError::UnsupportedFormat)
    }

    /// Canonical lowercase DB string matching `documents.kind` CHECK constraint.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pdf => "pdf",
            Self::Txt => "txt",
            Self::Docx => "docx",
            Self::Csv => "csv",
            Self::Xlsx => "xlsx",
        }
    }

    /// Current deterministic parser profile identifier recorded on `revisions.parser_profile`.
    #[must_use]
    pub const fn parser_profile(self) -> &'static str {
        match self {
            Self::Pdf => "pdf-lopdf-v1",
            Self::Txt => "txt-utf8-v1",
            Self::Docx => "docx-xml-v1",
            Self::Csv => "csv-v1",
            Self::Xlsx => "xlsx-calamine-v1",
        }
    }

    /// True when this format imports into isolated SQLite dataset snapshots instead of Qdrant text chunks.
    #[must_use]
    pub const fn is_spreadsheet(self) -> bool {
        matches!(self, Self::Csv | Self::Xlsx)
    }
}

/// Extracted logical segment with stable JSON locator preserved into Qdrant.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExtractedSegment {
    pub text: String,
    pub locator_json: String,
}

/// Output of bounded format extraction.
#[derive(Debug, Clone)]
pub struct ExtractionResult {
    pub segments: Vec<ExtractedSegment>,
    pub page_or_unit_count: i64,
    pub warnings: Vec<String>,
}

/// Typed failures raised during parsing or validation.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum IngestionError {
    #[error("unsupported document format")]
    UnsupportedFormat,

    #[error("document exceeds configured limit: {reason}")]
    LimitExceeded { reason: String },

    #[error("document is malformed or unreadable: {reason}")]
    MalformedDocument { reason: String },

    #[error("document contains no extractable text and needs OCR")]
    NeedsOcr,
}

impl IngestionError {
    /// Safe machine-readable code written to `revisions.error_code` and `jobs.error_code`.
    #[must_use]
    pub const fn error_code(&self) -> &'static str {
        match self {
            Self::UnsupportedFormat => "UNSUPPORTED_FORMAT",
            Self::LimitExceeded { .. } => "LIMIT_EXCEEDED",
            Self::MalformedDocument { .. } => "MALFORMED_DOCUMENT",
            Self::NeedsOcr => "NEEDS_OCR",
        }
    }

    /// Target revision state (`needs_input` for recoverable ambiguity like scan-only PDFs).
    #[must_use]
    pub const fn revision_state(&self) -> &'static str {
        match self {
            Self::NeedsOcr => "needs_input",
            Self::UnsupportedFormat
            | Self::LimitExceeded { .. }
            | Self::MalformedDocument { .. } => "failed",
        }
    }
}
