"use client";

import { useState, useSyncExternalStore } from "react";
import { useRouter } from "next/navigation";
import { motion } from "motion/react";
import { FileText, FlaskConical, Layers, Menu, PanelLeftOpen, PenLine } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { DirectionalMark, IncognitoMark } from "@/components/brand/directional-mark";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import {
  useCreateConversationMutation,
  useSessionQuery,
  useUploadDocumentMutation,
} from "@/hooks/use-zeo-api";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import { useWorkspaceStore } from "@/stores/workspace-store";

function getClientGreeting(): string {
  const hour = new Date().getHours();
  if (hour < 12) return "Good Morning";
  if (hour < 17) return "Good Afternoon";
  return "Good Evening";
}

function getServerGreeting(): string {
  return "Good Afternoon";
}

function subscribeNoop(): () => void {
  return () => undefined;
}

/**
 * Primary workspace matching Figma `01 / Home Workspace` (3:2) and `05 / Mobile Home` (8:124).
 */
export default function FocusWorkspacePage() {
  const router = useRouter();
  const [dispatchError, setDispatchError] = useState<string | null>(null);
  const greeting = useSyncExternalStore(subscribeNoop, getClientGreeting, getServerGreeting);

  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);
  const setMode = useWorkspaceStore((s) => s.setMode);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const addAttachment = useWorkspaceStore((s) => s.addAttachment);
  const addConversation = useWorkspaceStore((s) => s.addConversation);
  const clearAttachments = useWorkspaceStore((s) => s.clearAttachments);
  const setComposerState = useWorkspaceStore((s) => s.setComposerState);
  const mode = useWorkspaceStore((s) => s.mode);
  const model = useWorkspaceStore((s) => s.model);

  const sessionQuery = useSessionQuery();
  const createConv = useCreateConversationMutation();
  const uploadDoc = useUploadDocumentMutation();

  const rawName = sessionQuery.data?.display_name?.trim() ?? "";
  const firstName = rawName.split(/\s+/)[0] ?? "";
  const headline = firstName ? `${greeting}, ${firstName}.` : `${greeting}.`;

  const handleSend = async ({ prompt, attachments }: { prompt: string; attachments: string[] }) => {
    setDispatchError(null);
    const trimmed = prompt.trim() || "Analyze attached source.";
    const title = trimmed.length > 48 ? `${trimmed.slice(0, 48)}…` : trimmed;
    const currentAttachments = useWorkspaceStore.getState().attachments;

    if (sessionQuery.isLive) {
      setComposerState("processing");
      try {
        const uploadedIds: string[] = [];
        for (const att of currentAttachments) {
          if (att.file) {
            const uploaded = await uploadDoc.mutateAsync(att.file);
            uploadedIds.push(uploaded.document_id);
          } else if (att.id && !att.id.startsWith("att_")) {
            uploadedIds.push(att.id);
          }
        }

        const created = await createConv.mutateAsync(title);
        const params = new URLSearchParams({
          q: trimmed,
          mode,
          model,
        });
        if (uploadedIds.length > 0) {
          params.set("srcIds", uploadedIds.join(","));
        }
        setDraft("");
        clearAttachments();
        setComposerState("idle");
        router.push(`/chat/${created.id}?${params.toString()}`);
        return;
      } catch (err) {
        setComposerState("attached");
        setDispatchError(
          err instanceof Error ? err.message : "Couldn't send your message. Please try again."
        );
        return;
      }
    }

    const id = `conv-${Date.now()}`;
    addConversation({
      id,
      index: "00",
      title: trimmed.length > 28 ? `${trimmed.slice(0, 28)}…` : trimmed,
      sourceLabel: attachments[0] ?? "General chat",
      lastOpened: "Just now",
      mode,
    });
    const encodedPrompt = encodeURIComponent(trimmed);
    const encodedSource = encodeURIComponent(attachments[0] ?? "");
    setDraft("");
    clearAttachments();
    router.push(`/chat/${id}?q=${encodedPrompt}${encodedSource ? `&src=${encodedSource}` : ""}`);
  };

  const starterCards = [
    {
      title: "Documents",
      desktopCopy: "Read PDFs and Word files with citations.",
      mobileCopy: "Ask PDFs with citations.",
      icon: FileText,
      onClick: () => {
        setMode("documents");
        if (!sessionQuery.isLive) {
          addAttachment({ id: "doc_policy", name: "Policy.pdf", revision: 3 });
        }
        setDraft("What is the return window for unopened items?");
      },
    },
    {
      title: "Data",
      desktopCopy: "Exact spreadsheet math and clear charts.",
      mobileCopy: "Spreadsheet math & charts.",
      icon: Layers,
      onClick: () => {
        setMode("analytics");
        if (!sessionQuery.isLive) {
          addAttachment({ id: "ds_sales", name: "Sales.xlsx", revision: 1 });
        }
        setDraft("Chart revenue by calendar quarter for 2026.");
      },
    },
    {
      title: "Compare",
      desktopCopy: "Cross-check numbers against written rules.",
      mobileCopy: "Cross-check sources.",
      icon: PenLine,
      onClick: () => {
        setMode("mixed");
        setDraft("Compare Q2 revenue against the margin floor in our quarterly memo.");
      },
    },
    {
      title: "Research",
      desktopCopy: "Synthesize answers strictly from your files.",
      mobileCopy: "Grounded Q&A answers.",
      icon: FlaskConical,
      onClick: () => {
        setMode("auto");
        setDraft("Summarize key risks and action items across my uploaded files.");
      },
    },
  ];

  return (
    <div className="flex min-h-dvh w-full bg-[var(--paper-surface)]">
      <FocusSidebar />

      <main className="paper-tex [--paper-tex-opacity:0.88] max-sm:[--paper-tex-opacity:0.92] relative flex min-h-dvh min-w-0 flex-1 flex-col bg-[var(--paper-surface)]">
        {/* Top bar — mobile hamburger + wordmark, right Incognito + PRIVATE SESSION */}
        <header className="flex h-[68px] shrink-0 items-center justify-between px-5 sm:h-[76px] lg:pl-8 lg:pr-11">
          <div className="flex items-center gap-3">
            <button
              type="button"
              onClick={() => setMobileSidebarOpen(true)}
              aria-label="Open navigation menu"
              className="inline-flex size-9 items-center justify-center rounded-[8px] text-[var(--paper-ink)] hover:bg-[var(--paper-bg)]/80 lg:hidden"
            >
              <Menu className="size-[19px]" strokeWidth={1.6} />
            </button>
            <span className="lg:hidden">
              <ZeoWordmark height={23} />
            </span>
            {sidebarCollapsed && (
              <button
                type="button"
                onClick={toggleSidebar}
                aria-label="Expand sidebar"
                className="hidden size-9 items-center justify-center rounded-[8px] text-[var(--paper-ink)] hover:bg-[var(--paper-bg)]/80 lg:inline-flex"
              >
                <PanelLeftOpen className="size-[17px]" strokeWidth={1.6} />
              </button>
            )}
          </div>

          <p className="mono-label inline-flex items-center gap-2 whitespace-nowrap text-[11px] uppercase tracking-[0.06em] text-[var(--paper-muted)]">
            <IncognitoMark className="text-[var(--paper-muted)]" />
            <span>
              PRIVATE<span className="hidden sm:inline"> SESSION</span>
            </span>
          </p>
        </header>

        {/* Centered hero greeting + 4 tactile starter cards */}
        <section className="flex flex-1 flex-col items-center justify-center px-4 pb-8 pt-6 sm:px-8 sm:pt-4">
          <motion.div
            initial={{ opacity: 0, y: 10, scale: 0.96 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            transition={{ duration: 0.36, ease: KINETIC_EASE }}
          >
            <span className="hidden sm:inline-block">
              <DirectionalMark height={52} tone="paper" />
            </span>
            <span className="sm:hidden">
              <DirectionalMark height={42} tone="paper" />
            </span>
          </motion.div>

          <motion.h1
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4, delay: 0.05, ease: KINETIC_EASE }}
            className="font-display mt-5 max-w-[540px] text-balance text-center text-[38px] font-medium leading-[1.06] tracking-[-0.015em] text-[var(--paper-ink)] sm:text-[60px]"
          >
            {headline}
          </motion.h1>

          <motion.p
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.38, delay: 0.09, ease: KINETIC_EASE }}
            className="mt-4 text-center font-sans text-[10px] font-medium uppercase tracking-[0.07em] text-[var(--paper-muted)] sm:text-[12px]"
          >
            DOCUMENTS · NUMBERS · CLARITY
          </motion.p>

          <motion.div
            aria-label="Starter actions"
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4, delay: 0.14, ease: KINETIC_EASE }}
            className="mt-8 grid w-full max-w-[792px] grid-cols-2 gap-3 sm:mt-10 sm:grid-cols-4 sm:gap-4"
          >
            {starterCards.map((card) => {
              const Icon = card.icon;
              return (
                <motion.button
                  key={card.title}
                  type="button"
                  whileHover={{ y: -2 }}
                  whileTap={{ scale: 0.985 }}
                  transition={KINETIC_SPRING}
                  onClick={card.onClick}
                  className="paper-card paper-tex [--paper-tex-opacity:0.55] max-sm:[--paper-tex-opacity:0.57] flex min-h-[118px] flex-col items-start justify-start rounded-[20px] p-4 text-left transition-colors hover:border-[var(--paper-muted)]/60 sm:min-h-[174px] sm:rounded-[22px] sm:p-5"
                >
                  <Icon
                    className="mb-3.5 hidden size-[22px] shrink-0 text-[var(--paper-ink)] sm:block"
                    strokeWidth={1.6}
                    aria-hidden="true"
                  />
                  <span className="font-sans text-[18px] font-semibold leading-[1.18] tracking-[-0.015em] text-[var(--paper-ink)] sm:text-[20px]">
                    {card.title}
                  </span>
                  <span className="mt-2 font-sans text-[14px] font-normal leading-[1.42] text-[var(--paper-muted)] sm:text-[15px]">
                    <span className="sm:hidden">{card.mobileCopy}</span>
                    <span className="hidden sm:inline">{card.desktopCopy}</span>
                  </span>
                </motion.button>
              );
            })}
          </motion.div>
        </section>

        {/* Bottom anchored pill composer */}
        <footer className="flex shrink-0 flex-col items-center gap-2 px-4 pb-[max(20px,env(safe-area-inset-bottom))] pt-2 sm:px-8 sm:pb-8">
          <KineticComposer
            variant="home"
            onSend={(payload) => void handleSend(payload)}
          />
          {dispatchError && (
            <p className="font-mono text-[12px] text-[var(--paper-accent)]">{dispatchError}</p>
          )}
        </footer>
      </main>
    </div>
  );
}

