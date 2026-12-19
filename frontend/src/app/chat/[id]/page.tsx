"use client";

import { Suspense, use, useState } from "react";
import { useSearchParams } from "next/navigation";
import { Menu, PanelLeftOpen } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { ModelSelector } from "@/components/layout/model-selector";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { ProcessingIndicator } from "@/components/brand/processing-indicator";
import { MarkdownRenderer } from "@/components/content/markdown-renderer";
import { KineticChart } from "@/components/content/kinetic-chart";
import { MermaidDiagram } from "@/components/content/mermaid-diagram";
import { CitationPanel } from "@/components/content/citation-panel";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { CONVERSATION_MESSAGES } from "@/lib/fixtures";
import type { ChatMessage, CitationRef } from "@/lib/schemas";

function ChatPageInner({
  id,
  initialQuery,
  initialSource,
}: {
  id: string;
  initialQuery: string | null;
  initialSource: string | null;
}) {
  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const clearAttachments = useWorkspaceStore((s) => s.clearAttachments);

  const [messages, setMessages] = useState<ChatMessage[]>(() => {
    const seeded = CONVERSATION_MESSAGES[id];
    if (seeded) return seeded;
    if (initialQuery) {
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
            "No live Rust API is connected yet on this frontend branch. Connect `/api/v1/chat` to stream grounded answers for your query" +
            (initialSource ? ` against **${initialSource}**.` : "."),
          citations: [],
          tables: [],
          charts: [],
          warnings: [
            {
              code: "DEPENDENCY_UNAVAILABLE",
              message: "Frontend UI preview mode — backend API endpoint /api/v1/chat is offline.",
            },
          ],
          createdAt: new Date().toISOString(),
        },
      ];
    }
    return [];
  });

  const [isStreaming, setIsStreaming] = useState(false);
  const [activeCitation, setActiveCitation] = useState<CitationRef | null>(null);

  const handleSend = ({ prompt, attachments }: { prompt: string; attachments: string[] }) => {
    const userMsg: ChatMessage = {
      id: `u_${Date.now()}`,
      role: "user",
      content: prompt || `Inspect ${attachments.join(", ")}`,
      status: "complete",
      citations: [],
      tables: [],
      charts: [],
      warnings: [],
      createdAt: new Date().toISOString(),
    };
    setMessages((prev) => [...prev, userMsg]);
    setDraft("");
    clearAttachments();
    setIsStreaming(true);

    // Show the exact Figma Processing phase indicator briefly, then emit honest typed status
    // (obeying Agent.md rule 3: never simulate fake backend success on real unbacked requests).
    const timer = window.setTimeout(() => {
      setMessages((prev) => [
        ...prev,
        {
          id: `a_${Date.now()}`,
          role: "assistant",
          outcome: "abstention",
          status: "complete",
          content:
            "Backend `/api/v1/chat` is not running yet. To verify the complete grounded fixtures in the UI, open **Quarterly revenue** (`Sales.xlsx`) or **Research notes** (`Policy.pdf`) from the sidebar.",
          citations: [],
          tables: [],
          charts: [],
          warnings: [
            {
              code: "DEPENDENCY_UNAVAILABLE",
              message: "No live retrieval or chat provider attached in this frontend-only build.",
            },
          ],
          createdAt: new Date().toISOString(),
        },
      ]);
      setIsStreaming(false);
    }, 1620);

    return () => window.clearTimeout(timer);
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
              <ModelSelector />
            </div>
            <p className="mono-label truncate">PRIVATE SESSION</p>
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
                          {msg.outcome === "abstention" ? "Insufficient evidence" : "ZEO response"}
                          {msg.runId ? ` · ${msg.runId}` : ""}
                        </span>
                        {msg.metrics && (
                          <span className="mono-label text-[11px] tabular-nums">
                            {msg.metrics.retrieval_ms ? `ret ${msg.metrics.retrieval_ms}ms` : ""}
                            {msg.metrics.ttft_ms ? ` · ttft ${msg.metrics.ttft_ms}ms` : ""}
                          </span>
                        )}
                      </div>

                      <MarkdownRenderer
                        content={msg.content}
                        citations={msg.citations}
                        onSelectCitation={setActiveCitation}
                      />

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
                              onClick={() => setActiveCitation(c)}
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
                onSend={handleSend}
                onStop={() => setIsStreaming(false)}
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
  return (
    <ChatPageInner
      key={`${id}:${initialQuery ?? ""}:${initialSource ?? ""}`}
      id={id}
      initialQuery={initialQuery}
      initialSource={initialSource}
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
