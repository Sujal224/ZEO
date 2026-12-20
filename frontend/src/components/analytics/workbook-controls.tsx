"use client";

import { useId, useState } from "react";
import { ChevronDown, ChevronUp, GitBranch, Layers, Table2 } from "lucide-react";
import { useDocumentSchemaQuery } from "@/hooks/use-zeo-api";
import { useWorkspaceStore } from "@/stores/workspace-store";
import type { ApiDatasetSchemaView } from "@/lib/api";

interface WorkbookControlsProps {
  documentId: string;
  documentName: string;
  enabled: boolean;
  disabled?: boolean;
}

interface ParsedColumnMeta {
  id: string;
  original_name: string;
  col_type: string;
  currency?: string | null;
  formula_status?: string;
}

function parseSheetColumns(sheet: ApiDatasetSchemaView): ParsedColumnMeta[] {
  const raw = sheet.schema?.columns;
  if (!Array.isArray(raw)) return [];
  return raw
    .filter((item): item is Record<string, unknown> => Boolean(item && typeof item === "object"))
    .map((item) => ({
      id: typeof item.id === "string" ? item.id : "",
      original_name:
        typeof item.original_name === "string"
          ? item.original_name
          : typeof item.id === "string"
            ? item.id
            : "Column",
      col_type: typeof item.col_type === "string" ? item.col_type : "text",
      currency: typeof item.currency === "string" ? item.currency : null,
      formula_status: typeof item.formula_status === "string" ? item.formula_status : undefined,
    }));
}

function formulaStatusBadge(status?: string): { label: string; tone: string } | null {
  if (!status || status === "none") return null;
  if (status === "verified") {
    return {
      label: "Formula verified",
      tone: "bg-[var(--titanium)] text-[var(--graphite)]",
    };
  }
  if (status === "requires_cache_consent") {
    return {
      label: "Cached consent required",
      tone: "bg-[var(--vermilion-soft)] text-[var(--graphite)]",
    };
  }
  if (status === "blocked") {
    return {
      label: "Formula blocked",
      tone: "bg-[var(--vermilion)] text-[var(--porcelain)]",
    };
  }
  return null;
}

const EMPTY_SHEET_IDS: string[] = [];

/**
 * Responsive KINETIC workbook inspector and manual sheet selector.
 * Displays actual backend workbook metadata, sheet toggle controls, column mappings,
 * and discovered cross-sheet relationships without leaving the chat flow.
 */
