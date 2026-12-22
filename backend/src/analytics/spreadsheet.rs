//! Spreadsheet chat service operating on one visible sheet within an authorized workbook
//! revision and never forwarding raw cells to a model.

use crate::{
    auth::sha256_hex,
    clock::utc_now_iso8601,
    repositories::{
        documents_repo::{self, AuthorizedRevision, DocumentSchemaBundle},
        persistence_repo::{self, NewAnalyticsPlan, NewResultProvenance},
        runs_repo::{self, NewRunSource},
    },
    state::AppState,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zeo_engine::{
    EngineRequest, OutcomeKind, OutputKind,
    analytics::{
        AnalyticsLimits, DatasetSheetSchema,
        planner::{PlanningOutcome, SectionVisualKind, plan_analytics_request},
        result::{ExecutedCompositeSection, render, render_composite},
        workbook::{SheetCandidate, SheetSelection, resolve_visible_sheet},
    },
};
use zeo_security::RequestId;

use super::finance_service::{
    FinancialAnalysisRequest, detect_chat_financial_spec, run_financial_analysis,
};
use super::plan_service::{
    CompositePlanOutcome, ModelPlanInput, propose_and_validate_composite_plan,
};
use super::query_service::execute_plan;

pub(crate) struct Answer {
    pub frames: Vec<Value>,
    pub text: String,
    pub outcome: OutcomeKind,
    pub reference: Option<String>,
}

fn clarify(message: &str, mut frames: Vec<Value>) -> Answer {
    frames.retain(|f| !f.is_null());
    Answer {
        frames,
        text: message.into(),
        outcome: OutcomeKind::Clarification,
        reference: None,
    }
}

fn clarify_with_formula_note(
    mut message: String,
    resolved_frame: Value,
    formula_frame: Option<Value>,
) -> Answer {
    let mut frames = vec![resolved_frame];
    if let Some(fw) = formula_frame {
        frames.push(fw);
        message.push_str(
            " Unsupported cached formulas require explicit approval; blocked formulas cannot be queried.",
        );
    }
    clarify(&message, frames)
}

fn workbook_resolved_frame(
    doc: &AuthorizedRevision,
    bundle: &DocumentSchemaBundle,
    selected_sheet_ids: &[String],
) -> Value {
    let sheets: Vec<Value> = bundle
        .sheets
        .iter()
        .map(|s| {
            json!({
                "sheet_id": s.sheet_id,
                "sheet_name": s.sheet_name,
                "sheet_index": s.sheet_index,
                "row_count": s.row_count,
            })
        })
        .collect();
    let (workbook_id, snapshot_format, hidden_sheet_count) = match bundle.workbook.as_ref() {
        Some(wb) => (
            wb.workbook_id.clone(),
            wb.snapshot_format.clone(),
            wb.hidden_sheet_count,
        ),
        None => (None, "legacy-single-sheet-v1".to_owned(), 0),
    };
    json!({
        "type": "workbook.resolved",
        "document_id": doc.document_id,
        "revision": doc.revision_number,
        "workbook_id": workbook_id,
        "snapshot_format": snapshot_format,
        "selected_sheet_ids": selected_sheet_ids,
        "hidden_sheet_count": hidden_sheet_count,
        "sheets": sheets,
        "warnings": bundle.warnings,
    })
}

fn formula_warning_frame(
    doc: &AuthorizedRevision,
    sheet_id: &str,
    schema: &DatasetSheetSchema,
    warnings: &Value,
) -> Option<Value> {
    let formula_warnings: Vec<String> = warnings
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|w| w.starts_with("FORMULA_"))
        .map(str::to_owned)
        .collect();
    if formula_warnings.is_empty() && schema.formula_discrepancy_count == 0 {
        return None;
    }
    let requires_consent = formula_warnings
        .iter()
        .any(|w| w.starts_with("FORMULA_CACHE_CONSENT_REQUIRED:"));
    let blocked = formula_warnings
        .iter()
        .any(|w| w.starts_with("FORMULA_BLOCKED_"));
    Some(json!({
        "type": "formula.warning",
        "document_id": doc.document_id,
        "revision": doc.revision_number,
        "sheet_id": sheet_id,
        "formula_cell_count": schema.formula_cell_count,
        "discrepancy_count": schema.formula_discrepancy_count,
        "requires_consent": requires_consent,
        "blocked": blocked,
        "warnings": formula_warnings,
    }))
}

