"use client";

import { AnimatePresence, motion } from "motion/react";
import { X } from "lucide-react";
import { KINETIC_EASE } from "@/lib/motion";
import type { CitationRef } from "@/lib/schemas";

interface CitationPanelProps {
  citation: CitationRef | null;
  onClose: () => void;
}

/**
 * Opens beside the answer on desktop and as a full-height sheet on mobile (Agent.md Section 12).
 */
export function CitationPanel({ citation, onClose }: CitationPanelProps) {
  return (
    <AnimatePresence>
      {citation && (
        <>
          {/* Mobile backdrop */}
          <motion.button
            key="citation-backdrop"
            type="button"
            aria-label="Close source preview"
            initial={{ opacity: 0 }}
            animate={{ opacity: 1 }}
            exit={{ opacity: 0 }}
            onClick={onClose}
            className="fixed inset-0 z-40 bg-[var(--paper-ink)]/30 lg:hidden"
          />

          <motion.aside
            key="citation-aside"
            aria-label={`Source preview ${citation.ref}`}
            initial={{ x: 24, opacity: 0 }}
            animate={{ x: 0, opacity: 1 }}
            exit={{ x: 24, opacity: 0 }}
            transition={{ duration: 0.26, ease: KINETIC_EASE }}
            className="paper-tex [--paper-tex-opacity:0.30] fixed inset-y-0 right-0 z-50 flex w-full max-w-[360px] flex-col border-l border-[var(--paper-line)] bg-[var(--paper-surface)] lg:static lg:z-auto lg:w-[320px] lg:shrink-0"
          >
            <div className="flex items-start justify-between border-b border-[var(--paper-line)]/80 px-6 pb-4 pt-5">
              <div className="min-w-0">
                <p className="font-sans text-[11px] font-medium text-[var(--paper-accent)]">
                  Sources{" "}
                  <span className="font-normal text-[var(--paper-muted)]">· {citation.ref}</span>
                </p>
                <h2 className="mt-2 truncate font-sans text-[23px] font-semibold leading-tight tracking-[-0.02em] text-[var(--paper-ink)]">
                  {citation.label}
                </h2>
                <p className="mt-1 font-sans text-[12px] text-[var(--paper-muted)]">
                  rev {citation.revision}
                  {citation.locator
                    ? ` · ${citation.locator}`
                    : citation.page
                      ? ` · Page ${citation.page}`
                      : ""}
                </p>
              </div>
              <button
                type="button"
                onClick={onClose}
                aria-label="Close evidence panel"
                className="inline-flex size-8 shrink-0 items-center justify-center rounded-[8px] text-[var(--paper-muted)] transition-colors hover:bg-[var(--paper-bg)] hover:text-[var(--paper-ink)]"
              >
                <X className="size-4" />
              </button>
            </div>

            <div className="scrollable-region flex-1 px-6 py-5">
              {citation.unavailable ? (
                <div className="rounded-[14px] border border-[var(--paper-line)] bg-[var(--paper-bg)] p-4 text-[14px] text-[var(--paper-muted)]">
                  This source is no longer available or has been removed.
                </div>
              ) : (
                <>
                  <blockquote className="paper-tex [--paper-tex-opacity:0.12] rounded-[14px] border border-[var(--paper-line)] border-l-[3px] border-l-[var(--paper-accent)] bg-[var(--paper-raised)] px-4 py-4 font-sans text-[16px] italic leading-[1.52] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-recent)]">
                    “{citation.excerpt ?? "No excerpt text attached to this locator."}”
                  </blockquote>
                  <p className="mt-5 text-[12.5px] leading-[1.5] text-[var(--paper-muted)]">
                    Source references are locked to this run and checked against the exact imported
                    revision.
                  </p>
                </>
              )}
            </div>
          </motion.aside>
        </>
      )}
    </AnimatePresence>
  );
}
