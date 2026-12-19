"use client";

import { useId, useRef } from "react";
import { useWorkspaceStore } from "@/stores/workspace-store";
import type { ModelAlias } from "@/lib/schemas";
import { cn } from "@/lib/cn";

const MODEL_OPTIONS: Array<{ id: ModelAlias; label: string; detail: string }> = [
  { id: "auto", label: "Auto", detail: "Select best verified route" },
  { id: "primary", label: "Primary", detail: "DeepSeek · deepseek-flash" },
  { id: "alternate", label: "Alternate", detail: "GLM-5.3 Flash (disabled until probed)" },
];

export function ModelSelector({ className }: { className?: string }) {
  const popoverId = useId();
  const popoverRef = useRef<HTMLDivElement | null>(null);
  const model = useWorkspaceStore((s) => s.model);
  const setModel = useWorkspaceStore((s) => s.setModel);

  const label = MODEL_OPTIONS.find((m) => m.id === model)?.label ?? "Auto";

  return (
    <div className={cn("relative inline-flex items-center", className)}>
      <button
        type="button"
        popoverTarget={popoverId}
        className="inline-flex items-center whitespace-pre font-sans text-[15px] font-medium leading-normal tracking-[-0.01em] text-[var(--graphite)] transition-opacity hover:opacity-70"
        aria-label={`Model selector: ${label}`}
      >
        {`${label}  ↓`}
      </button>

      <div
        ref={popoverRef}
        id={popoverId}
        popover="auto"
        className="kinetic-popover w-[276px] rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-2 shadow-sm"
        style={{ margin: "auto" }}
      >
        <p className="mono-label px-2.5 pb-1.5 pt-1 text-[11px] uppercase">Model slot</p>
        <ul className="grid gap-0.5">
          {MODEL_OPTIONS.map((opt) => (
            <li key={opt.id}>
              <button
                type="button"
                onClick={() => {
                  setModel(opt.id);
                  popoverRef.current?.hidePopover?.();
                }}
                className={cn(
                  "flex w-full flex-col rounded-[8px] px-2.5 py-2 text-left transition-colors hover:bg-[var(--titanium)]",
                  model === opt.id && "bg-[var(--titanium)]"
                )}
              >
                <span className="text-[14px] font-medium text-[var(--graphite)]">
                  {opt.label}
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
