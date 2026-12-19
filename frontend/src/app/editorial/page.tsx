"use client";

import Link from "next/link";
import { useRouter } from "next/navigation";
import { motion } from "motion/react";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import { KineticComposer } from "@/components/composer/kinetic-composer";
import { useConversationsQuery, useSessionQuery } from "@/hooks/use-zeo-api";
import { KINETIC_EASE } from "@/lib/motion";
import { useWorkspaceStore } from "@/stores/workspace-store";

/**
 * Exact match to Figma frame `B / Editorial` (node 2:156, 1440 × 900).
 * Prototype interaction: clicking Send ↗ navigates to `/processing` (03 / Processing demo).
 */
export default function EditorialPage() {
  const router = useRouter();
  const setSearchOpen = useWorkspaceStore((s) => s.setSearchOpen);
  const setSettingsOpen = useWorkspaceStore((s) => s.setSettingsOpen);
  const localConversations = useWorkspaceStore((s) => s.conversations);
  const sessionQuery = useSessionQuery();
  const conversationsQuery = useConversationsQuery(sessionQuery.isLive);
  const conversations =
    sessionQuery.isLive && conversationsQuery.data
      ? conversationsQuery.data.items.map((item) => ({
          id: item.id,
          title: item.title?.trim() || "Untitled conversation",
        }))
      : localConversations.map((item) => ({ id: item.id, title: item.title }));

  return (
    <div className="flex min-h-dvh w-full flex-col bg-[var(--porcelain)]">
      {/* Top navigation bar — height 105px with 1px Alloy rule */}
      <header className="shrink-0">
        <div className="mx-auto flex h-[104px] w-full max-w-[1440px] items-center justify-between px-6 lg:px-[56px]">
          <div className="flex items-center">
            <Link href="/" className="inline-flex items-center gap-[13px]" aria-label="ZEO Home">
              <DirectionalMark height={29} tone="vermilion" />
              <ZeoWordmark height={46} />
            </Link>

            <nav
              aria-label="Primary"
              className="ml-8 hidden items-center gap-[34px] font-sans text-[15px] font-medium tracking-[-0.01em] text-[var(--graphite)] md:flex lg:ml-[218px]"
            >
              <Link href="/" className="transition-opacity hover:opacity-65">
                New chat
              </Link>
              <button
                type="button"
                onClick={() => setSearchOpen(true)}
                className="transition-opacity hover:opacity-65"
              >
                Search
              </button>
              <Link href="/data-control" className="transition-opacity hover:opacity-65">
                Files
              </Link>
              <Link href="/index" className="transition-opacity hover:opacity-65">
                History
              </Link>
            </nav>
          </div>

          <div className="flex items-center gap-[34px] font-sans text-[15px] font-medium tracking-[-0.01em] text-[var(--graphite)]">
            <button
              type="button"
              onClick={() => setSettingsOpen(true)}
              className="transition-opacity hover:opacity-65"
            >
              Settings
            </button>
          </div>
        </div>
        <div className="mx-auto w-full max-w-[1440px] px-6 lg:px-[56px]">
          <div className="h-px w-full bg-[var(--alloy)]" />
        </div>
      </header>

      {/* Main split grid: left Porcelain hero+composer, right 469px Titanium rail */}
      <main className="mx-auto grid w-full max-w-[1440px] flex-1 grid-cols-1 lg:grid-cols-[minmax(0,1fr)_469px]">
        <section className="flex flex-col justify-center px-6 py-14 lg:pl-[82px] lg:pr-[60px] lg:py-[126px]">
          <motion.p
            initial={{ opacity: 0, y: 8 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.34, ease: KINETIC_EASE }}
            className="mono-label ml-[6px] whitespace-pre"
          >
            {"01    /    NEW CONVERSATION"}
          </motion.p>

          <motion.h1
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.42, delay: 0.05, ease: KINETIC_EASE }}
            className="mt-[25px] font-sans text-[clamp(3.25rem,7vw,99px)] font-medium leading-[0.99] tracking-[-0.06em] text-[var(--graphite)]"
          >
            Intelligence
            <br />
            in motion.
          </motion.h1>

          <motion.div
            initial={{ opacity: 0, y: 12 }}
            animate={{ opacity: 1, y: 0 }}
            transition={{ duration: 0.42, delay: 0.11, ease: KINETIC_EASE }}
            className="mt-[66px] ml-[4px]"
          >
            <KineticComposer
              inWell
              readOnly
              forcedState="attached"
              forcedValue="Compare revenue across both quarters."
              forcedAttachment="Q2 Report.pdf"
              onSend={() => router.push("/processing")}
            />
          </motion.div>
        </section>

        {/* Right Titanium rail — node 2:187 */}
        <aside className="flex flex-col bg-[var(--titanium)] px-8 py-14 lg:pl-[57px] lg:pr-[59px] lg:pt-[77px]">
          <motion.div
            initial={{ opacity: 0, scale: 0.96 }}
            animate={{ opacity: 1, scale: 1 }}
            transition={{ duration: 0.42, delay: 0.08, ease: KINETIC_EASE }}
          >
            <DirectionalMark height={190} tone="vermilion" />
          </motion.div>

          <p className="mono-label mt-[122px]">RESUME</p>

          <ul className="mt-[26px]">
            {conversations.slice(0, 3).map((item) => (
              <li key={item.id} className="border-t border-[var(--alloy)]">
                <Link
                  href={`/chat/${item.id}`}
                  className="group flex h-[70px] items-center justify-between font-sans text-[19px] font-medium tracking-[-0.02em] text-[var(--graphite)] transition-opacity hover:opacity-70"
                >
                  <span className="truncate">{item.title}</span>
                  <span
                    className="text-[18px] font-normal transition-transform group-hover:translate-x-0.5 group-hover:-translate-y-0.5"
                    aria-hidden="true"
                  >
                    ↗
                  </span>
                </Link>
              </li>
            ))}
            {conversations.length === 0 && (
              <li className="border-t border-[var(--alloy)] py-6 text-[15px] text-[var(--slate)]">
                No conversations yet. Start one on the left.
              </li>
            )}
          </ul>
        </aside>
      </main>
    </div>
  );
}
