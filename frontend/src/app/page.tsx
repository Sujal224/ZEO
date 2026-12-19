"use client";

import { useState } from "react";
import { useRouter } from "next/navigation";
import { motion } from "motion/react";
import { Menu, PanelLeftOpen } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import {
  useCreateConversationMutation,
  useSessionQuery,
  useUploadDocumentMutation,
} from "@/hooks/use-zeo-api";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import { useWorkspaceStore } from "@/stores/workspace-store";

/**
 * Primary workspace — exact match to Figma frame `A / Focus` (node 2:118, 1440 × 900).
 * Keeps zero extra chrome on the resting view to preserve architectural calm.
 */
export default function FocusWorkspacePage() {
  const router = useRouter();
  const [dispatchError, setDispatchError] = useState<string | null>(null);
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
          mode: uploadedIds.length > 0 && mode === "auto" ? "documents" : mode,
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
        setDispatchError(err instanceof Error ? err.message : "Failed to start live session.");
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

  const quickActions = [
    {
      label: "Analyze a document",
      onClick: () => {
        setMode("documents");
        if (!sessionQuery.isLive) {
          addAttachment({ id: "doc_policy", name: "Policy.pdf", revision: 3 });
        }
        setDraft("What is the return window for unopened items?");
      },
    },
    {
      label: "Explore data",
      onClick: () => {
        setMode("analytics");
        if (!sessionQuery.isLive) {
          addAttachment({ id: "ds_sales", name: "Sales.xlsx", revision: 1 });
        }
        setDraft("Chart revenue by calendar quarter for 2026.");
      },
    },
    {
      label: "Create an image",
      onClick: () => {
        setMode("image");
        setDraft("Minimal hardware launch frame on warm Titanium surface");
      },
    },
  ];

  return (
    <div className="flex min-h-dvh w-full bg-[var(--titanium)]">
      <FocusSidebar />

      <main className="relative flex min-h-dvh min-w-0 flex-1 flex-col">
        {/* Top bar — exact Figma offsets: Auto ↓ at (36, 33), PRIVATE SESSION at right: 53, top: 35 */}
        <header className="flex h-[84px] shrink-0 items-center justify-between px-6 lg:pl-[36px] lg:pr-[53px]">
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

          <p className="mono-label whitespace-nowrap">
            {sessionQuery.isLive ? "PRIVATE SESSION · LIVE" : "PRIVATE SESSION"}
          </p>
        </header>

        {/* Center hero + Composer — exact Figma vertical cadence inside 900px viewport */}
        <section className="flex flex-1 flex-col items-center px-4 pb-16 pt-[64px] sm:pt-[120px] lg:pt-[160px]">
          <motion.div
            initial={{ opacity: 0, y: 10, scale: 0.96 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            transition={{ duration: 0.36, ease: KINETIC_EASE }}
          >
            <DirectionalMark height={68} tone="vermilion" />
          </motion.div>

          <motion.h1
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4, delay: 0.05, ease: KINETIC_EASE }}
            className="mt-[31px] text-center font-sans text-[clamp(2rem,4vw,44px)] font-medium leading-[normal] tracking-[-0.04em] text-[var(--graphite)]"
          >
            What would you like to explore?
          </motion.h1>

          <motion.div
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.42, delay: 0.1, ease: KINETIC_EASE }}
            className="mt-[38px] flex w-full flex-col items-center gap-2"
          >
            <KineticComposer onSend={(payload) => void handleSend(payload)} />
            {dispatchError && (
              <p className="font-mono text-[12px] text-[var(--vermilion)]">{dispatchError}</p>
            )}
          </motion.div>

          <motion.nav
            aria-label="Quick actions"
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.38, delay: 0.16, ease: KINETIC_EASE }}
            className="mt-[33px] flex flex-wrap items-center justify-center gap-x-[42px] gap-y-3 font-sans text-[15px] font-medium leading-normal tracking-[-0.01em] text-[var(--graphite)]"
          >
            {quickActions.map((action) => (
              <motion.button
                key={action.label}
                type="button"
                whileHover={{ y: -1 }}
                whileTap={{ scale: 0.97 }}
                transition={KINETIC_SPRING}
                onClick={action.onClick}
                className="whitespace-nowrap rounded-md transition-opacity duration-200 hover:opacity-65"
              >
                {action.label}
              </motion.button>
            ))}
          </motion.nav>
        </section>
      </main>
    </div>
  );
}
