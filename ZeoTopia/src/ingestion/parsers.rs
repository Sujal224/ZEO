//! Bounded parsers for TXT, DOCX, and PDF documents (`Agent.md` §8).
//!
//! Security rules:
//! - CPU-heavy extraction should be run via `tokio::task::spawn_blocking`.
//! - Enforce file size, archive entry count, actual streamed expanded bytes,
//!   XML nesting depth, and PDF page count limits strictly.
//! - Never invent page numbers for reflowable TXT/DOCX documents.

use std::collections::{BTreeMap, HashMap};
use std::io::{Cursor, Read};

use lopdf::content::Content;
use lopdf::{Dictionary, Document, Encoding, Object, ObjectId};
use quick_xml::Reader;
use quick_xml::events::Event;
use serde_json::json;
use zip::ZipArchive;

const MAX_PDF_CONTENT_BYTES: usize = 16 * 1024 * 1024;
const MAX_CMAP_STREAM_BYTES: usize = 4 * 1024 * 1024;
const MAX_CMAP_ENTRIES: usize = 65_536;
const MAX_PDF_FONT_STACK_DEPTH: usize = 64;
const MAX_PDF_PAGE_TEXT_BYTES: usize = 2 * 1024 * 1024;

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
    archive
        .validate_header_consistency()
        .map_err(|_| IngestionError::MalformedDocument {
            reason: "DOCX ZIP archive headers are inconsistent".to_owned(),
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
        let name = entry
            .name()
            .map_err(|_| IngestionError::MalformedDocument {
                reason: "DOCX archive entry name is not valid UTF-8".to_owned(),
            })?
            .into_owned();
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
                    "w:t" => in_text = true,
                    "w:tbl" => {
                        in_table = true;
                        table_idx = table_idx.saturating_add(1);
                        row_idx = 0;
                    }
                    "w:tr" if in_table => {
                        row_idx = row_idx.saturating_add(1);
                        current_row_cells.clear();
                    }
                    "w:p" => current_paragraph.clear(),
                    _ => {}
                }
            }
            Ok(Event::Empty(ref e)) => match e.name().as_ref() {
                "w:tab" => current_paragraph.push('\t'),
                "w:br" => current_paragraph.push('\n'),
                _ => {}
            },
            Ok(Event::Text(e)) if in_text => {
                current_paragraph.push_str(&e.xml10_content());
            }
            Ok(Event::GeneralRef(e)) if in_text => {
                if let Some(ch) =
                    e.resolve_char_ref()
                        .map_err(|_| IngestionError::MalformedDocument {
                            reason: "invalid XML character reference in DOCX".to_owned(),
                        })?
                {
                    current_paragraph.push(ch);
                } else {
                    let entity = e.xml10_content();
                    let decoded = match entity.as_ref() {
                        "amp" => "&",
                        "lt" => "<",
                        "gt" => ">",
                        "quot" => "\"",
                        "apos" => "'",
                        _ => {
                            return Err(IngestionError::MalformedDocument {
                                reason: "unsupported XML entity reference in DOCX".to_owned(),
                            });
                        }
                    };
                    current_paragraph.push_str(decoded);
                }
            }
            Ok(Event::End(ref e)) => {
                depth = depth.saturating_sub(1);
                match e.name().as_ref() {
                    "w:t" => in_text = false,
                    "w:p" => {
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
                    "w:tr" if in_table => {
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
                    "w:tbl" => in_table = false,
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
        let extracted = match doc.extract_text(&[page_num]) {
            Ok(raw) if raw.chars().any(char::is_alphanumeric) => Ok(raw),
            Ok(_) => {
                // Fall back to direct per-font decoding (handles 1-byte ToUnicode CMaps
                // and fonts where lopdf's high-level extractor emitted empty output).
                extract_pdf_page_fallback(&doc, &pages, page_num, &mut warnings)
            }
            Err(err) => {
                let fallback = extract_pdf_page_fallback(&doc, &pages, page_num, &mut warnings);
                if matches!(fallback, Ok(ref s) if s.chars().any(char::is_alphanumeric)) {
                    fallback
                } else {
                    warnings.push(format!("page {page_num} text extraction failed: {err}"));
                    fallback
                }
            }
        };

        match extracted {
            Ok(raw) => {
                let cleaned = raw.replace("\r\n", "\n").replace('\r', "\n");
                let trimmed = cleaned.trim();
                if trimmed.is_empty() || !trimmed.chars().any(char::is_alphanumeric) {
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
            Err(reason) => {
                warnings.push(format!(
                    "page {page_num} fallback extraction failed: {reason}"
                ));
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

/// Bounded fallback PDF page decoder supporting 1-byte and 2-byte `/ToUnicode` CMaps
/// (which `lopdf 0.34` rejects when `codespacerange` is `<00> <7F>` or `<00> <FF>`).
enum FontDecoder<'a> {
    Lopdf(Encoding<'a>),
    ToUnicode(SimpleToUnicodeCMap),
}

impl FontDecoder<'_> {
    fn decode(&self, bytes: &[u8]) -> Option<String> {
        match self {
            Self::Lopdf(enc) => Document::decode_text(enc, bytes).ok(),
            Self::ToUnicode(cmap) => Some(cmap.decode_bytes(bytes)),
        }
    }
}

#[derive(Debug, Default)]
struct SimpleToUnicodeCMap {
    /// Source character code byte width (`1` for `<00> <7F>`/`<FF>`, `2` for `<0000> <FFFF>`).
    code_width: usize,
    mappings: HashMap<u32, String>,
}

impl SimpleToUnicodeCMap {
    fn parse(raw: &[u8]) -> Result<Self, &'static str> {
        if raw.len() > MAX_CMAP_STREAM_BYTES {
            return Err("ToUnicode CMap stream exceeded size limit");
        }
        let tokens = tokenize_cmap(raw);
        let mut code_width = 0usize;
        let mut mappings = HashMap::new();
        let mut i = 0usize;

        while i < tokens.len() {
            match tokens[i].as_str() {
                "begincodespacerange" => {
                    i += 1;
                    while i < tokens.len() && tokens[i] != "endcodespacerange" {
                        if let Some(hex_lo) = tokens[i]
                            .strip_prefix('<')
                            .and_then(|s| s.strip_suffix('>'))
                        {
                            let byte_len = hex_lo.len() / 2;
                            if byte_len == 1 || byte_len == 2 {
                                code_width = code_width.max(byte_len);
                            }
                        }
                        i += 1;
                    }
                }
                "beginbfchar" => {
                    i += 1;
                    while i + 1 < tokens.len() && tokens[i] != "endbfchar" {
                        if mappings.len() >= MAX_CMAP_ENTRIES {
                            return Err("ToUnicode CMap entry limit exceeded");
                        }
                        if let (Some(src), Some(dst)) =
                            (parse_hex_bytes(&tokens[i]), parse_hex_bytes(&tokens[i + 1]))
                        {
                            if code_width == 0 && (src.len() == 1 || src.len() == 2) {
                                code_width = src.len();
                            }
                            if let (Some(code), Some(ch)) =
                                (bytes_to_code(&src), utf16be_to_string(&dst))
                                && !ch.is_empty()
                                && ch != "\u{0000}"
                            {
                                mappings.insert(code, ch);
                            }
                            i += 2;
                        } else {
                            i += 1;
                        }
                    }
                }
                "beginbfrange" => {
                    i += 1;
                    while i + 2 < tokens.len() && tokens[i] != "endbfrange" {
                        let Some(lo_bytes) = parse_hex_bytes(&tokens[i]) else {
                            i += 1;
                            continue;
                        };
                        let Some(hi_bytes) = parse_hex_bytes(&tokens[i + 1]) else {
                            i += 1;
                            continue;
                        };
                        if code_width == 0 && (lo_bytes.len() == 1 || lo_bytes.len() == 2) {
                            code_width = lo_bytes.len();
                        }
                        let (Some(lo), Some(hi)) =
                            (bytes_to_code(&lo_bytes), bytes_to_code(&hi_bytes))
                        else {
                            i += 2;
                            continue;
                        };
                        if hi < lo || (hi - lo) as usize > MAX_CMAP_ENTRIES {
                            return Err("invalid ToUnicode bfrange bounds");
                        }
                        i += 2;
                        if i < tokens.len() && tokens[i] == "[" {
                            i += 1;
                            let mut code = lo;
                            while i < tokens.len() && tokens[i] != "]" {
                                if mappings.len() >= MAX_CMAP_ENTRIES {
                                    return Err("ToUnicode CMap entry limit exceeded");
                                }
                                if code <= hi
                                    && let Some(dst) = parse_hex_bytes(&tokens[i])
                                    && let Some(s) = utf16be_to_string(&dst)
                                    && !s.is_empty()
                                    && s != "\u{0000}"
                                {
                                    mappings.insert(code, s);
                                }
                                code = code.saturating_add(1);
                                i += 1;
                            }
                            if i < tokens.len() && tokens[i] == "]" {
                                i += 1;
                            }
                        } else if i < tokens.len() {
                            if let Some(mut dst) = parse_hex_bytes(&tokens[i]) {
                                let count = hi - lo;
                                for offset in 0..=count {
                                    if mappings.len() >= MAX_CMAP_ENTRIES {
                                        return Err("ToUnicode CMap entry limit exceeded");
                                    }
                                    if let Some(s) = utf16be_to_string(&dst)
                                        && !s.is_empty()
                                        && s != "\u{0000}"
                                    {
                                        mappings.insert(lo + offset, s);
                                    }
                                    if dst.len() >= 2 {
                                        let len = dst.len();
                                        let last = u16::from_be_bytes([dst[len - 2], dst[len - 1]]);
                                        let next = last.wrapping_add(1).to_be_bytes();
                                        dst[len - 2] = next[0];
                                        dst[len - 1] = next[1];
                                    }
                                }
                            }
                            i += 1;
                        }
                    }
                }
                _ => {}
            }
            i += 1;
        }

        if code_width == 0 || mappings.is_empty() {
            return Err("ToUnicode CMap contains no usable mappings");
        }
        Ok(Self {
            code_width,
            mappings,
        })
    }

    fn decode_bytes(&self, bytes: &[u8]) -> String {
        let mut out = String::new();
        if self.code_width == 1 {
            for &b in bytes {
                if let Some(s) = self.mappings.get(&u32::from(b)) {
                    out.push_str(s);
                }
            }
        } else {
            for &[hi, lo] in bytes.as_chunks::<2>().0 {
                let code = u32::from(u16::from_be_bytes([hi, lo]));
                if let Some(s) = self.mappings.get(&code) {
                    out.push_str(s);
                }
            }
        }
        out
    }
}

fn tokenize_cmap(raw: &[u8]) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut i = 0usize;
    while i < raw.len() {
        let b = raw[i];
        if b.is_ascii_whitespace() {
            i += 1;
            continue;
        }
        if b == b'%' {
            while i < raw.len() && raw[i] != b'\n' && raw[i] != b'\r' {
                i += 1;
            }
            continue;
        }
        if b == b'<' {
            let start = i;
            i += 1;
            while i < raw.len() && raw[i] != b'>' {
                i += 1;
            }
            if i < raw.len() {
                i += 1;
            }
            tokens.push(String::from_utf8_lossy(&raw[start..i]).into_owned());
            continue;
        }
        if b == b'[' || b == b']' {
            tokens.push((b as char).to_string());
            i += 1;
            continue;
        }
        let start = i;
        while i < raw.len()
            && !raw[i].is_ascii_whitespace()
            && !matches!(raw[i], b'<' | b'>' | b'[' | b']' | b'%')
        {
            i += 1;
        }
        if i > start {
            tokens.push(String::from_utf8_lossy(&raw[start..i]).into_owned());
        } else {
            i += 1;
        }
    }
    tokens
}

fn parse_hex_bytes(token: &str) -> Option<Vec<u8>> {
    let inner = token.strip_prefix('<')?.strip_suffix('>')?;
    let hex_chars: Vec<u8> = inner.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if hex_chars.is_empty() || !hex_chars.len().is_multiple_of(2) {
        return None;
    }
    let mut out = Vec::with_capacity(hex_chars.len() / 2);
    for &[hi_hex, lo_hex] in hex_chars.as_chunks::<2>().0 {
        let hi = hex_digit(hi_hex)?;
        let lo = hex_digit(lo_hex)?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_digit(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn bytes_to_code(bytes: &[u8]) -> Option<u32> {
    match bytes.len() {
        1 => Some(u32::from(bytes[0])),
        2 => Some(u32::from(u16::from_be_bytes([bytes[0], bytes[1]]))),
        _ => None,
    }
}

fn utf16be_to_string(bytes: &[u8]) -> Option<String> {
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let units: Vec<u16> = bytes
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&[hi, lo]| u16::from_be_bytes([hi, lo]))
        .collect();
    let decoded: String = char::decode_utf16(units).filter_map(Result::ok).collect();
    Some(decoded)
}

fn build_font_decoder<'a>(doc: &'a Document, font: &'a Dictionary) -> Option<FontDecoder<'a>> {
    // Prefer a direct `/ToUnicode` CMap whenever `/Encoding` is missing or lopdf cannot parse it
    // (fixes ReportLab TrueType fonts with 1-byte `<00> <7F>` CMaps).
    if let Ok(enc) = font.get_font_encoding(doc) {
        return Some(FontDecoder::Lopdf(enc));
    }

    if let Ok(stream) = font
        .get_deref(b"ToUnicode", doc)
        .and_then(Object::as_stream)
        && let Ok(plain) = stream.get_plain_content()
        && let Ok(cmap) = SimpleToUnicodeCMap::parse(&plain)
    {
        return Some(FontDecoder::ToUnicode(cmap));
    }

    None
}

fn collect_fallback_text(text: &mut String, decoder: &FontDecoder<'_>, operands: &[Object]) {
    for operand in operands {
        if text.len() >= MAX_PDF_PAGE_TEXT_BYTES {
            return;
        }
        match operand {
            Object::String(bytes, _) => {
                if let Some(decoded) = decoder.decode(bytes) {
                    text.push_str(&decoded);
                }
            }
            Object::Array(items) => {
                collect_fallback_text(text, decoder, items);
            }
            Object::Integer(i) if *i < -100 && !text.ends_with([' ', '\n']) => {
                text.push(' ');
            }
            Object::Real(r) if *r < -100.0 && !text.ends_with([' ', '\n']) => {
                text.push(' ');
            }
            _ => {}
        }
    }
}

fn extract_pdf_page_fallback(
    doc: &Document,
    pages: &BTreeMap<u32, ObjectId>,
    page_num: u32,
    warnings: &mut Vec<String>,
) -> Result<String, &'static str> {
    let page_id = *pages.get(&page_num).ok_or("page not found")?;
    let fonts = doc
        .get_page_fonts(page_id)
        .map_err(|_| "failed to read page fonts")?;
    let mut decoders: HashMap<Vec<u8>, FontDecoder<'_>> = HashMap::new();
    let mut missing_fonts = 0usize;

    for (name, font_dict) in fonts {
        match build_font_decoder(doc, font_dict) {
            Some(decoder) => {
                decoders.insert(name, decoder);
            }
            None => {
                missing_fonts += 1;
            }
        }
    }
    if missing_fonts > 0 {
        warnings.push(format!(
            "page {page_num} has {missing_fonts} font(s) without usable encoding or ToUnicode CMap"
        ));
    }

    let content_data = doc
        .get_page_content(page_id)
        .map_err(|_| "failed to decompress page content")?;
    if content_data.len() > MAX_PDF_CONTENT_BYTES {
        return Err("page content stream exceeded size limit");
    }
    let content = Content::decode(&content_data).map_err(|_| "failed to decode page content")?;

    let mut text = String::new();
    let mut current_font: Option<Vec<u8>> = None;
    let mut font_stack: Vec<Option<Vec<u8>>> = Vec::new();
    let mut last_y: Option<f32> = None;

    for op in &content.operations {
        if text.len() >= MAX_PDF_PAGE_TEXT_BYTES {
            warnings.push(format!("page {page_num} text truncated at safety limit"));
            break;
        }
        match op.operator.as_str() {
            "q" => {
                if font_stack.len() < MAX_PDF_FONT_STACK_DEPTH {
                    font_stack.push(current_font.clone());
                }
            }
            "Q" => {
                if let Some(prev) = font_stack.pop() {
                    current_font = prev;
                }
            }
            "Tf" => {
                if let Some(font_name) = op.operands.first().and_then(|o| o.as_name().ok()) {
                    current_font = Some(font_name.to_vec());
                }
            }
            "Tm" => {
                if let Some(y_val) = op.operands.get(5).and_then(object_to_f32) {
                    if let Some(prev) = last_y
                        && (y_val - prev).abs() > 2.0
                        && !text.is_empty()
                        && !text.ends_with('\n')
                    {
                        text.push('\n');
                    }
                    last_y = Some(y_val);
                }
            }
            "Td" | "TD" => {
                if let Some(ty) = op.operands.get(1).and_then(object_to_f32)
                    && ty.abs() > 2.0
                    && !text.is_empty()
                    && !text.ends_with('\n')
                {
                    text.push('\n');
                }
            }
            "T*" => {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
            }
            "Tj" | "TJ" => {
                if let Some(decoder) = current_font.as_ref().and_then(|name| decoders.get(name)) {
                    collect_fallback_text(&mut text, decoder, &op.operands);
                }
            }
            "'" => {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                if let Some(decoder) = current_font.as_ref().and_then(|name| decoders.get(name)) {
                    collect_fallback_text(&mut text, decoder, &op.operands);
                }
            }
            "\"" => {
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                if let Some(decoder) = current_font.as_ref().and_then(|name| decoders.get(name))
                    && let Some(string_obj) = op.operands.get(2)
                {
                    collect_fallback_text(&mut text, decoder, std::slice::from_ref(string_obj));
                }
            }
            "ET" if !text.is_empty() && !text.ends_with('\n') => {
                text.push('\n');
            }
            _ => {}
        }
    }

    Ok(text)
}

fn object_to_f32(obj: &Object) -> Option<f32> {
    match obj {
        Object::Integer(i) => Some(*i as f32),
        Object::Real(r) => Some(*r),
        _ => None,
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;
    use lopdf::{Stream, dictionary};

    fn build_pdf_with_one_byte_tounicode(text: &str) -> Vec<u8> {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();

        let cmap = b"/CIDInit /ProcSet findresource begin\n\
12 dict begin\n\
begincmap\n\
/CIDSystemInfo << /Registry (Adobe) /Ordering (UCS) /Supplement 0 >> def\n\
/CMapName /Adobe-Identity-UCS def\n\
/CMapType 2 def\n\
1 begincodespacerange\n\
<00> <7F>\n\
endcodespacerange\n\
1 beginbfrange\n\
<20> <7E> <0020>\n\
endbfrange\n\
endcmap\n\
CMapName currentdict /CMap defineresource pop\n\
end\n\
end\n";
        let cmap_id = doc.add_object(Stream::new(dictionary! {}, cmap.to_vec()));
        let font_id = doc.add_object(dictionary! {
            "Type" => "Font",
            "Subtype" => "TrueType",
            "BaseFont" => "AAAAAA+Lato-Regular",
            "Name" => "F2+0",
            "ToUnicode" => cmap_id,
        });
        let content_bytes = format!("BT\n/F2+0 14 Tf\n72 700 Td\n({text}) Tj\nET\n").into_bytes();
        let content_id = doc.add_object(Stream::new(dictionary! {}, content_bytes));
        let resources_id = doc.add_object(dictionary! {
            "Font" => dictionary! {
                "F2+0" => font_id,
            },
        });
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Resources" => resources_id,
            "Contents" => content_id,
        });
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        let mut out = Vec::new();
        doc.save_to(&mut out).expect("save test PDF");
        out
    }

    #[test]
    fn parse_pdf_decodes_one_byte_tounicode_without_encoding() {
        let pdf = build_pdf_with_one_byte_tounicode("Quarterly revenue rose 14 percent.");
        let result =
            parse_pdf(&pdf, &IngestionLimits::default()).expect("extract text via ToUnicode");
        assert_eq!(result.page_or_unit_count, 1);
        assert_eq!(result.segments.len(), 1);
        assert_eq!(
            result.segments[0].text,
            "Quarterly revenue rose 14 percent."
        );
        assert!(result.segments[0].locator_json.contains("\"page\":1"));
    }

    #[test]
    fn parse_pdf_returns_needs_ocr_when_page_has_no_text() {
        let mut doc = Document::with_version("1.4");
        let pages_id = doc.new_object_id();
        let content_id = doc.add_object(Stream::new(dictionary! {}, Vec::new()));
        let page_id = doc.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), 612.into(), 792.into()],
            "Contents" => content_id,
        });
        let pages = dictionary! {
            "Type" => "Pages",
            "Kids" => vec![page_id.into()],
            "Count" => 1,
        };
        doc.objects.insert(pages_id, Object::Dictionary(pages));
        let catalog_id = doc.add_object(dictionary! {
            "Type" => "Catalog",
            "Pages" => pages_id,
        });
        doc.trailer.set("Root", catalog_id);

        let mut out = Vec::new();
        doc.save_to(&mut out).expect("save empty PDF");
        let err =
            parse_pdf(&out, &IngestionLimits::default()).expect_err("empty PDF should require OCR");
        assert!(matches!(err, IngestionError::NeedsOcr));
    }

    #[test]
    #[ignore = "local private blob smoke check; prints lengths only"]
    fn local_titanic_pdf_metadata_only_check() {
        let bytes = std::fs::read("data/blobs/do/doc_48992ad2282e4ded9a38bd00a993b120")
            .or_else(|_| std::fs::read("../data/blobs/do/doc_48992ad2282e4ded9a38bd00a993b120"))
            .expect("local PDF blob present");
        let result = parse_pdf(&bytes, &IngestionLimits::default()).expect("extract local PDF");
        assert_eq!(result.page_or_unit_count, 4);
        assert_eq!(result.segments.len(), 4);
        for seg in &result.segments {
            assert!(seg.text.len() > 20);
            println!("locator={} len={}", seg.locator_json, seg.text.len());
        }
        println!("warnings={:?}", result.warnings);
    }
}
