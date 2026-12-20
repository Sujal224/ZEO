"use client";

import { useId } from "react";
import type { TablePayload } from "@/lib/analytics/contracts";
import { formatMinorUnits, formatQuarterLabel } from "@/lib/analytics/format";

interface ResultTableProps {
  table: TablePayload;
  caption?: string;
  embedded?: boolean;
}

/**
 * Accessible, keyboard-scrollable verified analytics result table.
 * Follows Modern Web Guidance responsive table semantics: `role="region"` + `tabIndex={0}`,
 * `<caption>`, `<th scope="col">`, `<th scope="row">`, sticky headers, and exact minor-unit formatting.
 */
export function ResultTable({ table, caption = "Calculation results", embedded = false }: ResultTableProps) {
  const captionId = useId();

  return (
    <div
      data-result-id={table.result_id}
      className={
        embedded
          ? "bg-[var(--porcelain)]"
          : "my-3 overflow-hidden rounded-[14px] border border-[var(--alloy)] bg-[var(--porcelain)]"
      }
    >
      <div
        tabIndex={0}
        role="region"
        aria-labelledby={captionId}
        className="max-h-[420px] overflow-auto px-5 py-4 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--graphite)]/40"
      >
        <table className="w-full border-separate border-spacing-0 text-left text-[14px]">
          <caption id={captionId} className="sr-only">
            {caption}
          </caption>
          <thead className="sticky top-0 z-10 bg-[var(--porcelain)]">
            <tr>
              {table.columns.map((col) => (
                <th
                  key={col.key}
                  scope="col"
                  className="mono-label whitespace-nowrap border-b border-[var(--alloy)] pb-2.5 pr-4 text-[11px] font-normal uppercase"
                >
                  {col.label}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {table.rows.map((row, rIdx) => (
              <tr key={rIdx}>
                {table.columns.map((col, cIdx) => {
                  const val = row[col.key];
                  let display = "—";
                  if (val === null || val === undefined) {
                    display = "No observation";
                  } else if (
                    col.type === "currency_minor_units" &&
                    col.currency &&
                    typeof val !== "boolean"
                  ) {
                    display = formatMinorUnits(val, col.currency, col.minorUnitDigits ?? 2);
                  } else if (col.key === "quarter" && typeof val === "string") {
                    display = formatQuarterLabel(val);
                  } else {
                    display = String(val);
                  }
                  const cellClass = `border-b border-[var(--alloy)]/50 py-2.5 pr-4 tabular-nums ${
                    val === null ? "italic text-[var(--slate)]" : "text-[var(--graphite)]"
                  }`;
                  if (cIdx === 0) {
                    return (
                      <th
                        key={col.key}
                        scope="row"
                        className={`${cellClass} sticky left-0 bg-[var(--porcelain)] font-medium`}
                      >
                        {display}
                      </th>
                    );
                  }
                  return (
                    <td key={col.key} className={cellClass}>
                      {display}
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
      {table.truncated && (
        <p className="px-5 py-2 text-[12px] text-[var(--slate)]">
          Only the first groups are shown.
        </p>
      )}
      {table.provenance && (
        <p className="mono-label border-t border-[var(--alloy)] px-5 py-3 text-[11px]">
          {table.provenance}
        </p>
      )}
    </div>
  );
}
