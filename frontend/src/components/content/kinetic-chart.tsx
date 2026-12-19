"use client";

import { useEffect, useMemo, useRef, useState } from "react";
import * as echarts from "echarts";
import type { ChartSpec, TablePayload } from "@/lib/schemas";
import { formatMinorUnits, formatQuarterLabel } from "@/lib/format";

interface KineticChartProps {
  spec: ChartSpec;
  table: TablePayload;
}

/**
 * Trusted declarative ECharts renderer (Agent.md Section 12).
 * Rejects unknown fields, avoids pie charts with negative values,
 * keeps missing observations as gaps unless explicitly requested,
 * and offers a synchronized verified-table alternative.
 */
export function KineticChart({ spec, table }: KineticChartProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);
  const [view, setView] = useState<"chart" | "table">("chart");

  const validYFields = useMemo(() => {
    const allowedKeys = new Set(table.columns.map((c) => c.key));
    return spec.y.filter((field) => allowedKeys.has(field));
  }, [spec.y, table.columns]);

  const xFieldValid = table.columns.some((c) => c.key === spec.x);

  const hasNegative = useMemo(() => {
    return table.rows.some((row) =>
      validYFields.some((f) => typeof row[f] === "number" && (row[f] as number) < 0)
    );
  }, [table.rows, validYFields]);

  const effectiveKind = spec.kind === "pie" && hasNegative ? "bar" : spec.kind;

  useEffect(() => {
    if (!containerRef.current || !xFieldValid || validYFields.length === 0) {
      return;
    }

    const chart = echarts.init(containerRef.current, undefined, { renderer: "canvas" });
    const categories = table.rows.map((row) => {
      const raw = row[spec.x];
      return typeof raw === "string" ? formatQuarterLabel(raw) : String(raw ?? "");
    });

    const currency = spec.currency;
    const minorDigits = spec.minor_unit_digits ?? 0;

    const series = validYFields.map((field) => ({
      name: table.columns.find((c) => c.key === field)?.label ?? field,
      type: effectiveKind,
      barMaxWidth: 56,
      itemStyle: {
        color: "#FF572E",
        borderRadius: effectiveKind === "bar" ? [6, 6, 0, 0] : undefined,
      },
      data: table.rows.map((row) => {
        const raw = row[field];
        if (raw === null || raw === undefined) {
          return spec.missing === "zero" ? 0 : null;
        }
        return typeof raw === "number" ? raw : Number(raw);
      }),
    }));

    chart.setOption({
      animationDuration: 280,
      backgroundColor: "transparent",
      tooltip: {
        trigger: effectiveKind === "pie" ? "item" : "axis",
        backgroundColor: "#1C2224",
        borderWidth: 0,
        textStyle: {
          color: "#F6F6F2",
          fontFamily: "Geist Mono, monospace",
          fontSize: 12,
        },
        valueFormatter: (val: unknown) => {
          if (val === null || val === undefined) return "No observation";
          if (typeof val === "number" && currency) {
            return formatMinorUnits(val, currency, minorDigits);
          }
          return String(val);
        },
      },
      grid: {
        left: 72,
        right: 24,
        top: 28,
        bottom: 40,
      },
      xAxis:
        effectiveKind === "pie"
          ? undefined
          : {
              type: "category",
              data: categories,
              axisLine: { lineStyle: { color: "#C8CAC7" } },
              axisTick: { show: false },
              axisLabel: {
                color: "#565D5C",
                fontFamily: "Geist Mono, monospace",
                fontSize: 12,
              },
            },
      yAxis:
        effectiveKind === "pie"
          ? undefined
          : {
              type: "value",
              splitLine: { lineStyle: { color: "#E9E9E6" } },
              axisLabel: {
                color: "#565D5C",
                fontFamily: "Geist Mono, monospace",
                fontSize: 12,
                formatter: (val: number) =>
                  currency ? formatMinorUnits(val, currency, minorDigits) : String(val),
              },
            },
      series,
    });

    const onResize = () => chart.resize();
    window.addEventListener("resize", onResize);
    return () => {
      window.removeEventListener("resize", onResize);
      chart.dispose();
    };
  }, [effectiveKind, spec, table, validYFields, xFieldValid]);

  useEffect(() => {
    if (view === "chart" && containerRef.current) {
      echarts.getInstanceByDom(containerRef.current)?.resize();
    }
  }, [view]);

  if (!xFieldValid || validYFields.length === 0) {
    return (
      <div className="mt-4 rounded-[12px] border border-[var(--alloy)] bg-[var(--porcelain)] p-4 text-[14px] text-[var(--slate)]">
        Chart spec rejected: unknown column reference for result {table.result_id}.
      </div>
    );
  }

  return (
    <section
      className="mt-4 overflow-hidden rounded-[14px] border border-[var(--alloy)] bg-[var(--porcelain)]"
      aria-label={spec.title}
    >
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--alloy)] px-5 py-3.5">
        <div>
          <h3 className="text-[15px] font-medium text-[var(--graphite)]">{spec.title}</h3>
          <p className="mono-label mt-0.5 text-[11px]">
            {table.result_id}
            {table.totalMinorUnits !== undefined && spec.currency
              ? ` · Total ${formatMinorUnits(
                  table.totalMinorUnits,
                  spec.currency,
                  spec.minor_unit_digits ?? 2
                )}`
              : ""}
          </p>
        </div>

        <div className="inline-flex rounded-[8px] bg-[var(--titanium)] p-0.5">
          <button
            type="button"
            onClick={() => setView("chart")}
            className={`rounded-[6px] px-3 py-1 text-[13px] font-medium transition-colors ${
              view === "chart"
                ? "bg-[var(--porcelain)] text-[var(--graphite)]"
                : "text-[var(--slate)] hover:text-[var(--graphite)]"
            }`}
          >
            Chart
          </button>
          <button
            type="button"
            onClick={() => setView("table")}
            className={`rounded-[6px] px-3 py-1 text-[13px] font-medium transition-colors ${
              view === "table"
                ? "bg-[var(--porcelain)] text-[var(--graphite)]"
                : "text-[var(--slate)] hover:text-[var(--graphite)]"
            }`}
          >
            Table
          </button>
        </div>
      </div>

      <div
        key="chart-pane"
        className={view === "chart" ? "block px-2 py-2" : "hidden"}
      >
        <div
          ref={containerRef}
          className="h-[260px] w-full"
          data-testid="echarts-canvas"
        />
      </div>

      {view === "table" && (
        <div key="table-pane" className="overflow-x-auto px-5 py-4">
          <table className="w-full border-collapse text-left text-[14px]">
            <thead>
              <tr className="border-b border-[var(--alloy)]">
                {table.columns.map((col) => (
                  <th key={col.key} className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">
                    {col.label}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody className="divide-y divide-[var(--alloy)]/60">
              {table.rows.map((row, rIdx) => (
                <tr key={rIdx}>
                  {table.columns.map((col) => {
                    const val = row[col.key];
                    let display = "—";
                    if (val === null || val === undefined) {
                      display = "No observation";
                    } else if (col.type === "currency_minor_units" && typeof val === "number") {
                      display = formatMinorUnits(
                        val,
                        col.currency ?? spec.currency ?? "INR",
                        col.minorUnitDigits ?? spec.minor_unit_digits ?? 2
                      );
                    } else if (col.key === spec.x && typeof val === "string") {
                      display = formatQuarterLabel(val);
                    } else {
                      display = String(val);
                    }
                    return (
                      <td
                        key={col.key}
                        className={`py-2.5 pr-4 tabular-nums ${
                          val === null ? "text-[var(--slate)] italic" : "text-[var(--graphite)]"
                        }`}
                      >
                        {display}
                      </td>
                    );
                  })}
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      )}

      {table.provenance && (
        <div className="border-t border-[var(--alloy)]/70 px-5 py-2.5">
          <p className="mono-label text-[11px]">{table.provenance}</p>
        </div>
      )}
    </section>
  );
}
