"use client";

import { useEffect, useRef, useState } from "react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { useQueryClient } from "@tanstack/react-query";
import { AnimatePresence, motion } from "motion/react";
import {
  Check,
  Cpu,
  Gauge,
  LayoutGrid,
  ShieldCheck,
  SlidersHorizontal,
  X,
} from "lucide-react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { useSessionQuery } from "@/hooks/use-zeo-api";
import { signOutFirebaseClient } from "@/lib/firebase/client";
import { DirectionalMark } from "@/components/brand/directional-mark";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import type { ModelAlias, ZeoMode } from "@/lib/schemas";
import { cn } from "@/lib/cn";

type SettingsTab = "general" | "models" | "appearance" | "privacy" | "system";

const TABS: Array<{ id: SettingsTab; label: string; icon: typeof SlidersHorizontal }> = [
  { id: "general", label: "General", icon: LayoutGrid },
  { id: "models", label: "Models", icon: Cpu },
  { id: "appearance", label: "Motion & UI", icon: SlidersHorizontal },
  { id: "privacy", label: "Privacy", icon: ShieldCheck },
  { id: "system", label: "System", icon: Gauge },
];

const MODEL_CARDS: Array<{
  id: ModelAlias;
  title: string;
  modelId: string;
  description: string;
  status: string;
}> = [
  {
    id: "auto",
    title: "Auto",
    modelId: "router · verified registry",
    description: "Selects the best configured model based on selected sources and task mode.",
    status: "Recommended",
  },
  {
    id: "primary",
    title: "Primary · DeepSeek",
    modelId: "deepseek-flash",
    description: "Default chat and grounded synthesis provider. Capabilities verified at deploy.",
    status: "Primary slot",
  },
  {
    id: "alternate",
    title: "Alternate · GLM-5.3 Flash",
    modelId: "zai · probe required",
    description: "Secondary model kept disabled until account entitlement and probe pass.",
    status: "Disabled",
  },
];

const DIRECTION_VIEWS = [
  { href: "/", label: "A / Focus", hint: "Sidebar workspace" },
  { href: "/editorial", label: "B / Editorial", hint: "Split hero + rail" },
  { href: "/index", label: "C / Index", hint: "Utility rail + table" },
  { href: "/processing", label: "03 / Processing", hint: "360ms phase demo" },
  { href: "/foundations", label: "01 / Foundations", hint: "Tokens & components" },
];

const SHORTCUTS = [
  { keys: "⌘ K", action: "Open quick search" },
  { keys: "Enter", action: "Send prompt" },
  { keys: "Shift ↵", action: "Insert newline" },
  { keys: "Esc", action: "Dismiss active dialog" },
];

const MODE_OPTIONS: Array<{ id: ZeoMode; label: string }> = [
  { id: "auto", label: "Auto" },
  { id: "documents", label: "Documents" },
  { id: "analytics", label: "Analytics" },
  { id: "mixed", label: "Mixed" },
];

function KineticSwitch({
  checked,
  onChange,
  label,
}: {
  checked: boolean;
  onChange: (next: boolean) => void;
  label: string;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={label}
      onClick={() => onChange(!checked)}
      className={cn(
        "relative inline-flex h-[26px] w-[46px] shrink-0 cursor-pointer items-center rounded-full p-[3px] transition-colors duration-200 focus:outline-none focus-visible:outline-none",
        checked ? "bg-[var(--graphite)]" : "bg-[var(--alloy)]"
      )}
    >
      <motion.span
        layout
        transition={KINETIC_SPRING}
        className={cn(
          "block size-[20px] rounded-full bg-[var(--paper-raised)] shadow-[0_1px_2px_rgba(107,81,51,0.28)]",
          checked ? "ml-auto" : "ml-0"
        )}
      />
    </button>
  );
}

