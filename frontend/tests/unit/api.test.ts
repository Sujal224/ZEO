import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ApiError,
  fetchSession,
  friendlyErrorMessage,
  getCsrfToken,
  reindexDocument,
  setCsrfToken,
  streamLiveChat,
  uploadDocument,
  waitForDocumentsReady,
} from "@/lib/api";

afterEach(() => {
  setCsrfToken(null);
  vi.unstubAllGlobals();
});

describe("API client contract", () => {
  it("stores CSRF token in memory after fetching session and attaches it to uploads", async () => {
    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            live: true,
            session: {
              owner_id: "owner_1",
              display_name: "Alice",
              csrf_token: "csrf_test_token",
              features: {
                knowledge_qdrant: true,
                engine_ready: true,
                document_upload: true,
                analytics_execution: true,
                image_generation: false,
              },
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } }
        )
      )
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            document_id: "doc_1",
            revision_id: "rev_1",
            revision_number: 1,
            job_id: "job_1",
            stage: "queued",
            duplicate: false,
          }),
          { status: 202, headers: { "content-type": "application/json" } }
        )
      );
    vi.stubGlobal("fetch", fetchMock);

    const session = await fetchSession();
    expect(session?.owner_id).toBe("owner_1");
    expect(getCsrfToken()).toBe("csrf_test_token");

    const file = new File(["hello"], "Policy.txt", { type: "text/plain" });
    const uploaded = await uploadDocument(file, "idem_up_1");
    expect(uploaded.document_id).toBe("doc_1");

    const uploadCall = fetchMock.mock.calls[1] as [string, RequestInit];
    expect(uploadCall[0]).toBe("/api/v1/documents");
    const headers = uploadCall[1].headers as Record<string, string>;
    expect(headers["X-CSRF-Token"]).toBe("csrf_test_token");
    expect(headers["Idempotency-Key"]).toBe("idem_up_1");
    expect(uploadCall[1].body).toBeInstanceOf(FormData);
  });

  it("parses structured backend error envelopes cleanly", async () => {
    vi.stubGlobal(
      "fetch",
      vi.fn().mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            error: {
              code: "SOURCE_NOT_READY",
              message: "Document is still indexing",
              retryable: true,
              request_id: "req_123",
            },
          }),
          { status: 409, headers: { "content-type": "application/json" } }
        )
      )
    );

    await expect(
      streamLiveChat(
        {
          conversation_id: "cv_1",
          message: "Hi",
          mode: "documents",
          source_ids: ["doc_1"],
          model: "primary",
          allow_fallback: false,
          output: ["text", "citations"],
        },
        { onEvent: () => undefined }
      )
    ).rejects.toMatchObject<Partial<ApiError>>({
      status: 409,
      code: "SOURCE_NOT_READY",
      retryable: true,
      requestId: "req_123",
    });
  });

  it("branches cleanly on idempotent JSON replay vs live SSE stream", async () => {
    setCsrfToken("csrf_abc");
    const ssePayload = [
      'id: 1\nevent: run.started\ndata: {"v":1,"run_id":"r1","model":"primary","mode":"documents"}\n\n',
      'id: 2\nevent: text.delta\ndata: {"v":1,"run_id":"r1","text":"30 days [S1]."}\n\n',
      'id: 3\nevent: run.completed\ndata: {"v":1,"run_id":"r1","outcome":"answer","message_id":"m1","source_refs":["S1"]}\n\n',
    ].join("");

    const fetchMock = vi
      .fn()
      .mockResolvedValueOnce(
        new Response(
          JSON.stringify({
            run_id: "r_existing",
            state: "completed",
            status_url: "/api/v1/runs/r_existing",
          }),
          { status: 200, headers: { "content-type": "application/json" } }
        )
      )
      .mockResolvedValueOnce(
        new Response(ssePayload, {
          status: 200,
          headers: { "content-type": "text/event-stream" },
        })
      );
    vi.stubGlobal("fetch", fetchMock);

    const replay = await streamLiveChat(
      {
        conversation_id: "cv_1",
        message: "Repeat",
        mode: "chat",
        source_ids: [],
        model: "primary",
        allow_fallback: false,
        output: ["text"],
      },
      { onEvent: () => undefined },
      { idempotencyKey: "idem_1" }
    );
    expect(replay.kind).toBe("idempotent");
    if (replay.kind === "idempotent") {
      expect(replay.replay.run_id).toBe("r_existing");
    }

    const received: string[] = [];
    const streamed = await streamLiveChat(
      {
        conversation_id: "cv_1",
        message: "Fresh",
        mode: "documents",
        source_ids: ["doc_1"],
        model: "primary",
        allow_fallback: false,
        output: ["text", "citations"],
      },
      { onEvent: (ev) => received.push(ev.type) },
      { idempotencyKey: "idem_2" }
    );
    expect(streamed.kind).toBe("streamed");
    expect(received).toEqual(["run.started", "text.delta", "run.completed"]);
  });

  it("polls document status until ready before chatting", async () => {
    const stages = ["queued", "extracting", "ready"];
    let call = 0;
    const seenStages: string[] = [];
    const result = await waitForDocumentsReady(["doc_pdf"], {
      pollIntervalMs: 1,
      timeoutMs: 2_000,
      onStage: (stage) => seenStages.push(stage),
      statusFetcher: async (id) => {
        const stage = stages[Math.min(call++, stages.length - 1)] ?? "ready";
        return {
          id,
          kind: "pdf",
          display_name: "Report.pdf",
          visibility: "active",
          active_revision: stage === "ready" ? 1 : null,
          latest_revision_id: "rev_1",
          latest_revision_number: 1,
          stage,
          page_or_row_count: stage === "ready" ? 4 : null,
          vector_count: stage === "ready" ? 4 : null,
          qdrant_collection: stage === "ready" ? "profile:test" : null,
          error_code: null,
          updated_at: "2026-12-20T00:00:00Z",
        };
      },
    });
    expect(result).toEqual({ ok: true });
    expect(seenStages).toEqual(["queued", "extracting"]);
    expect(call).toBe(3);
  });

  it("fails fast with plain-English message when ingestion stops at NEEDS_OCR", async () => {
    const result = await waitForDocumentsReady(["doc_scan"], {
      pollIntervalMs: 1,
      timeoutMs: 2_000,
      statusFetcher: async (id) => ({
        id,
        kind: "pdf",
        display_name: "Scan.pdf",
        visibility: "active",
        active_revision: null,
        latest_revision_id: "rev_1",
        latest_revision_number: 1,
        stage: "needs_input",
        page_or_row_count: null,
        vector_count: null,
        qdrant_collection: null,
        error_code: "NEEDS_OCR",
        updated_at: "2026-12-20T00:00:00Z",
      }),
    });
    expect(result.ok).toBe(false);
    if (!result.ok) {
      expect(result.code).toBe("NEEDS_OCR");
      expect(result.message).toMatch(/readable text/i);
    }
  });

  it("sends CSRF and Idempotency-Key headers on reindex requests", async () => {
    setCsrfToken("csrf_reindex");
    const fetchMock = vi.fn().mockResolvedValueOnce(
      new Response(JSON.stringify({}), {
        status: 202,
        headers: { "content-type": "application/json" },
      })
    );
    vi.stubGlobal("fetch", fetchMock);

    await reindexDocument("doc_123", "idem_reindex_1");
    const reindexCall = fetchMock.mock.calls[0] as [string, RequestInit];
    expect(reindexCall[0]).toBe("/api/v1/documents/doc_123/reindex");
    const headers = reindexCall[1].headers as Record<string, string>;
    expect(headers["X-CSRF-Token"]).toBe("csrf_reindex");
    expect(headers["Idempotency-Key"]).toBe("idem_reindex_1");
  });

  it("maps slow network and timeout codes to clear user-facing messages", () => {
    expect(friendlyErrorMessage("NETWORK_TIMEOUT")).toBe("Slow internet. Check your connection.");
    expect(friendlyErrorMessage("DEADLINE_EXCEEDED")).toBe(
      "Slow internet. Check your connection and try again."
    );
  });
});
