"use client";

import { useId, useRef, useState } from "react";
import { AnimatePresence, motion } from "motion/react";
import { useWorkspaceStore, type ComposerVisualState } from "@/stores/workspace-store";
import { ModelSelector } from "@/components/layout/model-selector";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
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
  { id: "analytics", label: "Analytics", hint: "Calculate from an attached spreadsheet" },
  { id: "mixed", label: "Mixed", hint: "Calculate and check document evidence separately" },
  { id: "image", label: "Image", hint: "Disabled until provider is set" },
];

/**
 * KINETIC `Composer` component (768 × 162, radius 18px, Porcelain #F6F6F2).
 * Calm neutral Graphite/Titanium/Porcelain controls with fluid spring interactions.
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

  const multipleSheets = !isProcessing && attachments.filter((a) => /\.(xlsx|csv)$/i.test(a.name)).length > 1;

  const handleSubmit = () => {
    if (multipleSheets) return;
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
        file,
      });
    });
  };

  const surface = (
    <motion.div
      data-testid="kinetic-composer"
      data-state={visualState}
      animate={{
        scale: dragging ? 1.006 : 1,
      }}
      transition={KINETIC_SPRING}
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
        "relative h-[162px] w-full max-w-[768px] rounded-[18px] bg-[var(--porcelain)] shadow-[0_1px_2px_rgba(28,34,36,0.025)] transition-[box-shadow,background-color] duration-300 ease-[cubic-bezier(0.22,1,0.36,1)]",
        "focus-within:shadow-[0_14px_38px_-18px_rgba(28,34,36,0.14)]",
        dragging && "shadow-[0_18px_46px_-18px_rgba(28,34,36,0.18)] bg-[#fcfcfa]",
        className
      )}
    >
      {multipleSheets && (
        <p role="alert" className="absolute bottom-full mb-1 rounded bg-[var(--porcelain)] px-3 py-1 text-xs">
          Remove extra spreadsheets before sending. You can analyze one workbook at a time.
        </p>
      )}
      {/* Hidden native file input */}
      <input
        ref={fileInputRef}
        id={fileInputId}
        type="file"
        multiple
        accept=".pdf,.txt,.docx,.csv,.xlsx"
        className="sr-only"
        onChange={(e) => {
          handleFileChange(e.target.files);
          e.target.value = "";
        }}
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
          "kinetic-composer-input absolute left-[24px] right-[24px] top-[21px] h-[40px] resize-none appearance-none border-0 bg-transparent font-sans text-[20px] font-normal leading-[normal] tracking-[-0.02em] text-[var(--graphite)] shadow-none outline-none outline-0 outline-offset-0 ring-0 placeholder:text-[var(--slate)] focus:border-0 focus:shadow-none focus:outline-none focus:outline-0 focus:outline-offset-0 focus:ring-0 focus-visible:outline-none focus-visible:outline-0 focus-visible:outline-offset-0 focus-visible:ring-0",
          isProcessing && "placeholder:text-[var(--slate)]"
        )}
      />

      {/* Attachment pill row — exact Figma position (left: 24px, top: 64px) */}
      <AnimatePresence initial={false}>
        {(forcedAttachment || (!forcedValue && attachments.length > 0)) && !isProcessing && (
          <motion.div
            key="attachment-row"
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -3 }}
            transition={{ duration: 0.2, ease: KINETIC_EASE }}
            className="absolute left-[24px] right-[24px] top-[64px] flex items-center gap-4 overflow-x-auto"
          >
            {forcedAttachment ? (
              <span className="mono-label inline-flex items-center gap-5 whitespace-nowrap">
                <span>{forcedAttachment}</span>
                <span aria-hidden="true">×</span>
              </span>
            ) : (
              <AnimatePresence initial={false}>
                {attachments.map((att) => (
                  <motion.span
                    key={att.id}
                    layout
                    initial={{ opacity: 0, scale: 0.94, y: 3 }}
                    animate={{ opacity: 1, scale: 1, y: 0 }}
                    exit={{ opacity: 0, scale: 0.92, y: -2 }}
                    transition={KINETIC_SPRING}
                    className="mono-label inline-flex items-center gap-4 whitespace-nowrap"
                  >
                    <span>{att.name}</span>
                    <button
                      type="button"
                      aria-label={`Remove ${att.name}`}
                      onClick={() => removeAttachment(att.id)}
                      className="rounded text-[var(--slate)] transition-colors duration-150 hover:text-[var(--graphite)]"
                    >
                      ×
                    </button>
                  </motion.span>
                ))}
              </AnimatePresence>
            )}
          </motion.div>
        )}
      </AnimatePresence>

      {/* Responsive bottom action row — exact Figma spacing on desktop, zero overlap on mobile */}
      <div className="absolute inset-x-3 bottom-3 flex items-center justify-between gap-2 sm:bottom-[16px] sm:left-[24px] sm:right-[17px]">
        <div className="flex min-w-0 items-center gap-3 leading-none text-[var(--graphite)] sm:gap-[22px]">
          <motion.button
            type="button"
            whileHover={readOnly ? undefined : { y: -0.5 }}
            whileTap={readOnly ? undefined : { scale: 0.96 }}
            transition={KINETIC_SPRING}
            onClick={() => fileInputRef.current?.click()}
            disabled={readOnly}
            aria-label="Add source file"
            className="group inline-flex h-[44px] items-center gap-1.5 rounded-md border-0 font-sans text-[14px] font-medium leading-normal text-[var(--graphite)] outline-none transition-opacity duration-200 hover:opacity-70 focus:outline-none focus-visible:outline-none focus-visible:opacity-65 disabled:cursor-default disabled:hover:opacity-100 sm:gap-[22px] sm:text-[15px]"
          >
            <span
              className="text-[21px] font-normal leading-none transition-transform duration-300 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:rotate-90"
              aria-hidden="true"
            >
              ＋
            </span>
            <span className="hidden sm:inline">Attach</span>
          </motion.button>

          <motion.button
            type="button"
            whileHover={{ y: -0.5 }}
            whileTap={{ scale: 0.96 }}
            transition={KINETIC_SPRING}
            popoverTarget={toolsPopoverId}
            aria-label="Select mode and tools"
            className="inline-flex h-[44px] items-center whitespace-nowrap rounded-md border-0 font-sans text-[14px] font-medium leading-normal text-[var(--graphite)] outline-none transition-opacity duration-200 hover:opacity-70 focus:outline-none focus-visible:outline-none focus-visible:opacity-65 sm:text-[15px]"
          >
            {mode === "auto" ? "Tools ↓" : `${mode[0]?.toUpperCase()}${mode.slice(1)} ↓`}
          </motion.button>

          <div
            ref={toolsPopoverRef}
            id={toolsPopoverId}
            popover="auto"
            className="kinetic-popover w-[248px] rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-2 shadow-[0_14px_34px_-12px_rgba(28,34,36,0.16)]"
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
                      "flex w-full flex-col rounded-[8px] px-2.5 py-2 text-left transition-all duration-150 ease-[cubic-bezier(0.22,1,0.36,1)] hover:translate-x-[2px] hover:bg-[var(--titanium)]",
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

        {/* Right actions: model selector + primary action button */}
        <div className="flex shrink-0 items-center gap-2 sm:gap-[18px]">
          <ModelSelector />

          <motion.button
            type="button"
            onClick={handleSubmit}
            disabled={multipleSheets}
            data-testid="composer-action"
            whileHover={{ y: -1, scale: 1.01 }}
            whileTap={{ scale: 0.96 }}
            transition={KINETIC_SPRING}
            className={cn(
              "group inline-flex h-[40px] w-[82px] items-center justify-center overflow-hidden rounded-[10px] border-0 font-sans text-[15px] font-medium leading-normal outline-none transition-colors duration-250 ease-[cubic-bezier(0.22,1,0.36,1)] focus:outline-none focus-visible:outline-none sm:h-[44px] sm:w-[96px] sm:text-[16px]",
              isProcessing || isAttached
                ? "bg-[var(--graphite)] text-[var(--porcelain)] hover:bg-[var(--graphite)]/90"
                : "bg-[var(--titanium)] text-[var(--graphite)] hover:bg-[var(--alloy)]/55"
            )}
          >
          <AnimatePresence mode="wait" initial={false}>
            {isProcessing ? (
              <motion.span
                key="stop-label"
                initial={{ opacity: 0, y: 5 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -5 }}
                transition={{ duration: 0.16, ease: KINETIC_EASE }}
                className="whitespace-nowrap"
              >
                Stop
              </motion.span>
            ) : (
              <motion.span
                key="send-label"
                initial={{ opacity: 0, y: 5 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -5 }}
                transition={{ duration: 0.16, ease: KINETIC_EASE }}
                className="inline-flex items-center gap-1.5 whitespace-nowrap"
              >
                <span>Send</span>
                <span
                  aria-hidden="true"
                  className="inline-block transition-transform duration-200 ease-[cubic-bezier(0.22,1,0.36,1)] group-hover:-translate-y-[1.5px] group-hover:translate-x-[1.5px]"
                >
                  ↗
                </span>
              </motion.span>
            )}
          </AnimatePresence>
          </motion.button>
        </div>
      </div>
    </motion.div>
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
