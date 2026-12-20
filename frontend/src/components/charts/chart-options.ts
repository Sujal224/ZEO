import type { EChartsOption } from "echarts";
import type { ChartKind, ChartSpec, TableCell, TablePayload } from "@/lib/analytics/contracts";
import { formatMinorUnits, formatQuarterLabel } from "@/lib/analytics/format";

/** KINETIC declarative chart series palette — calm neutrals accented by Vermilion. */
const KINETIC_PALETTE = ["#FF572E", "#1C2224", "#565D5C", "#8E9491", "#C8CAC7"];

export interface TrustedChartBuildResult {
  valid: boolean;
  effectiveKind: ChartKind;
  option: EChartsOption | null;
}

function toNumericPlotValue(
  raw: TableCell | undefined,
  currency: string | undefined,
  minorDigits: number,
  missing: "gap" | "zero"
): number | null {
  if (raw === null || raw === undefined || typeof raw === "boolean") {
    return missing === "zero" ? 0 : null;
  }
  const num = Number(raw);
  if (!Number.isFinite(num)) {
    return missing === "zero" ? 0 : null;
  }
  return currency ? num / 10 ** minorDigits : num;
}

/**
 * Pure trusted declarative ECharts configuration generator (`ExcelIntelligence.md`).
 * Never accepts arbitrary executable option objects from models or untrusted inputs;
 * strictly allowlists columns from the verified `TablePayload` and preserves missing-period gaps.
 */
