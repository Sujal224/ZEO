"use client";

import { useId } from "react";
import type { SensitivityTable as SensitivityTableData } from "@/lib/analytics/contracts";

/**
 * Accessible, keyboard-scrollable 1D/2D financial scenario sensitivity table.
 * Highlights the base-case scenario and uses sticky row/column headers with proper `scope`.
 */
export function SensitivityTable({ table }: { table: SensitivityTableData }) {
  const captionId = useId();
  const cols = table.col_axis?.formatted_values ?? ["Scenario"];
  const cellLookup = new Map<string, { formatted: string; value: number | null }>();
  for (const c of table.cells) {
    cellLookup.set(`${c.row_index}:${c.col_index}`, {
      formatted: c.formatted,
      value: c.value,
    });
  }

  return (
    <section
      data-testid="sensitivity-table"
      data-result-id={table.result_id}
      className="paper-card paper-tex [--paper-tex-opacity:0.13] mt-5 overflow-hidden"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--alloy)] px-5 py-3.5">
        <div>
          <h3 className="text-[15px] font-medium text-[var(--graphite)]">{table.title}</h3>
          <p className="mono-label mt-0.5 text-[11px]">
            Base case: {table.base_formatted} · {table.row_axis.label}
            {table.col_axis ? ` × ${table.col_axis.label}` : ""}
          </p>
        </div>
      </div>

      <div
        tabIndex={0}
        role="region"
        aria-labelledby={captionId}
        className="max-h-[400px] overflow-auto px-5 py-4 focus-visible:outline-2 focus-visible:outline-offset-[-2px] focus-visible:outline-[var(--graphite)]/40"
      >
        <table className="w-full border-separate border-spacing-0 text-left text-[13px]">
          <caption id={captionId} className="sr-only">
            {table.title}
          </caption>
          <thead className="sticky top-0 z-10 bg-[var(--paper-raised)]">
            <tr>
              <th
                scope="col"
                className="mono-label sticky left-0 z-20 whitespace-nowrap border-b border-[var(--paper-line)] bg-[var(--paper-raised)] pb-2.5 pr-4 text-[11px] font-medium uppercase"
              >
                {table.row_axis.label}
                {table.col_axis ? ` \\ ${table.col_axis.label}` : ""}
              </th>
              {cols.map((colLabel, cIdx) => (
                <th
                  key={cIdx}
                  scope="col"
                  className="mono-label whitespace-nowrap border-b border-[var(--alloy)] pb-2.5 pr-4 text-right text-[11px] font-normal uppercase"
                >
                  {colLabel}
                </th>
              ))}
            </tr>
          </thead>
          <tbody>
            {table.row_axis.formatted_values.map((rowLabel, rIdx) => (
              <tr key={rIdx}>
                <th
                  scope="row"
                  className="sticky left-0 whitespace-nowrap border-b border-[var(--paper-line)]/60 bg-[var(--paper-raised)] py-2 pr-4 font-sans text-[12px] font-medium text-[var(--paper-ink)]"
                >
                  {rowLabel}
                </th>
                {cols.map((_, cIdx) => {
                  const cell = cellLookup.get(`${rIdx}:${cIdx}`);
                  const isBase =
                    cell?.formatted === table.base_formatted &&
                    Math.abs(table.row_axis.values[rIdx] ?? 1) < 1e-9 &&
                    (!table.col_axis || Math.abs(table.col_axis.values[cIdx] ?? 1) < 1e-9);
                  return (
                    <td
                      key={cIdx}
                      className={`whitespace-nowrap border-b border-[var(--alloy)]/50 py-2 pr-4 text-right tabular-nums ${
                        isBase
                          ? "bg-[var(--vermilion-soft)]/50 font-semibold text-[var(--graphite)]"
                          : cell?.value === null
                            ? "italic text-[var(--slate)]"
                            : "text-[var(--graphite)]"
                      }`}
                    >
                      {cell?.formatted ?? "—"}
                    </td>
                  );
                })}
              </tr>
            ))}
          </tbody>
        </table>
      </div>
    </section>
  );
}
