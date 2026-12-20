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
      <div className="mt-4 rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-4 text-[14px] text-[var(--slate)]">
        This chart uses an unavailable column.
      </div>
    );
  }

  return (
    <figure
      data-result-id={table.result_id}
      className="mt-4 overflow-hidden rounded-[14px] border border-[var(--alloy)] bg-[var(--porcelain)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--alloy)] px-5 py-3.5">
        <div>
          <figcaption className="text-[15px] font-medium text-[var(--graphite)]">
            {spec.title}
          </figcaption>
          <p className="mono-label mt-0.5 text-[11px]">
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
          className="inline-flex rounded-[8px] bg-[var(--titanium)] p-0.5"
        >
          <button
            type="button"
            aria-pressed={view === "chart"}
            onClick={() => setView("chart")}
            className={`min-h-[30px] rounded-[6px] px-3 py-1 text-[13px] font-medium transition-colors ${
              view === "chart"
                ? "bg-[var(--porcelain)] text-[var(--graphite)]"
                : "text-[var(--slate)] hover:text-[var(--graphite)]"
            }`}
          >
            Chart
          </button>
          <button
            type="button"
            aria-pressed={view === "table"}
            onClick={() => setView("table")}
            className={`min-h-[30px] rounded-[6px] px-3 py-1 text-[13px] font-medium transition-colors ${
              view === "table"
                ? "bg-[var(--porcelain)] text-[var(--graphite)]"
                : "text-[var(--slate)] hover:text-[var(--graphite)]"
            }`}
          >
            Table
          </button>
        </div>
      </div>

      <div key="chart-pane" className={view === "chart" ? "block px-2 py-2" : "hidden"}>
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
        <p className="mono-label border-t border-[var(--alloy)] px-5 py-3 text-[11px]">
          {table.provenance}
        </p>
      )}
    </figure>
  );
}
