"use client";

import { useEffect, useRef, useState } from "react";
import { useRouter } from "next/navigation";
import { ArrowUpRight, Search, X } from "lucide-react";
import {
  useConversationsQuery,
  useDocumentsQuery,
  useSessionQuery,
} from "@/hooks/use-zeo-api";
import { useWorkspaceStore } from "@/stores/workspace-store";

const DIRECTION_LINKS = [
  { href: "/", label: "Focus", hint: "Default workspace" },
  { href: "/editorial", label: "Editorial", hint: "Split hero + resume rail" },
  { href: "/index", label: "Index", hint: "Conversation history table" },
  { href: "/processing", label: "Processing demo", hint: "Kinetic phase loop" },
  { href: "/foundations", label: "Foundations", hint: "Tokens, type, and brand specs" },
  { href: "/data-control", label: "Files", hint: "Uploaded documents and schemas" },
];

export function SearchDialog() {
  const router = useRouter();
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const [query, setQuery] = useState("");

  const open = useWorkspaceStore((s) => s.searchOpen);
  const setOpen = useWorkspaceStore((s) => s.setSearchOpen);
  const localConversations = useWorkspaceStore((s) => s.conversations);
  const sessionQuery = useSessionQuery();
  const conversationsQuery = useConversationsQuery(sessionQuery.isLive);
  const documentsQuery = useDocumentsQuery(sessionQuery.isLive);

  const conversations =
    sessionQuery.isLive && conversationsQuery.data
      ? conversationsQuery.data.items.map((item) => ({
          id: item.id,
          title: item.title?.trim() || "Untitled conversation",
          sourceLabel: `${item.message_count} messages`,
        }))
      : localConversations;

  const docs =
    sessionQuery.isLive && documentsQuery.data
      ? documentsQuery.data.items.map((d) => ({
          id: d.id,
          displayName: d.display_name,
          stage: d.import_state ?? "queued",
        }))
      : [];

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  // Progressive enhancement light-dismiss for browsers without closedby="any"
  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog || "closedBy" in HTMLDialogElement.prototype) return;
    const isOutside = (e: PointerEvent) => {
      const r = dialog.getBoundingClientRect();
      return e.clientX < r.left || e.clientX > r.right || e.clientY < r.top || e.clientY > r.bottom;
    };
    let pressedOutside = false;
    const onDown = (e: PointerEvent) => {
      pressedOutside = isOutside(e);
    };
    const onUp = (e: PointerEvent) => {
      if (pressedOutside && isOutside(e)) dialog.close();
    };
    dialog.addEventListener("pointerdown", onDown);
    dialog.addEventListener("pointerup", onUp);
    return () => {
      dialog.removeEventListener("pointerdown", onDown);
      dialog.removeEventListener("pointerup", onUp);
    };
  }, []);

  const q = query.trim().toLowerCase();
  const matchingChats = conversations.filter(
    (c) => !q || c.title.toLowerCase().includes(q) || c.sourceLabel.toLowerCase().includes(q)
  );
  const matchingDocs = docs.filter(
    (d) => !q || d.displayName.toLowerCase().includes(q)
  );
  const matchingViews = DIRECTION_LINKS.filter(
    (v) => !q || v.label.toLowerCase().includes(q) || v.hint.toLowerCase().includes(q)
  );

  const navigate = (href: string) => {
    setOpen(false);
    setQuery("");
    router.push(href);
  };

  return (
    <dialog
      ref={dialogRef}
      {...({ closedby: "any" } as Record<string, string>)}
      aria-labelledby="search-dialog-title"
      onClose={() => {
        if (dialogRef.current) dialogRef.current.returnValue = "";
        setOpen(false);
      }}
      className="kinetic-dialog m-auto w-[min(600px,calc(100vw-32px))] rounded-[22px] border border-[var(--paper-line)] bg-[var(--paper-raised)] p-0 text-[var(--paper-ink)] shadow-[var(--paper-shadow-card)]"
    >
      <div className="flex items-center gap-3 border-b border-[var(--alloy)] px-5 py-4">
        <Search className="size-4 shrink-0 text-[var(--slate)]" aria-hidden="true" />
        <h1 id="search-dialog-title" className="sr-only">
          Search conversations, sources, and views
        </h1>
        <input
          type="search"
          autoFocus
          value={query}
          onChange={(e) => setQuery(e.target.value)}
          placeholder="Search conversations, sources, or views…"
          className="w-full bg-transparent text-[16px] text-[var(--graphite)] placeholder:text-[var(--slate)] focus:outline-none"
        />
        <button
          type="button"
          onClick={() => setOpen(false)}
          aria-label="Close search"
          className="inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)]"
        >
          <X className="size-4" />
        </button>
      </div>

      <div className="scrollable-region max-h-[60dvh] divide-y divide-[var(--alloy)]/60 p-2">
        {matchingChats.length > 0 && (
          <section className="p-2">
            <p className="mono-label px-2 pb-2 text-[11px] uppercase">Recent conversations</p>
            <ul className="grid gap-0.5">
              {matchingChats.map((item) => (
                <li key={item.id}>
                  <button
                    type="button"
                    onClick={() => navigate(`/chat/${item.id}`)}
                    className="flex w-full items-center justify-between rounded-[10px] px-3 py-2.5 text-left transition-colors hover:bg-[var(--titanium)]"
                  >
                    <span className="text-[15px] font-medium">{item.title}</span>
                    <span className="mono-label text-[12px]">{item.sourceLabel}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}

        {matchingDocs.length > 0 && (
          <section className="p-2">
            <p className="mono-label px-2 pb-2 text-[11px] uppercase">Files</p>
            <ul className="grid gap-0.5">
              {matchingDocs.map((doc) => (
                <li key={doc.id}>
                  <button
                    type="button"
                    onClick={() => navigate("/data-control")}
                    className="flex w-full items-center justify-between rounded-[10px] px-3 py-2.5 text-left transition-colors hover:bg-[var(--titanium)]"
                  >
                    <span className="font-mono text-[13px]">{doc.displayName}</span>
                    <span className="mono-label text-[12px]">{doc.stage}</span>
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}

        {matchingViews.length > 0 && (
          <section className="p-2">
            <p className="mono-label px-2 pb-2 text-[11px] uppercase">KINETIC views</p>
            <ul className="grid gap-0.5">
              {matchingViews.map((v) => (
                <li key={v.href}>
                  <button
                    type="button"
                    onClick={() => navigate(v.href)}
                    className="flex w-full items-center justify-between rounded-[10px] px-3 py-2.5 text-left transition-colors hover:bg-[var(--titanium)]"
                  >
                    <span>
                      <span className="block text-[15px] font-medium">{v.label}</span>
                      <span className="block text-[12px] text-[var(--slate)]">{v.hint}</span>
                    </span>
                    <ArrowUpRight className="size-4 text-[var(--slate)]" aria-hidden="true" />
                  </button>
                </li>
              ))}
            </ul>
          </section>
        )}

        {matchingChats.length === 0 && matchingDocs.length === 0 && matchingViews.length === 0 && (
          <p className="px-4 py-8 text-center text-[14px] text-[var(--slate)]">
            No matching conversations, sources, or views.
          </p>
        )}
      </div>
    </dialog>
  );
}
