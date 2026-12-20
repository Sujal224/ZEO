use tokio_util::sync::CancellationToken;
use zeo_engine::types::EVENT_SCHEMA_VERSION;
use zeo_engine::{
    EngineError, EngineEventPayload, EngineHealth, EngineMode, EnginePort, EngineRequest,
    EngineStreamEvent, ExecutionBudget, ExecutionScope, ModelAlias, OutcomeKind, OutputKind, RunId,
    UnavailableEngine,
};
use zeo_security::{OwnerId, ToolPolicy};

#[tokio::test]
async fn unavailable_engine_reports_unavailable_and_never_fabricates_success() {
    let engine = UnavailableEngine::default();
    assert!(matches!(engine.health(), EngineHealth::Unavailable { .. }));

    let request = EngineRequest {
        scope: ExecutionScope {
            owner_id: OwnerId::generate(),
            run_id: RunId::generate(),
            pinned_sources: Vec::new(),
            tool_policy: ToolPolicy::deny_all(),
        },
        mode: EngineMode::Chat,
        model: ModelAlias::Auto,
        allow_fallback: false,
        outputs: vec![OutputKind::Text],
        message: "hello".to_owned(),
        budget: ExecutionBudget::default(),
    };

    let err = engine.execute(request, CancellationToken::new()).await;
    assert!(matches!(err, Err(EngineError::Unavailable { .. })));
    if let Err(e) = err {
        assert!(e.is_retryable());
    }
}

#[test]
fn engine_events_match_frontend_discriminated_union_tags() -> Result<(), serde_json::Error> {
    let run_id = RunId::generate();
    let started = EngineStreamEvent {
        seq: 1,
        v: EVENT_SCHEMA_VERSION,
        run_id,
        payload: EngineEventPayload::RunStarted {
            model: "primary".to_owned(),
            mode: EngineMode::Documents,
        },
    };
    let json = serde_json::to_value(&started)?;
    assert_eq!(json["v"], 1);
    assert_eq!(json["seq"], 1);
    assert_eq!(json["type"], "run.started");
    assert_eq!(json["mode"], "documents");

    let completed = EngineStreamEvent {
        seq: 2,
        v: EVENT_SCHEMA_VERSION,
        run_id,
        payload: EngineEventPayload::RunCompleted {
            outcome: OutcomeKind::Abstention,
            message_id: "m1".to_owned(),
            source_refs: Vec::new(),
        },
    };
    let json = serde_json::to_value(&completed)?;
    assert_eq!(json["type"], "run.completed");
    assert_eq!(json["outcome"], "abstention");
    Ok(())
}
