"use client";

import { useId, useState } from "react";
import { CheckCircle2, ChevronDown, ChevronUp, ShieldCheck } from "lucide-react";
import type { FinancialMetric, FinancialSummaryEvent } from "@/lib/analytics/contracts";

function formatMetricDisplay(metric: FinancialMetric): { text: string; isUndefined: boolean } {
  const v = metric.value;
  if (v.kind === "undefined") {
    return { text: "Undefined", isUndefined: true };
  }
  return { text: v.formatted, isUndefined: false };
}

/**
 * Responsive KINETIC financial KPI cards bound to one verified `result_id`,
 * displaying exact formatted totals/margins, favorability polarity, undefined denominators,
 * and an accessible disclosure for verified accounting identities and calculation details.
 */
export function KpiSummaryCard({ summary }: { summary: FinancialSummaryEvent }) {
  const detailsId = useId();
  const [showDetails, setShowDetails] = useState(false);

  return (
    <section
      aria-label={summary.title}
      data-testid="kpi-summary-card"
      data-result-id={summary.result_id}
      className="mt-4 overflow-hidden rounded-[14px] border border-[var(--alloy)] bg-[var(--porcelain)] shadow-[0_1px_2px_rgba(28,34,36,0.03)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--alloy)]/70 px-5 py-3.5">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <ShieldCheck className="size-4 shrink-0 text-[var(--graphite)]" aria-hidden="true" />
            <h3 className="truncate text-[15px] font-medium text-[var(--graphite)]">
              {summary.title}
            </h3>
          </div>
          <p className="mono-label mt-0.5 text-[11px]">
            {summary.sheet_id} · rev {summary.revision} · result {summary.result_id}
          </p>
        </div>

        <button
          type="button"
          aria-expanded={showDetails}
          aria-controls={detailsId}
          onClick={() => setShowDetails((prev) => !prev)}
          className="inline-flex min-h-[30px] items-center gap-1 rounded-[7px] px-2.5 text-[12px] font-medium text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)]"
        >
          <span>{showDetails ? "Hide details" : "Calculation details"}</span>
          {showDetails ? (
            <ChevronUp className="size-3.5" aria-hidden="true" />
          ) : (
            <ChevronDown className="size-3.5" aria-hidden="true" />
          )}
        </button>
      </div>

      {/* Responsive KPI Grid */}
      <div className="grid grid-cols-1 gap-3 p-4 sm:grid-cols-2 lg:grid-cols-3">
        {summary.metrics.map((metric, idx) => {
          const { text, isUndefined } = formatMetricDisplay(metric);
          return (
            <div
              key={`${metric.kind}-${idx}`}
              className="rounded-[10px] border border-[var(--alloy)]/70 bg-[var(--titanium)]/35 p-3.5"
            >
              <div className="flex items-start justify-between gap-2">
                <span className="font-mono text-[11px] uppercase tracking-[0.03em] text-[var(--slate)]">
                  {metric.label}
                </span>
                {metric.favorable !== undefined && (
                  <span
                    className={`rounded-full px-2 py-0.5 font-mono text-[10px] font-medium ${
                      metric.favorable
                        ? "bg-[var(--titanium)] text-[var(--graphite)]"
                        : "bg-[var(--vermilion-soft)] text-[var(--graphite)]"
                    }`}
                  >
                    {metric.favorable ? "Favorable" : "Unfavorable"}
                  </span>
                )}
              </div>

              <p
                className={`mt-1.5 text-[20px] font-semibold tracking-[-0.02em] tabular-nums ${
                  isUndefined ? "text-[var(--slate)]" : "text-[var(--graphite)]"
                }`}
              >
                {text}
              </p>

              <p className="mt-1 text-[11.5px] leading-[1.4] text-[var(--slate)]">
                {metric.value.kind === "undefined" ? metric.value.reason : metric.formula_note}
              </p>
            </div>
          );
        })}
      </div>

      {/* Expandable verified accounting identities & explanation */}
      {showDetails && (
        <div
          id={detailsId}
          className="space-y-2.5 border-t border-[var(--alloy)]/70 bg-[var(--titanium)]/25 px-5 py-3.5 text-[12.5px]"
        >
          <p className="leading-[1.5] text-[var(--graphite)]">{summary.explanation}</p>

          {summary.identities_verified.length > 0 && (
            <div className="space-y-1">
              <p className="font-mono text-[11px] uppercase tracking-[0.04em] text-[var(--slate)]">
                Verified identities
              </p>
              <ul className="flex flex-wrap gap-1.5">
                {summary.identities_verified.map((idCheck) => (
                  <li
                    key={idCheck}
                    className="inline-flex items-center gap-1 rounded-md bg-[var(--porcelain)] px-2 py-0.5 font-mono text-[11px] text-[var(--graphite)] ring-1 ring-[var(--alloy)]/60"
                  >
                    <CheckCircle2 className="size-3 shrink-0" aria-hidden="true" />
                    <span>{idCheck}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {summary.warnings.length > 0 && (
            <p className="font-mono text-[11px] text-[var(--slate)]">
              Warnings: {summary.warnings.join(" · ")}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
