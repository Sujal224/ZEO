//! Bounded parsers for TXT, DOCX, and PDF documents (`Agent.md` §8).
//!
//! Security rules:
//! - CPU-heavy extraction should be run via `tokio::task::spawn_blocking`.
//! - Enforce file size, archive entry count, actual streamed expanded bytes,
//!   XML nesting depth, and PDF page count limits strictly.
//! - Never invent page numbers for reflowable TXT/DOCX documents.

use std::io::{Cursor, Read};

use lopdf::Document;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde_json::json;
use zip::ZipArchive;

use crate::ingestion::{
    ExtractedSegment, ExtractionResult, IngestionError, IngestionKind, IngestionLimits,
};

/// Dispatch bounded extraction for `kind`.
pub fn parse_document(
    kind: IngestionKind,
    bytes: &[u8],
    limits: &IngestionLimits,
) -> Result<ExtractionResult, IngestionError> {
    if u64::try_from(bytes.len()).unwrap_or(u64::MAX) > limits.max_file_bytes {
        return Err(IngestionError::LimitExceeded {
            reason: "file size limit exceeded".to_owned(),
        });
    }
    if bytes.is_empty() {
        return Err(IngestionError::MalformedDocument {
            reason: "document is empty".to_owned(),
        });
    }
    match kind {
        IngestionKind::Txt => parse_txt(bytes),
        IngestionKind::Docx => parse_docx(bytes, limits),
        IngestionKind::Pdf => parse_pdf(bytes, limits),
        IngestionKind::Csv | IngestionKind::Xlsx => Err(IngestionError::UnsupportedFormat),
    }
}

/// Extract UTF-8 plain text preserving exact 1-based inclusive line locators.
pub fn parse_txt(bytes: &[u8]) -> Result<ExtractionResult, IngestionError> {
    if bytes.contains(&0) {
        return Err(IngestionError::MalformedDocument {
            reason: "binary NUL byte detected in TXT file".to_owned(),
        });
    }
    let raw = std::str::from_utf8(bytes).map_err(|_| IngestionError::MalformedDocument {
        reason: "TXT file is not valid UTF-8".to_owned(),
    })?;
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let lines: Vec<&str> = normalized.split('\n').collect();
    let total_lines = lines.len();

    let mut segments = Vec::new();
    let mut block_lines: Vec<&str> = Vec::new();
    let mut block_start = 1usize;

    for (idx, line) in lines.iter().enumerate() {
        let line_no = idx + 1;
        if line.trim().is_empty() {
            if !block_lines.is_empty() {
                let text = block_lines.join("\n").trim().to_owned();
                if !text.is_empty() {
                    segments.push(ExtractedSegment {
                        text,
                        locator_json: json!({
                            "kind": "txt",
                            "line_start": block_start,
                            "line_end": line_no.saturating_sub(1),
                        })
                        .to_string(),
                    });
                }
                block_lines.clear();
            }
            block_start = line_no + 1;
        } else {
            if block_lines.is_empty() {
                block_start = line_no;
            }
            block_lines.push(line);
        }
    }

    if !block_lines.is_empty() {
        let text = block_lines.join("\n").trim().to_owned();
        if !text.is_empty() {
            segments.push(ExtractedSegment {
                text,
                locator_json: json!({
                    "kind": "txt",
                    "line_start": block_start,
                    "line_end": total_lines,
                })
                .to_string(),
            });
        }
    }

    if segments.is_empty() {
        return Err(IngestionError::MalformedDocument {
            reason: "TXT file contains no readable text".to_owned(),
        });
    }

    Ok(ExtractionResult {
        segments,
        page_or_unit_count: i64::try_from(total_lines).unwrap_or(0),
        warnings: Vec::new(),
    })
}

/// Extract paragraphs and table rows from DOCX with bounded ZIP + XML readers.
pub fn parse_docx(
    bytes: &[u8],
    limits: &IngestionLimits,
) -> Result<ExtractionResult, IngestionError> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|_| IngestionError::MalformedDocument {
            reason: "invalid DOCX ZIP archive".to_owned(),
        })?;

    if archive.len() > limits.max_archive_entries {
        return Err(IngestionError::LimitExceeded {
            reason: "DOCX entry count limit exceeded".to_owned(),
        });
    }

    // Track real decompressed bytes across the entire archive (never trust headers alone).
    let mut total_expanded: u64 = 0;
    let mut document_xml: Option<String> = None;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|_| IngestionError::MalformedDocument {
                reason: "unreadable DOCX archive entry".to_owned(),
            })?;
        let name = entry.name().to_owned();
        if name.contains("..") {
            return Err(IngestionError::MalformedDocument {
                reason: "suspicious DOCX entry path".to_owned(),
            });
        }

        let remaining = limits.max_expanded_bytes.saturating_sub(total_expanded);
        let mut buf = Vec::new();
        let read_count = entry
            .take(remaining.saturating_add(1))
            .read_to_end(&mut buf)
            .map_err(|_| IngestionError::MalformedDocument {
                reason: "failed reading DOCX entry stream".to_owned(),
            })?;
        let read_u64 = u64::try_from(read_count).unwrap_or(u64::MAX);
        total_expanded = total_expanded.saturating_add(read_u64);
        if total_expanded > limits.max_expanded_bytes {
            return Err(IngestionError::LimitExceeded {
                reason: "DOCX expanded archive size limit exceeded".to_owned(),
            });
        }

        if name == "word/document.xml" {
            let xml = String::from_utf8(buf).map_err(|_| IngestionError::MalformedDocument {
                reason: "DOCX document.xml is not valid UTF-8".to_owned(),
            })?;
            document_xml = Some(xml);
        }
    }

    let Some(xml) = document_xml else {
        return Err(IngestionError::MalformedDocument {
            reason: "DOCX is missing word/document.xml".to_owned(),
        });
    };

    extract_docx_xml(&xml, limits.max_xml_depth)
}