fn visible_sheet_list(bundle: &DocumentSchemaBundle) -> String {
    bundle
        .sheets
        .iter()
        .map(|s| format!("{} ({})", s.sheet_name, s.sheet_id))
        .collect::<Vec<_>>()
        .join(", ")
}

pub(crate) async fn answer(
    state: &AppState,
    req: &EngineRequest,
    sheets: &[&AuthorizedRevision],
    selected_sheet_ids: &[String],
    mixed: bool,
    cancel: CancellationToken,
) -> Result<Answer, ()> {
    let [doc] = sheets else {
        return Ok(clarify("Please select one spreadsheet to analyze.", vec![]));
    };
    let pool = state.db.as_ref().ok_or(())?.pool();
    let owner = req.scope.owner_id;
    let bundle = documents_repo::get_document_schema_bundle(pool, owner, &doc.document_id)
        .await
        .map_err(|_| ())?;
    if bundle.sheets.is_empty() {
        return Ok(clarify(
            "This workbook has no populated visible sheets to analyze.",
            vec![workbook_resolved_frame(doc, &bundle, &[])],
        ));
    }
    if bundle
        .sheets
        .iter()
        .any(|ds| ds.revision_id != doc.revision_id)
    {
        return Err(());
    }

    let question = req
        .message
        .split_once(';')
        .filter(|_| mixed)
        .map_or(req.message.as_str(), |(q, _)| q);

    let parsed_schemas: Vec<DatasetSheetSchema> = bundle
        .sheets
        .iter()
        .map(|ds| serde_json::from_value(ds.schema.clone()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| ())?;
    let candidates: Vec<SheetCandidate<'_>> = bundle
        .sheets
        .iter()
        .zip(parsed_schemas.iter())
        .map(|(ds, schema)| SheetCandidate {
            dataset_id: &ds.dataset_id,
            sheet_id: &ds.sheet_id,
            sheet_name: &ds.sheet_name,
            schema,
        })
        .collect();

    let selection = resolve_visible_sheet(
        &candidates,
        selected_sheet_ids,
        question,
        doc.revision_number,
    );
    let idx = match selection {
        SheetSelection::Single(idx) => idx,
        SheetSelection::MultipleSelected => {
            return Ok(clarify(
                "Please select one visible sheet to analyze right now. Cross-sheet comparisons and joins are coming next.",
                vec![workbook_resolved_frame(doc, &bundle, selected_sheet_ids)],
            ));
        }
        SheetSelection::UnknownRequested => {
            let list = visible_sheet_list(&bundle);
            return Ok(clarify(
                &format!(
                    "The requested sheet is not available in this workbook revision. Visible sheets: {list}."
                ),
                vec![workbook_resolved_frame(doc, &bundle, selected_sheet_ids)],
            ));
        }
        SheetSelection::Ambiguous => {
            let list = visible_sheet_list(&bundle);
            return Ok(clarify(
                &format!(
                    "This workbook has multiple visible sheets: {list}. Please select the sheet you want to analyze."
                ),
                vec![workbook_resolved_frame(doc, &bundle, &[])],
            ));
        }
        SheetSelection::Empty => {
            return Ok(clarify(
                "This workbook has no populated visible sheets to analyze.",
                vec![workbook_resolved_frame(doc, &bundle, &[])],
            ));
        }
    };

    let ds = &bundle.sheets[idx];
    let schema = &parsed_schemas[idx];
    let resolved_frame = workbook_resolved_frame(doc, &bundle, std::slice::from_ref(&ds.sheet_id));
    let formula_frame = formula_warning_frame(doc, &ds.sheet_id, schema, &ds.warnings);

    if ds.warnings.as_array().is_some_and(|warnings| {
        warnings.iter().any(|v| {
            matches!(
                v.as_str(),
                Some("POSSIBLE_SUBTOTAL_ROW" | "MIXED_CURRENCY_DETECTED")
            )
        })
    }) {
        return Ok(clarify(
            "Please use a sheet with one currency and no subtotal rows.",
            vec![resolved_frame],
        ));
    }

    if let Some(fin_spec) = detect_chat_financial_spec(question, schema) {
        let fin_req = FinancialAnalysisRequest {
            dataset_id: ds.dataset_id.clone(),
            sheet_id: ds.sheet_id.clone(),
            revision: doc.revision_number,
            assumptions: Default::default(),
            allow_cached_formulas: false,
            spec: fin_spec,
        };
        if let Ok(fin_res) =
            run_financial_analysis(state, owner, RequestId::generate(), fin_req, cancel.clone())
                .await
        {
            if cancel.is_cancelled() {
                return Err(());
            }
            let reference = if mixed { "S100" } else { "S1" };
            let summary = fin_res.summary;
            let report = json!({
                "financial_summary": summary,
                "cash_flow": fin_res.cash_flow,
                "sensitivity": fin_res.sensitivity,
            });
            let run = req.scope.run_id.to_string();
            let citation = json!({
                "type": "citation",
                "ref": reference,
                "source_id": doc.document_id,
                "revision": doc.revision_number,
                "label": doc.display_name,
                "locator": summary.provenance.source_locator,
                "excerpt": summary.explanation,
                "result_id": summary.result_id,
            });
            runs_repo::record_run_source(
                pool,
                NewRunSource {
                    owner_id: owner,
                    run_id: &run,
                    source_ref: reference,
                    document_id: &doc.document_id,
                    revision_id: &doc.revision_id,
                    chunk_id: None,
                    qdrant_point_id: None,
                    result: Some((&summary.result_id, &report)),
                    locator_json: &citation.to_string(),
                    evidence_hash: &sha256_hex(summary.explanation.as_bytes()),
                },
            )
            .await
            .map_err(|_| ())?;

            let formula_status = if schema.formula_cell_count > 0 {
                "verified"
            } else {
                "none"
            };
            let warnings_json =
                serde_json::to_string(&summary.provenance.warnings).unwrap_or_else(|_| "[]".into());
            let prov_json =
                serde_json::to_string(&summary.provenance).unwrap_or_else(|_| "{}".into());
            let plan_hash = sha256_hex(summary.result_id.as_bytes());
            let _ = persistence_repo::save_result_provenance(
                pool,
                NewResultProvenance {
                    result_id: &summary.result_id,
                    owner_id: owner,
                    run_id: &run,
                    document_id: &doc.document_id,
                    revision_id: &doc.revision_id,
                    plan_id: None,
                    sheet_id: &ds.sheet_id,
                    sheet_range: Some(&schema.range),
                    plan_hash: &plan_hash,
                    compiler_version: zeo_engine::analytics::COMPILER_VERSION,
                    formula_status,
                    rows_matched: summary.provenance.rows_matched,
                    excluded_subtotals: summary.provenance.excluded_subtotals,
                    missing_values_excluded: summary.provenance.missing_values_excluded,
                    warnings_json: &warnings_json,
                    provenance_json: &prov_json,
                },
            )
            .await;

            let fin_frame = json!({
                "type": "financial.summary",
                "result_id": summary.result_id,
                "document_id": doc.document_id,
                "revision": doc.revision_number,
                "sheet_id": ds.sheet_id,
                "title": summary.title,
                "metrics": summary.metrics,
                "explanation": summary.explanation,
                "identities_verified": summary.provenance.identities_verified,
                "warnings": summary.provenance.warnings,
            });

            let mut frames = vec![resolved_frame];
            if let Some(fw) = formula_frame {
                frames.push(fw);
            }
            frames.push(citation);
            frames.push(fin_frame);

            return Ok(Answer {
                frames,
                text: format!("{} [{reference}]", summary.explanation),
                outcome: if summary.missing_assumptions.is_empty() {
                    OutcomeKind::Answer
                } else {
                    OutcomeKind::Partial
                },
                reference: Some(reference.into()),
            });
        }
    }

    let reference_date = utc_now_iso8601()
        .get(..10)
        .unwrap_or("2026-01-01")
        .to_owned();
    let limits = AnalyticsLimits::default();
    let local_outcome = plan_analytics_request(
        question,
        &ds.dataset_id,
        doc.revision_number,
        schema,
        Some(&reference_date),
        None,
        &limits,
    );

    let (plan, assumptions) = match local_outcome {
        PlanningOutcome::Planned {
            plan,
            source: _,
            assumptions,
        } => (*plan, assumptions),
        PlanningOutcome::NeedsClarification { message } => {
            let outcome = propose_and_validate_composite_plan(
                state,
                ModelPlanInput {
                    question,
                    dataset_id: &ds.dataset_id,
                    revision: doc.revision_number,
                    schema,
                    reference_date: &reference_date,
                    prior_plan: None,
                    limits: &limits,
                },
                Some(&cancel),
            )
            .await;

            let composite = match outcome {
                CompositePlanOutcome::Planned(c) => c,
                CompositePlanOutcome::Cancelled => return Err(()),
                CompositePlanOutcome::Unavailable => {
                    return Ok(clarify_with_formula_note(
                        message,
                        resolved_frame,
                        formula_frame,
                    ));
                }
                CompositePlanOutcome::Timeout => {
                    return Ok(clarify_with_formula_note(
                        "The planning assistant timed out. Please rephrase with explicit column names."
                            .to_owned(),
                        resolved_frame,
                        formula_frame,
                    ));
                }
                CompositePlanOutcome::InvalidOutput => {
                    return Ok(clarify_with_formula_note(
                        "The planning assistant returned an invalid plan. Please rephrase with explicit column names."
                            .to_owned(),
                        resolved_frame,
                        formula_frame,
                    ));
                }
                CompositePlanOutcome::ValidationFailed => {
                    return Ok(clarify_with_formula_note(
                        "The proposed plan failed safety validation. Please clarify your question using visible column names."
                            .to_owned(),
                        resolved_frame,
                        formula_frame,
                    ));
                }
            };

            let is_legacy_single = composite.sections.len() == 1
                && composite.omitted.is_empty()
                && composite.sections[0].plan.measures.len() == 1
                && composite.sections[0].plan.derived_metrics.is_empty()
                && composite.sections[0].plan.measures[0].alias == "metric";

            if is_legacy_single {
                let first = &composite.sections[0];
                (first.plan.clone(), composite.assumptions)
            } else {
                // Execute every validated section safely (multi-metric KPIs, ratios, distinct counts, top-N rankings).
                let mut executed_results = Vec::with_capacity(composite.sections.len());
                let mut meta: Vec<(
                    &str,
                    SectionVisualKind,
                    &zeo_engine::analytics::AnalyticsPlan,
                )> = Vec::with_capacity(composite.sections.len());

                for sec in &composite.sections {
                    if cancel.is_cancelled() {
                        return Err(());
                    }
                    match execute_plan(
                        state,
                        owner,
                        RequestId::generate(),
                        sec.plan.clone(),
                        cancel.clone(),
                    )
                    .await
                    {
                        Ok(res) => {
                            meta.push((sec.title.as_str(), sec.visual, &sec.plan));
                            executed_results.push(res);
                        }
                        Err(_) => {
                            tracing::warn!(
                                dataset_id = %ds.dataset_id,
                                revision = doc.revision_number,
                                sheet_id = %ds.sheet_id,
                                section = %sec.title,
                                "composite analytics section execution failed"
                            );
                        }
                    }
                }

                if executed_results.is_empty() {
                    return Ok(clarify_with_formula_note(
                        "I couldn't run those calculations against this sheet. Please try naming the specific columns."
                            .to_owned(),
                        resolved_frame,
                        formula_frame,
                    ));
                }

                let exec_refs: Vec<ExecutedCompositeSection<'_>> = meta
                    .iter()
                    .zip(executed_results.iter())
                    .map(|((title, visual, p), res)| ExecutedCompositeSection {
                        title,
                        visual: *visual,
                        plan: p,
                        result: res,
                    })
                    .collect();

                let rendered = render_composite(
                    schema,
                    &exec_refs,
                    &composite.assumptions,
                    &composite.omitted,
                );
                let run = req.scope.run_id.to_string();
                let reference = if mixed { "S100" } else { "S1" };
                let primary_result = &executed_results[0];
                let citation = json!({
                    "type": "citation",
                    "ref": reference,
                    "source_id": doc.document_id,
                    "revision": doc.revision_number,
                    "label": doc.display_name,
                    "locator": format!("{} · {} · Revision {}", schema.sheet_name, schema.range, doc.revision_number),
                    "excerpt": rendered.summary,
                    "result_id": primary_result.result_id,
                });

                let formula_status = if schema.formula_cell_count > 0 {
                    "verified"
                } else {
                    "none"
                };
                let assumptions_json =
                    serde_json::to_string(&composite.assumptions).unwrap_or_else(|_| "[]".into());

                for (idx, ((_title, _visual, sec_plan), sec_res)) in
                    meta.iter().zip(executed_results.iter()).enumerate()
                {
                    let (ref res_id, ref report_json) = rendered.section_reports[idx];
                    let src_ref = if idx == 0 {
                        reference.to_owned()
                    } else {
                        format!("{reference}_{}", idx + 1)
                    };
                    let row_locator = if idx == 0 {
                        citation.to_string()
                    } else {
                        json!({ "result_id": res_id }).to_string()
                    };
                    runs_repo::record_run_source(
                        pool,
                        NewRunSource {
                            owner_id: owner,
                            run_id: &run,
                            source_ref: &src_ref,
                            document_id: &doc.document_id,
                            revision_id: &doc.revision_id,
                            chunk_id: None,
                            qdrant_point_id: None,
                            result: Some((res_id, report_json)),
                            locator_json: &row_locator,
                            evidence_hash: &sha256_hex(rendered.summary.as_bytes()),
                        },
                    )
                    .await
                    .map_err(|_| ())?;

                    let plan_json = serde_json::to_string(sec_plan).unwrap_or_else(|_| "{}".into());
                    let warnings_json =
                        serde_json::to_string(&sec_res.warnings).unwrap_or_else(|_| "[]".into());
                    let plan_id = persistence_repo::save_analytics_plan(
                        pool,
                        NewAnalyticsPlan {
                            owner_id: owner,
                            conversation_id: None,
                            run_id: Some(&run),
                            document_id: &doc.document_id,
                            revision_id: &doc.revision_id,
                            dataset_id: &ds.dataset_id,
                            sheet_id: &ds.sheet_id,
                            revision_number: doc.revision_number,
                            plan_hash: &sec_res.plan_hash,
                            compiler_version: &sec_res.compiler_version,
                            plan_json: &plan_json,
                            assumptions_json: &assumptions_json,
                            warnings_json: &warnings_json,
                            formula_status,
                        },
                    )
                    .await
                    .ok();
                    let prov_json = json!({
                        "sheet_id": ds.sheet_id,
                        "sheet_name": ds.sheet_name,
                        "sheet_range": schema.range,
                        "plan_hash": sec_res.plan_hash,
                        "compiler_version": sec_res.compiler_version,
                        "rows_matched": sec_res.rows_matched,
                        "truncated": sec_res.truncated,
                        "warnings": sec_res.warnings,
                    })
                    .to_string();
                    let _ = persistence_repo::save_result_provenance(
                        pool,
                        NewResultProvenance {
                            result_id: &sec_res.result_id,
                            owner_id: owner,
                            run_id: &run,
                            document_id: &doc.document_id,
                            revision_id: &doc.revision_id,
                            plan_id: plan_id.as_deref(),
                            sheet_id: &ds.sheet_id,
                            sheet_range: Some(&schema.range),
                            plan_hash: &sec_res.plan_hash,
                            compiler_version: &sec_res.compiler_version,
                            formula_status,
                            rows_matched: sec_res.rows_matched,
                            excluded_subtotals: 0,
                            missing_values_excluded: 0,
                            warnings_json: &warnings_json,
                            provenance_json: &prov_json,
                        },
                    )
                    .await;
                }

                let mut frames = vec![resolved_frame];
                if let Some(fw) = formula_frame {
                    frames.push(fw);
                }
                frames.push(citation);
                frames.push(rendered.dashboard);

                let any_truncated = executed_results.iter().any(|r| r.truncated);
                let any_rows = executed_results.iter().any(|r| r.rows_matched > 0);
                return Ok(Answer {
                    frames,
                    text: format!("{} [{reference}]", rendered.summary),
                    outcome: if any_truncated || !composite.omitted.is_empty() {
                        OutcomeKind::Partial
                    } else if !any_rows {
                        OutcomeKind::Abstention
                    } else {
                        OutcomeKind::Answer
                    },
                    reference: Some(reference.into()),
                });
            }
        }
    };

    let result = execute_plan(
        state,
        owner,
        RequestId::generate(),
        plan.clone(),
        cancel.clone(),
    )
    .await
    .map_err(|_| ())?;
    if cancel.is_cancelled() {
        return Err(());
    }

    let chart_requested = req.outputs.contains(&OutputKind::Chart)
        || question
            .to_lowercase()
            .split_whitespace()
            .any(|w| matches!(w, "chart" | "graph" | "plot"));
    let explain = question.to_lowercase().contains("explain");
    let reference = if mixed { "S100" } else { "S1" };

    let rendered = render(&plan, schema, &result, chart_requested, explain).map_err(|_| ())?;
    let report = rendered.report;
    let summary = rendered.summary;

    let run = req.scope.run_id.to_string();
    let citation = json!({
        "type": "citation",
        "ref": reference,
        "source_id": doc.document_id,
        "revision": doc.revision_number,
        "label": doc.display_name,
        "locator": report["table"]["provenance"],
        "excerpt": summary,
        "result_id": result.result_id
    });
    runs_repo::record_run_source(
        pool,
        NewRunSource {
            owner_id: owner,
            run_id: &run,
            source_ref: reference,
            document_id: &doc.document_id,
            revision_id: &doc.revision_id,
            chunk_id: None,
            qdrant_point_id: None,
            result: Some((&result.result_id, &report)),
            locator_json: &citation.to_string(),
            evidence_hash: &sha256_hex(summary.as_bytes()),
        },
    )
    .await
    .map_err(|_| ())?;

    let formula_status = if schema.formula_cell_count > 0 {
        "verified"
    } else {
        "none"
    };
    let plan_json = serde_json::to_string(&plan).unwrap_or_else(|_| "{}".into());
    let assumptions_json = serde_json::to_string(&assumptions).unwrap_or_else(|_| "[]".into());
    let warnings_json = serde_json::to_string(&result.warnings).unwrap_or_else(|_| "[]".into());
    let plan_id = persistence_repo::save_analytics_plan(
        pool,
        NewAnalyticsPlan {
            owner_id: owner,
            conversation_id: None,
            run_id: Some(&run),
            document_id: &doc.document_id,
            revision_id: &doc.revision_id,
            dataset_id: &ds.dataset_id,
            sheet_id: &ds.sheet_id,
            revision_number: doc.revision_number,
            plan_hash: &result.plan_hash,
            compiler_version: &result.compiler_version,
            plan_json: &plan_json,
            assumptions_json: &assumptions_json,
            warnings_json: &warnings_json,
            formula_status,
        },
    )
    .await
    .ok();
    let prov_json = json!({
        "sheet_id": ds.sheet_id,
        "sheet_name": ds.sheet_name,
        "sheet_range": schema.range,
        "plan_hash": result.plan_hash,
        "compiler_version": result.compiler_version,
        "rows_matched": result.rows_matched,
        "truncated": result.truncated,
        "warnings": result.warnings,
    })
    .to_string();
    let _ = persistence_repo::save_result_provenance(
        pool,
        NewResultProvenance {
            result_id: &result.result_id,
            owner_id: owner,
            run_id: &run,
            document_id: &doc.document_id,
            revision_id: &doc.revision_id,
            plan_id: plan_id.as_deref(),
            sheet_id: &ds.sheet_id,
            sheet_range: Some(&schema.range),
            plan_hash: &result.plan_hash,
            compiler_version: &result.compiler_version,
            formula_status,
            rows_matched: result.rows_matched,
            excluded_subtotals: 0,
            missing_values_excluded: 0,
            warnings_json: &warnings_json,
            provenance_json: &prov_json,
        },
    )
    .await;

    let mut frames = vec![resolved_frame];
    if let Some(fw) = formula_frame {
        frames.push(fw);
    }
    frames.push(citation);
    frames.push(report["table"].clone());
    if !report["chart"].is_null() {
        frames.push(report["chart"].clone());
    }

    Ok(Answer {
        frames,
        text: format!("{summary} [{reference}]"),
        outcome: if result.truncated {
            OutcomeKind::Partial
        } else if result.rows_matched == 0 {
            OutcomeKind::Abstention
        } else {
            OutcomeKind::Answer
        },
        reference: Some(reference.into()),
    })
}
