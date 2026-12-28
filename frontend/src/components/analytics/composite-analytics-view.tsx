"use client";

import { useId, useState } from "react";
import { motion } from "motion/react";
import { CheckCircle2, ChevronDown, ChevronUp, Info } from "lucide-react";
import { KineticChart } from "@/components/charts/kinetic-chart";
import { ResultTable } from "@/components/analytics/result-table";
import { KINETIC_EASE } from "@/lib/motion";
import type {
  AnalyticsCompositeEvent,
  CompositeKpi,
  CompositeSection,
} from "@/lib/analytics/contracts";

function KpiTile({ item, index }: { item: CompositeKpi; index: number }) {
  const isUndefined = item.kind === "undefined";
  return (
    <motion.div
      initial={{ opacity: 0, y: 8 }}
      animate={{ opacity: 1, y: 0 }}
      transition={{ duration: 0.28, delay: Math.min(index * 0.04, 0.24), ease: KINETIC_EASE }}
      className="paper-kpi paper-tex [--paper-tex-opacity:0.22] group relative flex flex-col justify-between px-4 py-4 transition-transform duration-150 hover:translate-y-[-1px]"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="truncate font-sans text-[10.5px] font-medium uppercase tracking-[0.06em] text-[var(--paper-muted)]">
          {item.label}
        </span>
        {item.accent && !isUndefined && (
          <span
            aria-hidden="true"
            className="size-2 shrink-0 rounded-full bg-[var(--paper-accent)]"
          />
        )}
      </div>

      <p
        className={`mt-2.5 font-sans text-[26px] font-semibold leading-[1.08] tracking-[-0.025em] tabular-nums sm:text-[32px] ${
          isUndefined ? "text-[var(--paper-muted)]/75" : "text-[var(--paper-ink)]"
        }`}
      >
        {item.formatted}
      </p>

      <p className="mt-2 truncate text-[11.5px] leading-[1.35] text-[var(--paper-muted)]">
        {isUndefined ? "Undefined (zero denominator)" : item.formula_note}
      </p>
    </motion.div>
  );
}

