import { expect, test } from "@playwright/test";

test.describe("ZEO KINETIC frontend", () => {
  test("renders primary Focus workspace with zero console errors", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(err.message));

    await page.goto("/");
    await expect(page.getByRole("heading", { name: "What would you like to explore?" })).toBeVisible();
    await expect(page.getByTestId("kinetic-composer")).toHaveAttribute("data-state", "idle");
    await expect(page.getByText("PRIVATE SESSION")).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/focus-desktop.png", fullPage: false });
    }
    expect(errors).toEqual([]);
  });

  test("wires Editorial Send ↗ to Processing demo and Stop back", async ({ page }, testInfo) => {
    await page.goto("/editorial");
    await expect(page.getByRole("heading", { name: /Intelligence\s*in motion\./i })).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/editorial-desktop.png", fullPage: false });
    }

    await page.getByTestId("composer-action").click();
    await expect(page).toHaveURL(/\/processing$/);
    await expect(page.getByTestId("processing-indicator")).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/processing-desktop.png", fullPage: false });
    }

    await page.getByTestId("composer-action").click();
    await expect(page).toHaveURL(/\/editorial$/);
  });

  test("renders Index view and Foundations boards cleanly", async ({ page }, testInfo) => {
    await page.goto("/index");
    await expect(page.getByRole("heading", { name: "Pick up where you left off." })).toBeVisible();
    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/index-desktop.png", fullPage: false });
    }

    await page.goto("/foundations");
    await expect(page.getByText("VISUAL FOUNDATIONS")).toBeVisible();
  });

  test("renders Sales.xlsx ECharts view, Table toggle, and Citation panel", async ({
    page,
  }, testInfo) => {
    const pageErrors: string[] = [];
    page.on("pageerror", (err) => pageErrors.push(`${err.name}: ${err.message}\n${err.stack ?? ""}`));
    page.on("console", (msg) => {
      if (msg.type() === "error") pageErrors.push(`console.error: ${msg.text()}`);
    });

    await page.goto("/chat/quarterly-revenue");
    await expect(page.getByTestId("echarts-canvas")).toBeVisible();

    await page.getByRole("button", { name: "Table" }).click();
    await expect(page.getByRole("cell", { name: "₹1,200.00" })).toBeVisible();
    await expect(page.getByRole("cell", { name: "₹1,000.00" })).toBeVisible();

    await page.getByRole("button", { name: "Chart" }).click();
    await expect(page.getByTestId("echarts-canvas")).toBeVisible();
    expect(pageErrors).toEqual([]);
    await page.getByRole("button", { name: /S1/ }).first().click();
    await expect(page.getByRole("complementary", { name: /Source preview S1/i })).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/chat-analytics-desktop.png", fullPage: false });
    }
  });
});
