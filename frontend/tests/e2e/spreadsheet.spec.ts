import { expect, test } from "@playwright/test";

test("streams a spreadsheet and restores its chart and citation without resubmitting", async ({ page }) => {
  const now = "2026-01-01T00:00:00Z";
  const table = {
    result_id: "result", truncated: false, provenance: "Sales · A1:B7",
    columns: [
      { key: "quarter", label: "Quarter", type: "text" },
      { key: "metric", label: "Revenue", type: "currency_minor_units", currency: "INR", minorUnitDigits: 2 },
    ],
    rows: [{ quarter: "2026-Q1", metric: 120000 }, { quarter: "2026-Q2", metric: 100000 }],
  };
  const chart = { result_id: "result", spec: {
    kind: "bar", x: "quarter", y: ["metric"], title: "Revenue by quarter", currency: "INR",
    minor_unit_digits: 2, categories: ["2026-Q1", "2026-Q2", "2026-Q3", "2026-Q4"],
  }};
  const citation = { ref: "S1", label: "Sales.xlsx", source_id: "doc", revision: 1,
    excerpt: "Four amounts contributed.", locator: "Sales · A1:B7" };
  const content = "Total ₹2,200.00 [S1]";
  let calls = 0;
  const selections: string[][] = [];
  await page.route("**/api/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/session") return route.fulfill({ json: { live: true, session: {
      owner_id: "owner", display_name: "Tester", csrf_token: "test",
      features: { knowledge_qdrant: false, engine_ready: false, document_upload: true,
        analytics_execution: true, image_generation: false },
    }}});
    if (path.endsWith("/documents") && route.request().method() === "POST") {
      return route.fulfill({ json: { document_id: "new", revision_id: "rev2", revision_number: 1, stage: "ready", duplicate: false } });
    }
    const replacement = path.endsWith("/new/status");
    if (path.endsWith("/status")) return route.fulfill({ json: {
      id: replacement ? "new" : "doc", kind: "xlsx", display_name: replacement ? "New.xlsx" : "Sales.xlsx", visibility: "active", active_revision: 1,
      latest_revision_id: "rev", latest_revision_number: 1, stage: "ready", page_or_row_count: 6,
      vector_count: 0, qdrant_collection: null, error_code: null, updated_at: now,
    }});
    if (path.endsWith("/conversations/cv_sheet")) return route.fulfill({ json: {
      id: "cv_sheet", title: "Sales", created_at: now, updated_at: now, next_cursor: null,
      messages: calls ? [{ id: "m", role: "assistant", sequence_number: 2, content, outcome: "answer",
        status: "complete", run_id: "r", hidden_reason: null, created_at: now,
        citations: [citation], reports: [{ table, chart }] }] : [],
    }});
    if (path.endsWith("/chat")) {
      calls++;
      selections.push(route.request().postDataJSON().source_ids);
      expect(route.request().postDataJSON().mode).toBe("auto");
      const events = [
        { type: "run.started", mode: "auto", model: "primary" },
        { type: "citation", ...citation }, { type: "table", ...table }, { type: "chart", ...chart },
        { type: "text.delta", text: content },
        { type: "run.completed", outcome: "answer", source_refs: ["S1"], message_id: "m" },
      ];
      return route.fulfill({ contentType: "text/event-stream", body: events.map((event, i) =>
        `id: ${i + 1}\nevent: ${event.type}\ndata: ${JSON.stringify({ v: 1, run_id: "r", ...event })}\n\n`
      ).join("") });
    }
    return route.fulfill({ json: { models: [], items: [], next_cursor: null } });
  });
  await page.goto("/chat/cv_sheet?q=Chart+revenue+by+quarter&srcIds=doc&mode=auto");
  for (const reload of [false, true]) {
    if (reload) await page.reload();
    await expect(page.getByTestId("echarts-canvas").locator("canvas").first()).toBeVisible({ timeout: 15000 });
    await page.getByRole("button", { name: "Table", exact: true }).click();
    await expect(page.getByRole("cell", { name: "₹1,200.00" })).toBeVisible();
    await page.getByRole("button", { name: /S1/ }).first().click();
    await expect(page.getByText("Four amounts contributed.")).toBeVisible();
    expect(calls).toBe(1);
    await page.getByRole("button", { name: "Close evidence panel" }).click();
  }
  await expect(page.getByRole("button", { name: "Detach Sales.xlsx" })).toBeVisible();
  await page.locator('input[type="file"]').first().setInputFiles({
    name: "New.xlsx", mimeType: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet", buffer: Buffer.from("mock upload"),
  });
  const prompt = page.getByLabel("Ask ZEO a question");
  await prompt.fill("Count rows");
  await prompt.press("Enter");
  await expect.poll(() => selections[1]).toEqual(["new"]);
  await page.reload();
  await expect(page.getByTestId("echarts-canvas").first()).toBeVisible();
  await expect(page.getByRole("button", { name: "Detach New.xlsx" })).toBeVisible();
  await prompt.fill("Sum revenue");
  await prompt.press("Enter");
  await expect.poll(() => selections[2]).toEqual(["new"]);
});