function RankingCard({ section }: { section: CompositeSection }) {
  const [view, setView] = useState<"visual" | "table">("visual");
  const hasVisual = section.rank_items.length > 0;
  const effectiveView = hasVisual ? view : "table";

  return (
    <article
      data-result-id={section.result_id}
      className="paper-card paper-tex [--paper-tex-opacity:0.13] flex flex-col overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--paper-line)]/80 px-5 py-3.5">
        <div className="min-w-0">
          <h3 className="truncate font-sans text-[15px] font-semibold tracking-[-0.015em] text-[var(--paper-ink)]">
            {section.title}
          </h3>
          <p className="mt-0.5 font-sans text-[11px] text-[var(--paper-muted)]">
            {section.rank_items.length || section.table.rows.length}{" "}
            {(section.rank_items.length || section.table.rows.length) === 1 ? "item" : "items"}
            {section.primary_label ? ` · ${section.primary_label}` : ""}
            {section.truncated ? " · Top subset" : ""}
          </p>
        </div>

        {hasVisual && (
          <div
            role="group"
            aria-label={`View mode for ${section.title}`}
            className="inline-flex rounded-[9px] bg-[var(--paper-bg)] p-[3px]"
          >
            <button
              type="button"
              aria-pressed={effectiveView === "visual"}
              onClick={() => setView("visual")}
              className={`min-h-[26px] rounded-[6px] px-2.5 text-[12px] font-medium transition-colors ${
                effectiveView === "visual"
                  ? "bg-[var(--paper-raised)] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-raised)]"
                  : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
              }`}
            >
              Ranked
            </button>
            <button
              type="button"
              aria-pressed={effectiveView === "table"}
              onClick={() => setView("table")}
              className={`min-h-[26px] rounded-[6px] px-2.5 text-[12px] font-medium transition-colors ${
                effectiveView === "table"
                  ? "bg-[var(--paper-raised)] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-raised)]"
                  : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
              }`}
            >
              Table
            </button>
          </div>
        )}
      </div>

      {effectiveView === "visual" ? (
        <ol className="divide-y divide-[var(--paper-line)]/55 px-5 py-1.5">
          {section.rank_items.map((item, idx) => {
            const isLeader = item.rank === 1;
            const widthPct = Math.max(Math.round(item.share * 100), item.share > 0 ? 4 : 0);
            return (
              <li key={`${section.result_id}-${item.rank}`} className="py-3">
                <div className="flex items-baseline justify-between gap-3">
                  <div className="flex min-w-0 items-baseline gap-2.5">
                    <span
                      className={`shrink-0 font-mono text-[11px] font-medium tabular-nums ${
                        isLeader ? "text-[var(--paper-accent)]" : "text-[var(--paper-muted)]"
                      }`}
                    >
                      {String(item.rank).padStart(2, "0")}
                    </span>
                    <div className="min-w-0">
                      <p className="truncate text-[13.5px] font-medium tracking-[-0.01em] text-[var(--paper-ink)]">
                        {item.label}
                      </p>
                      {item.secondary && (
                        <p className="truncate text-[11px] text-[var(--paper-muted)]">
                          {item.secondary}
                        </p>
                      )}
                    </div>
                  </div>
                  <span className="shrink-0 font-sans text-[14px] font-semibold tracking-[-0.015em] text-[var(--paper-ink)] tabular-nums">
                    {item.formatted}
                  </span>
                </div>

                <div
                  aria-hidden="true"
                  className="mt-2 h-[5px] w-full overflow-hidden rounded-full bg-[var(--paper-bg)]"
                >
                  <motion.div
                    initial={{ scaleX: 0 }}
                    animate={{ scaleX: widthPct / 100 }}
                    transition={{
                      duration: 0.42,
                      delay: Math.min(idx * 0.045, 0.28),
                      ease: KINETIC_EASE,
                    }}
                    style={{ transformOrigin: "left" }}
                    className={`h-full w-full rounded-full ${
                      isLeader ? "bg-[var(--paper-accent)]" : "bg-[var(--paper-ink)]/80"
                    }`}
                  />
                </div>
              </li>
            );
          })}
        </ol>
      ) : (
        <ResultTable table={section.table} caption={section.title} embedded />
      )}
    </article>
  );
}

function ChartOrTableSection({ section }: { section: CompositeSection }) {
  if (section.chart?.spec) {
    return <KineticChart spec={section.chart.spec} table={section.table} />;
  }
  return (
    <article
      data-result-id={section.result_id}
      className="paper-card paper-tex [--paper-tex-opacity:0.13] overflow-hidden"
    >
      <div className="border-b border-[var(--paper-line)]/80 px-5 py-3.5">
        <h3 className="font-sans text-[15px] font-semibold tracking-[-0.015em] text-[var(--paper-ink)]">
          {section.title}
        </h3>
      </div>
      <ResultTable table={section.table} caption={section.title} embedded />
    </article>
  );
}

/**
 * Apple/Google-caliber composite Excel answer view styled inside ZEO's KINETIC system:
 * quiet editorial header, calm hero KPI bento grid with exact formula provenance,
 * proportional animated ranking leaderboards with instant table toggle, trusted ECharts
 * breakdowns, honest omitted-metric strip, and collapsible calculation audit drawer.
 */
