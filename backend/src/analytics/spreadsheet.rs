//! Spreadsheet chat service operating on a single pinned sheet and never forwarding cells to a model.

use crate::{
    auth::sha256_hex,
    repositories::{
        documents_repo::{self, AuthorizedRevision},
        runs_repo::{self, NewRunSource},
    },
    state::AppState,
};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use zeo_engine::{
    EngineRequest, OutcomeKind, OutputKind,
    analytics::{DatasetSheetSchema, planner::plan_question, result::render},
};
use zeo_security::RequestId;

use super::query_service::execute_plan;

pub(crate) struct Answer {
    pub frames: Vec<Value>,
    pub text: String,
    pub outcome: OutcomeKind,
    pub reference: Option<String>,
}

fn clarify(message: &str) -> Answer {
    Answer {
        frames: vec![],
        text: message.into(),
        outcome: OutcomeKind::Clarification,
        reference: None,
    }
}

pub(crate) async fn answer(
    state: &AppState,
    req: &EngineRequest,
    sheets: &[&AuthorizedRevision],
    mixed: bool,
    cancel: CancellationToken,
) -> Result<Answer, ()> {
    let [doc] = sheets else {
        return Ok(clarify("Please select one spreadsheet to analyze."));
    };
    let pool = state.db.as_ref().ok_or(())?.pool();
    let owner = req.scope.owner_id;
    let datasets = documents_repo::get_dataset_schemas(pool, owner, &doc.document_id)
        .await
        .map_err(|_| ())?;
    let [ds] = datasets.as_slice() else {
        return Ok(clarify(
            "Please upload the worksheet you want to analyze as a single sheet.",
        ));
    };
    if ds.revision_id != doc.revision_id {
        return Err(());
    }
    let schema: DatasetSheetSchema = serde_json::from_value(ds.schema.clone()).map_err(|_| ())?;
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
        ));
    }

    let question = req
        .message
        .split_once(';')
        .filter(|_| mixed)
        .map_or(req.message.as_str(), |(q, _)| q);
    let Some(plan) = plan_question(question, &ds.dataset_id, doc.revision_number, &schema) else {
        return Ok(clarify(
            "Please name one column with stored values and an operation, such as “Sum revenue by quarter for 2026” or “Count rows”. For a separate document question, add it after a semicolon.",
        ));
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

    let rendered = render(&plan, &schema, &result, chart_requested, explain).map_err(|_| ())?;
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

    let mut frames = vec![citation, report["table"].clone()];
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
