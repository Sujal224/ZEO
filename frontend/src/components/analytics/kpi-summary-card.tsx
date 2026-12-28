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
      className="paper-card paper-tex [--paper-tex-opacity:0.14] mt-5 overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--paper-line)]/80 px-5 py-3.5">
        <div className="min-w-0">
          <div className="flex items-center gap-2">
            <ShieldCheck className="size-4 shrink-0 text-[var(--paper-ink)]" aria-hidden="true" />
            <h3 className="truncate font-sans text-[15px] font-semibold text-[var(--paper-ink)]">
              {summary.title}
            </h3>
          </div>
          <p className="mt-0.5 font-sans text-[11px] text-[var(--paper-muted)]">
            {summary.sheet_id} · rev {summary.revision} · result {summary.result_id}
          </p>
        </div>

        <button
          type="button"
          aria-expanded={showDetails}
          aria-controls={detailsId}
          onClick={() => setShowDetails((prev) => !prev)}
          className="inline-flex min-h-[30px] items-center gap-1 rounded-[7px] px-2.5 text-[12px] font-medium text-[var(--paper-muted)] transition-colors hover:bg-[var(--paper-bg)] hover:text-[var(--paper-ink)]"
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
              className="paper-kpi paper-tex [--paper-tex-opacity:0.22] p-4"
            >
              <div className="flex items-start justify-between gap-2">
                <span className="font-sans text-[10.5px] font-medium uppercase tracking-[0.06em] text-[var(--paper-muted)]">
                  {metric.label}
                </span>
                {metric.favorable !== undefined && (
                  <span
                    className={`rounded-full px-2 py-0.5 font-sans text-[10px] font-medium ${
                      metric.favorable
                        ? "bg-[var(--paper-bg)] text-[var(--paper-ink)]"
                        : "bg-[var(--paper-accent-soft)] text-[var(--paper-ink)]"
                    }`}
                  >
                    {metric.favorable ? "Favorable" : "Unfavorable"}
                  </span>
                )}
              </div>

              <p
                className={`mt-2 font-sans text-[24px] font-semibold leading-[1.08] tracking-[-0.025em] tabular-nums sm:text-[28px] ${
                  isUndefined ? "text-[var(--paper-muted)]" : "text-[var(--paper-ink)]"
                }`}
              >
                {text}
              </p>

              <p className="mt-1.5 text-[11.5px] leading-[1.4] text-[var(--paper-muted)]">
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
          className="space-y-2.5 border-t border-[var(--paper-line)]/80 bg-[var(--paper-bg)]/45 px-5 py-3.5 text-[12.5px]"
        >
          <p className="leading-[1.5] text-[var(--paper-ink)]">{summary.explanation}</p>

          {summary.identities_verified.length > 0 && (
            <div className="space-y-1">
              <p className="mono-label text-[10.5px] uppercase">Verified identities</p>
              <ul className="flex flex-wrap gap-1.5">
                {summary.identities_verified.map((idCheck) => (
                  <li
                    key={idCheck}
                    className="inline-flex items-center gap-1 rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-2.5 py-0.5 font-mono text-[11px] text-[var(--paper-ink)]"
                  >
                    <CheckCircle2 className="size-3 shrink-0 text-[var(--paper-accent)]" aria-hidden="true" />
                    <span>{idCheck}</span>
                  </li>
                ))}
              </ul>
            </div>
          )}

          {summary.warnings.length > 0 && (
            <p className="font-mono text-[11px] text-[var(--paper-muted)]">
              Warnings: {summary.warnings.join(" · ")}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
