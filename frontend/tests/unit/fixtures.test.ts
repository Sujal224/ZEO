import { describe, expect, it } from "vitest";
import { CONVERSATION_MESSAGES } from "@/lib/fixtures";
import { ChartSpecSchema, TablePayloadSchema } from "@/lib/schemas";

describe("Agent.md deterministic acceptance fixtures", () => {
  it("matches the Sales.xlsx quarterly revenue minor-unit fixture", () => {
    const msgs = CONVERSATION_MESSAGES["quarterly-revenue"] ?? [];
    const assistant = msgs.find((m) => m.role === "assistant");
    expect(assistant).toBeDefined();

    const table = TablePayloadSchema.parse(assistant!.tables[0]);
    expect(table.result_id).toBe("res_q");
    expect(table.rowsMatched).toBe(5);
    expect(table.amountsCounted).toBe(4);
    expect(table.totalMinorUnits).toBe(220000);

    expect(table.rows[0]?.revenue_paise).toBe(120000);
    expect(table.rows[1]?.revenue_paise).toBe(100000);
    expect(table.rows[2]?.revenue_paise).toBeNull();
    expect(table.rows[3]?.revenue_paise).toBeNull();

    const chart = ChartSpecSchema.parse(assistant!.charts[0]!.spec);
    expect(chart.kind).toBe("bar");
    expect(chart.missing).toBe("gap");
    expect(chart.currency).toBe("INR");
    expect(chart.minor_unit_digits).toBe(2);
  });

  it("cites page 2 for Policy.pdf return window and abstains on shipping fees", () => {
    const msgs = CONVERSATION_MESSAGES["research-notes"] ?? [];
    const grounded = msgs[1];
    const negative = msgs[3];

    expect(grounded?.citations[0]?.page).toBe(2);
    expect(grounded?.citations[0]?.label).toBe("Policy.pdf");
    expect(negative?.outcome).toBe("abstention");
    expect(negative?.citations).toHaveLength(0);
  });
});
