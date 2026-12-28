"use client";

import { useEffect, useId, useRef, useState, useSyncExternalStore } from "react";
import { AnimatePresence, motion } from "motion/react";
import { Check, ChevronDown } from "lucide-react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { useModelsQuery, useSessionQuery } from "@/hooks/use-zeo-api";
import { KINETIC_EASE } from "@/lib/motion";
import type { ModelAlias } from "@/lib/schemas";
import { cn } from "@/lib/cn";

const emptySubscribe = () => () => {};

export function ModelSelector({ className }: { className?: string }) {
  const listboxId = useId();
  const rootRef = useRef<HTMLDivElement | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const [open, setOpen] = useState(false);
  const isHydrated = useSyncExternalStore(
    emptySubscribe,
    () => true,
    () => false
  );

  const model = useWorkspaceStore((s) => s.model);
  const setModel = useWorkspaceStore((s) => s.setModel);

  const sessionQuery = useSessionQuery();
  const modelsQuery = useModelsQuery(sessionQuery.isLive);

  const liveModels = isHydrated && sessionQuery.isLive ? (modelsQuery.data?.models ?? []) : [];
  const hasLiveModels = liveModels.length > 0;
  const activeOption =
    liveModels.find((m) => m.alias === model) ??
    liveModels.find((m) => m.status === "ready") ??
    liveModels[0] ??
    null;

  const isLoading =
    isHydrated && (sessionQuery.isLoading || (sessionQuery.isLive && modelsQuery.isLoading));
  const buttonLabel = hasLiveModels
    ? activeOption?.label ?? "Auto"
    : isLoading
      ? "Auto"
      : "Auto";

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (e: PointerEvent) => {
      if (rootRef.current && !rootRef.current.contains(e.target as Node)) {
        setOpen(false);
      }
    };
    const onKeyDown = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  return (
    <div ref={rootRef} className={cn("relative inline-flex items-center", className)}>
      <button
        ref={triggerRef}
        type="button"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={listboxId}
        aria-label={`Model selector: ${buttonLabel}`}
        onClick={() => setOpen((prev) => !prev)}
        className={cn(
          "inline-flex h-[34px] items-center gap-[5px] rounded-[9px] px-[10px] font-sans text-[13px] font-medium leading-[1.4] text-[var(--paper-muted)] outline-none transition-colors duration-150 hover:bg-[var(--paper-bg)]/70 hover:text-[var(--paper-ink)] focus-visible:outline-none focus-visible:ring-1 focus-visible:ring-[#c3b19a]",
          open && "bg-[var(--paper-bg)]/80 text-[var(--paper-ink)]"
        )}
      >
        <span className="whitespace-nowrap">{buttonLabel}</span>
        <ChevronDown
          aria-hidden="true"
          className={cn(
            "size-3.5 text-[var(--slate)] transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)]",
            open && "rotate-180 text-[var(--graphite)]"
          )}
        />
      </button>

      <AnimatePresence>
        {open && (
          <motion.div
            id={listboxId}
            role="listbox"
            aria-label="Models"
            initial={{ opacity: 0, y: 6, scale: 0.98 }}
            animate={{ opacity: 1, y: 0, scale: 1 }}
            exit={{ opacity: 0, y: 4, scale: 0.98 }}
            transition={{ duration: 0.16, ease: KINETIC_EASE }}
            className="absolute bottom-[calc(100%+24px)] right-0 z-50 w-[236px] origin-bottom-right rounded-[16px] border border-[var(--paper-line)] bg-[var(--paper-raised)] p-1.5 shadow-[0_16px_38px_-14px_rgb(107_81_51/0.28)]"
          >
            {hasLiveModels ? (
              <ul className="grid gap-0.5">
                {liveModels.map((opt) => {
                  const disabled = opt.status !== "ready";
                  const isSelected = activeOption?.alias === opt.alias;
                  const subtitle =
                    opt.status !== "ready"
                      ? "Unavailable"
                      : opt.alias === "auto"
                        ? opt.detail?.replace(/^Routes to\s+/i, "") ?? "Best available"
                        : null;

                  return (
                    <li key={opt.alias} role="option" aria-selected={isSelected}>
                      <button
                        type="button"
                        disabled={disabled}
                        onClick={() => {
                          setModel(opt.alias as ModelAlias);
                          setOpen(false);
                          triggerRef.current?.focus();
                        }}
                        className={cn(
                          "flex w-full items-center justify-between gap-3 rounded-[9px] px-3 py-2 text-left outline-none transition-colors duration-150 hover:bg-[var(--titanium)]/80 focus-visible:bg-[var(--titanium)]/80 disabled:cursor-not-allowed disabled:opacity-45 disabled:hover:bg-transparent",
                          isSelected && "bg-[var(--titanium)]/65"
                        )}
                      >
                        <div className="min-w-0 flex-1">
                          <span className="block truncate text-[14px] font-medium tracking-[-0.01em] text-[var(--graphite)]">
                            {opt.label}
                          </span>
                          {subtitle && (
                            <span className="mt-0.5 block truncate text-[12px] text-[var(--slate)]">
                              {subtitle}
                            </span>
                          )}
                        </div>

                        {isSelected && (
                          <Check
                            className="size-3.5 shrink-0 text-[var(--graphite)]"
                            strokeWidth={2.2}
                            aria-hidden="true"
                          />
                        )}
                      </button>
                    </li>
                  );
                })}
              </ul>
            ) : (
              <p className="px-3 py-2.5 text-[13px] text-[var(--slate)]">
                {isLoading ? "Checking models…" : "No models available."}
              </p>
            )}
          </motion.div>
        )}
      </AnimatePresence>
    </div>
  );
}
