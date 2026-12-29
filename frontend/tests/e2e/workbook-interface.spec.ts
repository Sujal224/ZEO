import { expect, test } from "@playwright/test";

test("renders workbook controls, manual sheet selection, formula warnings, and verified financial KPI cards", async ({
  page,
}) => {
  const now = "2026-12-20T00:00:00Z";
  const sentSheetIds: Array<string[] | undefined> = [];

  await page.route("**/api/**", async (route) => {
    const path = new URL(route.request().url()).pathname;

    if (path === "/api/session") {
      return route.fulfill({
        json: {
          live: true,
          session: {
            owner_id: "owner",
            display_name: "Finance Tester",
            csrf_token: "test-csrf",
            features: {
              knowledge_qdrant: false,
              engine_ready: false,
              document_upload: true,
              analytics_execution: true,
              image_generation: false,
            },
          },
        },
      });
    }

    if (path.endsWith("/documents/wb_doc/status")) {
      return route.fulfill({
        json: {
          id: "wb_doc",
          kind: "xlsx",
          display_name: "FinanceModel.xlsx",
          visibility: "active",
          active_revision: 1,
          latest_revision_id: "rev_1",
          latest_revision_number: 1,
          stage: "ready",
          page_or_row_count: 24,
          vector_count: 0,
          qdrant_collection: null,
          error_code: null,
          updated_at: now,
        },
      });
    }

    if (path.endsWith("/documents/wb_doc/schema")) {
      return route.fulfill({
        json: {
          document_id: "wb_doc",
          workbook: {
            workbook_id: "wb_1",
            snapshot_format: "workbook-sqlite-v2",
            hidden_sheet_count: 1,
          },
          sheets: [
            {
              dataset_id: "ds_pnl",
              document_id: "wb_doc",
              revision_id: "rev_1",
              sheet_id: "s1",
              sheet_name: "PnL",
              row_count: 12,
              schema: {
                columns: [
                  { id: "c1", original_name: "Quarter", col_type: "text" },
                  {
                    id: "c2",
                    original_name: "RevenuePaise",
                    col_type: "integer_minor_units",
                    currency: "INR",
                    formula_status: "verified",
                  },
                ],
              },
              warnings: [],
            },
            {
              dataset_id: "ds_cf",
              document_id: "wb_doc",
              revision_id: "rev_1",
              sheet_id: "s2",
              sheet_name: "CashFlows",
              row_count: 12,
              schema: {
                columns: [
                  { id: "c1", original_name: "Quarter", col_type: "text" },
                  { id: "c2", original_name: "NetCash", col_type: "integer_minor_units", currency: "INR" },
                ],
              },
              warnings: [],
            },
          ],
          relationships: [
            {
              left_sheet_id: "s1",
              right_sheet_id: "s2",
              left_column: "c1",
              right_column: "c1",
              cardinality: "one_to_one",
              unmatched_left: 0,
              unmatched_right: 0,
              duplication_risk: false,
            },
          ],
          warnings: [],
        },
      });
    }

    if (path.endsWith("/conversations/cv_fin")) {
      return route.fulfill({
        json: {
          id: "cv_fin",
          title: "Finance Model",
          created_at: now,
          updated_at: now,
          next_cursor: null,
          messages: [],
        },
      });
    }

    if (path.endsWith("/chat")) {
      const body = route.request().postDataJSON();
      sentSheetIds.push(body.sheet_ids);

      const events = [
        { type: "run.started", mode: "analytics", model: "primary" },
        {
          type: "formula.warning",
          document_id: "wb_doc",
          revision: 1,
          sheet_id: "s1",
          formula_cell_count: 4,
          discrepancy_count: 1,
          requires_consent: false,
          blocked: false,
          warnings: ["FORMULA_CACHE_MISMATCH:c2"],
        },
        {
          type: "financial.summary",
          result_id: "fin_99",
          document_id: "wb_doc",
          revision: 1,
          sheet_id: "s1",
          title: "Profitability Analysis",
          metrics: [
            {
              kind: "gross_profit",
              label: "Gross Profit",
              value: {
                kind: "money",
                minor_units: 4000000,
                currency: "INR",
                minor_unit_digits: 2,
                formatted: "₹40,000.00",
              },
              formula_note: "Revenue - COGS",
              verified: true,
            },
            {
              kind: "gross_margin",
              label: "Gross Margin",
              value: {
                kind: "percentage",
                ratio: 0.4,
                formatted: "40.00%",
              },
              formula_note: "Gross Profit / Revenue",
              verified: true,
            },
          ],
          explanation: "Verified over 12 matched rows in INR.",
          identities_verified: ["gross_profit == revenue - cogs"],
          warnings: [],
        },
        { type: "text.delta", text: "Gross profit is ₹40,000.00 (40.00% margin)." },
        { type: "run.completed", outcome: "answer", source_refs: [], message_id: "m_fin" },
      ];

      return route.fulfill({
        contentType: "text/event-stream",
        body: events
          .map(
            (ev, idx) =>
              `id: ${idx + 1}\nevent: ${ev.type}\ndata: ${JSON.stringify({ v: 1, run_id: "r_fin", ...ev })}\n\n`
          )
          .join(""),
      });
    }

    return route.fulfill({ json: { models: [], items: [], next_cursor: null } });
  });

  await page.goto("/chat/cv_fin?srcIds=wb_doc&mode=analytics");

  // Workbook metadata bar & hidden sheet badge appear
  const controls = page.getByTestId("workbook-controls");
  await expect(controls).toBeVisible({ timeout: 15000 });
  await expect(controls).toContainText("2 visible sheets");
  await expect(controls).toContainText("1 hidden excluded");

  // Expand structure disclosure to inspect column mappings & relationships
  await page.getByRole("button", { name: "Columns & links" }).click();
  await expect(controls).toContainText("RevenuePaise");
  await expect(controls).toContainText("Formula verified");
  await expect(controls).toContainText("s1 ↔ s2");

  // Select PnL sheet manually and send question
  await page.getByRole("button", { name: /PnL/ }).click();
  const prompt = page.getByLabel("Ask ZEO a question");
  await prompt.fill("What is the gross margin?");
  await prompt.press("Enter");

  await expect.poll(() => sentSheetIds[0]).toEqual(["s1"]);

  // Verify FormulaWarningCard & KpiSummaryCard render cleanly
  await expect(page.getByTestId("formula-warning-card")).toContainText("1 cache mismatch");
  const kpi = page.getByTestId("kpi-summary-card");
  await expect(kpi).toBeVisible();
  await expect(kpi).toContainText("₹40,000.00");
  await expect(kpi).toContainText("40.00%");

  // Expand calculation details disclosure
  await page.getByRole("button", { name: "Calculation details" }).click();
  await expect(kpi).toContainText("gross_profit == revenue - cogs");
});
