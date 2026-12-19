"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { motion } from "motion/react";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import {
  useConversationsQuery,
  useCreateConversationMutation,
  useSessionQuery,
} from "@/hooks/use-zeo-api";
import { KINETIC_EASE } from "@/lib/motion";
import { useWorkspaceStore } from "@/stores/workspace-store";

/**
 * Exact match to Figma frame `C / Index` (node 2:204, 1440 × 900).
 * Features the 92px Graphite utility rail (#1C2224), ruled conversation table, and bottom composer.
 */
export default function IndexViewPage() {
  const router = useRouter();
  const localConversations = useWorkspaceStore((s) => s.conversations);
  const setSearchOpen = useWorkspaceStore((s) => s.setSearchOpen);
  const setSettingsOpen = useWorkspaceStore((s) => s.setSettingsOpen);
  const mode = useWorkspaceStore((s) => s.mode);
  const model = useWorkspaceStore((s) => s.model);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const sessionQuery = useSessionQuery();
  const conversationsQuery = useConversationsQuery(sessionQuery.isLive);
  const createConv = useCreateConversationMutation();
  const conversations =
    sessionQuery.isLive && conversationsQuery.data
      ? conversationsQuery.data.items.map((item, idx) => ({
          id: item.id,
          index: String(idx + 1).padStart(2, "0"),
          title: item.title?.trim() || "Untitled conversation",
          sourceLabel: `${item.message_count} messages`,
          lastOpened: new Date(item.updated_at).toLocaleDateString(),
        }))
      : localConversations;

  return (
    <div className="flex min-h-dvh w-full bg-[var(--titanium)]">
      {/* 92px Graphite utility rail — verified against Figma screenshot */}
      <aside
        aria-label="Utility rail"
        className="hidden w-[92px] shrink-0 flex-col items-center bg-[var(--graphite)] py-[33px] text-[var(--porcelain)] sm:flex"
      >
        <Link href="/" aria-label="ZEO Home">
          <DirectionalMark height={35} tone="vermilion" />
        </Link>

        <Link
          href="/"
          aria-label="New chat"
          className="mt-[61px] inline-flex size-10 items-center justify-center rounded-lg text-[28px] font-light leading-none text-[var(--porcelain)] transition-opacity hover:opacity-70"
        >
          +
        </Link>

        <span className="mt-auto font-sans text-[15px] font-medium tracking-[0.02em] text-[var(--porcelain)]">
          SC
        </span>
      </aside>

      <main className="flex min-w-0 flex-1 flex-col">
        {/* Top bar */}
        <header className="px-6 lg:pl-[50px] lg:pr-[50px]">
          <div className="flex h-[105px] items-center justify-between">
            <nav
              aria-label="Index navigation"
              className="flex items-center gap-6 font-sans text-[15px] font-medium tracking-[-0.01em] text-[var(--graphite)] lg:gap-[34px]"
            >
              <Link href="/index" className="transition-opacity hover:opacity-65">
                Conversations
              </Link>
              <Link href="/data-control" className="transition-opacity hover:opacity-65">
                Files
              </Link>
              <button
                type="button"
                onClick={() => setSearchOpen(true)}
                className="transition-opacity hover:opacity-65"
              >
                Search
              </button>
            </nav>

            <div className="flex items-center gap-6 font-sans text-[15px] font-medium tracking-[-0.01em] text-[var(--graphite)] lg:gap-[34px]">
              <button
                type="button"
                onClick={() => setSettingsOpen(true)}
                className="transition-opacity hover:opacity-65"
              >
                Settings
              </button>
            </div>
          </div>
          <div className="h-px w-full bg-[var(--alloy)]" />
        </header>

        {/* Body */}
        <section className="flex flex-1 flex-col px-6 pb-16 pt-14 lg:pl-[84px] lg:pr-[92px] lg:pt-[69px]">
          <motion.h1
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4, ease: KINETIC_EASE }}
            className="font-sans text-[clamp(2.25rem,4.5vw,58px)] font-medium leading-[normal] tracking-[-0.04em] text-[var(--graphite)]"
          >
            Pick up where you left off.
          </motion.h1>

          {/* Ruled conversation index table */}
          <motion.div
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.42, delay: 0.06, ease: KINETIC_EASE }}
            className="mt-[62px] overflow-x-auto"
          >
            <table className="w-full min-w-[600px] border-collapse text-left">
              <thead>
                <tr className="border-b border-[var(--alloy)]">
                  <th className="mono-label w-[76px] pb-[27px] font-normal"></th>
                  <th className="mono-label pb-[27px] font-normal">RECENT CONVERSATIONS</th>
                  <th className="mono-label w-[319px] pb-[27px] font-normal">SOURCE</th>
                  <th className="mono-label w-[190px] pb-[27px] font-normal">LAST OPENED</th>
                  <th className="w-[32px] pb-[27px]"></th>
                </tr>
              </thead>
              <tbody>
                {conversations.map((item) => (
                  <tr
                    key={item.id}
                    className="group cursor-pointer border-b border-[var(--alloy)] transition-colors hover:bg-[var(--porcelain)]/50"
                    onClick={() => router.push(`/chat/${item.id}`)}
                  >
                    <td className="mono-label py-[22px] pl-[1px]">{item.index}</td>
                    <td className="py-[22px] font-sans text-[26px] font-medium tracking-[-0.03em] text-[var(--graphite)]">
                      <Link href={`/chat/${item.id}`} className="block">
                        {item.title}
                      </Link>
                    </td>
                    <td className="py-[22px] font-sans text-[17px] text-[var(--graphite)]">
                      {item.sourceLabel}
                    </td>
                    <td className="py-[22px] font-sans text-[17px] text-[var(--graphite)]">
                      {item.lastOpened}
                    </td>
                    <td className="py-[22px] text-right font-sans text-[22px] text-[var(--graphite)] transition-transform group-hover:translate-x-0.5">
                      ↗
                    </td>
                  </tr>
                ))}
                {conversations.length === 0 && (
                  <tr className="border-b border-[var(--alloy)]">
                    <td
                      colSpan={5}
                      className="py-10 text-center font-sans text-[15px] text-[var(--slate)]"
                    >
                      No conversations yet. Ask a question below to begin.
                    </td>
                  </tr>
                )}
              </tbody>
            </table>
          </motion.div>

          {/* Bottom new chat composer row */}
          <motion.div
            initial={{ opacity: 0, y: 10 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.4, delay: 0.12, ease: KINETIC_EASE }}
            className="mt-auto flex flex-col gap-6 pt-16 lg:flex-row lg:items-center lg:gap-[133px]"
          >
            <p className="mono-label whitespace-nowrap lg:pl-[2px]">NEW CHAT</p>
            <KineticComposer
              onSend={async ({ prompt }) => {
                const trimmed = prompt.trim();
                if (!trimmed) return;
                setDraft("");
                if (sessionQuery.isLive) {
                  const title = trimmed.length > 48 ? `${trimmed.slice(0, 48)}…` : trimmed;
                  const created = await createConv.mutateAsync(title);
                  router.push(
                    `/chat/${created.id}?q=${encodeURIComponent(trimmed)}&mode=${mode}&model=${model}`
                  );
                } else {
                  router.push(`/chat/conv-${Date.now()}?q=${encodeURIComponent(trimmed)}`);
                }
              }}
            />
          </motion.div>
        </section>
      </main>
    </div>
  );
}