export function buildTrustedChartOption(
  spec: ChartSpec,
  table: TablePayload
): TrustedChartBuildResult {
  const allowedKeys = new Set(table.columns.map((c) => c.key));
  const xFieldValid = allowedKeys.has(spec.x);
  const yFieldsValid = spec.y.length > 0 && spec.y.every((field) => allowedKeys.has(field));

  if (!xFieldValid || !yFieldsValid) {
    return { valid: false, effectiveKind: spec.kind, option: null };
  }

  const rows = spec.categories
    ? spec.categories.map((label) => table.rows.find((row) => row[spec.x] === label))
    : table.rows;

  const categories = rows.map((row, index) => {
    const raw = row?.[spec.x] ?? spec.categories?.[index];
    return spec.x === "quarter" && typeof raw === "string"
      ? formatQuarterLabel(raw)
      : String(raw ?? "");
  });

  const currency = spec.currency;
  const minorDigits = spec.minor_unit_digits ?? 0;

  const hasNegative = rows.some((row) =>
    spec.y.some((field) => {
      const val = row?.[field];
      return typeof val === "number" && val < 0;
    })
  );

  const effectiveKind: ChartKind = spec.kind === "pie" && hasNegative ? "bar" : spec.kind;

  const formatRawCell = (raw: TableCell | undefined): string => {
    if (raw === null || raw === undefined) return "No observation";
    if (currency && (typeof raw === "number" || typeof raw === "string")) {
      return formatMinorUnits(raw, currency, minorDigits);
    }
    return String(raw);
  };

  const labelFor = (field: string) =>
    table.columns.find((c) => c.key === field)?.label ?? field;

  const sharedTooltip = {
    renderMode: "richText" as const,
    trigger: effectiveKind === "pie" ? ("item" as const) : ("axis" as const),
    backgroundColor: "#1C2224",
    borderWidth: 0,
    textStyle: {
      color: "#F6F6F2",
      fontFamily: "Geist Mono, monospace",
      fontSize: 12,
    },
  };

  const sharedAxisLabel = {
    color: "#565D5C",
    fontFamily: "Geist Mono, monospace",
    fontSize: 12,
  };

  const yAxisFormatter = (val: number) =>
    currency
      ? new Intl.NumberFormat("en", {
          style: "currency",
          currency,
          notation: "compact",
        }).format(val)
      : String(val);

  if (effectiveKind === "pie") {
    const primaryField = spec.y[0];
    if (!primaryField) {
      return { valid: false, effectiveKind, option: null };
    }
    const pieData = rows
      .map((row, idx) => {
        const val = toNumericPlotValue(row?.[primaryField], currency, minorDigits, spec.missing);
        return val === null
          ? null
          : {
              name: categories[idx],
              value: val,
              raw: row?.[primaryField],
            };
      })
      .filter((item): item is { name: string; value: number; raw: TableCell | undefined } => item !== null);

    return {
      valid: true,
      effectiveKind,
      option: {
        animationDuration: 280,
        backgroundColor: "transparent",
        color: KINETIC_PALETTE,
        tooltip: {
          ...sharedTooltip,
          valueFormatter: (val: unknown, idx: number) =>
            formatRawCell(pieData[idx]?.raw ?? (typeof val === "number" ? val : null)),
        },
        series: [
          {
            name: labelFor(primaryField),
            type: "pie",
            radius: ["44%", "72%"],
            data: pieData.map((d) => ({ name: d.name, value: d.value })),
            label: { color: "#1C2224", fontFamily: "Geist Mono, monospace", fontSize: 11 },
          },
        ],
      },
    };
  }

  // Waterfall: transparent running-base offset + signed delta bars
  if (effectiveKind === "waterfall") {
    const primaryField = spec.y[0];
    if (!primaryField) {
      return { valid: false, effectiveKind, option: null };
    }
    const deltas = rows.map((row) =>
      toNumericPlotValue(row?.[primaryField], currency, minorDigits, "zero") ?? 0
    );
    const bases: number[] = [];
    const positives: Array<number | null> = [];
    const negatives: Array<number | null> = [];
    let running = 0;

    for (const d of deltas) {
      if (d >= 0) {
        bases.push(running);
        positives.push(d);
        negatives.push(null);
      } else {
        bases.push(running + d);
        positives.push(null);
        negatives.push(Math.abs(d));
      }
      running += d;
    }

    return {
      valid: true,
      effectiveKind,
      option: {
        animationDuration: 280,
        backgroundColor: "transparent",
        tooltip: sharedTooltip,
        legend: {
          bottom: 0,
          data: ["Increase", "Decrease"],
          textStyle: sharedAxisLabel,
        },
        grid: { left: 72, right: 24, top: 24, bottom: 48 },
        xAxis: {
          type: "category",
          data: categories,
          axisLine: { lineStyle: { color: "#C8CAC7" } },
          axisTick: { show: false },
          axisLabel: sharedAxisLabel,
        },
        yAxis: {
          type: "value",
          splitLine: { lineStyle: { color: "#E9E9E6" } },
          axisLabel: { ...sharedAxisLabel, formatter: yAxisFormatter },
        },
        series: [
          {
            name: "Base",
            type: "bar",
            stack: "waterfall",
            silent: true,
            itemStyle: { color: "transparent" },
            tooltip: { show: false },
            data: bases,
          },
          {
            name: "Increase",
            type: "bar",
            stack: "waterfall",
            barMaxWidth: 48,
            itemStyle: { color: "#1C2224", borderRadius: [4, 4, 0, 0] },
            tooltip: {
              valueFormatter: (_val: unknown, idx: number) => formatRawCell(rows[idx]?.[primaryField]),
            },
            data: positives,
          },
          {
            name: "Decrease",
            type: "bar",
            stack: "waterfall",
            barMaxWidth: 48,
            itemStyle: { color: "#FF572E", borderRadius: [4, 4, 0, 0] },
            tooltip: {
              valueFormatter: (_val: unknown, idx: number) => formatRawCell(rows[idx]?.[primaryField]),
            },
            data: negatives,
          },
        ],
      },
    };
  }

  // Cash flow: inflow/outflow bars + optional 3rd cumulative balance line
  if (effectiveKind === "cash_flow") {
    const series = spec.y.map((field, sIdx) => {
      const isLine = sIdx === spec.y.length - 1 && spec.y.length >= 3;
      return {
        name: labelFor(field),
        type: (isLine ? "line" : "bar") as "line" | "bar",
        barMaxWidth: 40,
        smooth: false,
        connectNulls: false,
        itemStyle: {
          color: KINETIC_PALETTE[sIdx % KINETIC_PALETTE.length],
          borderRadius: isLine ? undefined : [5, 5, 0, 0],
        },
        tooltip: {
          valueFormatter: (_val: unknown, idx: number) => formatRawCell(rows[idx]?.[field]),
        },
        data: rows.map((row) =>
          toNumericPlotValue(row?.[field], currency, minorDigits, spec.missing)
        ),
      };
    });

    return {
      valid: true,
      effectiveKind,
      option: {
        animationDuration: 280,
        backgroundColor: "transparent",
        tooltip: sharedTooltip,
        legend: { bottom: 0, textStyle: sharedAxisLabel },
        grid: { left: 72, right: 24, top: 24, bottom: 48 },
        xAxis: {
          type: "category",
          data: categories,
          axisLine: { lineStyle: { color: "#C8CAC7" } },
          axisTick: { show: false },
          axisLabel: sharedAxisLabel,
        },
        yAxis: {
          type: "value",
          splitLine: { lineStyle: { color: "#E9E9E6" } },
          axisLabel: { ...sharedAxisLabel, formatter: yAxisFormatter },
        },
        series,
      },
    };
  }

  // Standard bar / grouped_bar / stacked_bar / line / area / scatter
  const echartsSeriesType: "bar" | "line" | "scatter" =
    effectiveKind === "line" || effectiveKind === "area"
      ? "line"
      : effectiveKind === "scatter"
        ? "scatter"
        : "bar";

  const isStacked = effectiveKind === "stacked_bar";
  const isArea = effectiveKind === "area";

  const series = spec.y.map((field, sIdx) => {
    const color = KINETIC_PALETTE[sIdx % KINETIC_PALETTE.length];
    return {
      name: labelFor(field),
      type: echartsSeriesType,
      stack: isStacked ? "total" : undefined,
      barMaxWidth: spec.y.length > 1 ? 36 : 56,
      connectNulls: false,
      areaStyle: isArea ? { opacity: 0.14 } : undefined,
      tooltip: {
        valueFormatter: (_val: unknown, idx: number) => formatRawCell(rows[idx]?.[field]),
      },
      itemStyle: {
        color,
        borderRadius: echartsSeriesType === "bar" && !isStacked ? [6, 6, 0, 0] : undefined,
      },
      data: rows.map((row) =>
        toNumericPlotValue(row?.[field], currency, minorDigits, spec.missing)
      ),
    };
  });

  return {
    valid: true,
    effectiveKind,
    option: {
      animationDuration: 280,
      backgroundColor: "transparent",
      tooltip: sharedTooltip,
      legend: spec.y.length > 1 ? { bottom: 0, textStyle: sharedAxisLabel } : undefined,
      grid: {
        left: 72,
        right: 24,
        top: 28,
        bottom: spec.y.length > 1 ? 48 : 40,
      },
      xAxis: {
        type: "category",
        data: categories,
        axisLine: { lineStyle: { color: "#C8CAC7" } },
        axisTick: { show: false },
        axisLabel: sharedAxisLabel,
      },
      yAxis: {
        type: "value",
        splitLine: { lineStyle: { color: "#E9E9E6" } },
        axisLabel: { ...sharedAxisLabel, formatter: yAxisFormatter },
      },
      series,
    },
  };
}
