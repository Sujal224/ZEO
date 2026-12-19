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
            className="fixed inset-0 z-40 bg-[var(--graphite)]/25 lg:hidden"
          />

          <motion.aside
            key="citation-aside"
            aria-label={`Source preview ${citation.ref}`}
            initial={{ x: 24, opacity: 0 }}
            animate={{ x: 0, opacity: 1 }}
            exit={{ x: 24, opacity: 0 }}
            transition={{ duration: 0.26, ease: KINETIC_EASE }}
            className="fixed inset-y-0 right-0 z-50 flex w-full max-w-[380px] flex-col border-l border-[var(--alloy)] bg-[var(--porcelain)] lg:static lg:z-auto lg:w-[360px] lg:shrink-0"
          >
            <div className="flex items-start justify-between border-b border-[var(--alloy)] px-6 py-5">
              <div>
                <p className="mono-label text-[11px] uppercase">
                  Evidence · {citation.ref}
                </p>
                <h2 className="mt-1 text-[17px] font-medium text-[var(--graphite)]">
                  {citation.label}
                </h2>
                <p className="mono-label mt-1 text-[12px]">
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
                className="inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)]"
              >
                <X className="size-4" />
              </button>
            </div>

            <div className="scrollable-region flex-1 px-6 py-6">
              {citation.unavailable ? (
                <div className="rounded-[12px] border border-[var(--alloy)] bg-[var(--titanium)] p-4 text-[14px] text-[var(--slate)]">
                  This source is no longer available or has been removed.
                </div>
              ) : (
                <>
                  <p className="mono-label mb-3 text-[11px] uppercase">Excerpt</p>
                  <blockquote className="rounded-[12px] border-l-2 border-[var(--vermilion)] bg-[var(--titanium)] px-4 py-3.5 text-[15px] leading-[1.6] text-[var(--graphite)]">
                    {citation.excerpt ?? "No excerpt text attached to this locator."}
                  </blockquote>
                  <p className="mt-5 text-[12px] leading-[1.5] text-[var(--slate)]">
                    Source references are run-scoped. A valid locator alone confirms provenance,
                    not full semantic entailment.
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
