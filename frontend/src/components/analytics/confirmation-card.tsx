"use client";

import { AlertTriangle, CheckCircle2, GitBranch, ShieldAlert } from "lucide-react";
import type {
  AnalysisClarificationEvent,
  ClarificationOption,
  FormulaWarningEvent,
} from "@/lib/analytics/contracts";

interface FormulaWarningCardProps {
  warning: FormulaWarningEvent;
  onApproveCached?: () => void;
  disabled?: boolean;
}

/**
 * Displays structured formula recalculation discrepancies, blocked formulas (never bypassable),
 * and explicit cache-consent prompts bound to one revision and plan.
 */
export function FormulaWarningCard({
  warning,
  onApproveCached,
  disabled = false,
}: FormulaWarningCardProps) {
  const isBlocked = warning.blocked;
  const needsConsent = warning.requires_consent && !isBlocked;

  return (
    <section
      aria-label={`Formula status for ${warning.sheet_id}`}
      data-testid="formula-warning-card"
      className={`mt-4 rounded-[14px] border p-4 text-[13px] ${
        isBlocked
          ? "border-[var(--vermilion)]/60 bg-[var(--vermilion-soft)]/35"
          : "border-[var(--alloy)] bg-[var(--porcelain)]"
      }`}
    >
      <div className="flex items-start gap-2.5">
        {isBlocked ? (
          <ShieldAlert
            className="mt-0.5 size-4 shrink-0 text-[var(--vermilion)]"
            aria-hidden="true"
          />
        ) : (
          <AlertTriangle
            className="mt-0.5 size-4 shrink-0 text-[var(--graphite)]"
            aria-hidden="true"
          />
        )}
        <div className="min-w-0 flex-1 space-y-1.5">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <h3 className="font-medium text-[var(--graphite)]">
              {isBlocked
                ? "Blocked formulas detected"
                : needsConsent
                  ? "Cached formula confirmation required"
                  : "Formula recalculation check"}
            </h3>
            <span className="font-mono text-[11px] text-[var(--slate)]">
              {warning.sheet_id} · rev {warning.revision} · {warning.formula_cell_count} formulas
              {warning.discrepancy_count > 0
                ? ` · ${warning.discrepancy_count} cache ${
                    warning.discrepancy_count === 1 ? "mismatch" : "mismatches"
                  }`
                : ""}
            </span>
          </div>

          <p className="text-[13px] leading-[1.48] text-[var(--slate)]">
            {isBlocked
              ? "Columns containing circular references, hidden-sheet dependencies, external workbook links, forbidden functions, or missing cached values are blocked and cannot be bypassed."
              : needsConsent
                ? "Some cells use Excel functions outside ZEO's recalculated subset. Approve using Excel's saved cached values for this exact revision and plan before running."
                : "ZEO recalculated safe formulas during import and preferred verified recalculated values where Excel's saved cache differed."}
          </p>

          {warning.warnings.length > 0 && (
            <ul className="flex flex-wrap gap-1.5 pt-1">
              {warning.warnings.slice(0, 6).map((code) => (
                <li
                  key={code}
                  className="rounded-md bg-[var(--titanium)] px-2 py-0.5 font-mono text-[11px] text-[var(--graphite)]"
                >
                  {code}
                </li>
              ))}
            </ul>
          )}

          {needsConsent && onApproveCached && (
            <div className="pt-2">
              <button
                type="button"
                disabled={disabled}
                onClick={onApproveCached}
                className="inline-flex min-h-[34px] items-center gap-1.5 rounded-[8px] bg-[var(--graphite)] px-3.5 text-[12.5px] font-medium text-[var(--porcelain)] transition-opacity hover:opacity-90 disabled:opacity-50"
              >
                <CheckCircle2 className="size-3.5" aria-hidden="true" />
                <span>Approve saved cached values &amp; re-run</span>
              </button>
            </div>
          )}
        </div>
      </div>
    </section>
  );
}

interface ClarificationCardProps {
  clarification: AnalysisClarificationEvent;
  onSelectOption?: (option: ClarificationOption) => void;
  disabled?: boolean;
}

/**
 * Confirmation card for sheet selection, cross-sheet join relationship previews,
 * and missing financial assumptions. Selecting an option launches a fresh idempotent turn.
 */
export function ConfirmationCard({
  clarification,
  onSelectOption,
  disabled = false,
}: ClarificationCardProps) {
  return (
    <section
      aria-label={clarification.title}
      data-testid="confirmation-card"
      className="mt-4 rounded-[14px] border border-[var(--alloy)] bg-[var(--porcelain)] p-4 text-[13px] shadow-[0_1px_2px_rgba(28,34,36,0.03)]"
    >
      <div className="space-y-2">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <h3 className="font-medium text-[var(--graphite)]">{clarification.title}</h3>
          <span className="font-mono text-[11px] uppercase text-[var(--slate)]">
            {clarification.kind.replace("_", " ")}
          </span>
        </div>

        <p className="text-[13px] leading-[1.48] text-[var(--slate)]">{clarification.prompt}</p>

        {clarification.relationships.length > 0 && (
          <div className="rounded-[10px] border border-[var(--alloy)]/60 bg-[var(--titanium)]/55 p-3">
            <p className="inline-flex items-center gap-1.5 font-mono text-[11px] font-medium uppercase text-[var(--slate)]">
              <GitBranch className="size-3.5" aria-hidden="true" />
              Relationship preview
            </p>
            <ul className="mt-1.5 space-y-1">
              {clarification.relationships.map((rel, idx) => {
                const keys =
                  rel.key_pairs && rel.key_pairs.length > 0
                    ? rel.key_pairs.map((k) => `${k.left_column} = ${k.right_column}`).join(", ")
                    : `${rel.left_column ?? "?"} = ${rel.right_column ?? "?"}`;
                return (
                  <li
                    key={idx}
                    className="flex flex-wrap items-center justify-between gap-2 font-mono text-[11px]"
                  >
                    <span className="text-[var(--graphite)]">
                      {rel.left_sheet_id} ⋈ {rel.right_sheet_id} on {keys}
                    </span>
                    <span className="text-[var(--slate)]">
                      {rel.cardinality}
                      {rel.unmatched_left !== undefined || rel.unmatched_right !== undefined
                        ? ` · unmatched ${rel.unmatched_left ?? 0}/${rel.unmatched_right ?? 0}`
                        : ""}
                      {rel.duplication_risk ? " · duplication risk" : ""}
                    </span>
                  </li>
                );
              })}
            </ul>
          </div>
        )}

        {clarification.options.length > 0 && onSelectOption && (
          <div className="flex flex-wrap gap-2 pt-1">
            {clarification.options.map((opt) => (
              <button
                key={opt.id}
                type="button"
                disabled={disabled}
                onClick={() => onSelectOption(opt)}
                className="inline-flex min-h-[34px] items-center rounded-[8px] border border-[var(--alloy)] bg-[var(--titanium)]/50 px-3 text-[12.5px] font-medium text-[var(--graphite)] transition-colors hover:border-[var(--graphite)] hover:bg-[var(--graphite)] hover:text-[var(--porcelain)] disabled:opacity-50"
              >
                {opt.label}
              </button>
            ))}
          </div>
        )}
      </div>
    </section>
  );
}
