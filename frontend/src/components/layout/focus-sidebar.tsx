"use client";

import { useState } from "react";
import Link from "next/link";
import { usePathname, useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { LogOut, PanelLeftClose, X } from "lucide-react";
import { motion, AnimatePresence } from "motion/react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { ZeoWordmark } from "@/components/brand/zeo-wordmark";
import {
  useConversationsQuery,
  useDocumentsQuery,
  useSessionQuery,
} from "@/hooks/use-zeo-api";
import { signOutFirebaseClient } from "@/lib/firebase/client";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import { cn } from "@/lib/cn";

/**
 * Tactile Paper sidebar extracted from Figma `ZEO — Paper Screens` (nodes 3:3, 6:2, 8:2, 17:2).
 * Raised/pressed cotton-paper pills, DM Sans SemiBold headings, and raised Account & exit tile.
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
  const documentsQuery = useDocumentsQuery(sessionQuery.isLive);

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

  const displayDocuments =
    sessionQuery.isLive && documentsQuery.data
      ? documentsQuery.data.items.slice(0, 4).map((doc) => ({
          id: doc.id,
          name: doc.display_name,
        }))
      : [];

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

  const isHome = pathname === "/";
  const isFiles = pathname === "/data-control";
  const isHistory = pathname === "/index" || pathname.startsWith("/chat/");
  const isSubpage = isFiles || isHistory;

  const navItemClass = (active: boolean) =>
    cn(
      "paper-tex flex h-[42px] w-full items-center justify-between px-3 text-left font-sans text-[15px] text-[var(--paper-ink)] transition-transform duration-150 active:scale-[0.985]",
      active
        ? "paper-pill-pressed [--paper-tex-opacity:0.45] font-medium"
        : "paper-pill-raised [--paper-tex-opacity:0.49] font-normal hover:translate-y-[-0.5px]"
    );

  const sidebarContent = (isMobile = false) => (
    <aside
      aria-label="Workspace navigation"
      className={cn(
        "paper-tex flex h-dvh w-[260px] shrink-0 flex-col border-r border-[var(--paper-line)] bg-[var(--paper-surface)] px-4 pb-[max(18px,env(safe-area-inset-bottom))] pt-[max(22px,env(safe-area-inset-top))]",
        isSubpage ? "[--paper-tex-opacity:0.39]" : "[--paper-tex-opacity:0.49]"
      )}
    >
      {/* Brand lockup + collapse control */}
      <div className="mb-2 flex items-center justify-between pl-2">
        <Link
          href="/"
          onClick={() => isMobile && setMobileOpen(false)}
          className="inline-flex min-h-[38px] items-center gap-[10px]"
          aria-label="ZEO Home"
        >
          <DirectionalMark height={23} tone="paper" />
          <ZeoWordmark height={29} />
        </Link>
        <button
          type="button"
          onClick={() => (isMobile ? setMobileOpen(false) : toggleSidebar())}
          aria-label={isMobile ? "Close sidebar" : "Collapse sidebar"}
          className="inline-flex size-9 items-center justify-center rounded-[8px] text-[var(--paper-muted)] transition-colors hover:bg-[var(--paper-bg)]/80 hover:text-[var(--paper-ink)]"
        >
          {isMobile ? (
            <X className="size-[17px]" strokeWidth={1.6} aria-hidden="true" />
          ) : (
            <PanelLeftClose className="size-[17px]" strokeWidth={1.6} aria-hidden="true" />
          )}
        </button>
      </div>

      {/* Tactile Espresso New chat button */}
      <motion.button
        type="button"
        whileTap={{ scale: 0.985 }}
        transition={KINETIC_SPRING}
        onClick={handleNewChat}
        className="paper-dark-btn paper-tex [--paper-tex-opacity:0.19] flex h-[44px] w-full items-center justify-center px-4 font-sans text-[14px] font-medium transition-opacity duration-150 hover:opacity-94"
      >
        New chat
      </motion.button>

      {/* Primary tactile nav pills */}
      <nav aria-label="Primary sections" className="mt-[14px] flex flex-col gap-[5px]">
        <Link
          href="/"
          aria-current={isHome ? "page" : undefined}
          onClick={() => isMobile && setMobileOpen(false)}
          className={navItemClass(isHome)}
        >
          <span>Home</span>
        </Link>

        <button
          type="button"
          onClick={() => {
            setMobileOpen(false);
            setSearchOpen(true);
          }}
          className={navItemClass(false)}
        >
          <span>Search</span>
          <span className="font-sans text-[11px] font-medium tracking-[0.06em] text-[var(--paper-muted)]">
            ⌘ K
          </span>
        </button>

        <Link
          href="/data-control"
          aria-current={isFiles ? "page" : undefined}
          onClick={() => isMobile && setMobileOpen(false)}
          className={navItemClass(isFiles)}
        >
          <span>Files</span>
        </Link>

        <Link
          href="/index"
          aria-current={isHistory ? "page" : undefined}
          onClick={() => isMobile && setMobileOpen(false)}
          className={navItemClass(isHistory)}
        >
          <span>History</span>
        </Link>
      </nav>

      {/* Scrollable Recent conversations & documents — zero visible scrollbars */}
      <div className="no-scrollbar mt-[22px] min-h-0 min-w-0 flex-1 overflow-y-auto overscroll-contain pb-2">
        <div className="flex items-baseline justify-between gap-2 px-2 pb-[8px]">
          <h2 className="font-sans text-[15px] font-semibold leading-[1.24] tracking-[-0.002em] text-[var(--paper-ink)]">
            Recent conversations
          </h2>
          {displayConversations.length > 5 && (
            <Link
              href="/index"
              onClick={() => isMobile && setMobileOpen(false)}
              className="shrink-0 font-sans text-[11.5px] font-medium text-[var(--paper-muted)] transition-colors hover:text-[var(--paper-ink)]"
            >
              All ({displayConversations.length})
            </Link>
          )}
        </div>
        <ul className="grid min-w-0 gap-[5px]">
          {displayConversations.slice(0, 5).map((item) => {
            const href = `/chat/${item.id}`;
            const active = pathname === href;
            return (
              <li key={item.id} className="min-w-0">
                <Link
                  href={href}
                  title={item.title}
                  onClick={() => isMobile && setMobileOpen(false)}
                  className={cn(
                    "paper-tex paper-pill-recent [--paper-tex-opacity:0.38] flex min-h-[34px] w-full min-w-0 items-center px-3 py-[7px] font-sans text-[13.5px] transition-all duration-150 hover:translate-y-[-0.5px]",
                    active
                      ? "bg-[var(--paper-bg)] font-medium text-[var(--paper-ink)]"
                      : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
                  )}
                >
                  <span className="block w-full truncate">{item.title}</span>
                </Link>
              </li>
            );
          })}
          {displayConversations.length === 0 && (
            <li className="px-2 py-1 text-[13px] text-[var(--paper-muted)]">
              Your messages will appear here.
            </li>
          )}
        </ul>

        <h2 className="mt-[20px] px-2 pb-[6px] font-sans text-[15px] font-semibold leading-[1.24] tracking-[-0.002em] text-[var(--paper-ink)]">
          Recent documents
        </h2>
        <ul className="grid min-w-0 gap-0.5">
          {displayDocuments.map((doc) => (
            <li key={doc.id} className="min-w-0">
              <Link
                href="/data-control"
                title={doc.name}
                onClick={() => isMobile && setMobileOpen(false)}
                className="flex min-h-[32px] w-full min-w-0 items-center rounded-[8px] px-2 py-[6px] font-sans text-[13.5px] text-[var(--paper-muted)] transition-colors duration-150 hover:bg-[var(--paper-bg)]/55 hover:text-[var(--paper-ink)]"
              >
                <span className="block w-full truncate">{doc.name}</span>
              </Link>
            </li>
          ))}
          {displayDocuments.length === 0 && (
            <li className="px-2 py-1 text-[13px] text-[var(--paper-muted)]">
              No documents yet.
            </li>
          )}
        </ul>
      </div>

      {/* Raised bottom Account & exit Paper tile (click name/avatar for Settings) */}
      <div className="mt-2 shrink-0 border-t border-[var(--paper-line)] pt-2">
        <div className="paper-account-tile paper-tex [--paper-tex-opacity:0.49] flex h-[62px] w-full items-center justify-between gap-2 px-[14px]">
          <button
            type="button"
            onClick={() => {
              setMobileOpen(false);
              setSettingsOpen(true);
            }}
            aria-label="Settings"
            title="Open settings"
            className="flex min-w-0 flex-1 items-center gap-[10px] rounded-[8px] py-1 pr-2 text-left transition-opacity hover:opacity-80"
          >
            <span
              aria-hidden="true"
              className="paper-tex [--paper-tex-opacity:0.22] grid size-[32px] shrink-0 place-items-center rounded-full bg-[var(--paper-ink)] font-sans text-[13px] font-medium text-[var(--paper-raised)] shadow-[0_3px_5px_#6b513329,0_2px_3px_#6b513338,inset_0_1px_1px_#fffdf745,inset_0_-1px_1px_#8b70504a]"
            >
              {profileInitial}
            </span>
            <span className="min-w-0 flex-1">
              <span className="block truncate font-sans text-[13.5px] font-medium leading-[1.3] text-[var(--paper-ink)]">
                {profileName}
              </span>
              <span className="block truncate font-sans text-[10px] font-medium leading-[1.2] tracking-[0.06em] text-[var(--paper-muted)]">
                Private session
              </span>
            </span>
          </button>

          {sessionQuery.isLive && (
            <button
              type="button"
              onClick={handleSignOut}
              disabled={signingOut}
              aria-label="Sign out"
              title="Sign out"
              className="inline-flex size-9 shrink-0 items-center justify-center rounded-[8px] text-[var(--paper-muted)] transition-colors hover:bg-[var(--paper-bg)]/80 hover:text-[var(--paper-ink)] disabled:opacity-50"
            >
              <LogOut className="size-[19px]" strokeWidth={1.35} aria-hidden="true" />
            </button>
          )}
        </div>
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
            animate={{ width: 260, opacity: 1 }}
            exit={{ width: 0, opacity: 0 }}
            transition={{ duration: 0.24, ease: KINETIC_EASE }}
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
              className="fixed inset-0 bg-[var(--paper-ink)]/30 backdrop-blur-[1px]"
            />
            <motion.div
              initial={{ x: -260 }}
              animate={{ x: 0 }}
              exit={{ x: -260 }}
              transition={{ duration: 0.24, ease: KINETIC_EASE }}
              className="fixed inset-y-0 left-0 z-50 shadow-[0_0_40px_rgb(74_55_33/0.28)]"
            >
              {sidebarContent(true)}
            </motion.div>
          </div>
        )}
      </AnimatePresence>
    </>
  );
}
