"use client";

import React from "react";
import type {
  BoundCell,
  BoundNodeSection,
  GraphEvidenceResult,
  PrecisionStatus,
} from "@/lib/analytics/contracts";

function precisionLabel(status: PrecisionStatus): string {
  switch (status) {
    case "exact":
      return "Exact";
    case "approximate":
      return "Approximate";
    case "legacy_float":
      return "Legacy float";
  }
}

function cellReason(cell: BoundCell): string | null {
  if (cell.undefined_reason) return `Undefined: ${cell.undefined_reason.replaceAll("_", " ")}`;
  if (cell.null_reason) return `Missing: ${cell.null_reason.replaceAll("_", " ")}`;
  if (cell.unavailable_reason) return `Unavailable: ${cell.unavailable_reason}`;
  return null;
}

function groupRows(section: BoundNodeSection): Array<{ rowKey: string; map: Map<string, BoundCell> }> {
  const order: string[] = [];
  const rows = new Map<string, Map<string, BoundCell>>();
  for (const cell of section.cells) {
    let rowMap = rows.get(cell.key.row_key);
    if (!rowMap) {
      rowMap = new Map();
      rows.set(cell.key.row_key, rowMap);
      order.push(cell.key.row_key);
    }
    rowMap.set(cell.key.field_id, cell);
  }
  return order.map((rowKey) => ({ rowKey, map: rows.get(rowKey) ?? new Map() }));
}

function overallPrecision(evidence: GraphEvidenceResult): PrecisionStatus {
  const values = Object.values(evidence.bindings);
  if (values.some((c) => c.precision === "legacy_float")) return "legacy_float";
  if (values.some((c) => c.precision === "approximate")) return "approximate";
  return "exact";
}

export interface GraphEvidenceViewProps {
  evidence: GraphEvidenceResult;
  title?: string;
}

export function GraphEvidenceView({ evidence, title = "Verified calculation" }: GraphEvidenceViewProps) {
  const prec = overallPrecision(evidence);
  const shortHash = evidence.graph_hash.slice(0, 12);

  return (
    <section
      aria-label={title}
      className="rounded-xl border border-border bg-card text-card-foreground shadow-sm"
    >
      <header className="flex flex-col gap-2 border-b border-border px-4 py-3 sm:flex-row sm:items-center sm:justify-between">
        <div>
          <h3 className="text-sm font-semibold">{title}</h3>
          <p className="text-xs text-muted-foreground">
            {evidence.dataset_id} · rev {evidence.revision} · hash{" "}
            <code className="font-mono">{shortHash}</code>
          </p>
        </div>
        <span className="inline-flex w-fit items-center rounded-full border border-border px-2.5 py-0.5 text-xs font-medium">
          {precisionLabel(prec)}
        </span>
      </header>

      <div className="space-y-4 p-4">
        {evidence.sections.map((section) => {
          const rows = groupRows(section);
          const meta = section.selection_meta;
          return (
            <div key={`${section.request_id}-${section.node_id}`} className="space-y-2">
              <div className="flex flex-wrap items-center gap-2 text-xs">
                <span className="font-medium capitalize">{section.view}</span>
                <span className="font-mono text-muted-foreground">{section.node_id}</span>
                {meta && (
                  <>
                    <span className="rounded border border-border px-2 py-0.5 text-muted-foreground">
                      {meta.displayed_rows} of {meta.total_rows} rows
                    </span>
                    {meta.denominator_scope && (
                      <span className="rounded border border-border px-2 py-0.5 text-muted-foreground">
                        Denominator: {meta.denominator_scope.replaceAll("_", " ")}
                      </span>
                    )}
                    {meta.cutoff_tied && (
                      <span className="rounded border border-border px-2 py-0.5 font-medium">
                        Cutoff tied
                      </span>
                    )}
                    {meta.tie_detected && !meta.cutoff_tied && (
                      <span className="rounded border border-border px-2 py-0.5 font-medium">
                        Tie detected
                      </span>
                    )}
                  </>
                )}
              </div>

              <div className="overflow-x-auto rounded-lg border border-border">
                <table className="w-full min-w-[320px] border-collapse text-left text-xs">
                  <thead>
                    <tr className="border-b border-border bg-muted/40">
                      {section.field_order.map((fieldId) => (
                        <th key={fieldId} scope="col" className="px-3 py-2 font-medium">
                          {fieldId}
                        </th>
                      ))}
                    </tr>
                  </thead>
                  <tbody>
                    {rows.length === 0 ? (
                      <tr>
                        <td
                          colSpan={Math.max(section.field_order.length, 1)}
                          className="px-3 py-3 text-center text-muted-foreground"
                        >
                          No matching rows
                        </td>
                      </tr>
                    ) : (
                      rows.map(({ rowKey, map }) => (
                        <tr key={rowKey} className="border-b border-border last:border-b-0">
                          {section.field_order.map((fieldId) => {
                            const cell = map.get(fieldId);
                            if (!cell) {
                              return (
                                <td key={fieldId} className="px-3 py-2 text-muted-foreground">
                                  —
                                </td>
                              );
                            }
                            const reason = cellReason(cell);
                            return (
                              <td
                                key={fieldId}
                                className="px-3 py-2 tabular-nums"
                                title={reason ?? cell.exact_value ?? undefined}
                              >
                                <span>{cell.display}</span>
                                {reason && (
                                  <span className="ml-1.5 text-muted-foreground">({reason})</span>
                                )}
                              </td>
                            );
                          })}
                        </tr>
                      ))
                    )}
                  </tbody>
                </table>
              </div>
            </div>
          );
        })}

        <details className="rounded-lg border border-border px-3 py-2 text-xs">
          <summary className="cursor-pointer font-medium">
            How calculated &amp; exact values
          </summary>
          <div className="mt-2 space-y-2 overflow-x-auto text-muted-foreground">
            <p>
              Engine <code className="font-mono">{evidence.engine_version}</code> · snapshot{" "}
              <code className="font-mono">{evidence.snapshot_digest.slice(0, 12)}</code>
            </p>
            <ul className="space-y-1 font-mono">
              {evidence.sections.flatMap((section) =>
                section.cells.map((cell) => {
                  const locs = cell.sources
                    .map((s) => `${s.sheet_id}:r${s.row_num}`)
                    .join(", ");
                  return (
                    <li
                      key={`${cell.key.result_id}:${cell.key.node_id}:${cell.key.row_key}:${cell.key.field_id}`}
                    >
                      {cell.key.node_id}.{cell.key.row_key}.{cell.key.field_id} ={" "}
                      {cell.exact_value ?? cellReason(cell) ?? "—"} [{precisionLabel(cell.precision)}]
                      {locs ? ` (${locs})` : ""}
                    </li>
                  );
                })
              )}
            </ul>
          </div>
        </details>
      </div>
    </section>
  );
}
