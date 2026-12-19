"use client";

import { useId, useRef } from "react";
import { motion } from "motion/react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { useModelsQuery, useSessionQuery } from "@/hooks/use-zeo-api";
import { KINETIC_SPRING } from "@/lib/motion";
import type { ModelAlias } from "@/lib/schemas";
import { cn } from "@/lib/cn";

const FALLBACK_MODEL_OPTIONS: Array<{
  id: ModelAlias;
  label: string;
  detail: string;
  status?: "ready" | "unavailable";
}> = [
  { id: "auto", label: "Auto", detail: "Select best verified route" },
  { id: "primary", label: "Primary", detail: "DeepSeek · primary slot" },
  { id: "alternate", label: "Alternate", detail: "GLM-5.3 Flash (disabled until probed)" },
];

export function ModelSelector({ className }: { className?: string }) {
  const popoverId = useId();
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const model = useWorkspaceStore((s) => s.model);
  const setModel = useWorkspaceStore((s) => s.setModel);

  const sessionQuery = useSessionQuery();
  const modelsQuery = useModelsQuery(sessionQuery.isLive);

  const options =
    sessionQuery.isLive && modelsQuery.data
      ? modelsQuery.data.models.map((slot) => ({
          id: slot.alias as ModelAlias,
          label: slot.label,
          status: slot.status,
          detail:
            slot.status === "ready"
              ? `Ready · ${slot.capabilities.join(", ")}`
              : slot.detail ?? "Unavailable",
        }))
      : FALLBACK_MODEL_OPTIONS;

  const label = options.find((m) => m.id === model)?.label ?? "Auto";

  return (
    <div className={cn("relative inline-flex items-center", className)}>
      <motion.button
        type="button"
        whileHover={{ y: -0.5 }}
        whileTap={{ scale: 0.96 }}
        transition={KINETIC_SPRING}
        popoverTarget={popoverId}
        className="inline-flex items-center whitespace-pre rounded-md border-0 font-sans text-[15px] font-medium leading-normal tracking-[-0.01em] text-[var(--graphite)] outline-none transition-opacity duration-200 hover:opacity-65 focus:outline-none focus-visible:outline-none focus-visible:opacity-65"
        aria-label={`Model selector: ${label}`}
      >
        {`${label}  ↓`}
      </motion.button>

      <div
        ref={popoverRef}
        id={popoverId}
        popover="auto"
        className="kinetic-popover w-[276px] rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-2 shadow-[0_14px_34px_-12px_rgba(28,34,36,0.16)]"
        style={{ margin: "auto" }}
      >
        <p className="mono-label px-2.5 pb-1.5 pt-1 text-[11px] uppercase">
          {sessionQuery.isLive ? "Live model slots" : "Model slot"}
        </p>
        <ul className="grid gap-0.5">
          {options.map((opt) => (
            <li key={opt.id}>
              <button
                type="button"
                onClick={() => {
                  setModel(opt.id);
                  popoverRef.current?.hidePopover?.();
                }}
                className={cn(
                  "flex w-full flex-col rounded-[8px] px-2.5 py-2 text-left outline-none transition-all duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] hover:translate-x-[2px] hover:bg-[var(--titanium)] focus:outline-none focus-visible:bg-[var(--titanium)]",
                  model === opt.id && "bg-[var(--titanium)]"
                )}
              >
                <span className="flex items-center justify-between gap-2 text-[14px] font-medium text-[var(--graphite)]">
                  <span>{opt.label}</span>
                  {opt.status && (
                    <span className="font-mono text-[10px] uppercase text-[var(--slate)]">
                      {opt.status}
                    </span>
                  )}
                </span>
                <span className="text-[12px] text-[var(--slate)]">{opt.detail}</span>
              </button>
            </li>
          ))}
        </ul>
      </div>
    </div>
  );
}
