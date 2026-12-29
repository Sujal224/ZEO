import React from "react";
import { render, screen } from "@testing-library/react";
import { describe, expect, it } from "vitest";
import { GraphEvidenceView } from "@/components/analytics/graph-evidence-view";
import { GraphExecutionResponseSchema } from "@/lib/analytics/contracts";

describe("GraphEvidenceView and calculation_graph_v1 contracts", () => {
  it("parses exact Case A evidence, shows selection badges, and exposes exact fractions", () => {
    const raw = {
      kind: "calculation_graph_v1",
      total_row_visits: 16,
      evidence: {
        result_id: "gres_1",
        graph_hash: "abcdef1234567890fedcba",
        engine_version: "calculation-graph-v1",
        dataset_id: "ds_case_a",
        revision: 1,
        snapshot_digest: "99887766554433221100",
        warnings: [],
        sections: [
          {
            request_id: "out_top",
            node_id: "top",
            view: "table",
            field_order: ["category", "profit_share"],
            selection_meta: {
              total_rows: 3,
              displayed_rows: 1,
              cutoff_tied: true,
              tie_detected: true,
              denominator_scope: "all_groups",
            },
            cells: [
              {
                key: {
                  result_id: "gres_1",
                  node_id: "top",
                  row_key: "r1",
                  field_id: "category",
                },
                exact_value: "Alpha",
                display: "Alpha",
                precision: "exact",
                sources: [
                  { sheet_id: "s1", row_num: 2 },
                  { sheet_id: "s2", row_num: 2 },
                ],
              },
              {
                key: {
                  result_id: "gres_1",
                  node_id: "top",
                  row_key: "r1",
                  field_id: "profit_share",
                },
                exact_value: "8/15",
                display: "0.5333",
                precision: "exact",
                sources: [
                  { sheet_id: "s1", row_num: 2 },
                  { sheet_id: "s2", row_num: 2 },
                ],
              },
            ],
          },
        ],
        bindings: {
          "gres_1:top:r1:profit_share": {
            key: {
              result_id: "gres_1",
              node_id: "top",
              row_key: "r1",
              field_id: "profit_share",
            },
            exact_value: "8/15",
            display: "0.5333",
            precision: "exact",
            sources: [{ sheet_id: "s1", row_num: 2 }],
          },
        },
      },
    };

    const parsed = GraphExecutionResponseSchema.parse(raw);
    render(<GraphEvidenceView evidence={parsed.evidence} title="Category margin check" />);

    expect(screen.getByText("Category margin check")).toBeInTheDocument();
    expect(screen.getByText("Exact")).toBeInTheDocument();
    expect(screen.getByText("1 of 3 rows")).toBeInTheDocument();
    expect(screen.getByText("Cutoff tied")).toBeInTheDocument();
    expect(screen.getByText("Denominator: all groups")).toBeInTheDocument();
    expect(screen.getByText("Alpha")).toBeInTheDocument();
    expect(screen.getByText("0.5333")).toBeInTheDocument();
    expect(screen.getByText(/8\/15/)).toBeInTheDocument();
    expect(screen.getAllByText(/s1:r2, s2:r2/).length).toBeGreaterThanOrEqual(1);
  });

  it("renders em dash and explicit reason for undefined values with honest legacy precision", () => {
    const parsed = GraphExecutionResponseSchema.parse({
      kind: "calculation_graph_v1",
      total_row_visits: 2,
      evidence: {
        result_id: "gres_2",
        graph_hash: "112233445566",
        engine_version: "calculation-graph-v1",
        dataset_id: "ds_zero",
        revision: 2,
        snapshot_digest: "aabbccddeeff",
        sections: [
          {
            request_id: "out_sh",
            node_id: "sh",
            view: "table",
            field_order: ["profit_share"],
            cells: [
              {
                key: {
                  result_id: "gres_2",
                  node_id: "sh",
                  row_key: "r1",
                  field_id: "profit_share",
                },
                exact_value: null,
                display: "—",
                precision: "legacy_float",
                undefined_reason: "zero_denominator",
                sources: [],
              },
            ],
          },
        ],
        bindings: {
          "gres_2:sh:r1:profit_share": {
            key: {
              result_id: "gres_2",
              node_id: "sh",
              row_key: "r1",
              field_id: "profit_share",
            },
            exact_value: null,
            display: "—",
            precision: "legacy_float",
            undefined_reason: "zero_denominator",
            sources: [],
          },
        },
      },
    });

    render(<GraphEvidenceView evidence={parsed.evidence} />);
    expect(screen.getByText("Legacy float")).toBeInTheDocument();
    expect(screen.getByText("—")).toBeInTheDocument();
    expect(screen.getAllByText(/Undefined: zero denominator/).length).toBeGreaterThanOrEqual(1);
  });

  it("renders a clear empty state when a validated section has zero rows", () => {
    const parsed = GraphExecutionResponseSchema.parse({
      kind: "calculation_graph_v1",
      total_row_visits: 1,
      evidence: {
        result_id: "gres_empty",
        graph_hash: "001122334455",
        engine_version: "calculation-graph-v1",
        dataset_id: "ds_empty",
        revision: 1,
        snapshot_digest: "ffeeddccbbaa",
        sections: [
          {
            request_id: "out_tbl",
            node_id: "flt",
            view: "table",
            field_order: ["category", "profit"],
            cells: [],
          },
        ],
        bindings: {},
      },
    });

    render(<GraphEvidenceView evidence={parsed.evidence} />);
    expect(screen.getByText("No matching rows")).toBeInTheDocument();
  });
});
