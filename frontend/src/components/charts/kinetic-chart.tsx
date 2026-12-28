"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import { ResultTable } from "@/components/analytics/result-table";
import { buildTrustedChartOption } from "@/components/charts/chart-options";
import type { ChartSpec, TablePayload } from "@/lib/analytics/contracts";
import { formatMinorUnits } from "@/lib/analytics/format";

interface KineticChartProps {
  spec: ChartSpec;
  table: TablePayload;
}

/**
 * Trusted declarative ECharts renderer (`Agent.md` §12 & `ExcelIntelligence.md` Phase 4.5.6).
 * Supports bars, grouped/stacked bars, lines, areas, waterfalls, cash-flow, scatter, and pie charts;
 * rejects unknown fields, keeps missing observations as gaps, and offers a synchronized
 * accessible verified-table alternative bound to one `result_id`.
 */
export function KineticChart({ spec, table }: KineticChartProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [view, setView] = useState<"chart" | "table">("chart");

  const built = useMemo(() => buildTrustedChartOption(spec, table), [spec, table]);

  useEffect(() => {
    if (!containerRef.current || !built.valid || !built.option) {
      return;
    }

    const chart = echarts.init(containerRef.current, undefined, { renderer: "canvas" });
    chart.setOption(built.option);

    const onResize = () => chart.resize();
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("resize", onResize);
      chart.dispose();
    };
  }, [built]);

  useEffect(() => {
    if (view === "chart" && containerRef.current) {
      echarts.getInstanceByDom(containerRef.current)?.resize();
    }
  }, [view]);

  if (!built.valid) {
    return (
      <div className="paper-card mt-5 p-4 text-[14px] text-[var(--paper-muted)]">
        This chart uses an unavailable column.
      </div>
    );
  }

  return (
    <figure
      data-result-id={table.result_id}
      className="paper-card paper-tex [--paper-tex-opacity:0.13] mt-5 overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--paper-line)]/80 px-5 py-4">
        <div>
          <figcaption className="font-sans text-[20px] font-semibold leading-tight tracking-[-0.015em] text-[var(--paper-ink)]">
            {spec.title}
          </figcaption>
          <p className="mt-1 font-sans text-[11.5px] text-[var(--paper-muted)]">
            {table.rows.length} groups
            {table.totalMinorUnits !== undefined && spec.currency
              ? ` · Total ${formatMinorUnits(
                  table.totalMinorUnits,
                  spec.currency,
                  spec.minor_unit_digits ?? 2
                )}`
              : ""}
          </p>
        </div>

        <div
          role="group"
          aria-label={`Display mode for ${spec.title}`}
          className="inline-flex rounded-[9px] bg-[var(--paper-bg)] p-[3px]"
        >
          <button
            type="button"
            aria-pressed={view === "chart"}
            onClick={() => setView("chart")}
            className={`min-h-[30px] rounded-[7px] px-3 py-1 font-sans text-[12.5px] font-medium transition-colors ${
              view === "chart"
                ? "bg-[var(--paper-raised)] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-raised)]"
                : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
            }`}
          >
            Chart
          </button>
          <button
            type="button"
            aria-pressed={view === "table"}
            onClick={() => setView("table")}
            className={`min-h-[30px] rounded-[7px] px-3 py-1 font-sans text-[12.5px] font-medium transition-colors ${
              view === "table"
                ? "bg-[var(--paper-raised)] text-[var(--paper-ink)] shadow-[var(--paper-shadow-pill-raised)]"
                : "text-[var(--paper-muted)] hover:text-[var(--paper-ink)]"
            }`}
          >
            Table
          </button>
        </div>
      </div>

      <div key="chart-pane" className={view === "chart" ? "block px-3 py-2" : "hidden"}>
        <div
          ref={containerRef}
          role="img"
          aria-label={`${spec.title} (${built.effectiveKind.replace("_", " ")} chart). Switch to Table for full accessible data.`}
          className="h-[260px] w-full"
          data-testid="echarts-canvas"
        />
      </div>

      {view === "table" && <ResultTable table={table} caption={spec.title} embedded />}
      {view === "chart" && table.provenance && (
        <p className="border-t border-[var(--paper-line)]/80 px-5 py-3 font-sans text-[11.5px] text-[var(--paper-muted)]">
          {table.provenance}
        </p>
      )}
    </figure>
  );
}
