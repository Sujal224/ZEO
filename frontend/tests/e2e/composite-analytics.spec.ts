import { expect, test } from "@playwright/test";

test("renders multi-metric composite KPI bento grid, ranking leaderboards, table toggle, omitted strip, and audit drawer", async ({
  page,
}, testInfo) => {
  const now = "2026-12-22T15:50:00Z";
  const dashboard = {
    v: 1,
    type: "analytics.composite",
    result_id: "res_kpi",
    sheet_name: "Sessions",
    sheet_range: "A1:N1001",
    revision: 1,
    rows_matched: 1000,
    plan_hash: "a91f48b2c0d3e4f5",
    compiler_version: "analytics-sql-v1",
    kpis: [
      { id: "res_kpi:spend", label: "Total Revenue", formatted: "$12,480.50", kind: "money", formula_note: "Σ Spend (USD)", accent: true },
      { id: "res_kpi:players", label: "Unique Players", formatted: "398", kind: "integer", formula_note: "Distinct Player ID", accent: false },
      { id: "res_kpi:win", label: "Win rate", formatted: "54.2%", kind: "percent", formula_note: "Wins ÷ Total Matches", accent: false },
      { id: "res_kpi:kd", label: "K/D ratio", formatted: "1.47×", kind: "ratio", formula_note: "Total Kills ÷ Total Deaths", accent: false },
      { id: "res_kpi:dur", label: "Avg Minutes", formatted: "18.4", kind: "decimal", formula_note: "Avg Minutes", accent: false },
      { id: "res_kpi:und", label: "Zero-Death K/D", formatted: "—", kind: "undefined", formula_note: "Kills ÷ Deaths", accent: false },
    ],
    sections: [
      {
        result_id: "res_top_players",
        title: "Top 5 players by kills",
        visual: "ranking",
        table: {
          result_id: "res_top_players",
          columns: [
            { key: "c3", label: "Player ID", type: "text" },
            { key: "total_kills", label: "Total Kills", type: "integer" },
          ],
          rows: [
            { c3: "PLR-0194", total_kills: 284 },
            { c3: "PLR-0082", total_kills: 241 },
            { c3: "PLR-0311", total_kills: 205 },
          ],
          truncated: false,
          provenance: "Sessions · A1:N1001 · rev 1",
        },
        chart: null,
        rank_items: [
          { rank: 1, label: "PLR-0194", formatted: "284", share: 1.0, secondary: "K/D 2.14×" },
          { rank: 2, label: "PLR-0082", formatted: "241", share: 0.85, secondary: "K/D 1.88×" },
          { rank: 3, label: "PLR-0311", formatted: "205", share: 0.72, secondary: "K/D 1.62×" },
        ],
        primary_label: "Total Kills",
        truncated: false,
        provenance: "Sessions · A1:N1001 · rev 1",
      },
      {
        result_id: "res_platforms",
        title: "Win rate by platform",
        visual: "ranking",
        table: {
          result_id: "res_platforms",
          columns: [
            { key: "c5", label: "Platform", type: "text" },
            { key: "win_rate", label: "Win rate", type: "decimal" },
          ],
          rows: [
            { c5: "PC", win_rate: 0.583 },
            { c5: "Console", win_rate: 0.511 },
            { c5: "Mobile", win_rate: 0.468 },
          ],
          truncated: false,
          provenance: "Sessions · A1:N1001 · rev 1",
        },
        chart: null,
        rank_items: [
          { rank: 1, label: "PC", formatted: "58.3%", share: 1.0, secondary: "412 matches" },
          { rank: 2, label: "Console", formatted: "51.1%", share: 0.88, secondary: "350 matches" },
          { rank: 3, label: "Mobile", formatted: "46.8%", share: 0.80, secondary: "238 matches" },
        ],
        primary_label: "Win Rate",
        truncated: false,
        provenance: "Sessions · A1:N1001 · rev 1",
      },
    ],
    assumptions: ["Mapped revenue to Spend (USD) column."],
    omitted: ["Retention cohort requires a signup date column."],
  };

  await page.route("**/api/**", async (route) => {
    const path = new URL(route.request().url()).pathname;
    if (path === "/api/session") {
      return route.fulfill({
        json: {
          live: true,
          session: {
            owner_id: "owner",
            display_name: "Designer",
            csrf_token: "test-csrf",
            features: {
              knowledge_qdrant: true,
              engine_ready: true,
              document_upload: true,
              analytics_execution: true,
              image_generation: false,
            },
          },
        },
      });
    }
    if (path === "/api/v1/models") {
      return route.fulfill({
        json: { models: [{ alias: "auto", label: "Auto", status: "ready", capabilities: ["text"] }] },
      });
    }
    if (path === "/api/v1/conversations") {
      return route.fulfill({ json: { items: [], next_cursor: null } });
    }
    if (path === "/api/v1/conversations/conv_comp") {
      return route.fulfill({
        json: {
          id: "conv_comp",
          title: "Rift Vanguard Analysis",
          created_at: now,
          updated_at: now,
          next_cursor: null,
          messages: [
            {
              id: "m_u",
              sequence_number: 1,
              role: "user",
              content: "Analyze total revenue, unique players, win rate, K/D ratio, top players, and platform win rate.",
              outcome: null,
              status: "complete",
              run_id: null,
              hidden_reason: null,
              citations: [],
              reports: [],
              created_at: now,
            },
            {
              id: "m_a",
              sequence_number: 2,
              role: "assistant",
              content: "Snapshot from **Sessions** (1,000 rows): **Total Revenue:** $12,480.50 · **Unique Players:** 398 · **Win rate:** 54.2% [S1]",
              outcome: "partial",
              status: "complete",
              run_id: "r_comp_1",
              hidden_reason: null,
              citations: [
                {
                  ref: "S1",
                  source_id: "doc_rv",
                  revision: 1,
                  label: "Rift_Vanguard_Sessions.xlsx",
                  locator: "Sessions · A1:N1001 · Revision 1",
                  excerpt: "1,000 rows analyzed across Spend (USD), Player ID, Result, Kills, Deaths, and Platform.",
                },
              ],
              reports: [{ composite: dashboard }],
              created_at: now,
            },
          ],
        },
      });
    }
    return route.fulfill({ status: 404, json: { error: { code: "NOT_FOUND" } } });
  });

  await page.goto("/chat/conv_comp");
  const view = page.getByTestId("composite-analytics-view");
  await expect(view).toBeVisible();
  await expect(view.getByText("$12,480.50")).toBeVisible();
  await expect(view.getByText("54.2%")).toBeVisible();
  await expect(view.getByText("1.47×")).toBeVisible();
  await expect(view.getByText("PLR-0194")).toBeVisible();
  await expect(view.getByText("Retention cohort requires a signup date column.")).toBeVisible();

  await page.waitForTimeout(550);
  await page.screenshot({
    path: `test-results/composite-${testInfo.project.name}.png`,
    fullPage: true,
  });

  // Toggle Ranked -> Table on the first leaderboard card
  await view.getByRole("button", { name: "Table" }).first().click();
  await expect(view.getByRole("cell", { name: "284" })).toBeVisible();

  // Open How calculated disclosure
  await view.getByRole("button", { name: "How calculated" }).click();
  await expect(view.getByText("Mapped revenue to Spend (USD) column.")).toBeVisible();
});
