import { afterEach, describe, expect, it, vi } from "vitest";
import {
  ApiError,
  fetchSession,
  getCsrfToken,
  setCsrfToken,
  streamLiveChat,
  uploadDocument,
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
});
