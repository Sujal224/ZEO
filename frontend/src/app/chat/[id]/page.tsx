"use client";

import { Suspense, use, useCallback, useEffect, useRef, useState } from "react";
import { useSearchParams } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { motion } from "motion/react";
import { Check, Copy, Menu, PanelLeftOpen, RotateCcw } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { ProcessingIndicator } from "@/components/brand/processing-indicator";
import { MarkdownRenderer } from "@/components/content/markdown-renderer";
import { KineticChart } from "@/components/charts/kinetic-chart";
import { ResultTable } from "@/components/analytics/result-table";
import { WorkbookControls } from "@/components/analytics/workbook-controls";
import { ConfirmationCard, FormulaWarningCard } from "@/components/analytics/confirmation-card";
import { KpiSummaryCard } from "@/components/analytics/kpi-summary-card";
import { CompositeAnalyticsView } from "@/components/analytics/composite-analytics-view";
import { SensitivityTable } from "@/components/analytics/sensitivity-table";
import { MermaidDiagram } from "@/components/content/mermaid-diagram";
import { CitationPanel } from "@/components/content/citation-panel";
import { reduceAssistantStreamEvent } from "@/lib/analytics/reducer";
import { useActiveSources } from "@/hooks/use-active-sources";
import {
  useConversationDetailQuery,
  useSessionQuery,
  useUploadDocumentMutation,
  zeoKeys,
} from "@/hooks/use-zeo-api";
import {
  ApiError,
  cancelRun,
  friendlyErrorMessage,
  generateIdempotencyKey,
  getRun,
  getRunSource,
  streamLiveChat,
  waitForDocumentsReady,
} from "@/lib/api";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { CONVERSATION_MESSAGES } from "@/lib/fixtures";
import { KINETIC_EASE } from "@/lib/motion";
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

function statusNoteForMessage(msg: ChatMessage): string | null {
  if (msg.status === "provisional") return null;
  if (msg.outcome === "abstention") return "Insufficient evidence in selected sources";
  if (msg.outcome === "partial") return "Partial answer — check cited sources";
  if (msg.status === "cancelled") return "Stopped";
  if (msg.status === "interrupted") return "Couldn't finish response";
  return null;
}

