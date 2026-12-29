import { describe, expect, it } from "vitest";
import { buildTrustedChartOption } from "@/components/charts/chart-options";
import {
  groupVerifiedOutputsByResultId,
  reduceAssistantStreamEvent,
} from "@/lib/analytics/reducer";
import {
  StreamEventSchema,
  type ChatMessage,
  type ChartSpec,
  type TablePayload,
} from "@/lib/schemas";

const BASE_TABLE: TablePayload = {
  result_id: "res_001",
  truncated: false,
  provenance: "PnL · A1:D5",
  columns: [
    { key: "quarter", label: "Quarter", type: "text" },
    {
      key: "revenue",
      label: "Revenue",
      type: "currency_minor_units",
      currency: "INR",
      minorUnitDigits: 2,
    },
    {
      key: "cost",
      label: "Cost",
      type: "currency_minor_units",
      currency: "INR",
      minorUnitDigits: 2,
    },
    {
      key: "net",
      label: "Net Cash",
      type: "currency_minor_units",
      currency: "INR",
      minorUnitDigits: 2,
    },
  ],
  rows: [
    { quarter: "2026-Q1", revenue: 10000000, cost: 6000000, net: 4000000 },
    { quarter: "2026-Q2", revenue: null, cost: 2000000, net: -2000000 },
  ],
};

describe("Phase 4.5.6 trusted chart options", () => {
  it("supports grouped_bar, stacked_bar, area, waterfall, and cash_flow with gaps", () => {
    const kinds: Array<{ kind: ChartSpec["kind"]; y: string[] }> = [
      { kind: "grouped_bar", y: ["revenue", "cost"] },
      { kind: "stacked_bar", y: ["revenue", "cost"] },
      { kind: "area", y: ["revenue"] },
      { kind: "waterfall", y: ["net"] },
      { kind: "cash_flow", y: ["revenue", "cost", "net"] },
    ];

    for (const item of kinds) {
      const built = buildTrustedChartOption(
        {
          kind: item.kind,
          x: "quarter",
          y: item.y,
          categories: ["2026-Q1", "2026-Q2", "2026-Q3"],
          currency: "INR",
          minor_unit_digits: 2,
          missing: "gap",
          title: `Test ${item.kind}`,
        },
        BASE_TABLE
      );
      expect(built.valid).toBe(true);
      expect(built.option).not.toBeNull();
    }

    // Area chart preserves null gaps for missing periods (never fabricates 0)
    const area = buildTrustedChartOption(
      {
        kind: "area",
        x: "quarter",
        y: ["revenue"],
        categories: ["2026-Q1", "2026-Q2", "2026-Q3"],
        currency: "INR",
        minor_unit_digits: 2,
        missing: "gap",
        title: "Revenue area",
      },
      BASE_TABLE
    );
    const series = Array.isArray(area.option?.series) ? area.option.series : [];
    const firstSeries = series[0] as { data?: unknown[]; connectNulls?: boolean } | undefined;
    expect(firstSeries?.connectNulls).toBe(false);
    expect(firstSeries?.data).toEqual([100000, null, null]);
  });

  it("falls back from pie to bar when negative values exist and rejects unknown columns", () => {
    const pieWithNeg = buildTrustedChartOption(
      {
        kind: "pie",
        x: "quarter",
        y: ["net"],
        missing: "gap",
        title: "Net pie",
      },
      BASE_TABLE
    );
    expect(pieWithNeg.valid).toBe(true);
    expect(pieWithNeg.effectiveKind).toBe("bar");

    const invalidCol = buildTrustedChartOption(
      {
        kind: "bar",
        x: "quarter",
        y: ["nonexistent_col"],
        missing: "gap",
        title: "Bad chart",
      },
      BASE_TABLE
    );
    expect(invalidCol.valid).toBe(false);
    expect(invalidCol.option).toBeNull();
  });
});

describe("Phase 4.5.6 analytics stream reducer and Zod contracts", () => {
  it("validates formula.warning, financial.summary, and analysis.clarification events and binds result_id", () => {
    let msg: ChatMessage = {
      id: "a_1",
      role: "assistant",
      content: "",
      status: "provisional",
      citations: [],
      tables: [],
      charts: [],
      warnings: [],
      createdAt: "2026-12-20T00:00:00Z",
    };

    const events = [
      StreamEventSchema.parse({
        v: 1,
        type: "run.started",
        run_id: "run_1",
        model: "primary",
        mode: "analytics",
      }),
      StreamEventSchema.parse({
        v: 1,
        type: "formula.warning",
        run_id: "run_1",
        document_id: "doc_1",
        revision: 1,
        sheet_id: "s1",
        formula_cell_count: 5,
        discrepancy_count: 1,
        requires_consent: false,
        blocked: false,
        warnings: ["FORMULA_CACHE_MISMATCH:c2"],
      }),
      StreamEventSchema.parse({
        v: 1,
        type: "financial.summary",
        run_id: "run_1",
        result_id: "fin_42",
        document_id: "doc_1",
        revision: 1,
        sheet_id: "s1",
        title: "Profitability Analysis",
        metrics: [
          {
            kind: "gross_profit",
            label: "Gross Profit",
            value: {
              kind: "money",
              minor_units: "9007199254740993",
              currency: "INR",
              minor_unit_digits: 2,
              formatted: "₹90,071,992,547,409.93",
            },
            formula_note: "Revenue - COGS",
            verified: true,
          },
        ],
        explanation: "Verified gross profit.",
        identities_verified: ["gross_profit == revenue - cogs"],
      }),
      StreamEventSchema.parse({
        v: 1,
        type: "analysis.clarification",
        run_id: "run_1",
        kind: "relationship",
        title: "Confirm sheet join",
        prompt: "Join Orders and Customers on customer_id?",
        options: [
          {
            id: "confirm",
            label: "Confirm inner join",
            prompt: "Join Orders and Customers on customer_id",
            sheet_ids: ["s1", "s2"],
          },
        ],
        relationships: [
          {
            left_sheet_id: "s1",
            right_sheet_id: "s2",
            left_column: "c1",
            right_column: "c1",
            cardinality: "many_to_one",
            unmatched_left: 0,
            unmatched_right: 2,
            duplication_risk: false,
          },
        ],
      }),
    ];

    for (const ev of events) {
      msg = reduceAssistantStreamEvent(msg, ev, (c) => c).message;
    }

    expect(msg.formulaWarnings).toHaveLength(1);
    expect(msg.financialSummaries).toHaveLength(1);
    expect(msg.clarifications).toHaveLength(1);

    const grouped = groupVerifiedOutputsByResultId(msg);
    expect(grouped).toHaveLength(1);
    expect(grouped[0]?.resultId).toBe("fin_42");
    expect(grouped[0]?.financialSummary?.title).toBe("Profitability Analysis");
  });
});
