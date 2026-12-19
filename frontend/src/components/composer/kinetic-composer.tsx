"use client";

import { useId, useRef, useState } from "react";
import { useWorkspaceStore, type ComposerVisualState } from "@/stores/workspace-store";
import { cn } from "@/lib/cn";
import type { ZeoMode } from "@/lib/schemas";

interface KineticComposerProps {
  /** Override visual state for demo/spec sheets (e.g. /editorial, /processing, /foundations). */
  forcedState?: ComposerVisualState;
  /** Override displayed prompt text (e.g. Foundations showcase). */
  forcedValue?: string;
  /** Override displayed attachment label (e.g. "Q2 Report.pdf"). */
  forcedAttachment?: string;
  /** Called when Send is triggered in interactive mode. */
  onSend?: (payload: { prompt: string; attachments: string[] }) => void;
  /** Called when Stop is triggered in processing mode. */
  onStop?: () => void;
  /** Optional wrapper className (default exact Figma 768 × 162). */
  className?: string;
  /** Disable actual textarea editing (for static showcase boards). */
  readOnly?: boolean;
  /** Wrap composer inside the B / Editorial 1px Titanium "Input well" rim. */
  inWell?: boolean;
}

const TOOL_OPTIONS: Array<{ id: ZeoMode; label: string; hint: string }> = [
  { id: "auto", label: "Auto", hint: "Route based on selected sources" },
  { id: "documents", label: "Documents", hint: "Grounded retrieval with citations" },
  { id: "analytics", label: "Analytics", hint: "Typed plan & DuckDB calculation" },
  { id: "mixed", label: "Mixed", hint: "Compare policy & spreadsheet data" },
  { id: "image", label: "Image", hint: "Disabled until provider is set" },
];

/**
 * Exact Figma `Composer` component (node 2:92 — 768 × 162, radius 18px, Porcelain #F6F6F2).
 * Variants:
 * - State=Idle: "Ask a question or drop a file…", Titanium Send button
 * - State=Attached: Graphite prompt, mono attachment pill, Vermilion Send button
 * - State=Processing: "Ask a follow-up…", Graphite Stop button with Porcelain label
 */
