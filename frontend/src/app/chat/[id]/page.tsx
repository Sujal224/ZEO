"use client";

import { Suspense, use, useCallback, useEffect, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { Menu, PanelLeftOpen } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { ProcessingIndicator } from "@/components/brand/processing-indicator";
import { MarkdownRenderer } from "@/components/content/markdown-renderer";
import { KineticChart } from "@/components/content/kinetic-chart";
import { MermaidDiagram } from "@/components/content/mermaid-diagram";
import { CitationPanel } from "@/components/content/citation-panel";
import {
  useConversationDetailQuery,
  useSessionQuery,
  useUploadDocumentMutation,
  zeoKeys,
} from "@/hooks/use-zeo-api";
import { ApiError, cancelRun, getRun, getRunSource, streamLiveChat } from "@/lib/api";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { CONVERSATION_MESSAGES } from "@/lib/fixtures";
import type {
  ChatMessage,
  CitationRef,
  ModelAlias,
  OutputType,
  ProcessingPhase,
  StreamEvent,
  ZeoMode,
} from "@/lib/schemas";

function mapStageToPhase(name: string): ProcessingPhase {
  const lower = name.toLowerCase();
  if (lower.includes("analyz") || lower.includes("execut") || lower.includes("comput")) {
    return "computation";
  }
  if (lower.includes("generat") || lower.includes("express") || lower.includes("stream")) {
    return "expression";
  }
  return "perception";
}

function ChatPageInner({
  id,
  initialQuery,
  initialSource,
  initialSourceIds,
  initialMode,
  initialModel,
}: {
  id: string;
  initialQuery: string | null;
  initialSource: string | null;
  initialSourceIds: string[];
  initialMode: ZeoMode | null;
  initialModel: ModelAlias | null;
}) {
  const queryClient = useQueryClient();
  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const clearAttachments = useWorkspaceStore((s) => s.clearAttachments);
  const mode = useWorkspaceStore((s) => s.mode);
  const model = useWorkspaceStore((s) => s.model);
  const allowFallback = useWorkspaceStore((s) => s.allowFallback);
  const setProcessingPhase = useWorkspaceStore((s) => s.setProcessingPhase);

  const sessionQuery = useSessionQuery();
  const isFixtureThread = id in CONVERSATION_MESSAGES;
  const isLiveThread = sessionQuery.isLive && !isFixtureThread;
  const detailQuery = useConversationDetailQuery(id, isLiveThread);
  const uploadDoc = useUploadDocumentMutation();

  const [messages, setMessages] = useState<ChatMessage[]>(() => {
    const seeded = CONVERSATION_MESSAGES[id];
    if (seeded) return seeded;
    if (initialQuery && !isLiveThread) {
      return [
        {
          id: "u_init",
          role: "user",
          content: initialQuery,
          status: "complete",
          citations: [],
          tables: [],
          charts: [],
          warnings: [],
          createdAt: new Date().toISOString(),
        },
        {
          id: "a_init",
          role: "assistant",
          outcome: "abstention",
          status: "complete",
          content:
            "No live backend session is active yet. Start `zeo-backend`, establish a session cookie, and reload to stream grounded answers from `/api/v1/chat`" +
            (initialSource ? ` against **${initialSource}**.` : "."),
          citations: [],
          tables: [],
          charts: [],
          warnings: [
            {
              code: "DEPENDENCY_UNAVAILABLE",
              message: "Preview mode — live /api/v1/chat session is not connected.",
            },
          ],
          createdAt: new Date().toISOString(),
        },
      ];
    }
    return [];
  });

  const [isStreaming, setIsStreaming] = useState(false);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [activeCitation, setActiveCitation] = useState<CitationRef | null>(null);
  const [hydratedFromServer, setHydratedFromServer] = useState(false);

  const abortRef = useRef<AbortController | null>(null);
  const activeRunIdRef = useRef<string | null>(null);
  const autoDispatchedRef = useRef(false);

  useEffect(() => {
    if (!isLiveThread || hydratedFromServer || !detailQuery.data) return;
    const loaded: ChatMessage[] = detailQuery.data.messages.map((m) => ({
      id: m.id,
      role: m.role,
      content:
        m.hidden_reason !== null
          ? "This response is hidden because a cited source was removed."
          : m.content,
      outcome: m.outcome ?? undefined,
      status: m.status,
      runId: m.run_id ?? undefined,
      citations: [],
      tables: [],
      charts: [],
      warnings: m.hidden_reason
        ? [{ code: "SOURCE_DELETED", message: "Underlying source was deleted." }]
        : [],
      createdAt: m.created_at,
    }));
    setMessages(loaded);
    setHydratedFromServer(true);
  }, [isLiveThread, hydratedFromServer, detailQuery.data]);

  const applyStreamEvent = useCallback(
    (assistantId: string, event: StreamEvent) => {
      if (event.type === "run.started") {
        activeRunIdRef.current = event.run_id;
        setActiveRunId(event.run_id);
        setMessages((prev) =>
          prev.map((m) => (m.id === assistantId ? { ...m, runId: event.run_id } : m))
        );
        return;
      }

      if (event.type === "stage") {
        setProcessingPhase(mapStageToPhase(event.name));
        return;
      }

      if (event.type === "citation") {
        const cite: CitationRef = {
          ref: event.ref,
          source_id: event.source_id,
          revision: event.revision,
          label: event.label,
          page: event.page,
          locator: event.locator,
          excerpt: event.excerpt,
        };
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  citations: [
                    ...m.citations.filter((existing) => existing.ref !== cite.ref),
                    cite,
                  ],
                }
              : m
          )
        );
        return;
      }

      if (event.type === "text.delta") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId ? { ...m, content: `${m.content}${event.text}` } : m
          )
        );
        return;
      }

      if (event.type === "warning") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  warnings: [...m.warnings, { code: event.code, message: event.message }],
                }
              : m
          )
        );
        return;
      }

      if (event.type === "metrics") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  metrics: {
                    retrieval_ms: event.retrieval_ms ?? null,
                    ttft_ms: event.ttft_ms ?? null,
                    output_tokens: event.output_tokens ?? null,
                  },
                }
              : m
          )
        );
        return;
      }

      if (event.type === "run.completed") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  id: event.message_id || m.id,
                  outcome: event.outcome,
                  status: "complete",
                }
              : m
          )
        );
        return;
      }

      if (event.type === "run.failed") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  status: "interrupted",
                  warnings: [
                    ...m.warnings,
                    {
                      code: event.code,
                      message: event.retryable
                        ? "Run failed with a retryable error."
                        : "Run stopped before completion.",
                    },
                  ],
                }
              : m
          )
        );
        return;
      }

      if (event.type === "run.cancelled") {
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  status: "cancelled",
                  warnings: [
                    ...m.warnings,
                    { code: "CANCELLED", message: `Run cancelled (${event.reason}).` },
                  ],
                }
              : m
          )
        );
      }
    },
    [setProcessingPhase]
  );

  const runLivePrompt = useCallback(
    async (
      promptText: string,
      sourceIds: string[],
      reqMode: ZeoMode,
      reqModel: ModelAlias
    ) => {
      const assistantId = `a_stream_${Date.now()}`;
      const userMsg: ChatMessage = {
        id: `u_${Date.now()}`,
        role: "user",
        content: promptText,
        status: "complete",
        citations: [],
        tables: [],
        charts: [],
        warnings: [],
        createdAt: new Date().toISOString(),
      };
      const assistantPlaceholder: ChatMessage = {
        id: assistantId,
        role: "assistant",
        content: "",
        status: "provisional",
        citations: [],
        tables: [],
        charts: [],
        warnings: [],
        createdAt: new Date().toISOString(),
      };

      setMessages((prev) => [...prev, userMsg, assistantPlaceholder]);
      setIsStreaming(true);
      setProcessingPhase("perception");

      const controller = new AbortController();
      abortRef.current = controller;
      let sawTerminal = false;

      const outputs: OutputType[] =
        reqMode === "analytics"
          ? ["text", "citations", "table"]
          : ["text", "citations"];

      try {
        const result = await streamLiveChat(
          {
            conversation_id: id,
            message: promptText,
            mode: sourceIds.length > 0 && reqMode === "auto" ? "documents" : reqMode,
            source_ids: sourceIds,
            model: reqModel,
            allow_fallback: allowFallback,
            output: outputs,
          },
          {
            onEvent: (event) => {
              if (
                event.type === "run.completed" ||
                event.type === "run.failed" ||
                event.type === "run.cancelled"
              ) {
                sawTerminal = true;
              }
              applyStreamEvent(assistantId, event);
            },
            onGap: (expected, received) => {
              setMessages((prev) =>
                prev.map((m) =>
                  m.id === assistantId
                    ? {
                        ...m,
                        warnings: [
                          ...m.warnings,
                          {
                            code: "STREAM_GAP",
                            message: `Missed SSE sequence ${expected}..${received - 1}; recovering state if needed.`,
                          },
                        ],
                      }
                    : m
                )
              );
            },
          },
          { signal: controller.signal }
        );

        if (result.kind === "idempotent") {
          const run = await getRun(result.replay.run_id);
          sawTerminal = true;
          setMessages((prev) =>
            prev.map((m) =>
              m.id === assistantId
                ? {
                    ...m,
                    runId: run.id,
                    content: run.committed_answer ?? "",
                    outcome:
                      run.outcome === "answer" ||
                      run.outcome === "clarification" ||
                      run.outcome === "abstention" ||
                      run.outcome === "partial"
                        ? run.outcome
                        : undefined,
                    status: run.state === "completed" ? "complete" : "interrupted",
                  }
                : m
            )
          );
        } else if (!sawTerminal && activeRunIdRef.current) {
          // Disconnect recovery: inspect authoritative SQLite run state.
          const recovered = await getRun(activeRunIdRef.current);
          setMessages((prev) =>
            prev.map((m) =>
              m.id === assistantId
                ? {
                    ...m,
                    content: recovered.committed_answer ?? m.content,
                    status:
                      recovered.state === "completed"
                        ? "complete"
                        : recovered.state === "cancelled"
                          ? "cancelled"
                          : "interrupted",
                    warnings:
                      recovered.failure_code
                        ? [
                            ...m.warnings,
                            {
                              code: recovered.failure_code,
                              message: "Recovered run status after stream closed.",
                            },
                          ]
                        : m.warnings,
                  }
                : m
            )
          );
        }
        void queryClient.invalidateQueries({ queryKey: zeoKeys.conversations });
      } catch (err) {
        if (err instanceof DOMException && err.name === "AbortError") {
          return;
        }
        const apiErr = err instanceof ApiError ? err : null;
        setMessages((prev) =>
          prev.map((m) =>
            m.id === assistantId
              ? {
                  ...m,
                  status: "interrupted",
                  content: m.content || "Unable to complete this run.",
                  warnings: [
                    ...m.warnings,
                    {
                      code: apiErr?.code ?? "STREAM_ERROR",
                      message:
                        apiErr?.message ??
                        (err instanceof Error ? err.message : "Streaming error."),
                    },
                  ],
                }
              : m
          )
        );
      } finally {
        setIsStreaming(false);
        setActiveRunId(null);
        activeRunIdRef.current = null;
        abortRef.current = null;
      }
    },
    [id, allowFallback, applyStreamEvent, queryClient, setProcessingPhase]
  );

  // Trigger initial `?q=` prompt once when opening a freshly created live conversation.
  useEffect(() => {
    if (!isLiveThread || !initialQuery || autoDispatchedRef.current) return;
    if (detailQuery.isLoading) return;
    if (detailQuery.data && detailQuery.data.messages.length > 0) return;

    autoDispatchedRef.current = true;
    setHydratedFromServer(true);
    void runLivePrompt(
      initialQuery,
      initialSourceIds,
      initialMode ?? mode,
      initialModel ?? model
    );
  }, [
    isLiveThread,
    initialQuery,
    initialSourceIds,
    initialMode,
    initialModel,
    mode,
    model,
    detailQuery.isLoading,
    detailQuery.data,
    runLivePrompt,
  ]);

  const handleStop = () => {
    const currentRun = activeRunIdRef.current ?? activeRunId;
    if (currentRun && isLiveThread) {
      void cancelRun(currentRun).catch(() => undefined);
    }
    abortRef.current?.abort();
    setIsStreaming(false);
  };

  const handleSend = async ({ prompt, attachments }: { prompt: string; attachments: string[] }) => {
    const text = prompt.trim() || `Inspect ${attachments.join(", ")}`;
    const pendingAttachments = useWorkspaceStore.getState().attachments;
    setDraft("");
    clearAttachments();

    if (isLiveThread) {
      const uploadedIds: string[] = [...initialSourceIds];
      for (const att of pendingAttachments) {
        if (att.file) {
          const uploaded = await uploadDoc.mutateAsync(att.file);
          if (!uploadedIds.includes(uploaded.document_id)) {
            uploadedIds.push(uploaded.document_id);
          }
        } else if (att.id && !att.id.startsWith("att_") && !uploadedIds.includes(att.id)) {
          uploadedIds.push(att.id);
        }
      }
      await runLivePrompt(text, uploadedIds, mode, model);
      return;
    }

    const userMsg: ChatMessage = {
      id: `u_${Date.now()}`,
      role: "user",
      content: text,
      status: "complete",
      citations: [],
      tables: [],
      charts: [],
      warnings: [],
      createdAt: new Date().toISOString(),
    };
    setMessages((prev) => [...prev, userMsg]);
    setIsStreaming(true);

    window.setTimeout(() => {
      setMessages((prev) => [
        ...prev,
        {
          id: `a_${Date.now()}`,
          role: "assistant",
          outcome: "abstention",
          status: "complete",
          content:
            "Backend `/api/v1/chat` is not connected in this preview session. To inspect verified grounded fixtures offline, open **Quarterly revenue** (`Sales.xlsx`) or **Research notes** (`Policy.pdf`) from the sidebar.",
          citations: [],
          tables: [],
          charts: [],
          warnings: [
            {
              code: "DEPENDENCY_UNAVAILABLE",
              message: "No live authenticated session attached.",
            },
          ],
          createdAt: new Date().toISOString(),
        },
      ]);
      setIsStreaming(false);
    }, 800);
  };

  const handleOpenCitation = async (msg: ChatMessage, cite: CitationRef) => {
    setActiveCitation(cite);
    if (isLiveThread && msg.runId && !cite.excerpt) {
      try {
        const fetched = await getRunSource(msg.runId, cite.ref);
        setActiveCitation({
          ...cite,
          locator: JSON.stringify(fetched.locator),
          unavailable: !fetched.available,
        });
      } catch {
        setActiveCitation({ ...cite, unavailable: true });
      }
    }
  };

  return (
    <div className="flex h-dvh w-full overflow-hidden bg-[var(--titanium)]">
      <FocusSidebar />

      <div className="flex min-w-0 flex-1 overflow-hidden">
        <main className="flex min-w-0 flex-1 flex-col">
          {/* Header */}
          <header className="flex h-[76px] shrink-0 items-center justify-between border-b border-[var(--alloy)]/70 px-6 lg:pl-[36px] lg:pr-[40px]">
            <div className="flex items-center gap-3">
              <button
                type="button"
                onClick={() => setMobileSidebarOpen(true)}
                aria-label="Open navigation menu"
                className="inline-flex size-8 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:hidden"
              >
                <Menu className="size-4" />
              </button>
              {sidebarCollapsed && (
                <button
                  type="button"
                  onClick={toggleSidebar}
                  aria-label="Expand sidebar"
                  className="hidden size-8 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:inline-flex"
                >
                  <PanelLeftOpen className="size-4" />
                </button>
              )}
            </div>
            <p className="mono-label truncate">
              {isLiveThread ? "PRIVATE SESSION · LIVE" : "PRIVATE SESSION"}
            </p>
          </header>

          {/* Messages */}
          <div className="scrollable-region flex-1 px-4 py-8 sm:px-8">
            <div className="mx-auto flex w-full max-w-[768px] flex-col gap-8">
              {messages.map((msg) => (
                <article
                  key={msg.id}
                  className={msg.role === "user" ? "flex justify-end" : "flex flex-col"}
                >
                  {msg.role === "user" ? (
                    <div className="max-w-[85%] rounded-[18px] bg-[var(--porcelain)] px-5 py-3.5 text-[16px] leading-[1.5] text-[var(--graphite)]">
                      {msg.content}
                    </div>
                  ) : (
                    <div className="rounded-[18px] bg-[var(--porcelain)] p-6">
                      <div className="mb-3 flex flex-wrap items-center justify-between gap-2">
                        <span className="mono-label text-[11px] uppercase">
                          {msg.status === "provisional"
                            ? "Draft · streaming"
                            : msg.outcome === "abstention"
                              ? "Insufficient evidence"
                              : msg.outcome === "partial"
                                ? "Partial · check citations"
                                : msg.status === "cancelled"
                                  ? "Cancelled"
                                  : msg.status === "interrupted"
                                    ? "Interrupted"
                                    : "ZEO response"}
                          {msg.runId ? ` · ${msg.runId}` : ""}
                        </span>
                        {msg.metrics && (
                          <span className="mono-label text-[11px] tabular-nums">
                            {msg.metrics.retrieval_ms !== null &&
                            msg.metrics.retrieval_ms !== undefined
                              ? `ret ${msg.metrics.retrieval_ms}ms`
                              : ""}
                            {msg.metrics.ttft_ms !== null && msg.metrics.ttft_ms !== undefined
                              ? ` · ttft ${msg.metrics.ttft_ms}ms`
                              : ""}
                            {msg.metrics.output_tokens !== null &&
                            msg.metrics.output_tokens !== undefined
                              ? ` · ${msg.metrics.output_tokens} tok`
                              : ""}
                          </span>
                        )}
                      </div>

                      {msg.content ? (
                        <MarkdownRenderer
                          content={msg.content}
                          citations={msg.citations}
                          onSelectCitation={(c) => void handleOpenCitation(msg, c)}
                        />
                      ) : msg.status === "provisional" ? (
                        <p className="text-[14px] text-[var(--slate)]">Waiting for first token…</p>
                      ) : null}

                      {msg.charts.map((chartItem) => {
                        const matchingTable = msg.tables.find(
                          (t) => t.result_id === chartItem.result_id
                        );
                        if (!matchingTable) return null;
                        return (
                          <KineticChart
                            key={chartItem.result_id}
                            spec={chartItem.spec}
                            table={matchingTable}
                          />
                        );
                      })}

                      {msg.mermaid && (
                        <MermaidDiagram
                          definition={msg.mermaid}
                          caption="Analytics execution pipeline"
                        />
                      )}

                      {msg.citations.length > 0 && (
                        <div className="mt-5 flex flex-wrap items-center gap-2 border-t border-[var(--alloy)]/70 pt-4">
                          <span className="mono-label mr-1 text-[11px] uppercase">Sources</span>
                          {msg.citations.map((c) => (
                            <button
                              key={c.ref}
                              type="button"
                              onClick={() => void handleOpenCitation(msg, c)}
                              className="inline-flex items-center gap-1.5 rounded-[8px] bg-[var(--titanium)] px-2.5 py-1 font-mono text-[12px] text-[var(--graphite)] transition-colors hover:bg-[var(--vermilion)]"
                            >
                              <span className="font-medium">{c.ref}</span>
                              <span className="text-[var(--slate)]">{c.label}</span>
                            </button>
                          ))}
                        </div>
                      )}

                      {msg.warnings.length > 0 && (
                        <div className="mt-4 grid gap-1.5 border-t border-[var(--alloy)]/70 pt-3">
                          {msg.warnings.map((w, idx) => (
                            <p key={idx} className="font-mono text-[12px] text-[var(--slate)]">
                              [{w.code}] {w.message}
                            </p>
                          ))}
                        </div>
                      )}
                    </div>
                  )}
                </article>
              ))}

              {isStreaming && (
                <div className="flex justify-start pl-2">
                  <ProcessingIndicator autoCycle showPauseControl />
                </div>
              )}
            </div>
          </div>

          {/* Persistent composer */}
          <footer className="shrink-0 px-4 pb-5 pt-2 sm:px-8">
            <div className="mx-auto flex w-full max-w-[768px] justify-center">
              <KineticComposer
                forcedState={isStreaming ? "processing" : undefined}
                onSend={(payload) => void handleSend(payload)}
                onStop={handleStop}
              />
            </div>
          </footer>
        </main>

        <CitationPanel citation={activeCitation} onClose={() => setActiveCitation(null)} />
      </div>
    </div>
  );
}

