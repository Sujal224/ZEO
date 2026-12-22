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
      className="group relative flex flex-col justify-between rounded-[16px] bg-[var(--porcelain)] px-4 py-3.5 shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/50 transition-shadow duration-200 hover:shadow-[0_4px_14px_rgba(28,34,36,0.055)]"
    >
      <div className="flex items-center justify-between gap-2">
        <span className="truncate font-mono text-[10.5px] font-medium uppercase tracking-[0.06em] text-[var(--slate)]">
          {item.label}
        </span>
        {item.accent && !isUndefined && (
          <span
            aria-hidden="true"
            className="size-1.5 shrink-0 rounded-full bg-[var(--vermilion)]"
          />
        )}
      </div>

      <p
        className={`mt-2 font-sans text-[24px] font-semibold leading-[1.12] tracking-[-0.03em] tabular-nums sm:text-[26px] ${
          isUndefined ? "text-[var(--slate)]/75" : "text-[var(--graphite)]"
        }`}
      >
        {item.formatted}
      </p>

      <p className="mt-1.5 truncate text-[11px] leading-[1.35] text-[var(--slate)]/90">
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
      className="flex flex-col overflow-hidden rounded-[18px] bg-[var(--porcelain)] shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/50"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--alloy)]/45 px-5 py-3.5">
        <div className="min-w-0">
          <h3 className="truncate text-[14.5px] font-medium tracking-[-0.015em] text-[var(--graphite)]">
            {section.title}
          </h3>
          <p className="mono-label mt-0.5 text-[10.5px]">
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
            className="inline-flex rounded-[8px] bg-[var(--titanium)] p-0.5"
          >
            <button
              type="button"
              aria-pressed={effectiveView === "visual"}
              onClick={() => setView("visual")}
              className={`min-h-[26px] rounded-[6px] px-2.5 text-[12px] font-medium transition-colors ${
                effectiveView === "visual"
                  ? "bg-[var(--porcelain)] text-[var(--graphite)] shadow-[0_1px_2px_rgba(28,34,36,0.05)]"
                  : "text-[var(--slate)] hover:text-[var(--graphite)]"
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
                  ? "bg-[var(--porcelain)] text-[var(--graphite)] shadow-[0_1px_2px_rgba(28,34,36,0.05)]"
                  : "text-[var(--slate)] hover:text-[var(--graphite)]"
              }`}
            >
              Table
            </button>
          </div>
        )}
      </div>

      {effectiveView === "visual" ? (
        <ol className="divide-y divide-[var(--alloy)]/30 px-5 py-1.5">
          {section.rank_items.map((item, idx) => {
            const isLeader = item.rank === 1;
            const widthPct = Math.max(Math.round(item.share * 100), item.share > 0 ? 4 : 0);
            return (
              <li key={`${section.result_id}-${item.rank}`} className="py-3">
                <div className="flex items-baseline justify-between gap-3">
                  <div className="flex min-w-0 items-baseline gap-2.5">
                    <span
                      className={`shrink-0 font-mono text-[11px] font-medium tabular-nums ${
                        isLeader ? "text-[var(--vermilion)]" : "text-[var(--slate)]"
                      }`}
                    >
                      {String(item.rank).padStart(2, "0")}
                    </span>
                    <div className="min-w-0">
                      <p className="truncate text-[13.5px] font-medium tracking-[-0.01em] text-[var(--graphite)]">
                        {item.label}
                      </p>
                      {item.secondary && (
                        <p className="truncate text-[11px] text-[var(--slate)]/90">
                          {item.secondary}
                        </p>
                      )}
                    </div>
                  </div>
                  <span className="shrink-0 font-sans text-[14px] font-semibold tracking-[-0.015em] text-[var(--graphite)] tabular-nums">
                    {item.formatted}
                  </span>
                </div>

                <div
                  aria-hidden="true"
                  className="mt-2 h-[5px] w-full overflow-hidden rounded-full bg-[var(--titanium)]"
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
                      isLeader ? "bg-[var(--vermilion)]" : "bg-[var(--graphite)]/75"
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
    return (
      <div className="overflow-hidden rounded-[18px] bg-[var(--porcelain)] p-2 shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/50">
        <KineticChart spec={section.chart.spec} table={section.table} />
      </div>
    );
  }
  return (
    <article
      data-result-id={section.result_id}
      className="overflow-hidden rounded-[18px] bg-[var(--porcelain)] shadow-[0_1px_2px_rgba(28,34,36,0.03)] ring-1 ring-[var(--alloy)]/50"
    >
      <div className="border-b border-[var(--alloy)]/45 px-5 py-3.5">
        <h3 className="text-[14.5px] font-medium tracking-[-0.015em] text-[var(--graphite)]">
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
        <div className="flex flex-wrap items-center gap-2 text-[11.5px] text-[var(--slate)]">
          <span className="inline-flex items-center gap-1.5 rounded-full bg-[var(--porcelain)] px-2.5 py-0.5 font-mono text-[10.5px] font-medium text-[var(--graphite)] ring-1 ring-[var(--alloy)]/55">
            <CheckCircle2 className="size-3 shrink-0 text-[var(--vermilion)]" aria-hidden="true" />
            <span>{dashboard.sheet_name}</span>
          </span>
          <span className="font-mono text-[11px] tabular-nums">
            {dashboard.rows_matched.toLocaleString("en-US")} rows · {dashboard.sheet_range} · rev{" "}
            {dashboard.revision}
          </span>
        </div>

        <button
          type="button"
          aria-expanded={showDetails}
          aria-controls={detailsId}
          onClick={() => setShowDetails((prev) => !prev)}
          className="inline-flex h-[26px] items-center gap-1 rounded-[7px] px-0.5 text-[11.5px] font-medium text-[var(--slate)] transition-colors hover:bg-[var(--porcelain)] hover:text-[var(--graphite)] sm:px-2"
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
        <div className="flex items-start gap-2 rounded-[12px] bg-[var(--porcelain)]/75 px-3.5 py-2.5 text-[12px] leading-[1.45] text-[var(--slate)] ring-1 ring-[var(--alloy)]/40">
          <Info className="mt-0.5 size-3.5 shrink-0 text-[var(--slate)]" aria-hidden="true" />
          <span>{dashboard.omitted.join(" · ")}</span>
        </div>
      )}

      {/* Collapsible audit & assumptions drawer */}
      {showDetails && (
        <div
          id={detailsId}
          className="space-y-2 rounded-[14px] bg-[var(--porcelain)] px-4 py-3.5 text-[12px] text-[var(--slate)] ring-1 ring-[var(--alloy)]/45"
        >
          <div className="flex flex-wrap gap-x-4 gap-y-1 font-mono text-[10.5px]">
            <span>Compiler: {dashboard.compiler_version}</span>
            <span>Plan hash: {shortHash}</span>
            <span>Range: {dashboard.sheet_range}</span>
          </div>
          {dashboard.assumptions.length > 0 && (
            <ul className="list-disc space-y-1 pl-4 text-[12px] leading-[1.45] text-[var(--graphite)]/90">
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