export function WorkbookControls({
  documentId,
  documentName,
  enabled,
  disabled = false,
}: WorkbookControlsProps) {
  const detailsPanelId = useId();
  const [expanded, setExpanded] = useState(false);

  const schemaQuery = useDocumentSchemaQuery(documentId, enabled);
  const selectedSheetIds = useWorkspaceStore(
    (s) => s.selectedSheetIdsByDoc[documentId] ?? EMPTY_SHEET_IDS
  );
  const toggleSheetSelection = useWorkspaceStore((s) => s.toggleSheetSelection);
  const clearSheetSelections = useWorkspaceStore((s) => s.clearSheetSelections);

  const data = schemaQuery.data;
  if (!data || data.sheets.length === 0) {
    return null;
  }

  const hiddenCount = data.workbook?.hidden_sheet_count ?? 0;
  const relationships = data.relationships ?? [];
  const workbookWarnings = data.warnings ?? [];
  const activeSheets =
    selectedSheetIds.length > 0
      ? data.sheets.filter((s) => selectedSheetIds.includes(s.sheet_id))
      : data.sheets;

  return (
    <section
      aria-label={`Workbook controls for ${documentName}`}
      data-testid="workbook-controls"
      className="mx-auto mb-2.5 w-full max-w-[740px] rounded-[14px] border border-[var(--alloy)]/70 bg-[var(--porcelain)] px-3.5 py-2.5 text-[var(--graphite)] shadow-[0_1px_2px_rgba(28,34,36,0.025)]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1.5 font-mono text-[11px] font-medium uppercase tracking-[0.04em] text-[var(--slate)]">
            <Layers className="size-3.5" aria-hidden="true" />
            <span>{documentName}</span>
          </span>
          <span className="font-mono text-[11px] text-[var(--slate)]">
            {data.sheets.length} visible {data.sheets.length === 1 ? "sheet" : "sheets"}
            {hiddenCount > 0 ? ` · ${hiddenCount} hidden excluded` : ""}
            {relationships.length > 0
              ? ` · ${relationships.length} ${relationships.length === 1 ? "link" : "links"}`
              : ""}
          </span>
        </div>

        <button
          type="button"
          aria-expanded={expanded}
          aria-controls={detailsPanelId}
          onClick={() => setExpanded((prev) => !prev)}
          className="inline-flex min-h-[28px] items-center gap-1 rounded-[7px] px-2 text-[12px] font-medium text-[var(--slate)] transition-colors hover:bg-[var(--titanium)] hover:text-[var(--graphite)]"
        >
          <span>{expanded ? "Hide structure" : "Columns & links"}</span>
          {expanded ? (
            <ChevronUp className="size-3.5" aria-hidden="true" />
          ) : (
            <ChevronDown className="size-3.5" aria-hidden="true" />
          )}
        </button>
      </div>

      {/* Manual sheet selection pills */}
      <div
        role="group"
        aria-label="Select visible sheets"
        className="mt-2 flex flex-wrap items-center gap-1.5"
      >
        <button
          type="button"
          disabled={disabled}
          aria-pressed={selectedSheetIds.length === 0}
          onClick={() => clearSheetSelections(documentId)}
          className={`inline-flex min-h-[30px] items-center rounded-full px-3 font-mono text-[11px] transition-colors ${
            selectedSheetIds.length === 0
              ? "bg-[var(--graphite)] text-[var(--porcelain)]"
              : "border border-[var(--alloy)] bg-transparent text-[var(--slate)] hover:border-[var(--graphite)] hover:text-[var(--graphite)]"
          }`}
        >
          Auto scope
        </button>
        {data.sheets.map((sheet) => {
          const isSelected = selectedSheetIds.includes(sheet.sheet_id);
          return (
            <button
              key={sheet.sheet_id}
              type="button"
              disabled={disabled}
              aria-pressed={isSelected}
              onClick={() => toggleSheetSelection(documentId, sheet.sheet_id)}
              className={`inline-flex min-h-[30px] items-center gap-1.5 rounded-full px-3 font-mono text-[11px] transition-colors ${
                isSelected
                  ? "bg-[var(--vermilion)] text-[var(--porcelain)]"
                  : "border border-[var(--alloy)] bg-transparent text-[var(--graphite)] hover:border-[var(--graphite)]"
              }`}
            >
              <span>{sheet.sheet_name}</span>
              <span className="opacity-70">{sheet.row_count}r</span>
            </button>
          );
        })}
      </div>

      {/* Expandable column mappings, relationships, and workbook warnings */}
      {expanded && (
        <div
          id={detailsPanelId}
          className="mt-3 space-y-3 border-t border-[var(--alloy)]/60 pt-3 text-[12px]"
        >
          <div className="grid gap-2.5 sm:grid-cols-2">
            {activeSheets.map((sheet) => {
              const cols = parseSheetColumns(sheet);
              return (
                <div
                  key={sheet.sheet_id}
                  className="rounded-[10px] border border-[var(--alloy)]/60 bg-[var(--titanium)]/45 p-2.5"
                >
                  <div className="flex items-center justify-between gap-2">
                    <span className="inline-flex items-center gap-1.5 font-medium text-[var(--graphite)]">
                      <Table2 className="size-3.5 text-[var(--slate)]" aria-hidden="true" />
                      {sheet.sheet_name}
                    </span>
                    <span className="font-mono text-[11px] text-[var(--slate)]">
                      {sheet.sheet_id} · {sheet.row_count} rows
                    </span>
                  </div>
                  <ul className="mt-2 space-y-1">
                    {cols.map((col) => {
                      const badge = formulaStatusBadge(col.formula_status);
                      return (
                        <li
                          key={col.id}
                          className="flex flex-wrap items-center justify-between gap-1.5 text-[11px]"
                        >
                          <span className="truncate font-medium text-[var(--graphite)]">
                            {col.original_name}
                          </span>
                          <span className="flex items-center gap-1.5 font-mono text-[10px] text-[var(--slate)]">
                            <span>
                              {col.col_type}
                              {col.currency ? ` (${col.currency})` : ""}
                            </span>
                            {badge && (
                              <span className={`rounded px-1.5 py-0.5 ${badge.tone}`}>
                                {badge.label}
                              </span>
                            )}
                          </span>
                        </li>
                      );
                    })}
                  </ul>
                </div>
              );
            })}
          </div>

          {relationships.length > 0 && (
            <div className="rounded-[10px] border border-[var(--alloy)]/60 bg-[var(--titanium)]/45 p-2.5">
              <p className="inline-flex items-center gap-1.5 font-mono text-[11px] font-medium uppercase tracking-[0.04em] text-[var(--slate)]">
                <GitBranch className="size-3.5" aria-hidden="true" />
                Suggested sheet relationships
              </p>
              <ul className="mt-1.5 space-y-1">
                {relationships.map((rel, idx) => {
                  const keyLabel =
                    rel.key_pairs && rel.key_pairs.length > 0
                      ? rel.key_pairs
                          .map((kp) => `${kp.left_column} = ${kp.right_column}`)
                          .join(", ")
                      : `${rel.left_column ?? "?"} = ${rel.right_column ?? "?"}`;
                  return (
                    <li
                      key={idx}
                      className="flex flex-wrap items-center justify-between gap-2 text-[12px]"
                    >
                      <span className="font-mono text-[11px] text-[var(--graphite)]">
                        {rel.left_sheet_id} ↔ {rel.right_sheet_id} ({keyLabel})
                      </span>
                      <span className="font-mono text-[11px] text-[var(--slate)]">
                        {rel.cardinality}
                        {rel.unmatched_left !== undefined || rel.unmatched_right !== undefined
                          ? ` · unmatched ${rel.unmatched_left ?? 0}/${rel.unmatched_right ?? 0}`
                          : ""}
                        {rel.duplication_risk ? " · duplication risk" : ""}
                      </span>
                    </li>
                  );
                })}
              </ul>
            </div>
          )}

          {workbookWarnings.length > 0 && (
            <p className="font-mono text-[11px] text-[var(--slate)]">
              Notes: {workbookWarnings.join(" · ")}
            </p>
          )}
        </div>
      )}
    </section>
  );
}
