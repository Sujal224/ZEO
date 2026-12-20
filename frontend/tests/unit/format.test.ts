import { describe, expect, it } from "vitest";
import { formatBytes, formatMinorUnits, formatQuarterLabel, sanitizeHref } from "@/lib/format";

describe("format utilities", () => {
  it("formats INR minor units accurately down to the paise", () => {
    expect(formatMinorUnits(120000, "INR", 2)).toBe("₹1,200.00");
    expect(formatMinorUnits(100000, "INR", 2)).toBe("₹1,000.00");
    expect(formatMinorUnits(220000, "INR", 2)).toBe("₹2,200.00");
    expect(formatMinorUnits("9007199254740993", "USD", 2)).toBe("$90,071,992,547,409.93");
    expect(formatMinorUnits(-5, "INR", 2)).toBe("-₹0.05");
    expect(formatMinorUnits(-5050, "INR", 2)).toBe("-₹50.50");
  });

  it("formats quarter labels from year-qualified dates", () => {
    expect(formatQuarterLabel("2026-01-01")).toBe("Q1 2026");
    expect(formatQuarterLabel("2026-04-01")).toBe("Q2 2026");
    expect(formatQuarterLabel("2026-07-01")).toBe("Q3 2026");
    expect(formatQuarterLabel("2026-10-01")).toBe("Q4 2026");
  });

  it("rejects dangerous URL schemes", () => {
    expect(sanitizeHref("https://example.com/doc")).toBe("https://example.com/doc");
    expect(sanitizeHref("/data-control")).toBe("/data-control");
    expect(sanitizeHref("javascript:alert(1)")).toBeUndefined();
    expect(sanitizeHref("data:text/html,<script>alert(1)</script>")).toBeUndefined();
  });

  it("formats byte sizes readably", () => {
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(2048)).toBe("2.0 KB");
    expect(formatBytes(1_572_864)).toBe("1.5 MB");
  });
});