fn extract_docx_xml(xml: &str, max_depth: usize) -> Result<ExtractionResult, IngestionError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(false);

    let mut depth: usize = 0;
    let mut in_text = false;
    let mut in_table = false;
    let mut table_idx: usize = 0;
    let mut row_idx: usize = 0;
    let mut paragraph_idx: usize = 0;

    let mut current_paragraph = String::new();
    let mut current_row_cells: Vec<String> = Vec::new();
    let mut segments: Vec<ExtractedSegment> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(ref e)) => {
                depth = depth.saturating_add(1);
                if depth > max_depth {
                    return Err(IngestionError::LimitExceeded {
                        reason: "DOCX XML nesting depth exceeded".to_owned(),
                    });
                }
                match e.name().as_ref() {
                    b"w:t" => in_text = true,
                    b"w:tbl" => {
                        in_table = true;
                        table_idx = table_idx.saturating_add(1);
                        row_idx = 0;
                    }
                    b"w:tr" if in_table => {
                        row_idx = row_idx.saturating_add(1);
                        current_row_cells.clear();
                    }
                    b"w:p" => current_paragraph.clear(),
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                b"w:tab" => current_paragraph.push('\t'),
                b"w:br" => current_paragraph.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) if in_text => {
                let decoded = e
                    .unescape()
                    .map_err(|_| IngestionError::MalformedDocument {
                        reason: "invalid XML character escape in DOCX".to_owned(),
                    })?;
                current_paragraph.push_str(&decoded);
            }
            Ok(Event::End(ref e)) => {
                depth = depth.saturating_sub(1);
                match e.name().as_ref() {
                    b"w:t" => in_text = false,
                    b"w:p" => {
                        let cleaned = current_paragraph.trim();
                        if !cleaned.is_empty() {
                            if in_table {
                                current_row_cells.push(cleaned.to_owned());
                            } else {
                                paragraph_idx = paragraph_idx.saturating_add(1);
                                segments.push(ExtractedSegment {
                                    text: cleaned.to_owned(),
                                    locator_json: json!({
                                        "kind": "docx",
                                        "paragraph": paragraph_idx,
                                    })
                                    .to_string(),
                                });
                            }
                        }
                        current_paragraph.clear();
                    }
                    b"w:tr" if in_table => {
                        if !current_row_cells.is_empty() {
                            segments.push(ExtractedSegment {
                                text: current_row_cells.join(" | "),
                                locator_json: json!({
                                    "kind": "docx",
                                    "table": table_idx,
                                    "row": row_idx,
                                })
                                .to_string(),
                            });
                            current_row_cells.clear();
                        }
                    }
                    b"w:tbl" => in_table = false,
                    _ => {}
                }
            }
            Ok(Event::DocType(_)) => {
                warnings.push("ignored XML DOCTYPE declaration".to_owned());
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(IngestionError::MalformedDocument {
                    reason: "malformed XML in DOCX word/document.xml".to_owned(),
                });
            }
            _ => {}
        }
    }

    if segments.is_empty() {
        return Err(IngestionError::MalformedDocument {
            reason: "DOCX contains no extractable text".to_owned(),
        });
    }

    let unit_count = i64::try_from(segments.len()).unwrap_or(0);
    Ok(ExtractionResult {
        segments,
        page_or_unit_count: unit_count,
        warnings,
    })
}

/// Extract physical page text from PDF preserving exact 1-based page numbers.
pub fn parse_pdf(
    bytes: &[u8],
    limits: &IngestionLimits,
) -> Result<ExtractionResult, IngestionError> {
    let doc = Document::load_mem(bytes).map_err(|_| IngestionError::MalformedDocument {
        reason: "failed to parse PDF structure".to_owned(),
    })?;

    if doc.is_encrypted() {
        return Err(IngestionError::MalformedDocument {
            reason: "encrypted or password-protected PDF is not supported in v1".to_owned(),
        });
    }

    let pages = doc.get_pages();
    if pages.is_empty() {
        return Err(IngestionError::MalformedDocument {
            reason: "PDF has zero pages".to_owned(),
        });
    }
    if pages.len() > limits.max_pdf_pages {
        return Err(IngestionError::LimitExceeded {
            reason: "PDF page count limit exceeded".to_owned(),
        });
    }

    let mut segments = Vec::new();
    let mut warnings = Vec::new();

    for &page_num in pages.keys() {
        match doc.extract_text(&[page_num]) {
            Ok(raw) => {
                let cleaned = raw.replace("\r\n", "\n").replace('\r', "\n");
                let trimmed = cleaned.trim();
                if trimmed.is_empty() {
                    warnings.push(format!("page {page_num} contains no extractable text"));
                } else {
                    segments.push(ExtractedSegment {
                        text: trimmed.to_owned(),
                        locator_json: json!({
                            "kind": "pdf",
                            "page": page_num,
                        })
                        .to_string(),
                    });
                }
            }
            Err(_) => {
                warnings.push(format!("page {page_num} text extraction failed"));
            }
        }
    }

    if segments.is_empty() {
        return Err(IngestionError::NeedsOcr);
    }

    Ok(ExtractionResult {
        segments,
        page_or_unit_count: i64::try_from(pages.len()).unwrap_or(0),
        warnings,
    })
}
