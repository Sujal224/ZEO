"use client";

import { useRouter } from "next/navigation";
import { Menu, PanelLeftOpen } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { ModelSelector } from "@/components/layout/model-selector";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { useWorkspaceStore } from "@/stores/workspace-store";

/**
 * Primary workspace — exact match to Figma frame `A / Focus` (node 2:118, 1440 × 900).
 * Keeps zero extra chrome on the resting view to preserve architectural calm.
 */
export default function FocusWorkspacePage() {
  const router = useRouter();
  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);
  const setMode = useWorkspaceStore((s) => s.setMode);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const addAttachment = useWorkspaceStore((s) => s.addAttachment);
  const addConversation = useWorkspaceStore((s) => s.addConversation);
  const clearAttachments = useWorkspaceStore((s) => s.clearAttachments);
  const mode = useWorkspaceStore((s) => s.mode);

  const handleSend = ({ prompt, attachments }: { prompt: string; attachments: string[] }) => {
    const id = `conv-${Date.now()}`;
    const title = prompt.length > 28 ? `${prompt.slice(0, 28)}…` : prompt || "New conversation";
    addConversation({
      id,
      index: "00",
      title,
      sourceLabel: attachments[0] ?? "General chat",
      lastOpened: "Just now",
      mode,
    });
    const encodedPrompt = encodeURIComponent(prompt || "Analyze attached source.");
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
        addAttachment({ id: "doc_policy", name: "Policy.pdf", revision: 3 });
        setDraft("What is the return window for unopened items?");
      },
    },
    {
      label: "Explore data",
      onClick: () => {
        setMode("analytics");
        addAttachment({ id: "ds_sales", name: "Sales.xlsx", revision: 1 });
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
            <ModelSelector />
          </div>

          <p className="mono-label whitespace-nowrap">PRIVATE SESSION</p>
        </header>

        {/* Center hero + Composer — exact Figma vertical cadence inside 900px viewport */}
        <section className="flex flex-1 flex-col items-center px-4 pb-16 pt-[64px] sm:pt-[120px] lg:pt-[160px]">
          <DirectionalMark height={68} tone="vermilion" />

          <h1 className="mt-[31px] text-center font-sans text-[clamp(2rem,4vw,44px)] font-medium leading-[normal] tracking-[-0.04em] text-[var(--graphite)]">
            What would you like to explore?
          </h1>

          <div className="mt-[38px] flex w-full justify-center">
            <KineticComposer onSend={handleSend} />
          </div>

          <nav
            aria-label="Quick actions"
            className="mt-[33px] flex flex-wrap items-center justify-center gap-x-[42px] gap-y-3 font-sans text-[15px] font-medium leading-normal tracking-[-0.01em] text-[var(--graphite)]"
          >
            {quickActions.map((action) => (
              <button
                key={action.label}
                type="button"
                onClick={action.onClick}
                className="whitespace-nowrap transition-opacity hover:opacity-65"
              >
                {action.label}
              </button>
            ))}
          </nav>
        </section>
      </main>
    </div>
  );
}
