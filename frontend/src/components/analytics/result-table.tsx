"use client";

import type { TablePayload } from "@/lib/analytics/contracts";
import { formatMinorUnits, formatQuarterLabel } from "@/lib/analytics/format";

/** Render a verified analytics result table with exact currency and quarter formatting. */
export function ResultTable({ table }: { table: TablePayload }) {
  return (
    <section aria-label="Calculation results" className="my-3 rounded-xl border border-[var(--alloy)]">
      <div className="overflow-x-auto px-5 py-4">
        <table className="w-full border-collapse text-left text-[14px]">
          <thead>
            <tr className="border-b border-[var(--alloy)]">
              {table.columns.map((col) => (
                <th key={col.key} className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">
                  {col.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody className="divide-y divide-[var(--alloy)]/60">
            {table.rows.map((row, rIdx) => (
              <tr key={rIdx}>
                {table.columns.map((col) => {
                  const val = row[col.key];
                  let display = "—";
                  if (val === null || val === undefined) {
                    display = "No observation";
                  } else if (
                    col.type === "currency_minor_units" &&
                    col.currency &&
                    typeof val !== "boolean"
                  ) {
                    display = formatMinorUnits(
                      val,
                      col.currency,
                      col.minorUnitDigits ?? 2
                    );
                  } else if (col.key === "quarter" && typeof val === "string") {
                    display = formatQuarterLabel(val);
                  } else {
                    display = String(val);
                  }
                  return (
                    <td
                      key={col.key}
                      className={`py-2.5 pr-4 tabular-nums ${
                        val === null ? "text-[var(--slate)] italic" : "text-[var(--graphite)]"
                      }`}
                    >
                      {display}
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {table.truncated && <p className="px-5 py-2">Only the first groups are shown.</p>}
      {table.provenance && (
        <p className="mono-label border-t border-[var(--alloy)] px-5 py-3 text-[11px]">
          {table.provenance}
        </p>
      )}
    </section>
  );
}