export function CompositeAnalyticsView({ dashboard }: { dashboard: AnalyticsCompositeEvent }) {
  const detailsId = useId();
  const [showDetails, setShowDetails] = useState(false);

  const rankingSections = dashboard.sections.filter((s) => s.visual === "ranking");
  const otherSections = dashboard.sections.filter((s) => s.visual !== "ranking");
  const shortHash = dashboard.plan_hash.slice(0, 8);

  return (
    <section
      aria-label={`Analytics summary for ${dashboard.sheet_name}`}
      data-testid="composite-analytics-view"
      data-result-id={dashboard.result_id}
      className="mt-5 space-y-3.5"
    >
      {/* Calm editorial metadata header */}
      <div className="flex flex-wrap items-center justify-between gap-2 px-0.5">
        <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--paper-muted)]">
          <span className="inline-flex items-center gap-1.5 rounded-full border border-[var(--paper-line)] bg-[var(--paper-raised)] px-2.5 py-0.5 font-sans text-[11px] font-medium text-[var(--paper-ink)]">
            <CheckCircle2 className="size-3 shrink-0 text-[var(--paper-accent)]" aria-hidden="true" />
            <span>{dashboard.sheet_name}</span>
          </span>
          <span className="font-sans text-[11.5px] tabular-nums">
            {dashboard.rows_matched.toLocaleString("en-US")} rows · {dashboard.sheet_range} · rev{" "}
            {dashboard.revision}
          </span>
        </div>

        <button
          type="button"
          aria-expanded={showDetails}
          aria-controls={detailsId}
          onClick={() => setShowDetails((prev) => !prev)}
          className="inline-flex h-[26px] items-center gap-1 rounded-[7px] px-0.5 text-[11.5px] font-medium text-[var(--paper-muted)] transition-colors hover:bg-[var(--paper-bg)] hover:text-[var(--paper-ink)] sm:px-2"
        >
          <span>{showDetails ? "Hide details" : "How calculated"}</span>
          {showDetails ? (
            <ChevronUp className="size-3.5" aria-hidden="true" />
          ) : (
            <ChevronDown className="size-3.5" aria-hidden="true" />
          )}
        </button>
      </div>

      {/* Hero KPI Bento Grid */}
      {dashboard.kpis.length > 0 && (
        <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-3">
          {dashboard.kpis.map((item, idx) => (
            <KpiTile key={item.id} item={item} index={idx} />
          ))}
        </div>
      )}

      {/* Balanced Leaderboard Grid */}
      {rankingSections.length > 0 && (
        <div
          className={`grid grid-cols-1 gap-3 ${
            rankingSections.length > 1 ? "md:grid-cols-2" : ""
          }`}
        >
          {rankingSections.map((section) => (
            <RankingCard key={section.result_id} section={section} />
          ))}
        </div>
      )}

      {/* Charts & Wide Breakdowns */}
      {otherSections.map((section) => (
        <ChartOrTableSection key={section.result_id} section={section} />
      ))}

      {/* Honest omitted metrics strip */}
      {dashboard.omitted.length > 0 && (
        <div className="flex items-start gap-2 rounded-[14px] border border-[var(--paper-line)]/80 bg-[var(--paper-raised)]/80 px-3.5 py-2.5 text-[12px] leading-[1.45] text-[var(--paper-muted)]">
          <Info className="mt-0.5 size-3.5 shrink-0 text-[var(--paper-muted)]" aria-hidden="true" />
          <span>{dashboard.omitted.join(" · ")}</span>
        </div>
      )}

      {/* Collapsible audit & assumptions drawer */}
      {showDetails && (
        <div
          id={detailsId}
          className="space-y-2 rounded-[16px] border border-[var(--paper-line)] bg-[var(--paper-raised)] px-4 py-3.5 text-[12px] text-[var(--paper-muted)]"
        >
          <div className="flex flex-wrap gap-x-4 gap-y-1 font-mono text-[10.5px]">
            <span>Compiler: {dashboard.compiler_version}</span>
            <span>Plan hash: {shortHash}</span>
            <span>Range: {dashboard.sheet_range}</span>
          </div>
          {dashboard.assumptions.length > 0 && (
            <ul className="list-disc space-y-1 pl-4 text-[12px] leading-[1.45] text-[var(--paper-ink)]/90">
              {dashboard.assumptions.map((note, idx) => (
                <li key={idx}>{note}</li>
              ))}
            </ul>
          )}
        </div>
      )}
    </section>
  );
}