export function SettingsDialog() {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const router = useRouter();
  const queryClient = useQueryClient();
  const sessionQuery = useSessionQuery();
  const profileName = sessionQuery.data?.display_name?.trim() || "Workspace";
  const profileInitial = profileName.charAt(0).toUpperCase() || "Z";
  const [activeTab, setActiveTab] = useState<SettingsTab>("general");
  const [resetNotice, setResetNotice] = useState(false);
  const [signingOutAll, setSigningOutAll] = useState(false);

  const open = useWorkspaceStore((s) => s.settingsOpen);
  const setOpen = useWorkspaceStore((s) => s.setSettingsOpen);
  const reducedMotionOverride = useWorkspaceStore((s) => s.reducedMotionOverride);
  const setReducedMotionOverride = useWorkspaceStore((s) => s.setReducedMotionOverride);
  const model = useWorkspaceStore((s) => s.model);
  const setModel = useWorkspaceStore((s) => s.setModel);
  const mode = useWorkspaceStore((s) => s.mode);
  const setMode = useWorkspaceStore((s) => s.setMode);
  const allowFallback = useWorkspaceStore((s) => s.allowFallback);
  const setAllowFallback = useWorkspaceStore((s) => s.setAllowFallback);
  const resetLocalDraft = useWorkspaceStore((s) => s.resetLocalDraft);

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

  const handleReset = () => {
    resetLocalDraft();
    setResetNotice(true);
    window.setTimeout(() => setResetNotice(false), 2000);
  };

  const handleSignOutAll = async () => {
    if (signingOutAll) return;
    setSigningOutAll(true);
    try {
      const csrfToken = sessionQuery.data?.csrf_token;
      if (csrfToken) {
        await fetch("/api/v1/session/logout-all", {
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
    resetLocalDraft();
    setOpen(false);
    setSigningOutAll(false);
    router.push("/welcome");
  };

  return (
    <dialog
      ref={dialogRef}
      {...({ closedby: "any" } as Record<string, string>)}
      aria-labelledby="settings-dialog-title"
      onClose={() => {
        if (dialogRef.current) dialogRef.current.returnValue = "";
        setOpen(false);
      }}
      className="kinetic-dialog m-auto h-[min(580px,calc(100dvh-40px))] w-[min(820px,calc(100vw-24px))] overflow-hidden rounded-[22px] border border-[var(--paper-line)] bg-[var(--paper-raised)] p-0 text-[var(--paper-ink)] shadow-[0_24px_64px_-20px_rgba(107,81,51,0.32)]"
    >
      <div className="flex h-full flex-col sm:flex-row">
        {/* Left Navigation Rail */}
        <nav
          aria-label="Settings categories"
          className="flex shrink-0 flex-row gap-1 overflow-x-auto border-b border-[var(--alloy)]/75 bg-[var(--titanium)]/55 p-3 sm:w-[208px] sm:flex-col sm:overflow-visible sm:border-b-0 sm:border-r sm:p-4"
        >
          <p className="mono-label hidden px-3 pb-3 pt-1 text-[11px] uppercase sm:block">
            Settings
          </p>

          {TABS.map((tab) => {
            const Icon = tab.icon;
            const active = activeTab === tab.id;
            return (
              <button
                key={tab.id}
                type="button"
                onClick={() => setActiveTab(tab.id)}
                className={cn(
                  "relative flex shrink-0 items-center gap-2.5 rounded-[10px] px-3 py-2 text-left text-[14px] font-medium transition-colors focus:outline-none focus-visible:outline-none",
                  active ? "text-[var(--graphite)]" : "text-[var(--slate)] hover:text-[var(--graphite)]"
                )}
              >
                {active && (
                  <motion.span
                    layoutId="settings-tab-pill"
                    transition={KINETIC_SPRING}
                    className="absolute inset-0 rounded-[10px] bg-[var(--paper-raised)] shadow-[var(--paper-shadow-pill-raised)]"
                  />
                )}
                <Icon className="relative z-10 size-4 shrink-0" aria-hidden="true" />
                <span className="relative z-10 whitespace-nowrap">{tab.label}</span>
              </button>
            );
          })}

          <div className="mt-auto hidden border-t border-[var(--alloy)]/70 pt-3 sm:block">
            <div className="flex items-center gap-2.5 px-2">
              <span className="inline-flex size-8 items-center justify-center rounded-full bg-[var(--graphite)] font-sans text-[12px] font-medium text-[var(--porcelain)]">
                {profileInitial}
              </span>
              <div className="min-w-0">
                <p className="truncate text-[13px] font-medium text-[var(--graphite)]">
                  {profileName}
                </p>
                <p className="mono-label truncate text-[10px]">
                  {sessionQuery.isLive ? "Private owner" : "Private session"}
                </p>
              </div>
            </div>
          </div>
        </nav>

        {/* Right Content Pane */}
        <div className="flex min-h-0 min-w-0 flex-1 flex-col">
          {/* Header */}
          <div className="flex h-[64px] shrink-0 items-center justify-between border-b border-[var(--alloy)]/75 px-6">
            <h1 id="settings-dialog-title" className="text-[18px] font-medium tracking-[-0.02em]">
              {TABS.find((t) => t.id === activeTab)?.label}
            </h1>
            <button
              type="button"
              onClick={() => setOpen(false)}
              aria-label="Close settings"
              className="inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)] focus:outline-none focus-visible:outline-none"
            >
              <X className="size-4" />
            </button>
          </div>

          {/* Animated Tab Body */}
          <div className="scrollable-region min-h-0 flex-1 px-6 py-5">
            <AnimatePresence mode="wait" initial={false}>
              <motion.div
                key={activeTab}
                initial={{ opacity: 0, y: 6 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -4 }}
                transition={{ duration: 0.18, ease: KINETIC_EASE }}
                className="grid gap-5"
              >
                {activeTab === "general" && (
                  <>
                    <section>
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Workspace direction
                      </p>
                      <p className="mt-0.5 text-[13px] text-[var(--slate)]">
                        Switch between the KINETIC layout boards directly from the app.
                      </p>
                      <div className="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
                        {DIRECTION_VIEWS.map((view) => (
                          <Link
                            key={view.href}
                            href={view.href}
                            onClick={() => setOpen(false)}
                            className="group flex items-center justify-between rounded-[12px] bg-[var(--titanium)]/65 px-3.5 py-3 transition-all duration-150 hover:bg-[var(--titanium)]"
                          >
                            <div>
                              <p className="text-[14px] font-medium text-[var(--graphite)]">
                                {view.label}
                              </p>
                              <p className="text-[12px] text-[var(--slate)]">{view.hint}</p>
                            </div>
                            <span
                              className="text-[14px] text-[var(--slate)] transition-transform group-hover:translate-x-0.5 group-hover:-translate-y-0.5 group-hover:text-[var(--graphite)]"
                              aria-hidden="true"
                            >
                              ↗
                            </span>
                          </Link>
                        ))}
                      </div>
                    </section>

                    <section className="border-t border-[var(--alloy)]/70 pt-5">
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Keyboard shortcuts
                      </p>
                      <div className="mt-2.5 grid gap-1.5">
                        {SHORTCUTS.map((s) => (
                          <div
                            key={s.keys}
                            className="flex items-center justify-between rounded-[9px] bg-[var(--titanium)]/55 px-3.5 py-2"
                          >
                            <span className="text-[13px] text-[var(--graphite)]">{s.action}</span>
                            <kbd className="rounded-md bg-[var(--porcelain)] px-2 py-0.5 font-mono text-[11px] text-[var(--slate)]">
                              {s.keys}
                            </kbd>
                          </div>
                        ))}
                      </div>
                    </section>
                  </>
                )}

                {activeTab === "models" && (
                  <>
                    <section>
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Default model slot
                      </p>
                      <p className="mt-0.5 text-[13px] text-[var(--slate)]">
                        Synchronized with the model selector in your chatbar (Agent.md §11).
                      </p>
                      <div className="mt-3 grid gap-2">
                        {MODEL_CARDS.map((card) => {
                          const selected = model === card.id;
                          return (
                            <button
                              key={card.id}
                              type="button"
                              onClick={() => setModel(card.id)}
                              className={cn(
                                "flex w-full items-start justify-between gap-3 rounded-[12px] p-3.5 text-left transition-all duration-150 focus:outline-none focus-visible:outline-none",
                                selected
                                  ? "bg-[var(--graphite)] text-[var(--porcelain)]"
                                  : "bg-[var(--titanium)]/65 text-[var(--graphite)] hover:bg-[var(--titanium)]"
                              )}
                            >
                              <div className="min-w-0">
                                <div className="flex flex-wrap items-center gap-2">
                                  <span className="text-[14px] font-medium">{card.title}</span>
                                  <span
                                    className={cn(
                                      "rounded px-1.5 py-0.5 font-mono text-[10px]",
                                      selected
                                        ? "bg-white/15 text-[var(--porcelain)]"
                                        : "bg-[var(--porcelain)] text-[var(--slate)]"
                                    )}
                                  >
                                    {card.status}
                                  </span>
                                </div>
                                <p
                                  className={cn(
                                    "mt-0.5 font-mono text-[11px]",
                                    selected ? "text-white/70" : "text-[var(--slate)]"
                                  )}
                                >
                                  {card.modelId}
                                </p>
                                <p
                                  className={cn(
                                    "mt-1.5 text-[12px] leading-[1.45]",
                                    selected ? "text-white/80" : "text-[var(--slate)]"
                                  )}
                                >
                                  {card.description}
                                </p>
                              </div>
                              {selected && (
                                <Check className="mt-0.5 size-4 shrink-0 text-[var(--porcelain)]" />
                              )}
                            </button>
                          );
                        })}
                      </div>
                    </section>

                    <section className="flex items-center justify-between gap-4 border-t border-[var(--alloy)]/70 pt-5">
                      <div>
                        <p className="text-[14px] font-medium text-[var(--graphite)]">
                          Allow provider fallback
                        </p>
                        <p className="text-[12px] text-[var(--slate)]">
                          Switch to alternate only before any answer bytes stream.
                        </p>
                      </div>
                      <KineticSwitch
                        checked={allowFallback}
                        onChange={setAllowFallback}
                        label="Allow provider fallback"
                      />
                    </section>

                    <section className="border-t border-[var(--alloy)]/70 pt-5">
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Default routing mode
                      </p>
                      <div className="mt-2.5 inline-flex flex-wrap gap-1 rounded-[10px] bg-[var(--titanium)] p-1">
                        {MODE_OPTIONS.map((opt) => (
                          <button
                            key={opt.id}
                            type="button"
                            onClick={() => setMode(opt.id)}
                            className={cn(
                              "rounded-[7px] px-3 py-1.5 text-[13px] font-medium transition-colors",
                              mode === opt.id
                                ? "bg-[var(--paper-raised)] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-raised)]"
                                : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
                            )}
                          >
                            {opt.label}
                          </button>
                        ))}
                      </div>
                    </section>
                  </>
                )}

                {activeTab === "appearance" && (
                  <>
                    <section className="flex items-center justify-between gap-4 rounded-[12px] bg-[var(--titanium)]/65 p-4">
                      <div>
                        <p className="text-[14px] font-medium text-[var(--graphite)]">
                          Force reduced motion
                        </p>
                        <p className="mt-0.5 text-[12px] text-[var(--slate)]">
                          Keep the KINETIC mark static and minimize spatial transitions.
                        </p>
                      </div>
                      <KineticSwitch
                        checked={reducedMotionOverride}
                        onChange={setReducedMotionOverride}
                        label="Force reduced motion"
                      />
                    </section>

                    <section className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      <div className="rounded-[12px] bg-[var(--paper-bg)]/65 p-4">
                        <p className="mono-label text-[10px] uppercase">Brand mark</p>
                        <div className="mt-3 flex items-center gap-4">
                          <DirectionalMark height={36} tone="paper" />
                          <p className="text-[12px] text-[var(--paper-muted)]">
                            Two-tone split Z · 3 segments
                          </p>
                        </div>
                      </div>
                      <div className="rounded-[12px] bg-[var(--paper-bg)]/65 p-4">
                        <p className="mono-label text-[10px] uppercase">Typography</p>
                        <p className="font-display mt-2 text-[20px] font-medium tracking-[-0.01em] text-[var(--paper-ink)]">
                          Lora &amp; DM Sans
                        </p>
                        <p className="mono-label mt-1 text-[11px]">Self-hosted at build time</p>
                      </div>
                    </section>

                    <section className="border-t border-[var(--paper-line)]/70 pt-5">
                      <p className="mono-label mb-2.5 text-[10px] uppercase">Paper palette</p>
                      <div className="grid grid-cols-5 gap-2">
                        {[
                          { name: "Linen", hex: "#EDE3D3" },
                          { name: "Paper", hex: "#F7F0E5" },
                          { name: "Raised", hex: "#FAF5EC" },
                          { name: "Espresso", hex: "#29251F" },
                          { name: "Terracotta", hex: "#C24E32" },
                        ].map((s) => (
                          <div key={s.name} className="grid gap-1">
                            <span
                              className="h-9 rounded-[8px] border border-[var(--paper-line)]/70"
                              style={{ backgroundColor: s.hex }}
                            />
                            <span className="truncate font-mono text-[10px] text-[var(--paper-muted)]">
                              {s.name}
                            </span>
                          </div>
                        ))}
                      </div>
                    </section>
                  </>
                )}

                {activeTab === "privacy" && (
                  <>
                    <section className="grid gap-2">
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Retention &amp; evidence policy
                      </p>
                      {[
                        { label: "Active files & history", value: "Retained until deleted" },
                        { label: "Temporary import staging", value: "Max 24 hours" },
                        { label: "Redacted diagnostic logs", value: "7 days" },
                        { label: "Provider payload scope", value: "Minimal permitted excerpts" },
                      ].map((row) => (
                        <div
                          key={row.label}
                          className="flex items-center justify-between rounded-[10px] bg-[var(--titanium)]/60 px-3.5 py-2.5"
                        >
                          <span className="text-[13px] text-[var(--graphite)]">{row.label}</span>
                          <span className="mono-label text-[11px]">{row.value}</span>
                        </div>
                      ))}
                    </section>

                    {sessionQuery.isLive && (
                      <section className="flex items-center justify-between gap-4 border-t border-[var(--alloy)]/70 pt-5">
                        <div>
                          <p className="text-[14px] font-medium text-[var(--graphite)]">
                            Sign out all devices
                          </p>
                          <p className="text-[12px] text-[var(--slate)]">
                            Cancels every active session across all browsers and devices immediately.
                          </p>
                        </div>
                        <button
                          type="button"
                          onClick={handleSignOutAll}
                          disabled={signingOutAll}
                          className="h-[34px] shrink-0 rounded-[8px] bg-[var(--graphite)] px-3.5 text-[13px] font-medium text-[var(--porcelain)] transition-opacity hover:opacity-85 disabled:opacity-50"
                        >
                          {signingOutAll ? "Signing out…" : "Sign out all"}
                        </button>
                      </section>
                    )}

                    <section className="flex items-center justify-between gap-4 border-t border-[var(--alloy)]/70 pt-5">
                      <div>
                        <p className="text-[14px] font-medium text-[var(--graphite)]">
                          Reset local preferences
                        </p>
                        <p className="text-[12px] text-[var(--slate)]">
                          Clears current draft, attachments, mode, and motion override.
                        </p>
                      </div>
                      <button
                        type="button"
                        onClick={handleReset}
                        className="h-[34px] shrink-0 rounded-[8px] bg-[var(--titanium)] px-3.5 text-[13px] font-medium text-[var(--graphite)] transition-colors hover:bg-[var(--alloy)]/60"
                      >
                        {resetNotice ? "Reset ✓" : "Reset"}
                      </button>
                    </section>
                  </>
                )}

                {activeTab === "system" && (
                  <>
                    <section className="grid gap-2">
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Service health
                      </p>
                      {[
                        { service: "Frontend (Next.js 16)", status: "Ready", ok: true },
                        { service: "Rust API (/api/v1)", status: "Not connected", ok: false },
                        { service: "EmbeddingGemma (768d)", status: "Awaiting backend", ok: false },
                        { service: "Image provider", status: "Disabled by default", ok: false },
                      ].map((item) => (
                        <div
                          key={item.service}
                          className="flex items-center justify-between rounded-[10px] bg-[var(--titanium)]/60 px-3.5 py-2.5"
                        >
                          <span className="text-[13px] text-[var(--graphite)]">{item.service}</span>
                          <span className="mono-label inline-flex items-center gap-1.5 text-[11px]">
                            <span
                              className={cn(
                                "size-1.5 rounded-full",
                                item.ok ? "bg-[var(--graphite)]" : "bg-[var(--alloy)]"
                              )}
                            />
                            {item.status}
                          </span>
                        </div>
                      ))}
                    </section>

                    <section className="border-t border-[var(--alloy)]/70 pt-5">
                      <p className="text-[14px] font-medium text-[var(--graphite)]">
                        Execution envelope (Agent.md §14)
                      </p>
                      <div className="mt-2.5 grid grid-cols-2 gap-2">
                        {[
                          { label: "Max file size", value: "25 MiB" },
                          { label: "Interactive deadline", value: "60 s" },
                          { label: "Tool budget / run", value: "4 calls" },
                          { label: "SQL worker cap", value: "512 MiB · 5 s" },
                        ].map((stat) => (
                          <div key={stat.label} className="rounded-[10px] bg-[var(--titanium)]/60 p-3">
                            <p className="mono-label text-[10px] uppercase">{stat.label}</p>
                            <p className="mt-1 font-mono text-[14px] font-medium text-[var(--graphite)]">
                              {stat.value}
                            </p>
                          </div>
                        ))}
                      </div>
                    </section>
                  </>
                )}
              </motion.div>
            </AnimatePresence>
          </div>

          {/* Footer */}
          <div className="flex h-[58px] shrink-0 items-center justify-between border-t border-[var(--alloy)]/75 px-6">
            <p className="mono-label text-[11px]">Saved locally · Esc to close</p>
            <button
              type="button"
              onClick={() => setOpen(false)}
              className="h-[36px] rounded-[9px] bg-[var(--graphite)] px-5 text-[13px] font-medium text-[var(--porcelain)] transition-opacity hover:opacity-90"
            >
              Done
            </button>
          </div>
        </div>
      </div>
    </dialog>
  );
}
