import { expect, test } from "@playwright/test";

test.describe("ZEO KINETIC frontend", () => {
  test("renders primary Focus workspace with zero console errors", async ({ page }, testInfo) => {
    const errors: string[] = [];
    page.on("pageerror", (err) => errors.push(err.message));

    await page.goto("/");
    await expect(page.getByRole("heading", { name: /Good (Morning|Afternoon|Evening)/i })).toBeVisible();
    await expect(page.getByTestId("kinetic-composer")).toHaveAttribute("data-state", "idle");
    await expect(page.getByText(/PRIVATE(\s+SESSION)?/)).toBeVisible();

    const promptInput = page.getByLabel("Ask ZEO a question");
    await promptInput.click();
    const outlineStyle = await promptInput.evaluate((el) => getComputedStyle(el).outlineStyle);
    expect(outlineStyle).toBe("none");
    const modelBtn = page
      .getByTestId("kinetic-composer")
      .getByRole("button", { name: /Model selector/i });
    await expect(modelBtn).toBeVisible();
    await modelBtn.click();
    await expect(page.getByRole("listbox", { name: "Models" })).toBeVisible();
    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/model-selector-desktop.png", fullPage: false });
    }
    await page.keyboard.press("Escape");
    await expect(page.getByRole("listbox", { name: "Models" })).toBeHidden();
    await promptInput.blur();
    await modelBtn.blur();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/focus-desktop.png", fullPage: false });
    } else {
      await page.screenshot({ path: "test-results/focus-mobile.png", fullPage: false });
    }
    expect(errors).toEqual([]);
  });

  test("renders Welcome screen with Sign in action", async ({ page }, testInfo) => {
    await page.goto("/welcome");
    await expect(page.getByRole("heading", { name: "ZEO" })).toBeVisible();
    await expect(page.getByRole("button", { name: "Sign in" })).toBeVisible();
    await page.waitForTimeout(600);
    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/welcome-desktop.png", fullPage: false });
    } else {
      await page.screenshot({ path: "test-results/welcome-mobile.png", fullPage: false });
    }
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
    await expect(page.getByRole("button", { name: "Copy response" }).first()).toBeVisible();
    await expect(page.getByRole("button", { name: "Retry response" }).first()).toBeVisible();

    await page.getByRole("button", { name: "Table" }).click();
    await expect(page.getByRole("cell", { name: "₹1,200.00" })).toBeVisible();
    await expect(page.getByRole("cell", { name: "₹1,000.00" })).toBeVisible();

    await page.getByRole("button", { name: "Chart" }).click();
    await expect(page.getByTestId("echarts-canvas")).toBeVisible();
    expect(pageErrors).toEqual([]);
    await page.getByRole("button", { name: /S1/ }).first().click();
    await expect(page.getByRole("complementary", { name: /Source preview S1/i })).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.getByTestId("echarts-canvas").scrollIntoViewIfNeeded();
      await page.waitForTimeout(350);
      await page.screenshot({ path: "test-results/chat-analytics-desktop.png", fullPage: false });
    }
  });

  test("fits Files view in one desktop screen and opens tabbed Settings UX", async ({
    page,
  }, testInfo) => {
    await page.goto("/data-control");
    await expect(page.getByRole("heading", { name: "Files" })).toBeVisible();

    if (testInfo.project.name === "desktop") {
      const fitsOneScreen = await page.evaluate(
        () => document.documentElement.scrollHeight <= window.innerHeight + 2
      );
      expect(fitsOneScreen).toBe(true);
      await page.screenshot({ path: "test-results/data-control-desktop.png", fullPage: false });
    }

    if (testInfo.project.name === "mobile") {
      await page.getByRole("button", { name: "Open navigation menu" }).click();
      await page.waitForTimeout(300);
      await page.screenshot({ path: "test-results/drawer-mobile.png", fullPage: false });
    }
    await page.getByRole("button", { name: "Settings" }).click();
    await expect(page.getByRole("navigation", { name: "Settings categories" })).toBeVisible();
    await page.getByRole("button", { name: "Models" }).click();
    await expect(page.getByText("Default model slot")).toBeVisible();

    if (testInfo.project.name === "desktop") {
      await page.screenshot({ path: "test-results/settings-desktop.png", fullPage: false });
    }

    await page.getByRole("button", { name: "Done" }).click();
    await expect(page.getByRole("navigation", { name: "Settings categories" })).toBeHidden();
  });
});
