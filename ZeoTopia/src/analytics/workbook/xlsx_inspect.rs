//! Bounded OOXML package inspection for Excel 1900/1904 date systems, hidden sheets,
//! hidden rows/columns, merged cells, macros, and external workbook references.

use std::collections::BTreeMap;
use std::io::{Cursor, Read};

use quick_xml::Reader;
use quick_xml::XmlVersion;
use quick_xml::events::{BytesStart, Event};
use zip::ZipArchive;

use crate::analytics::{AnalyticsError, AnalyticsLimits};

const MAX_INSPECT_XML_BYTES: u64 = 16 * 1024 * 1024;
const MAX_XML_EVENTS_PER_PART: usize = 5_000_000;

/// Metadata extracted safely from `xl/workbook.xml` and visible worksheet XML parts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct XlsxInspection {
    pub is_1904: bool,
    pub hidden_sheet_count: u32,
}

impl XlsxInspection {
    pub(crate) const fn date_system(&self) -> &'static str {
        if self.is_1904 {
            "excel-1904"
        } else {
            "excel-1900"
        }
    }
}

/// Inspect an XLSX archive strictly with bounded decompression and XML event counts.
///
/// Rejects macros (`vbaProject.bin`), external links, DTDs, hidden rows/columns,
/// and merged cells inside visible sheets.
pub(crate) fn inspect_xlsx_package(
    bytes: &[u8],
    limits: &AnalyticsLimits,
) -> Result<XlsxInspection, AnalyticsError> {
    let mut archive =
        ZipArchive::new(Cursor::new(bytes)).map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "failed to open XLSX archive".to_owned(),
        })?;
    archive
        .validate_header_consistency()
        .map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "XLSX archive headers are inconsistent".to_owned(),
        })?;

    for idx in 0..archive.len() {
        let entry = archive
            .by_index(idx)
            .map_err(|_| AnalyticsError::MalformedSpreadsheet {
                reason: "failed reading XLSX archive entry".to_owned(),
            })?;
        let entry_name = entry
            .name()
            .map_err(|_| AnalyticsError::MalformedSpreadsheet {
                reason: "XLSX archive entry name is not valid UTF-8".to_owned(),
            })?;
        let normalized = entry_name.replace('\\', "/").to_ascii_lowercase();
        if normalized == "xl/vbaproject.bin"
            || normalized.ends_with("/vbaproject.bin")
            || normalized.starts_with("xl/externallinks/")
            || normalized.contains("/externallinks/")
        {
            return Err(AnalyticsError::MalformedSpreadsheet {
                reason: "macros and external workbook references are not supported".to_owned(),
            });
        }
    }

    let workbook_xml = read_bounded_zip_entry(&mut archive, "xl/workbook.xml")?;
    let (is_1904, hidden_sheet_count, visible_sheets) = parse_workbook_xml(&workbook_xml)?;

    if visible_sheets.is_empty() {
        return Err(AnalyticsError::MalformedSpreadsheet {
            reason: "XLSX workbook has no visible sheets".to_owned(),
        });
    }
    if visible_sheets.len() > limits.max_worksheets {
        return Err(AnalyticsError::LimitExceeded {
            reason: "XLSX worksheet count limit exceeded".to_owned(),
        });
    }

    let rels_map =
        match read_bounded_zip_entry_optional(&mut archive, "xl/_rels/workbook.xml.rels")? {
            Some(rels_xml) => parse_workbook_rels(&rels_xml)?,
            None => BTreeMap::new(),
        };

    let max_events = limits
        .max_cells_per_workbook
        .saturating_mul(8)
        .clamp(100_000, MAX_XML_EVENTS_PER_PART);

    for rel_id in visible_sheets {
        let Some(target_path) = rels_map.get(&rel_id) else {
            continue;
        };
        if let Some(sheet_xml) = read_bounded_zip_entry_optional(&mut archive, target_path)? {
            inspect_visible_worksheet_xml(&sheet_xml, max_events)?;
        }
    }

    Ok(XlsxInspection {
        is_1904,
        hidden_sheet_count,
    })
}