function ChatPageInner({
  id,
  initialQuery,
  initialSourceIds,
  initialMode,
  initialModel,
}: {
  id: string;
  initialQuery: string | null;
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
  const selectedSheetIdsByDoc = useWorkspaceStore((s) => s.selectedSheetIdsByDoc);
  const setSelectedSheetIds = useWorkspaceStore((s) => s.setSelectedSheetIds);

  const sessionQuery = useSessionQuery();
  const isFixtureThread = id in CONVERSATION_MESSAGES;
  const isLiveThread = sessionQuery.isLive && !isFixtureThread;
  const detailQuery = useConversationDetailQuery(id, isLiveThread);
  const uploadDoc = useUploadDocumentMutation();

  const [localMessages, setLocalMessages] = useState<ChatMessage[] | null>(() => {
    const seeded = CONVERSATION_MESSAGES[id];
    if (seeded) return seeded;
    if (initialQuery && id.startsWith("conv-") && !isLiveThread) {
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
          outcome: "clarification",
          status: "interrupted",
          content: "The assistant is temporarily unavailable. Please try again in a moment.",
          citations: [],
          tables: [],
          charts: [],
          warnings: [],
          createdAt: new Date().toISOString(),
        },
      ];
    }
    return null;
  });

  const serverMessages: ChatMessage[] =
    isLiveThread && detailQuery.data
      ? detailQuery.data.messages.map((m) => ({
          id: m.id,
          role: m.role,
          content:
            m.hidden_reason !== null
              ? "This response is hidden because a cited source was removed."
              : m.content,
          outcome: m.outcome ?? undefined,
          status: m.status,
          runId: m.run_id ?? undefined,
          citations: m.citations,
          tables: m.reports.flatMap((r) => (r.table ? [r.table] : [])),
          charts: m.reports.flatMap((r) => (r.chart ? [r.chart] : [])),
          compositeDashboard: m.reports.find((r) => r.composite)?.composite ?? undefined,
          sensitivityTables: m.reports.flatMap((r) => (r.sensitivity ? [r.sensitivity] : [])),
          warnings: m.hidden_reason
            ? [{ code: "SOURCE_DELETED", message: "Underlying source was removed." }]
            : [],
          createdAt: m.created_at,
        }))
      : [];

  const messages = localMessages ?? serverMessages;
  const serverMessagesRef = useRef<ChatMessage[]>(serverMessages);
  useEffect(() => {
    serverMessagesRef.current = serverMessages;
  });

  const setMessages = useCallback(
    (updater: (prev: ChatMessage[]) => ChatMessage[]) => {
      setLocalMessages((prev) => updater(prev ?? serverMessagesRef.current));
    },
    []
  );

  const [isStreaming, setIsStreaming] = useState(false);
  const [preparingSourceLabel, setPreparingSourceLabel] = useState<string | null>(null);
  const [activeRunId, setActiveRunId] = useState<string | null>(null);
  const [activeCitation, setActiveCitation] = useState<CitationRef | null>(null);
  const [copiedId, setCopiedId] = useState<string | null>(null);

  const abortRef = useRef<AbortController | null>(null);
  const activeRunIdRef = useRef<string | null>(null);
  const { activeSourceIds, activeFiles, updateSources, resolveAttachedSources } = useActiveSources({
    initialSourceIds,
    enabled: isLiveThread,
    uploadFile: (file) => uploadDoc.mutateAsync(file),
  });
  const autoDispatchedRef = useRef(false);
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const copyTimerRef = useRef<number | null>(null);

  const scrollToBottomIfNear = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const distanceFromBottom = el.scrollHeight - el.scrollTop - el.clientHeight;
    if (distanceFromBottom < 200) {
      el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
    }
  }, []);

  useEffect(() => {
    return () => {
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
    };
  }, []);

  const applyStreamEvent = useCallback(
    (assistantId: string, event: StreamEvent) => {
      if (event.type === "run.started") {
        activeRunIdRef.current = event.run_id;
        setActiveRunId(event.run_id);
      }
      if (event.type === "stage") {
        setProcessingPhase(mapStageToPhase(event.name));
        return;
      }
      let shouldScroll = false;
      setMessages((prev) =>
        prev.map((m) => {
          if (m.id !== assistantId) return m;
          const { message, effects } = reduceAssistantStreamEvent(m, event, friendlyErrorMessage);
          if (effects.scrollToBottom) shouldScroll = true;
          return message;
        })
      );
      if (shouldScroll) {
        scrollToBottomIfNear();
      }
    },
    [scrollToBottomIfNear, setMessages, setProcessingPhase]
  );

  const runLivePrompt = useCallback(
    async (
      promptText: string,
      sourceIds: string[],
      reqMode: ZeoMode,
      reqModel: ModelAlias,
      options?: { replaceAssistantId?: string; sheetIdsOverride?: string[] }
    ) => {
      const assistantId = `a_stream_${Date.now()}`;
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

      if (options?.replaceAssistantId) {
        const targetId = options.replaceAssistantId;
        setMessages((prev) =>
          prev.map((m) => (m.id === targetId ? assistantPlaceholder : m))
        );
      } else {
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
        setMessages((prev) => [...prev, userMsg, assistantPlaceholder]);
        window.requestAnimationFrame(() => {
          const el = scrollRef.current;
          if (el) el.scrollTo({ top: el.scrollHeight, behavior: "smooth" });
        });
      }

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
        if (sourceIds.length > 0) {
          setPreparingSourceLabel("Preparing file…");
          const readiness = await waitForDocumentsReady(sourceIds, {
            signal: controller.signal,
            onStage: (_stage, displayName) => {
              setPreparingSourceLabel(
                displayName ? `Preparing ${displayName}…` : "Preparing file…"
              );
            },
          });
          setPreparingSourceLabel(null);
          if (!readiness.ok) {
            setMessages((prev) =>
              prev.map((m) =>
                m.id === assistantId
                  ? {
                      ...m,
                      status: "interrupted",
                      warnings: [
                        ...m.warnings,
                        {
                          code: readiness.code,
                          message: readiness.message,
                        },
                      ],
                    }
                  : m
              )
            );
            return;
          }
        }

        const singleSourceId = sourceIds.length === 1 ? sourceIds[0] : undefined;
        const explicitSheetIds =
          options?.sheetIdsOverride ??
          (singleSourceId ? selectedSheetIdsByDoc[singleSourceId] : undefined);

        const result = await streamLiveChat(
          {
            conversation_id: id,
            message: promptText,
            mode: reqMode,
            source_ids: sourceIds,
            ...(explicitSheetIds && explicitSheetIds.length > 0
              ? { sheet_ids: explicitSheetIds }
              : {}),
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
            onGap: () => {
              // Quietly reconcile terminal state once stream closes.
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
                    warnings: recovered.failure_code
                      ? [
                          ...m.warnings,
                          {
                            code: recovered.failure_code,
                            message: friendlyErrorMessage(recovered.failure_code),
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
                  content: m.content || "",
                  warnings: [
                    ...m.warnings,
                    {
                      code: apiErr?.code ?? "STREAM_ERROR",
                      message:
                        apiErr?.message ??
                        "The assistant is temporarily unavailable. Please try again in a moment.",
                    },
                  ],
                }
              : m
          )
        );
      } finally {
        setPreparingSourceLabel(null);
        setIsStreaming(false);
        setActiveRunId(null);
        activeRunIdRef.current = null;
        abortRef.current = null;
      }
    },
    [
      id,
      allowFallback,
      applyStreamEvent,
      queryClient,
      selectedSheetIdsByDoc,
      setMessages,
      setProcessingPhase,
    ]
  );

  useEffect(() => {
    if (!isLiveThread || !initialQuery || autoDispatchedRef.current) return;
    if (!detailQuery.data || detailQuery.data.messages.length > 0) return;

    const timer = window.setTimeout(() => {
      autoDispatchedRef.current = true;
      void runLivePrompt(
        initialQuery,
        initialSourceIds,
        initialMode ?? mode,
        initialModel ?? model
      );
    }, 0);
    return () => window.clearTimeout(timer);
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

  const handleCopyResponse = async (msg: ChatMessage) => {
    if (!msg.content.trim()) return;
    try {
      await navigator.clipboard.writeText(msg.content);
      setCopiedId(msg.id);
      if (copyTimerRef.current !== null) {
        window.clearTimeout(copyTimerRef.current);
      }
      copyTimerRef.current = window.setTimeout(() => setCopiedId(null), 1800);
    } catch {
      // Clipboard API unavailable in restricted contexts.
    }
  };

  const handleRetryResponse = async (assistantIndex: number, assistantMsg: ChatMessage) => {
    if (isStreaming) return;
    let promptText = "";
    for (let i = assistantIndex - 1; i >= 0; i -= 1) {
      const candidate = messages[i];
      if (candidate?.role === "user" && candidate.content.trim()) {
        promptText = candidate.content.trim();
        break;
      }
    }
    if (!promptText) return;

    if (isLiveThread) {
      await runLivePrompt(promptText, activeSourceIds, mode, model, {
        replaceAssistantId: assistantMsg.id,
      });
      return;
    }

    setMessages((prev) =>
      prev.map((m) =>
        m.id === assistantMsg.id
          ? {
              ...m,
              content: "",
              status: "provisional",
              warnings: [],
            }
          : m
      )
    );
    setIsStreaming(true);
    window.setTimeout(() => {
      setMessages((prev) =>
        prev.map((m) =>
          m.id === assistantMsg.id
            ? {
                ...m,
                outcome: "clarification",
                status: "interrupted",
                content: "The assistant is temporarily unavailable. Please try again in a moment.",
              }
            : m
        )
      );
      setIsStreaming(false);
    }, 350);
  };

  const handleSend = async ({ prompt, attachments }: { prompt: string; attachments: string[] }) => {
    const text = prompt.trim() || `Inspect ${attachments.join(", ")}`;
    const pendingAttachments = useWorkspaceStore.getState().attachments;
    setDraft("");
    clearAttachments();

    if (isLiveThread) {
      let uploadedIds: string[];
      try {
        uploadedIds = await resolveAttachedSources(pendingAttachments);
      } catch (err) {
        const apiErr = err instanceof ApiError ? err : null;
        setMessages((prev) => [
          ...prev,
          {
            id: generateIdempotencyKey("u"),
            role: "user",
            content: text,
            status: "complete",
            citations: [],
            tables: [],
            charts: [],
            warnings: [],
            createdAt: new Date().toISOString(),
          },
          {
            id: generateIdempotencyKey("a_err"),
            role: "assistant",
            content: "",
            status: "interrupted",
            citations: [],
            tables: [],
            charts: [],
            warnings: [
              {
                code: apiErr?.code ?? "UPLOAD_ERROR",
                message:
                  apiErr?.message ??
                  "This file couldn't be uploaded. Please try again.",
              },
            ],
            createdAt: new Date().toISOString(),
          },
        ]);
        return;
      }
      if (pendingAttachments.length) updateSources(uploadedIds);
      await runLivePrompt(text, uploadedIds, mode, model);
      return;
    }

    const userMsg: ChatMessage = {
      id: generateIdempotencyKey("u"),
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
          id: generateIdempotencyKey("a"),
          role: "assistant",
          outcome: "clarification",
          status: "interrupted",
          content: "The assistant is temporarily unavailable. Please try again in a moment.",
          citations: [],
          tables: [],
          charts: [],
          warnings: [],
          createdAt: new Date().toISOString(),
        },
      ]);
      setIsStreaming(false);
    }, 400);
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

  const conversationTitle =
    detailQuery.data?.title?.trim() ||
    (isFixtureThread && id === "quarterly-revenue"
      ? "Quarterly revenue"
      : isFixtureThread && id === "research-notes"
        ? "Research notes"
        : "");

  return (
    <div className="flex h-dvh w-full overflow-hidden bg-[var(--titanium)]">
      <FocusSidebar />

      <div className="flex min-w-0 flex-1 overflow-hidden">
        <main className="relative flex min-w-0 flex-1 flex-col">
          {/* Quiet minimal header */}
          <header className="flex h-[58px] shrink-0 items-center justify-between border-b border-[var(--alloy)]/45 px-5 lg:px-8">
            <div className="flex min-w-0 items-center gap-3">
              <button
                type="button"
                onClick={() => setMobileSidebarOpen(true)}
                aria-label="Open navigation menu"
                className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:hidden"
              >
                <Menu className="size-4" />
              </button>
              {sidebarCollapsed && (
                <button
                  type="button"
                  onClick={toggleSidebar}
                  aria-label="Expand sidebar"
                  className="hidden size-8 shrink-0 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:inline-flex"
                >
                  <PanelLeftOpen className="size-4" />
                </button>
              )}
              {conversationTitle && (
                <h1 className="truncate font-sans text-[14px] font-medium tracking-[-0.015em] text-[var(--graphite)]/85">
                  {conversationTitle}
                </h1>
              )}
            </div>
          </header>

          {/* Calm editorial message feed */}
          <div
            ref={scrollRef}
            className="scrollable-region flex-1 px-4 pb-8 pt-8 sm:px-8 sm:pt-10"
          >
            <div className="mx-auto flex w-full max-w-[740px] flex-col gap-9">
              {messages.map((msg, msgIndex) => {
                const statusNote = statusNoteForMessage(msg);
                const hasPrecedingUser =
                  msg.role === "assistant" &&
                  messages.slice(0, msgIndex).some((m) => m.role === "user");
                const isCopied = copiedId === msg.id;

                return (
                  <motion.article
                    key={msg.id}
                    initial={{ opacity: 0, y: 6 }}
                    animate={{ opacity: 1, y: 0 }}
                    transition={{ duration: 0.22, ease: KINETIC_EASE }}
                    className={
                      msg.role === "user"
                        ? "flex justify-end"
                        : "group/msg flex flex-col items-start"
                    }
                  >
                    {msg.role === "user" ? (
                      <div className="max-w-[78%] rounded-[20px] bg-[var(--porcelain)] px-5 py-3 text-[15.5px] leading-[1.48] tracking-[-0.01em] text-[var(--graphite)] shadow-[0_1px_2px_rgba(28,34,36,0.03)]">
                        {msg.content}
                      </div>
                    ) : (
                      <div className="w-full min-w-0">
                        {statusNote && (
                          <p className="mb-2 text-[12px] font-medium tracking-[0.01em] text-[var(--slate)]">
                            {statusNote}
                          </p>
                        )}

                        {msg.content ? (
                          <MarkdownRenderer
                            content={msg.content}
                            citations={msg.citations}
                            onSelectCitation={(c) => void handleOpenCitation(msg, c)}
                          />
                        ) : msg.status === "provisional" ? (
                          <div className="py-1">
                            <ProcessingIndicator autoCycle />
                            {preparingSourceLabel && (
                              <p className="mt-1.5 text-[12px] text-[var(--slate)]">
                                {preparingSourceLabel}
                              </p>
                            )}
                          </div>
                        ) : null}

                        {(msg.formulaWarnings ?? []).map((fw) => (
                          <FormulaWarningCard
                            key={`${fw.document_id}:${fw.sheet_id}`}
                            warning={fw}
                            disabled={isStreaming}
                          />
                        ))}

                        {(msg.financialSummaries ?? []).map((summary) => (
                          <KpiSummaryCard key={summary.result_id} summary={summary} />
                        ))}

                        {msg.compositeDashboard && (
                          <CompositeAnalyticsView dashboard={msg.compositeDashboard} />
                        )}

                        {(msg.sensitivityTables ?? []).map((sens, sIdx) => (
                          <SensitivityTable
                            key={sens.result_id ?? `${msg.id}_sens_${sIdx}`}
                            table={sens}
                          />
                        ))}

                        {(msg.clarifications ?? []).map((clar, cIdx) => (
                          <ConfirmationCard
                            key={`${msg.id}_clar_${cIdx}`}
                            clarification={clar}
                            disabled={isStreaming}
                            onSelectOption={(opt) => {
                              const singleDocId =
                                activeSourceIds.length === 1 ? activeSourceIds[0] : undefined;
                              if (opt.sheet_ids && opt.sheet_ids.length > 0 && singleDocId) {
                                setSelectedSheetIds(singleDocId, opt.sheet_ids);
                              }
                              void runLivePrompt(opt.prompt, activeSourceIds, mode, model, {
                                sheetIdsOverride: opt.sheet_ids,
                              });
                            }}
                          />
                        ))}

                        {!msg.compositeDashboard &&
                          msg.tables
                            .filter((t) => !msg.charts.some((c) => c.result_id === t.result_id))
                            .map((table) => <ResultTable key={table.result_id} table={table} />)}
                        {!msg.compositeDashboard &&
                          msg.charts.map((chartItem) => {
                          const matchingTable = msg.tables.find(
                            (t) => t.result_id === chartItem.result_id
                          );
                          if (!matchingTable) return null;
                          return (
                            <div
                              key={chartItem.result_id}
                              className="mt-5 rounded-[16px] bg-[var(--porcelain)] p-4 shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/40"
                            >
                              <KineticChart spec={chartItem.spec} table={matchingTable} />
                            </div>
                          );
                        })}

                        {msg.mermaid && (
                          <div className="mt-5 rounded-[16px] bg-[var(--porcelain)] p-4 shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/40">
                            <MermaidDiagram
                              definition={msg.mermaid}
                              caption="Analytics execution pipeline"
                            />
                          </div>
                        )}

                        {msg.warnings.length > 0 && (
                          <div className="mt-3 grid gap-1">
                            {msg.warnings.map((w, idx) => (
                              <p
                                key={idx}
                                className="text-[13px] leading-[1.5] text-[var(--slate)]"
                              >
                                {w.message}
                              </p>
                            ))}
                          </div>
                        )}

                        {/* Quiet action bar: Copy, Retry, and inline Sources */}
                        {msg.status !== "provisional" && (
                          <div className="mt-3.5 flex flex-wrap items-center gap-1">
                            {msg.content.trim().length > 0 && (
                              <button
                                type="button"
                                onClick={() => void handleCopyResponse(msg)}
                                aria-label={isCopied ? "Response copied" : "Copy response"}
                                title={isCopied ? "Copied" : "Copy"}
                                className="inline-flex h-[28px] items-center gap-1.5 rounded-[7px] px-2 text-[12px] font-medium text-[var(--slate)] transition-colors duration-150 hover:bg-[var(--porcelain)] hover:text-[var(--graphite)]"
                              >
                                {isCopied ? (
                                  <Check className="size-3.5" aria-hidden="true" />
                                ) : (
                                  <Copy className="size-3.5" aria-hidden="true" />
                                )}
                                <span>{isCopied ? "Copied" : "Copy"}</span>
                              </button>
                            )}

                            {hasPrecedingUser && !isStreaming && (
                              <button
                                type="button"
                                onClick={() => void handleRetryResponse(msgIndex, msg)}
                                aria-label="Retry response"
                                title="Retry"
                                className="inline-flex h-[28px] items-center gap-1.5 rounded-[7px] px-2 text-[12px] font-medium text-[var(--slate)] transition-colors duration-150 hover:bg-[var(--porcelain)] hover:text-[var(--graphite)]"
                              >
                                <RotateCcw className="size-3.5" aria-hidden="true" />
                                <span>Retry</span>
                              </button>
                            )}

                            {msg.citations.length > 0 && (
                              <div className="ml-1 flex flex-wrap items-center gap-1.5">
                                {msg.citations.map((c) => (
                                  <button
                                    key={c.ref}
                                    type="button"
                                    onClick={() => void handleOpenCitation(msg, c)}
                                    className="inline-flex h-[26px] items-center gap-1.5 rounded-full bg-[var(--porcelain)] px-2.5 font-mono text-[11px] text-[var(--graphite)] ring-1 ring-[var(--alloy)]/55 transition-colors duration-150 hover:bg-[var(--graphite)] hover:text-[var(--porcelain)] hover:ring-[var(--graphite)]"
                                  >
                                    <span className="font-medium">{c.ref}</span>
                                    <span className="opacity-70">{c.label}</span>
                                  </button>
                                ))}
                              </div>
                            )}
                          </div>
                        )}
                      </div>
                    )}
                  </motion.article>
                );
              })}

              {isStreaming &&
                messages[messages.length - 1]?.role !== "assistant" && (
                  <div className="flex justify-start">
                    <ProcessingIndicator autoCycle />
                  </div>
                )}
            </div>
          </div>

          {/* Persistent composer with translucent top fade */}
          <footer className="relative shrink-0 px-4 pb-5 pt-2 sm:px-8">
            <div
              aria-hidden="true"
              className="pointer-events-none absolute inset-x-0 -top-8 h-8 bg-gradient-to-t from-[var(--titanium)] to-transparent"
            />
            {isLiveThread &&
              activeSourceIds.length > 0 &&
              (() => {
                const activeSheetIndex = activeFiles.findIndex((f) => {
                  const k = f.data?.kind;
                  return k === "xlsx" || k === "csv";
                });
                if (activeSheetIndex === -1) return null;
                const docId = activeSourceIds[activeSheetIndex];
                if (!docId) return null;
                const docName = activeFiles[activeSheetIndex]?.data?.display_name ?? "Workbook";
                return (
                  <WorkbookControls
                    documentId={docId}
                    documentName={docName}
                    enabled={isLiveThread}
                    disabled={isStreaming || uploadDoc.isPending}
                  />
                );
              })()}
            {isLiveThread && activeSourceIds.length > 0 && (
              <div className="relative mx-auto mb-2 flex max-w-[740px] gap-2 overflow-x-auto" aria-label="Selected files">
                {activeSourceIds.map((sourceId, index) => {
                  const name = activeFiles[index]?.data?.display_name ?? `File ${index + 1}`;
                  return (
                    <button
                      key={sourceId}
                      type="button"
                      className="max-w-[240px] shrink-0 truncate rounded-full border border-[var(--alloy)] px-3 py-1 text-xs"
                      disabled={isStreaming || uploadDoc.isPending}
                      aria-label={`Detach ${name}`}
                      onClick={() => updateSources(activeSourceIds.filter((item) => item !== sourceId))}
                    >
                      {name} ×
                    </button>
                  );
                })}
              </div>
            )}
            <div className="mx-auto flex w-full max-w-[740px] justify-center">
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
      key={id}
      id={id}
      initialQuery={initialQuery}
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