function ChatPageContent({ id }: { id: string }) {
  const searchParams = useSearchParams();
  const initialQuery = searchParams.get("q");
  const initialSource = searchParams.get("src");
  const rawSrcIds = searchParams.get("srcIds");
  const initialSourceIds = rawSrcIds ? rawSrcIds.split(",").filter(Boolean) : [];
  const rawMode = searchParams.get("mode");
  const initialMode =
    rawMode === "auto" ||
    rawMode === "chat" ||
    rawMode === "documents" ||
    rawMode === "analytics" ||
    rawMode === "mixed" ||
    rawMode === "image"
      ? rawMode
      : null;
  const rawModel = searchParams.get("model");
  const initialModel =
    rawModel === "auto" || rawModel === "primary" || rawModel === "alternate"
      ? rawModel
      : null;

  return (
    <ChatPageInner
      key={`${id}:${initialQuery ?? ""}:${initialSource ?? ""}:${rawSrcIds ?? ""}`}
      id={id}
      initialQuery={initialQuery}
      initialSource={initialSource}
      initialSourceIds={initialSourceIds}
      initialMode={initialMode}
      initialModel={initialModel}
    />
  );
}

export default function ChatPage({ params }: { params: Promise<{ id: string }> }) {
  const { id } = use(params);
  return (
    <Suspense
      fallback={
        <div className="flex h-dvh w-full items-center justify-center bg-[var(--titanium)]">
          <ProcessingIndicator phase="perception" />
        </div>
      }
    >
      <ChatPageContent id={id} />
    </Suspense>
  );
}