fn read_bounded_zip_entry(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Vec<u8>, AnalyticsError> {
    read_bounded_zip_entry_optional(archive, name)?.ok_or_else(|| {
        AnalyticsError::MalformedSpreadsheet {
            reason: "required XLSX metadata entry missing".to_owned(),
        }
    })
}

fn read_bounded_zip_entry_optional(
    archive: &mut ZipArchive<Cursor<&[u8]>>,
    name: &str,
) -> Result<Option<Vec<u8>>, AnalyticsError> {
    let entry = match archive.by_name(name) {
        Ok(e) => e,
        Err(zip::result::ZipError::FileNotFound) => return Ok(None),
        Err(_) => {
            return Err(AnalyticsError::MalformedSpreadsheet {
                reason: "failed reading XLSX XML part".to_owned(),
            });
        }
    };

    let mut out = Vec::new();
    let mut limited = entry.take(MAX_INSPECT_XML_BYTES.saturating_add(1));
    limited
        .read_to_end(&mut out)
        .map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "failed decompressing XLSX XML part".to_owned(),
        })?;
    if u64::try_from(out.len()).unwrap_or(u64::MAX) > MAX_INSPECT_XML_BYTES {
        return Err(AnalyticsError::LimitExceeded {
            reason: "XLSX XML metadata part exceeds safety limit".to_owned(),
        });
    }
    Ok(Some(out))
}

fn parse_workbook_xml(xml: &[u8]) -> Result<(bool, u32, Vec<String>), AnalyticsError> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut is_1904 = false;
    let mut hidden_sheet_count: u32 = 0;
    let mut visible_rel_ids = Vec::new();
    let mut events = 0usize;

    loop {
        events = events.saturating_add(1);
        if events > 50_000 {
            return Err(AnalyticsError::LimitExceeded {
                reason: "workbook XML exceeds event limit".to_owned(),
            });
        }
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                match local_name(e.name().as_ref()) {
                    "workbookPr" => {
                        if let Some(val) = attr_value(e, "date1904")? {
                            is_1904 = is_xml_truthy(&val);
                        }
                    }
                    "sheet" => {
                        let state = attr_value(e, "state")?;
                        if matches!(state.as_deref(), Some("hidden" | "veryHidden")) {
                            hidden_sheet_count = hidden_sheet_count.saturating_add(1);
                        } else if let Some(rel_id) = attr_value_local(e, "id")? {
                            visible_rel_ids.push(rel_id);
                        }
                    }
                    _ => {}
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "XML DOCTYPE is forbidden in XLSX".to_owned(),
                });
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "malformed XLSX workbook.xml".to_owned(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok((is_1904, hidden_sheet_count, visible_rel_ids))
}

fn parse_workbook_rels(xml: &[u8]) -> Result<BTreeMap<String, String>, AnalyticsError> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut rels = BTreeMap::new();
    let mut events = 0usize;

    loop {
        events = events.saturating_add(1);
        if events > 50_000 {
            return Err(AnalyticsError::LimitExceeded {
                reason: "workbook relationships XML exceeds event limit".to_owned(),
            });
        }
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                if local_name(e.name().as_ref()) == "Relationship"
                    && let (Some(id), Some(target)) =
                        (attr_value(e, "Id")?, attr_value(e, "Target")?)
                {
                    let rel_type = attr_value(e, "Type")?.unwrap_or_default();
                    let target_mode = attr_value(e, "TargetMode")?.unwrap_or_default();
                    if target_mode.eq_ignore_ascii_case("external") {
                        return Err(AnalyticsError::MalformedSpreadsheet {
                            reason: "external workbook relationships are not supported".to_owned(),
                        });
                    }
                    if rel_type.ends_with("/worksheet") {
                        rels.insert(id, normalize_ooxml_target(&target));
                    }
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "XML DOCTYPE is forbidden in XLSX".to_owned(),
                });
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "malformed XLSX workbook relationships".to_owned(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(rels)
}

