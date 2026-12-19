"use client";

import { useEffect, useRef } from "react";
import Link from "next/link";
import { X } from "lucide-react";
import { useWorkspaceStore } from "@/stores/workspace-store";

export function SettingsDialog() {
  const dialogRef = useRef<HTMLDialogElement | null>(null);
  const open = useWorkspaceStore((s) => s.settingsOpen);
  const setOpen = useWorkspaceStore((s) => s.setSettingsOpen);
  const reducedMotionOverride = useWorkspaceStore((s) => s.reducedMotionOverride);
  const setReducedMotionOverride = useWorkspaceStore((s) => s.setReducedMotionOverride);
  const model = useWorkspaceStore((s) => s.model);
  const setModel = useWorkspaceStore((s) => s.setModel);

  useEffect(() => {
    const dialog = dialogRef.current;
    if (!dialog) return;
    if (open && !dialog.open) {
      dialog.showModal();
    } else if (!open && dialog.open) {
      dialog.close();
    }
  }, [open]);

  return (
    <dialog
      ref={dialogRef}
      {...({ closedby: "any" } as Record<string, string>)}
      aria-labelledby="settings-dialog-title"
      onClose={() => {
        if (dialogRef.current) dialogRef.current.returnValue = "";
        setOpen(false);
      }}
      className="kinetic-dialog m-auto w-[min(520px,calc(100vw-32px))] rounded-[18px] border border-[var(--alloy)] bg-[var(--porcelain)] p-6 text-[var(--graphite)] shadow-xl"
    >
      <div className="flex items-start justify-between border-b border-[var(--alloy)] pb-4">
        <div>
          <p className="mono-label text-[11px] uppercase">Workspace preferences</p>
          <h1 id="settings-dialog-title" className="mt-1 text-[22px] font-medium tracking-[-0.02em]">
            Settings
          </h1>
        </div>
        <button
          type="button"
          onClick={() => setOpen(false)}
          aria-label="Close settings"
          className="inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)]"
        >
          <X className="size-4" />
        </button>
      </div>

      <div className="mt-5 grid gap-5">
        <div className="flex items-center justify-between gap-4">
          <div>
            <p className="text-[15px] font-medium">Reduced motion</p>
            <p className="text-[13px] text-[var(--slate)]">
              Render the static KINETIC mark regardless of OS preference.
            </p>
          </div>
          <input
            type="checkbox"
            checked={reducedMotionOverride}
            onChange={(e) => setReducedMotionOverride(e.target.checked)}
            aria-label="Force reduced motion"
            className="size-4 accent-[var(--vermilion)]"
          />
        </div>

        <div className="border-t border-[var(--alloy)]/70 pt-5">
          <label htmlFor="default-model-select" className="block text-[15px] font-medium">
            Default model alias
          </label>
          <p className="mt-0.5 text-[13px] text-[var(--slate)]">
            Matches the server-side capability registry in Agent.md Section 11.
          </p>
          <select
            id="default-model-select"
            value={model}
            onChange={(e) => setModel(e.target.value as "auto" | "primary" | "alternate")}
            className="mt-2.5 w-full rounded-[10px] border border-[var(--alloy)] bg-[var(--titanium)] px-3 py-2 text-[14px] text-[var(--graphite)]"
          >
            <option value="auto">Auto (recommended)</option>
            <option value="primary">Primary · DeepSeek (deepseek-flash)</option>
            <option value="alternate">Alternate · GLM-5.3 Flash (probed off)</option>
          </select>
        </div>

        <div className="border-t border-[var(--alloy)]/70 pt-5">
          <p className="mono-label mb-2.5 text-[11px] uppercase">Figma direction views</p>
          <div className="flex flex-wrap gap-2">
            {[
              { href: "/", label: "A / Focus" },
              { href: "/editorial", label: "B / Editorial" },
              { href: "/index", label: "C / Index" },
              { href: "/processing", label: "03 / Processing" },
              { href: "/foundations", label: "01 / Foundations" },
            ].map((item) => (
              <Link
                key={item.href}
                href={item.href}
                onClick={() => setOpen(false)}
                className="rounded-[8px] border border-[var(--alloy)] bg-[var(--titanium)] px-3 py-1.5 text-[13px] font-medium text-[var(--graphite)] transition-colors hover:border-[var(--graphite)]"
              >
                {item.label}
              </Link>
            ))}
          </div>
        </div>
      </div>

      <div className="mt-6 flex justify-end border-t border-[var(--alloy)] pt-4">
        <button
          type="button"
          onClick={() => setOpen(false)}
          className="h-[40px] rounded-[10px] bg-[var(--graphite)] px-5 text-[14px] font-medium text-[var(--porcelain)] transition-opacity hover:opacity-90"
        >
          Done
        </button>
      </div>
    </dialog>
  );
}
