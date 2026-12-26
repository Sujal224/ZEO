"use client";

import { useState } from "react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { LogOut } from "lucide-react";
import { motion, AnimatePresence } from "motion/react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import { useConversationsQuery, useSessionQuery } from "@/hooks/use-zeo-api";
import { signOutFirebaseClient } from "@/lib/firebase/client";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import { cn } from "@/lib/cn";

/**
 * Exact Figma `A / Focus` Sidebar (node 2:119 — 252px wide, Porcelain #F6F6F2).
 */
export function FocusSidebar() {
  const pathname = usePathname();
  const router = useRouter();
  const queryClient = useQueryClient();
  const [signingOut, setSigningOut] = useState(false);

  const collapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const mobileOpen = useWorkspaceStore((s) => s.mobileSidebarOpen);
  const setMobileOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);
  const setSearchOpen = useWorkspaceStore((s) => s.setSearchOpen);
  const setSettingsOpen = useWorkspaceStore((s) => s.setSettingsOpen);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const clearAttachments = useWorkspaceStore((s) => s.clearAttachments);
  const setComposerState = useWorkspaceStore((s) => s.setComposerState);
  const localConversations = useWorkspaceStore((s) => s.conversations);

  const sessionQuery = useSessionQuery();
  const conversationsQuery = useConversationsQuery(sessionQuery.isLive);
  const displayConversations =
    sessionQuery.isLive && conversationsQuery.data
      ? conversationsQuery.data.items.map((item) => ({
          id: item.id,
          title: item.title?.trim() || "Untitled conversation",
        }))
      : localConversations.map((item) => ({
          id: item.id,
          title: item.title,
        }));

  const handleNewChat = () => {
    setDraft("");
    clearAttachments();
    setComposerState("idle");
    setMobileOpen(false);
    router.push("/");
  };

  const handleSignOut = async () => {
    if (signingOut) return;
    setSigningOut(true);
    try {
      const csrfToken = sessionQuery.data?.csrf_token;
      if (csrfToken) {
        await fetch("/api/v1/session/logout", {
          method: "POST",
          headers: { "X-CSRF-Token": csrfToken },
          cache: "no-store",
        });
      }
    } catch {
      // Proceed to clear local client auth even if backend is offline.
    }
    await signOutFirebaseClient();
    queryClient.clear();
    setDraft("");
    clearAttachments();
    setComposerState("idle");
    setMobileOpen(false);
    setSigningOut(false);
    router.push("/welcome");
  };

  const profileName = sessionQuery.data?.display_name?.trim() || "Workspace";
  const profileInitial = profileName.charAt(0).toUpperCase() || "Z";

  const sidebarContent = (isMobile = false) => (
    <aside
      aria-label="Workspace navigation"
      className="flex h-dvh w-[252px] shrink-0 flex-col bg-[var(--porcelain)]"
    >
      {/* Top Wordmark + collapse arrow — exact Figma coordinates */}
      <div className="relative h-[96px] shrink-0">
        <Link
          href="/"
          onClick={() => isMobile && setMobileOpen(false)}
          className="absolute left-[25px] top-[18px] inline-flex items-center"
          aria-label="ZEO Home"
        >
          <ZeoWordmark height={42} />
        </Link>
        <button
          type="button"
          onClick={() => (isMobile ? setMobileOpen(false) : toggleSidebar())}
          aria-label={isMobile ? "Close sidebar" : "Collapse sidebar"}
          className="absolute left-[204px] top-[26px] inline-flex size-8 items-center justify-center rounded-md font-sans text-[18px] font-normal leading-none text-[var(--graphite)] transition-colors hover:bg-[var(--titanium)]"
        >
          ←
        </button>
      </div>

      {/* Primary actions */}
      <div className="px-[16px]">
        <motion.button
          type="button"
          whileTap={{ scale: 0.98 }}
          transition={KINETIC_SPRING}
          onClick={handleNewChat}
          className="flex h-[44px] w-[220px] items-center rounded-[9px] bg-[var(--titanium)] pl-[13px] text-left font-sans text-[16px] font-medium leading-normal text-[var(--graphite)] transition-colors duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:bg-[var(--alloy)]/55 whitespace-pre"
        >
          {"＋   New chat"}
        </motion.button>
      </div>

      <nav className="mt-[22px] flex flex-col">
        <button
          type="button"
          onClick={() => {
            setMobileOpen(false);
            setSearchOpen(true);
          }}
          className="flex h-[44px] items-center justify-between pl-[29px] pr-[28px] text-left font-sans text-[16px] font-normal leading-normal text-[var(--graphite)] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:bg-[var(--titanium)]/60 hover:pl-[32px]"
        >
          <span>Search</span>
          <span className="mono-label whitespace-nowrap">⌘ K</span>
        </button>

        <Link
          href="/data-control"
          onClick={() => isMobile && setMobileOpen(false)}
          className={cn(
            "flex h-[44px] items-center pl-[29px] font-sans text-[16px] font-normal leading-normal text-[var(--graphite)] transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:bg-[var(--titanium)]/60 hover:pl-[32px]",
            pathname === "/data-control" && "font-medium"
          )}
        >
          Files
        </Link>
      </nav>

      {/* Recent conversations */}
      <div className="mt-[51px] flex-1 overflow-y-auto px-0 scrollable-region">
        <p className="mono-label mb-[23px] pl-[29px]">RECENT</p>
        <ul className="grid gap-[22px]">
          {displayConversations.map((item) => {
            const href = `/chat/${item.id}`;
            const active = pathname === href;
            return (
              <li key={item.id}>
                <Link
                  href={href}
                  onClick={() => isMobile && setMobileOpen(false)}
                  className={cn(
                    "block truncate pl-[29px] pr-4 font-sans text-[15px] font-normal leading-normal transition-all duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] hover:translate-x-[3px] hover:text-[var(--graphite)]",
                    active ? "font-medium text-[var(--graphite)]" : "text-[var(--slate)]"
                  )}
                >
                  {item.title}
                </Link>
              </li>
            );
          })}
          {displayConversations.length === 0 && (
            <li className="pl-[29px] pr-4 font-sans text-[13px] text-[var(--slate)]">
              No conversations yet.
            </li>
          )}
        </ul>
      </div>

      {/* Bottom Settings + Profile / Sign out anchored with hairline rule */}
      <div className="shrink-0 pb-[26px]">
        <div className="mx-[24px] mb-[18px] h-px bg-[var(--alloy)]" />
        <button
          type="button"
          onClick={() => {
            setMobileOpen(false);
            setSettingsOpen(true);
          }}
          className="block w-full pl-[28px] pb-[14px] text-left font-sans text-[15px] font-normal leading-normal text-[var(--graphite)] transition-opacity hover:opacity-70"
        >
          Settings
        </button>

        {sessionQuery.isLive && (
          <div className="mx-[16px] flex items-center justify-between gap-2 rounded-[10px] px-[10px] py-[8px]">
            <div className="flex min-w-0 items-center gap-[10px]">
              <span
                aria-hidden="true"
                className="grid size-[30px] shrink-0 place-items-center rounded-full bg-[var(--graphite)] font-sans text-[12px] font-medium text-[var(--porcelain)]"
              >
                {profileInitial}
              </span>
              <div className="min-w-0">
                <p className="truncate font-sans text-[13.5px] font-medium leading-tight text-[var(--graphite)]">
                  {profileName}
                </p>
                <p className="truncate font-mono text-[10.5px] leading-tight text-[var(--slate)]">
                  Private session
                </p>
              </div>
            </div>
            <button
              type="button"
              onClick={handleSignOut}
              disabled={signingOut}
              aria-label="Sign out"
              title="Sign out"
              className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)] disabled:opacity-50"
            >
              <LogOut className="size-[15px]" strokeWidth={1.75} aria-hidden="true" />
            </button>
          </div>
        )}
      </div>
    </aside>
  );

  return (
    <>
      {/* Desktop collapsible sidebar */}
      <AnimatePresence initial={false}>
        {!collapsed && (
          <motion.div
            key="desktop-sidebar"
            initial={{ width: 0, opacity: 0 }}
            animate={{ width: 252, opacity: 1 }}
            exit={{ width: 0, opacity: 0 }}
            transition={{ duration: 0.28, ease: KINETIC_EASE }}
            className="hidden shrink-0 overflow-clip lg:block"
          >
            {sidebarContent(false)}
          </motion.div>
        )}
      </AnimatePresence>

      {/* Mobile slide-over drawer */}
      <AnimatePresence>
        {mobileOpen && (
          <div className="fixed inset-0 z-40 lg:hidden">
            <motion.button
              type="button"
              aria-label="Dismiss navigation"
              initial={{ opacity: 0 }}
              animate={{ opacity: 1 }}
              exit={{ opacity: 0 }}
              transition={{ duration: 0.16 }}
              onClick={() => setMobileOpen(false)}
              className="fixed inset-0 bg-[var(--graphite)]/25 backdrop-blur-[1px]"
            />
            <motion.div
              initial={{ x: -252 }}
              animate={{ x: 0 }}
              exit={{ x: -252 }}
              transition={{ duration: 0.28, ease: KINETIC_EASE }}
              className="fixed inset-y-0 left-0 z-50 shadow-xl"
            >
              {sidebarContent(true)}
            </motion.div>
          </div>
        )}
      </AnimatePresence>
    </>
  );
}
