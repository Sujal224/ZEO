"use client";

import { useId, useRef, useState } from "react";
import { AnimatePresence, motion } from "motion/react";
import { Plus, Send, Square } from "lucide-react";
import { useWorkspaceStore, type ComposerVisualState } from "@/stores/workspace-store";
import { ModelSelector } from "@/components/layout/model-selector";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import { cn } from "@/lib/cn";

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
  /** Optional wrapper className (default max-w-[760px] pill composer). */
  className?: string;
  /** Disable actual textarea editing (for static showcase boards). */
  readOnly?: boolean;
  /** Optional subtle outer well rim around the pill bar only. */
  inWell?: boolean;
  /** Visual variant matching Figma Home (760×68, shows Auto) vs Chat (750×64, sleeker). */
  variant?: "home" | "chat";
}

/**
 * Paper pill composer extracted from Figma `ZEO — Paper Screens` (nodes 3:78, 6:98, 8:153).
 * Clean DM Sans Regular 18px input, cotton-paper texture, beveled `+`, Auto selector, and ink Send.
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
  variant = "home",
}: KineticComposerProps) {
  const fileInputId = useId();
  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [dragging, setDragging] = useState(false);

  const draft = useWorkspaceStore((s) => s.draft);
  const setDraft = useWorkspaceStore((s) => s.setDraft);
  const attachments = useWorkspaceStore((s) => s.attachments);
  const addAttachment = useWorkspaceStore((s) => s.addAttachment);
  const removeAttachment = useWorkspaceStore((s) => s.removeAttachment);
  const storeState = useWorkspaceStore((s) => s.composerState);

  const visualState: ComposerVisualState = forcedState ?? storeState;
  const value = forcedValue !== undefined ? forcedValue : draft;

  const isProcessing = visualState === "processing";
  const isChat = variant === "chat";
  const multipleSheets =
    !isProcessing && attachments.filter((a) => /\.(xlsx|csv)$/i.test(a.name)).length > 1;
  const showAttachments =
    !isProcessing && Boolean(forcedAttachment || (!forcedValue && attachments.length > 0));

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

  return (
    <div className={cn("w-full", isChat ? "max-w-[750px]" : "max-w-[760px]", className)}>
      {multipleSheets && (
        <p
          role="alert"
          className="mb-2 rounded-[12px] border border-[var(--paper-accent)]/40 bg-[var(--paper-accent-soft)]/70 px-3.5 py-2 text-[12.5px] text-[var(--paper-ink)]"
        >
          Remove extra spreadsheets before sending. You can analyze one workbook at a time.
        </p>
      )}

      {/* Floating attachment chips sit neatly above the pill bar */}
      <AnimatePresence initial={false}>
        {showAttachments && (
          <motion.div
            key="attachment-row"
            initial={{ opacity: 0, y: 4 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0, y: -3 }}
            transition={{ duration: 0.18, ease: KINETIC_EASE }}
            className="mb-2 flex flex-wrap items-center gap-2 px-3"
          >
            {forcedAttachment ? (
              <span className="inline-flex items-center gap-2 rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-3 py-1 font-sans text-[11.5px] font-medium text-[var(--paper-ink)]">
                <span>{forcedAttachment}</span>
                <span aria-hidden="true" className="text-[var(--paper-muted)]">
                  ×
                </span>
              </span>
            ) : (
              attachments.map((att) => (
                <motion.span
                  key={att.id}
                  layout
                  initial={{ opacity: 0, scale: 0.94 }}
                  animate={{ opacity: 1, scale: 1 }}
                  exit={{ opacity: 0, scale: 0.92 }}
                  transition={KINETIC_SPRING}
                  className="inline-flex items-center gap-2 rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-3 py-1 font-sans text-[11.5px] font-medium text-[var(--paper-ink)]"
                >
                  <span className="max-w-[200px] truncate">{att.name}</span>
                  <button
                    type="button"
                    aria-label={`Remove ${att.name}`}
                    onClick={() => removeAttachment(att.id)}
                    className="rounded text-[var(--paper-muted)] transition-colors hover:text-[var(--paper-ink)]"
                  >
                    ×
                  </button>
                </motion.span>
              ))
            )}
          </motion.div>
        )}
      </AnimatePresence>

      {/* Main tactile pill composer (inWell wraps only the pill bar, never floating chips) */}
      <div className={cn(inWell && "rounded-[35px] bg-[var(--paper-bg)] p-[3px]")}>
        <motion.div
          data-testid="kinetic-composer"
          data-state={visualState}
          animate={{ scale: dragging ? 1.006 : 1 }}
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
            "paper-composer paper-tex relative flex w-full items-center gap-2 py-[10px] pl-[10px] pr-[8px] transition-[border-color,box-shadow] duration-200 focus-within:border-[#c3b19a] focus-within:shadow-[var(--paper-shadow-card),0_0_0_3px_rgb(195_177_154/0.18)] sm:gap-3 sm:pl-[12px] sm:pr-[10px]",
            isChat
              ? "[--paper-tex-opacity:0.32] min-h-[64px]"
              : "[--paper-tex-opacity:0.51] min-h-[60px] sm:min-h-[68px]",
            dragging && "border-[var(--paper-ink)]"
          )}
        >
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

          {/* Tactile circular attach button */}
          <motion.button
            type="button"
            whileHover={readOnly ? undefined : { scale: 1.03 }}
            whileTap={readOnly ? undefined : { scale: 0.95 }}
            transition={KINETIC_SPRING}
            onClick={() => fileInputRef.current?.click()}
            disabled={readOnly}
            aria-label="Add source file"
            className={cn(
              "paper-btn-tactile inline-flex shrink-0 items-center justify-center rounded-full text-[var(--paper-ink)] transition-colors hover:bg-[var(--paper-bg)]/80 disabled:cursor-default disabled:opacity-60",
              isChat ? "size-[40px]" : "size-[40px] sm:size-[44px]"
            )}
          >
            <Plus className={isChat ? "size-[18px]" : "size-[19px]"} strokeWidth={1.65} aria-hidden="true" />
          </motion.button>

          {/* Hairline vertical divider (hidden on compact mobile matching Figma 05) */}
          <span
            aria-hidden="true"
            className={cn(
              "hidden w-px shrink-0 bg-[var(--paper-line)] sm:block",
              isChat ? "h-[24px]" : "h-[28px]"
            )}
          />

          {/* DM Sans Regular 18px prompt field (keeps accessible label expected by Playwright specs) */}
          <label htmlFor={`${fileInputId}-prompt`} className="sr-only">
            Ask ZEO a question
          </label>
          <textarea
            id={`${fileInputId}-prompt`}
            value={value}
            readOnly={readOnly}
            rows={1}
            placeholder={isChat || isProcessing ? "Ask a follow-up…" : "Ask anything…"}
            onChange={(e) => {
              if (!readOnly) setDraft(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
                e.preventDefault();
                handleSubmit();
              }
            }}
            className="kinetic-composer-input max-h-[128px] min-w-0 flex-1 resize-none appearance-none border-0 bg-transparent px-1 py-1.5 font-sans text-[16px] font-normal leading-[1.3] text-[var(--paper-ink)] shadow-none outline-none ring-0 placeholder:text-[var(--paper-muted)] sm:text-[18px]"
          />

          {/* Right controls: clean ModelSelector (Auto ▾) + Espresso Send/Stop */}
          <div className="flex shrink-0 items-center gap-1.5 sm:gap-2.5">
            {!isChat && <ModelSelector />}

            <motion.button
              type="button"
              onClick={handleSubmit}
              disabled={multipleSheets}
              data-testid="composer-action"
              aria-label={isProcessing ? "Stop response" : "Send message"}
              whileHover={{ scale: 1.03 }}
              whileTap={{ scale: 0.96 }}
              transition={KINETIC_SPRING}
              className={cn(
                "inline-flex shrink-0 items-center justify-center bg-[var(--paper-ink)] text-[var(--paper-raised)] transition-opacity hover:opacity-92 disabled:opacity-50",
                isChat
                  ? "h-[42px] w-[48px] rounded-[13px]"
                  : "h-[42px] w-[46px] rounded-[13px] sm:h-[46px] sm:w-[52px] sm:rounded-[14px]"
              )}
            >
              <AnimatePresence mode="wait" initial={false}>
                {isProcessing ? (
                  <motion.span
                    key="stop-icon"
                    initial={{ opacity: 0, scale: 0.85 }}
                    animate={{ opacity: 1, scale: 1 }}
                    exit={{ opacity: 0, scale: 0.85 }}
                    transition={{ duration: 0.14, ease: KINETIC_EASE }}
                    className="inline-flex items-center"
                  >
                    <Square className="size-[14px] fill-current" aria-hidden="true" />
                    <span className="sr-only">Stop</span>
                  </motion.span>
                ) : (
                  <motion.span
                    key="send-icon"
                    initial={{ opacity: 0, scale: 0.85 }}
                    animate={{ opacity: 1, scale: 1 }}
                    exit={{ opacity: 0, scale: 0.85 }}
                    transition={{ duration: 0.14, ease: KINETIC_EASE }}
                    className="inline-flex items-center"
                  >
                    <Send
                      className={isChat ? "size-[17px]" : "size-[16px] sm:size-[19px]"}
                      strokeWidth={1.6}
                      aria-hidden="true"
                    />
                    <span className="sr-only">Send</span>
                  </motion.span>
                )}
              </AnimatePresence>
            </motion.button>
          </div>
        </motion.div>
      </div>
    </div>
  );
}