fn inspect_visible_worksheet_xml(xml: &[u8], max_events: usize) -> Result<(), AnalyticsError> {
    let mut reader = Reader::from_reader(xml);
    let mut buf = Vec::new();
    let mut events = 0usize;

    loop {
        events = events.saturating_add(1);
        if events > max_events {
            return Err(AnalyticsError::LimitExceeded {
                reason: "worksheet XML exceeds safety event limit".to_owned(),
            });
        }
        match reader.read_event_into(&mut buf) {
            Ok(Event::Start(ref e)) | Ok(Event::Empty(ref e)) => {
                match local_name(e.name().as_ref()) {
                    "row" => {
                        if attr_value(e, "hidden")?.is_some_and(|v| is_xml_truthy(&v)) {
                            return Err(AnalyticsError::AmbiguousSchema {
                                reason: "hidden rows in visible worksheets are not supported"
                                    .to_owned(),
                            });
                        }
                    }
                    "col" => {
                        if attr_value(e, "hidden")?.is_some_and(|v| is_xml_truthy(&v)) {
                            return Err(AnalyticsError::AmbiguousSchema {
                                reason: "hidden columns in visible worksheets are not supported"
                                    .to_owned(),
                            });
                        }
                    }
                    "mergeCell" => {
                        return Err(AnalyticsError::AmbiguousSchema {
                            reason: "merged cells in visible worksheets are not supported"
                                .to_owned(),
                        });
                    }
                    _ => {}
                }
            }
            Ok(Event::DocType(_)) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "XML DOCTYPE is forbidden in XLSX".to_owned(),
                });
            }
            Ok(Event::Eof) => break,
            Err(_) => {
                return Err(AnalyticsError::MalformedSpreadsheet {
                    reason: "malformed XLSX worksheet XML".to_owned(),
                });
            }
            _ => {}
        }
        buf.clear();
    }

    Ok(())
}

fn normalize_ooxml_target(raw: &str) -> String {
    let trimmed = raw.trim().replace('\\', "/");
    let without_leading = trimmed.trim_start_matches('/');
    if without_leading.starts_with("xl/") {
        without_leading.to_owned()
    } else {
        format!("xl/{without_leading}")
    }
}

fn local_name(raw: &str) -> &str {
    raw.rsplit(':').next().unwrap_or(raw)
}

fn attr_value(elem: &BytesStart<'_>, exact_key: &str) -> Result<Option<String>, AnalyticsError> {
    for attr in elem.attributes() {
        let attr = attr.map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "malformed XML attribute in XLSX".to_owned(),
        })?;
        if attr.key.as_ref() == exact_key {
            let val = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| AnalyticsError::MalformedSpreadsheet {
                    reason: "invalid XML attribute escaping in XLSX".to_owned(),
                })?;
            return Ok(Some(val.into_owned()));
        }
    }
    Ok(None)
}

fn attr_value_local(
    elem: &BytesStart<'_>,
    expected_local: &str,
) -> Result<Option<String>, AnalyticsError> {
    for attr in elem.attributes() {
        let attr = attr.map_err(|_| AnalyticsError::MalformedSpreadsheet {
            reason: "malformed XML attribute in XLSX".to_owned(),
        })?;
        if local_name(attr.key.as_ref()) == expected_local {
            let val = attr
                .normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| AnalyticsError::MalformedSpreadsheet {
                    reason: "invalid XML attribute escaping in XLSX".to_owned(),
                })?;
            return Ok(Some(val.into_owned()));
        }
    }
    Ok(None)
}

fn is_xml_truthy(raw: &str) -> bool {
    matches!(raw.trim(), "1" | "true" | "TRUE" | "True")
}