export function KineticComposer({
  forcedState,
  forcedValue,
  forcedAttachment,
  onSend,
  onStop,
  className,
  readOnly = false,
  inWell = false,
}: KineticComposerProps) {
  const fileInputId = useId();
  const toolsPopoverId = useId();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const toolsPopoverRef = useRef<HTMLDivElement | null>(null);
  const [dragging, setDragging] = useState(false);

  const draft = useWorkspaceStore((s) => s.draft);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const attachments = useWorkspaceStore((s) => s.attachments);
  const addAttachment = useWorkspaceStore((s) => s.addAttachment);
  const removeAttachment = useWorkspaceStore((s) => s.removeAttachment);
  const storeState = useWorkspaceStore((s) => s.composerState);
  const mode = useWorkspaceStore((s) => s.mode);
  const setMode = useWorkspaceStore((s) => s.setMode);

  const visualState: ComposerVisualState = forcedState ?? storeState;
  const value = forcedValue !== undefined ? forcedValue : draft;

  const isProcessing = visualState === "processing";
  const isAttached = visualState === "attached";

  const handleSubmit = () => {
    if (isProcessing) {
      onStop?.();
      return;
    }
    if (readOnly && onSend) {
      onSend({
        prompt: value.trim() || "Compare revenue across both quarters.",
        attachments: forcedAttachment ? [forcedAttachment] : attachments.map((a) => a.name),
      });
      return;
    }
    const trimmed = value.trim();
    const names = forcedAttachment ? [forcedAttachment] : attachments.map((a) => a.name);
    if (!trimmed && names.length === 0) return;
    onSend?.({ prompt: trimmed, attachments: names });
  };

  const handleFileChange = (files: FileList | null) => {
    if (!files || files.length === 0) return;
    Array.from(files).forEach((file) => {
      addAttachment({
        id: `att_${Date.now()}_${file.name}`,
        name: file.name,
      });
    });
  };

  const surface = (
    <div
      data-testid="kinetic-composer"
      data-state={visualState}
      onDragOver={(e) => {
        if (readOnly) return;
        e.preventDefault();
        setDragging(true);
      }}
      onDragLeave={() => setDragging(false)}
      onDrop={(e) => {
        if (readOnly) return;
        e.preventDefault();
        setDragging(false);
        handleFileChange(e.dataTransfer.files);
      }}
      className={cn(
        "relative h-[162px] w-full max-w-[768px] rounded-[18px] bg-[var(--porcelain)] transition-colors",
        dragging && "ring-2 ring-[var(--vermilion)]",
        className
      )}
    >
      {/* Hidden native file input */}
      <input
        ref={fileInputRef}
        id={fileInputId}
        type="file"
        multiple
        accept=".pdf,.txt,.docx,.csv,.xlsx"
        className="sr-only"
        onChange={(e) => handleFileChange(e.target.files)}
        tabIndex={-1}
      />

      {/* Prompt input area */}
      <label htmlFor={`${fileInputId}-prompt`} className="sr-only">
        Ask ZEO a question
      </label>
      <textarea
        id={`${fileInputId}-prompt`}
        value={value}
        readOnly={readOnly}
        rows={2}
        placeholder={isProcessing ? "Ask a follow-up…" : "Ask a question or drop a file…"}
        onChange={(e) => {
          if (!readOnly) setDraft(e.target.value);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            handleSubmit();
          }
        }}
        className={cn(
          "absolute left-[24px] right-[24px] top-[21px] h-[40px] resize-none bg-transparent font-sans text-[20px] font-normal leading-[normal] tracking-[-0.02em] text-[var(--graphite)] placeholder:text-[var(--slate)] focus:outline-none",
          isProcessing && "placeholder:text-[var(--slate)]"
        )}
      />

      {/* Attachment pill row — exact Figma position (left: 24px, top: 64px) */}
      {(forcedAttachment || (!forcedValue && attachments.length > 0)) && !isProcessing && (
        <div className="absolute left-[24px] right-[24px] top-[64px] flex items-center gap-4 overflow-x-auto">
          {forcedAttachment ? (
            <span className="mono-label inline-flex items-center gap-5 whitespace-nowrap">
              <span>{forcedAttachment}</span>
              <span aria-hidden="true">×</span>
            </span>
          ) : (
            attachments.map((att) => (
              <span
                key={att.id}
                className="mono-label inline-flex items-center gap-4 whitespace-nowrap"
              >
                <span>{att.name}</span>
                <button
                  type="button"
                  aria-label={`Remove ${att.name}`}
                  onClick={() => removeAttachment(att.id)}
                  className="text-[var(--slate)] transition-colors hover:text-[var(--graphite)]"
                >
                  ×
                </button>
              </span>
            ))
          )}
        </div>
      )}

      {/* Bottom tools cluster — exact Figma position (left: 24px, top: 113px, gap: 22px) */}
      <div className="absolute bottom-[23px] left-[24px] flex items-center gap-[22px] leading-none text-[var(--graphite)]">
        <button
          type="button"
          onClick={() => fileInputRef.current?.click()}
          disabled={readOnly}
          aria-label="Add source file"
          className="inline-flex items-center gap-[22px] font-sans text-[15px] font-medium leading-normal text-[var(--graphite)] transition-opacity hover:opacity-75 disabled:cursor-default disabled:hover:opacity-100"
        >
          <span className="text-[21px] font-normal leading-none" aria-hidden="true">
            ＋
          </span>
          <span>Attach</span>
        </button>

        <button
          type="button"
          popoverTarget={toolsPopoverId}
          aria-label="Select mode and tools"
          className="inline-flex items-center whitespace-pre font-sans text-[15px] font-medium leading-normal text-[var(--graphite)] transition-opacity hover:opacity-75"
        >
          {mode === "auto" ? "Tools  ↓" : `${mode[0]?.toUpperCase()}${mode.slice(1)}  ↓`}
        </button>

        <div
          ref={toolsPopoverRef}
          id={toolsPopoverId}
          popover="auto"
          className="kinetic-popover w-[248px] rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-2 shadow-sm"
          style={{ margin: "auto" }}
        >
          <p className="mono-label px-2.5 pb-1.5 pt-1 text-[11px] uppercase">Mode</p>
          <ul className="grid gap-0.5">
            {TOOL_OPTIONS.map((opt) => (
              <li key={opt.id}>
                <button
                  type="button"
                  onClick={() => {
                    setMode(opt.id);
                    toolsPopoverRef.current?.hidePopover?.();
                  }}
                  className={cn(
                    "flex w-full flex-col rounded-[8px] px-2.5 py-2 text-left transition-colors hover:bg-[var(--titanium)]",
                    mode === opt.id && "bg-[var(--titanium)]"
                  )}
                >
                  <span className="text-[14px] font-medium text-[var(--graphite)]">
                    {opt.label}
                  </span>
                  <span className="text-[12px] text-[var(--slate)]">{opt.hint}</span>
                </button>
              </li>
            ))}
          </ul>
        </div>
      </div>

      {/* Primary action button — exact Figma position (right: 17px, bottom: 16px, 96 × 44, radius 10px) */}
      <button
        type="button"
        onClick={handleSubmit}
        data-testid="composer-action"
        className={cn(
          "absolute bottom-[16px] right-[17px] inline-flex h-[44px] w-[96px] items-center justify-center rounded-[10px] font-sans text-[16px] font-medium leading-normal transition-colors",
          isProcessing
            ? "bg-[var(--graphite)] text-[var(--porcelain)] hover:opacity-90"
            : isAttached
              ? "bg-[var(--vermilion)] text-[var(--graphite)] hover:brightness-95"
              : "bg-[var(--titanium)] text-[var(--graphite)] hover:bg-[var(--alloy)]/60"
        )}
      >
        {isProcessing ? "Stop" : "Send  ↗"}
      </button>
    </div>
  );

  if (inWell) {
    return (
      <div className="w-full max-w-[770px] rounded-[19px] bg-[var(--titanium)] p-px">
        {surface}
      </div>
    );
  }

  return surface;
}
