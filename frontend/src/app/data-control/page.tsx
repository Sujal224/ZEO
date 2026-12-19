"use client";

import { useMemo, useRef, useState } from "react";
import Link from "next/link";
import { motion } from "motion/react";
import {
  ArrowUpRight,
  Database,
  FileText,
  Menu,
  PanelLeftOpen,
  RotateCw,
  Search,
  Trash2,
  Upload,
} from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import {
  useDeadLetterJobsQuery,
  useDeleteDocumentMutation,
  useDocumentSchemaQuery,
  useDocumentsQuery,
  useReindexDocumentMutation,
  useRetryDeadLetterJobMutation,
  useSessionQuery,
  useUploadDocumentMutation,
} from "@/hooks/use-zeo-api";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { INITIAL_DOCUMENTS, SALES_SCHEMA_PREVIEW } from "@/lib/fixtures";
import { formatBytes } from "@/lib/format";
import { KINETIC_EASE, KINETIC_SPRING } from "@/lib/motion";
import type { DocumentRecord, ImportStage } from "@/lib/schemas";
import { cn } from "@/lib/cn";

const STAGE_LABEL: Record<ImportStage, string> = {
  queued: "queued",
  validating: "validating",
  extracting: "extracting",
  indexing: "indexing",
  verifying: "verifying",
  ready: "ready",
  needs_input: "needs input",
  failed: "failed",
};

const PIPELINE_STEPS: ImportStage[] = [
  "queued",
  "validating",
  "extracting",
  "indexing",
  "verifying",
  "ready",
];

type FilterTab = "all" | "ready" | "active";

function normalizeStage(raw: string | null): ImportStage {
  if (
    raw === "queued" ||
    raw === "validating" ||
    raw === "extracting" ||
    raw === "indexing" ||
    raw === "verifying" ||
    raw === "ready" ||
    raw === "needs_input" ||
    raw === "failed"
  ) {
    return raw;
  }
  return "queued";
}

export default function DataControlPage() {
  const [previewDocs, setPreviewDocs] = useState<DocumentRecord[]>(INITIAL_DOCUMENTS);
  const [selectedId, setSelectedId] = useState<string>("ds_sales");
  const [filter, setFilter] = useState<FilterTab>("all");
  const [search, setSearch] = useState("");
  const [dragging, setDragging] = useState(false);
  const [actionMessage, setActionMessage] = useState<string | null>(null);
  const [pendingDelete, setPendingDelete] = useState<DocumentRecord | null>(null);
  const deleteDialogRef = useRef<HTMLDialogElement | null>(null);
  const uploadInputRef = useRef<HTMLInputElement | null>(null);

  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);

  const sessionQuery = useSessionQuery();
  const isLive = sessionQuery.isLive;
  const liveDocsQuery = useDocumentsQuery(isLive);
  const dlqQuery = useDeadLetterJobsQuery(isLive);
  const uploadMutation = useUploadDocumentMutation();
  const deleteMutation = useDeleteDocumentMutation();
  const reindexMutation = useReindexDocumentMutation();
  const retryJobMutation = useRetryDeadLetterJobMutation();

  const docs: DocumentRecord[] = useMemo(() => {
    if (isLive && liveDocsQuery.data) {
      return liveDocsQuery.data.items.map((d) => ({
        id: d.id,
        displayName: d.display_name,
        kind: d.kind,
        revision: d.active_revision ?? 1,
        stage: normalizeStage(d.import_state),
        sizeBytes: 0,
        pagesOrRows:
          d.page_or_row_count !== null
            ? d.kind === "xlsx" || d.kind === "csv"
              ? `${d.page_or_row_count} rows`
              : `${d.page_or_row_count} pages`
            : "Pending extraction",
        warnings: d.error_code ? [d.error_code] : [],
        updatedAt: d.updated_at,
      }));
    }
    return previewDocs;
  }, [isLive, liveDocsQuery.data, previewDocs]);

  const readyCount = docs.filter((d) => d.stage === "ready").length;
  const activeCount = docs.length - readyCount;

  const filteredDocs = useMemo(() => {
    const q = search.trim().toLowerCase();
    return docs.filter((d) => {
      const matchesFilter =
        filter === "all" ||
        (filter === "ready" && d.stage === "ready") ||
        (filter === "active" && d.stage !== "ready");
      const matchesSearch = !q || d.displayName.toLowerCase().includes(q) || d.kind.includes(q);
      return matchesFilter && matchesSearch;
    });
  }, [docs, filter, search]);

  const selectedDoc =
    docs.find((d) => d.id === selectedId) ?? filteredDocs[0] ?? docs[0] ?? null;

  const isSelectedSpreadsheet =
    selectedDoc?.kind === "xlsx" || selectedDoc?.kind === "csv";

  const liveSchemaQuery = useDocumentSchemaQuery(
    selectedDoc?.id ?? null,
    isLive && Boolean(isSelectedSpreadsheet) && selectedDoc?.stage === "ready"
  );

  const openDeleteModal = (doc: DocumentRecord) => {
    setPendingDelete(doc);
    deleteDialogRef.current?.showModal();
  };

  const confirmDelete = async () => {
    if (!pendingDelete) return;
    const targetId = pendingDelete.id;
    setActionMessage(null);
    if (isLive) {
      try {
        await deleteMutation.mutateAsync(targetId);
        setActionMessage(`Tombstoned ${pendingDelete.displayName}.`);
      } catch (err) {
        setActionMessage(err instanceof Error ? err.message : "Delete failed.");
      }
    } else {
      setPreviewDocs((prev) => {
        const next = prev.filter((d) => d.id !== targetId);
        if (selectedId === targetId) {
          setSelectedId(next[0]?.id ?? "");
        }
        return next;
      });
    }
    setPendingDelete(null);
    deleteDialogRef.current?.close();
  };

  const handleUpload = async (files: FileList | null) => {
    if (!files || files.length === 0) return;
    setActionMessage(null);

    if (isLive) {
      for (const file of Array.from(files)) {
        try {
          const uploaded = await uploadMutation.mutateAsync(file);
          setSelectedId(uploaded.document_id);
          setActionMessage(
            uploaded.duplicate
              ? `${file.name} already indexed (duplicate skipped).`
              : `Queued ${file.name} (rev ${uploaded.revision_number}).`
          );
        } catch (err) {
          setActionMessage(err instanceof Error ? err.message : `Upload failed for ${file.name}.`);
        }
      }
      return;
    }

    const additions: DocumentRecord[] = Array.from(files).map((f, idx) => {
      const ext = f.name.split(".").pop()?.toLowerCase();
      const kind: DocumentRecord["kind"] =
        ext === "xlsx" || ext === "csv" || ext === "docx" || ext === "txt" ? ext : "pdf";
      return {
        id: `doc_local_${Date.now()}_${idx}`,
        displayName: f.name,
        kind,
        revision: 1,
        stage: "queued",
        sizeBytes: f.size,
        pagesOrRows: "Pending extraction",
        warnings: ["Local UI preview — connect backend API to persist and index."],
        updatedAt: new Date().toISOString(),
      };
    });
    setPreviewDocs((prev) => [...additions, ...prev]);
    if (additions[0]) setSelectedId(additions[0].id);
  };

  const handleReindex = async (doc: DocumentRecord) => {
    if (!isLive) return;
    setActionMessage(null);
    try {
      await reindexMutation.mutateAsync(doc.id);
      setActionMessage(`Queued reindex for ${doc.displayName}.`);
    } catch (err) {
      setActionMessage(err instanceof Error ? err.message : "Reindex failed.");
    }
  };

  const handleRetryDeadLetter = async (jobId: string) => {
    setActionMessage(null);
    try {
      await retryJobMutation.mutateAsync(jobId);
      setActionMessage(`Retried dead-letter job ${jobId}.`);
    } catch (err) {
      setActionMessage(err instanceof Error ? err.message : "Retry failed.");
    }
  };

  const selectedStageIdx = selectedDoc ? PIPELINE_STEPS.indexOf(selectedDoc.stage) : -1;
  const deadLetters = isLive ? (dlqQuery.data?.items ?? []) : [];

  const liveSheet = liveSchemaQuery.data?.sheets[0] ?? null;
  const liveColumns = Array.isArray((liveSheet?.schema as { columns?: unknown } | undefined)?.columns)
    ? ((liveSheet?.schema as { columns: Array<Record<string, unknown>> }).columns)
    : [];
  const liveWarnings = Array.isArray(liveSheet?.warnings)
    ? liveSheet.warnings.filter((w): w is string => typeof w === "string")
    : [];

  return (
    <div className="flex min-h-dvh w-full bg-[var(--titanium)] lg:h-dvh lg:overflow-hidden">
      <FocusSidebar />

      <main className="flex min-h-dvh min-w-0 flex-1 flex-col lg:h-dvh lg:min-h-0">
        {/* Compact single-row header */}
        <header className="flex h-[68px] shrink-0 items-center justify-between gap-4 border-b border-[var(--alloy)]/75 px-5 lg:px-8">
          <div className="flex min-w-0 items-center gap-3">
            <button
              type="button"
              onClick={() => setMobileSidebarOpen(true)}
              aria-label="Open navigation menu"
              className="inline-flex size-8 shrink-0 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:hidden"
            >
              <Menu className="size-4" />
            </button>
            {sidebarCollapsed && (
              <button
                type="button"
                onClick={toggleSidebar}
                aria-label="Expand sidebar"
                className="hidden size-8 shrink-0 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:inline-flex"
              >
                <PanelLeftOpen className="size-4" />
              </button>
            )}
            <div className="min-w-0">
              <div className="flex items-baseline gap-3">
                <h1 className="truncate font-sans text-[20px] font-medium tracking-[-0.03em] text-[var(--graphite)]">
                  Data Control
                </h1>
                <span className="mono-label hidden text-[11px] sm:inline">
                  {docs.length} sources · {readyCount} ready
                  {activeCount > 0 ? ` · ${activeCount} processing` : ""}
                  {isLive ? " · live" : ""}
                </span>
              </div>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2.5">
            {actionMessage && (
              <span className="hidden max-w-[260px] truncate font-mono text-[11px] text-[var(--slate)] xl:inline">
                {actionMessage}
              </span>
            )}
            <input
              ref={uploadInputRef}
              type="file"
              multiple
              accept=".pdf,.txt,.docx,.csv,.xlsx"
              className="sr-only"
              onChange={(e) => void handleUpload(e.target.files)}
            />
            <motion.button
              type="button"
              whileHover={{ y: -1 }}
              whileTap={{ scale: 0.97 }}
              transition={KINETIC_SPRING}
              onClick={() => uploadInputRef.current?.click()}
              disabled={uploadMutation.isPending}
              className="inline-flex h-[38px] items-center gap-2 rounded-[10px] bg-[var(--graphite)] px-4 font-sans text-[14px] font-medium text-[var(--porcelain)] transition-colors hover:bg-[var(--graphite)]/90 disabled:opacity-60"
            >
              <Upload className="size-3.5" aria-hidden="true" />
              <span>{uploadMutation.isPending ? "Uploading…" : "Upload"}</span>
            </motion.button>
          </div>
        </header>

        {/* Single-screen split workspace */}
        <motion.div
          initial={{ opacity: 0, y: 8 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.34, ease: KINETIC_EASE }}
          className="grid min-h-0 flex-1 grid-cols-1 gap-4 p-5 lg:grid-cols-12 lg:overflow-hidden lg:p-6"
        >
          {/* Left pane: Sources library + dropzone */}
          <section
            aria-label="Sources library"
            onDragOver={(e) => {
              e.preventDefault();
              setDragging(true);
            }}
            onDragLeave={() => setDragging(false)}
            onDrop={(e) => {
              e.preventDefault();
              setDragging(false);
              void handleUpload(e.dataTransfer.files);
            }}
            className={cn(
              "flex min-h-0 flex-col overflow-hidden rounded-[16px] bg-[var(--porcelain)] transition-shadow duration-200 lg:col-span-7",
              dragging && "shadow-[0_0_0_1px_rgba(28,34,36,0.35),0_16px_38px_-18px_rgba(28,34,36,0.16)]"
            )}
          >
            {/* Filter & search toolbar */}
            <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--alloy)]/70 px-4 py-3">
              <div className="inline-flex rounded-[8px] bg-[var(--titanium)] p-0.5">
                {(
                  [
                    { id: "all", label: `All (${docs.length})` },
                    { id: "ready", label: `Ready (${readyCount})` },
                    { id: "active", label: `Active (${activeCount})` },
                  ] as const
                ).map((tab) => (
                  <button
                    key={tab.id}
                    type="button"
                    onClick={() => setFilter(tab.id)}
                    className={cn(
                      "rounded-[6px] px-2.5 py-1 text-[12px] font-medium transition-colors",
                      filter === tab.id
                        ? "bg-[var(--porcelain)] text-[var(--graphite)] shadow-[0_1px_2px_rgba(28,34,36,0.06)]"
                        : "text-[var(--slate)] hover:text-[var(--graphite)]"
                    )}
                  >
                    {tab.label}
                  </button>
                ))}
              </div>

              <label className="relative flex items-center">
                <Search className="pointer-events-none absolute left-2.5 size-3.5 text-[var(--slate)]" />
                <input
                  type="search"
                  value={search}
                  onChange={(e) => setSearch(e.target.value)}
                  placeholder="Filter sources…"
                  className="h-[30px] w-[176px] rounded-[8px] bg-[var(--titanium)] pl-8 pr-2.5 text-[13px] text-[var(--graphite)] placeholder:text-[var(--slate)] outline-none focus:outline-none focus-visible:outline-none"
                />
              </label>
            </div>

            {/* Scrollable compact table */}
            <div className="scrollable-region min-h-0 flex-1 px-2 py-1">
              <table className="w-full border-collapse text-left">
                <thead className="sticky top-0 z-10 bg-[var(--porcelain)]">
                  <tr className="border-b border-[var(--alloy)]/70">
                    <th className="mono-label px-3 py-2.5 text-[11px] font-normal">SOURCE</th>
                    <th className="mono-label px-2 py-2.5 text-[11px] font-normal">KIND</th>
                    <th className="mono-label px-2 py-2.5 text-[11px] font-normal">REV</th>
                    <th className="mono-label px-2 py-2.5 text-[11px] font-normal">STAGE</th>
                    <th className="mono-label px-2 py-2.5 text-right text-[11px] font-normal">
                      SIZE
                    </th>
                    <th className="w-[44px] px-2 py-2.5"></th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--alloy)]/45">
                  {filteredDocs.map((doc) => {
                    const isSelected = selectedDoc?.id === doc.id;
                    return (
                      <tr
                        key={doc.id}
                        onClick={() => setSelectedId(doc.id)}
                        className={cn(
                          "cursor-pointer transition-colors",
                          isSelected ? "bg-[var(--titanium)]/80" : "hover:bg-[var(--titanium)]/40"
                        )}
                      >
                        <td className="px-3 py-2.5">
                          <div className="flex items-center gap-2.5">
                            {doc.kind === "xlsx" || doc.kind === "csv" ? (
                              <Database className="size-3.5 shrink-0 text-[var(--slate)]" />
                            ) : (
                              <FileText className="size-3.5 shrink-0 text-[var(--slate)]" />
                            )}
                            <div className="min-w-0">
                              <p className="truncate font-sans text-[14px] font-medium text-[var(--graphite)]">
                                {doc.displayName}
                              </p>
                              <p className="mono-label truncate text-[11px]">{doc.pagesOrRows}</p>
                            </div>
                          </div>
                        </td>
                        <td className="mono-label px-2 py-2.5 text-[11px] uppercase">{doc.kind}</td>
                        <td className="mono-label px-2 py-2.5 text-[11px] tabular-nums">
                          v{doc.revision}
                        </td>
                        <td className="px-2 py-2.5">
                          <span
                            className={cn(
                              "inline-flex items-center gap-1.5 rounded-md px-2 py-0.5 font-mono text-[11px]",
                              doc.stage === "ready"
                                ? "bg-[var(--titanium)] text-[var(--graphite)]"
                                : "bg-[var(--graphite)]/10 text-[var(--graphite)]"
                            )}
                          >
                            <span
                              className={cn(
                                "size-1.5 rounded-full",
                                doc.stage === "ready"
                                  ? "bg-[var(--graphite)]"
                                  : "bg-[var(--vermilion)]"
                              )}
                            />
                            {STAGE_LABEL[doc.stage]}
                          </span>
                        </td>
                        <td className="mono-label px-2 py-2.5 text-right text-[11px] tabular-nums">
                          {doc.sizeBytes > 0 ? formatBytes(doc.sizeBytes) : "—"}
                        </td>
                        <td className="px-2 py-2.5 text-right">
                          <button
                            type="button"
                            onClick={(e) => {
                              e.stopPropagation();
                              openDeleteModal(doc);
                            }}
                            aria-label={`Delete ${doc.displayName}`}
                            className="inline-flex size-7 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--porcelain)] hover:text-[var(--vermilion)]"
                          >
                            <Trash2 className="size-3.5" />
                          </button>
                        </td>
                      </tr>
                    );
                  })}

                  {filteredDocs.length === 0 && (
                    <tr>
                      <td
                        colSpan={6}
                        className="px-4 py-12 text-center text-[13px] text-[var(--slate)]"
                      >
                        No sources match this filter. Drop a PDF, DOCX, TXT, CSV, or XLSX file here.
                      </td>
                    </tr>
                  )}
                </tbody>
              </table>
            </div>

            {/* Compact DLQ retry strip (only visible when live dead-letter jobs exist) */}
            {deadLetters.length > 0 && (
              <div className="flex items-center justify-between gap-2 border-t border-[var(--alloy)]/70 bg-[var(--titanium)]/55 px-4 py-2">
                <span className="mono-label truncate text-[11px]">
                  {deadLetters.length} failed job(s) in dead-letter queue
                </span>
                <button
                  type="button"
                  onClick={() => {
                    const first = deadLetters[0];
                    if (first) void handleRetryDeadLetter(first.job_id);
                  }}
                  disabled={retryJobMutation.isPending}
                  className="font-mono text-[11px] font-medium text-[var(--graphite)] hover:opacity-70"
                >
                  Retry latest
                </button>
              </div>
            )}

            {/* Compact drop hint footer */}
            <div className="flex items-center justify-between border-t border-[var(--alloy)]/70 px-4 py-2.5">
              <p className="mono-label text-[11px]">
                {dragging
                  ? "Release to upload"
                  : isLive
                    ? "Drop PDF / DOCX / TXT / CSV / XLSX to ingest live"
                    : "Drop PDF / DOCX / TXT / CSV / XLSX to stage"}
              </p>
              <button
                type="button"
                onClick={() => uploadInputRef.current?.click()}
                className="font-mono text-[11px] text-[var(--graphite)] transition-opacity hover:opacity-65"
              >
                + Add file
              </button>
            </div>
          </section>

          {/* Right pane: Live Source & Schema Inspector */}
          <aside
            aria-label="Source inspector"
            className="flex min-h-0 flex-col overflow-hidden rounded-[16px] bg-[var(--porcelain)] lg:col-span-5"
          >
            {selectedDoc ? (
              <>
                <div className="flex items-start justify-between gap-3 border-b border-[var(--alloy)]/70 px-5 py-4">
                  <div className="min-w-0">
                    <p className="mono-label text-[11px] uppercase">
                      {isSelectedSpreadsheet ? "Schema preview · sealed snapshot" : "Source details"}
                    </p>
                    <h2 className="mt-1 truncate font-sans text-[19px] font-medium tracking-[-0.025em] text-[var(--graphite)]">
                      {selectedDoc.displayName}
                    </h2>
                    <p className="mono-label mt-0.5 text-[11px]">
                      rev {selectedDoc.revision} · {selectedDoc.kind.toUpperCase()}
                      {selectedDoc.sizeBytes > 0 ? ` · ${formatBytes(selectedDoc.sizeBytes)}` : ""}
                    </p>
                  </div>

                  <Link
                    href={
                      selectedDoc.id === "ds_sales"
                        ? "/chat/quarterly-revenue"
                        : selectedDoc.id === "doc_policy"
                          ? "/chat/research-notes"
                          : "/"
                    }
                    className="inline-flex h-[32px] shrink-0 items-center gap-1 rounded-[8px] bg-[var(--titanium)] px-3 text-[12px] font-medium text-[var(--graphite)] transition-colors hover:bg-[var(--alloy)]/60"
                  >
                    <span>Open</span>
                    <ArrowUpRight className="size-3.5" aria-hidden="true" />
                  </Link>
                </div>

                <div className="scrollable-region min-h-0 flex-1 px-5 py-4">
                  {/* Pipeline stage tracker */}
                  <div>
                    <p className="mono-label mb-2 text-[11px] uppercase">Ingestion stage</p>
                    <div className="grid grid-cols-6 gap-1">
                      {PIPELINE_STEPS.map((step, idx) => {
                        const reached = selectedStageIdx >= idx;
                        return (
                          <div key={step} className="grid gap-1">
                            <span
                              className={cn(
                                "h-1 rounded-full transition-colors",
                                reached ? "bg-[var(--graphite)]" : "bg-[var(--alloy)]/60"
                              )}
                            />
                            <span className="truncate font-mono text-[9px] text-[var(--slate)]">
                              {step}
                            </span>
                          </div>
                        );
                      })}
                    </div>
                  </div>

                  {isLive && isSelectedSpreadsheet && liveSheet ? (
                    <div className="mt-5">
                      <div className="flex items-baseline justify-between">
                        <p className="mono-label text-[11px] uppercase">
                          Sheet {liveSheet.sheet_name} · {liveSheet.sheet_id}
                        </p>
                        <p className="mono-label text-[11px]">{liveSheet.row_count} rows</p>
                      </div>

                      <div className="mt-2 overflow-x-auto rounded-[10px] bg-[var(--titanium)]/60 px-3 py-2">
                        <table className="w-full border-collapse text-left text-[12px]">
                          <thead>
                            <tr className="border-b border-[var(--alloy)]/80">
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">ID</th>
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">
                                COLUMN
                              </th>
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">
                                TYPE
                              </th>
                              <th className="mono-label pb-1.5 text-right text-[10px] font-normal">
                                NULLS
                              </th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-[var(--alloy)]/50">
                            {liveColumns.map((col, idx) => (
                              <tr key={String(col.id ?? idx)}>
                                <td className="mono-label py-2 pr-2 text-[11px]">
                                  {String(col.id ?? "")}
                                </td>
                                <td className="py-2 pr-2 font-medium text-[var(--graphite)]">
                                  {String(col.original_name ?? "")}
                                </td>
                                <td className="mono-label py-2 pr-2 text-[11px]">
                                  {String(col.col_type ?? "")}
                                </td>
                                <td className="mono-label py-2 text-right text-[11px] tabular-nums">
                                  {String(col.null_count ?? 0)}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>

                      {liveWarnings.length > 0 && (
                        <div className="mt-4">
                          <p className="mono-label mb-1.5 text-[11px] uppercase">Import notes</p>
                          <ul className="grid gap-1.5">
                            {liveWarnings.map((w) => (
                              <li
                                key={w}
                                className="rounded-[8px] bg-[var(--titanium)]/70 px-3 py-2 font-mono text-[11px] leading-[1.45] text-[var(--slate)]"
                              >
                                {w}
                              </li>
                            ))}
                          </ul>
                        </div>
                      )}
                    </div>
                  ) : selectedDoc.id === "ds_sales" ? (
                    <div className="mt-5">
                      <div className="flex items-baseline justify-between">
                        <p className="mono-label text-[11px] uppercase">
                          Sheet {SALES_SCHEMA_PREVIEW.sheetName} · {SALES_SCHEMA_PREVIEW.range}
                        </p>
                        <p className="mono-label text-[11px]">
                          {SALES_SCHEMA_PREVIEW.rowCount} rows · {SALES_SCHEMA_PREVIEW.currency}
                        </p>
                      </div>

                      <div className="mt-2 overflow-x-auto rounded-[10px] bg-[var(--titanium)]/60 px-3 py-2">
                        <table className="w-full border-collapse text-left text-[12px]">
                          <thead>
                            <tr className="border-b border-[var(--alloy)]/80">
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">ID</th>
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">
                                COLUMN
                              </th>
                              <th className="mono-label pb-1.5 pr-2 text-[10px] font-normal">
                                TYPE
                              </th>
                              <th className="mono-label pb-1.5 text-right text-[10px] font-normal">
                                NULLS
                              </th>
                            </tr>
                          </thead>
                          <tbody className="divide-y divide-[var(--alloy)]/50">
                            {SALES_SCHEMA_PREVIEW.columns.map((col) => (
                              <tr key={col.id}>
                                <td className="mono-label py-2 pr-2 text-[11px]">{col.id}</td>
                                <td className="py-2 pr-2 font-medium text-[var(--graphite)]">
                                  {col.originalName}
                                </td>
                                <td className="mono-label py-2 pr-2 text-[11px]">{col.type}</td>
                                <td className="mono-label py-2 text-right text-[11px] tabular-nums">
                                  {col.nullCount}
                                </td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>

                      <div className="mt-4">
                        <p className="mono-label mb-1.5 text-[11px] uppercase">Import notes</p>
                        <ul className="grid gap-1.5">
                          {SALES_SCHEMA_PREVIEW.warnings.map((w) => (
                            <li
                              key={w}
                              className="rounded-[8px] bg-[var(--titanium)]/70 px-3 py-2 font-mono text-[11px] leading-[1.45] text-[var(--slate)]"
                            >
                              {w}
                            </li>
                          ))}
                        </ul>
                      </div>
                    </div>
                  ) : (
                    <div className="mt-5 grid gap-3">
                      <div className="grid grid-cols-2 gap-2">
                        <div className="rounded-[10px] bg-[var(--titanium)]/65 p-3">
                          <p className="mono-label text-[10px] uppercase">Locator</p>
                          <p className="mt-1 text-[13px] font-medium text-[var(--graphite)]">
                            {selectedDoc.kind === "pdf"
                              ? "1-based page + span"
                              : selectedDoc.kind === "docx"
                                ? "Paragraph / table row"
                                : "Line range"}
                          </p>
                        </div>
                        <div className="rounded-[10px] bg-[var(--titanium)]/65 p-3">
                          <p className="mono-label text-[10px] uppercase">Chunk profile</p>
                          <p className="mt-1 text-[13px] font-medium text-[var(--graphite)]">
                            512 tok · 64 overlap
                          </p>
                        </div>
                      </div>

                      <div className="rounded-[10px] bg-[var(--titanium)]/65 p-3">
                        <p className="mono-label text-[10px] uppercase">Embedding profile</p>
                        <p className="mt-1 font-mono text-[12px] text-[var(--graphite)]">
                          baai/bge-base-en-v1.5 · 768d cosine
                        </p>
                      </div>

                      {selectedDoc.warnings.length > 0 && (
                        <ul className="grid gap-1.5">
                          {selectedDoc.warnings.map((w) => (
                            <li
                              key={w}
                              className="rounded-[8px] bg-[var(--titanium)]/70 px-3 py-2 font-mono text-[11px] leading-[1.45] text-[var(--slate)]"
                            >
                              {w}
                            </li>
                          ))}
                        </ul>
                      )}
                    </div>
                  )}
                </div>

                <div className="flex items-center justify-between border-t border-[var(--alloy)]/70 px-5 py-2.5">
                  <button
                    type="button"
                    disabled={!isLive || reindexMutation.isPending}
                    onClick={() => void handleReindex(selectedDoc)}
                    className="inline-flex items-center gap-1.5 font-mono text-[11px] text-[var(--slate)] transition-colors hover:text-[var(--graphite)] disabled:opacity-60"
                    title={isLive ? "Trigger new revision reindex" : "Reindex requires live session"}
                  >
                    <RotateCw className="size-3" />
                    {isLive
                      ? reindexMutation.isPending
                        ? "Queueing…"
                        : "Reindex"
                      : "Reindex (API offline)"}
                  </button>
                  <button
                    type="button"
                    onClick={() => openDeleteModal(selectedDoc)}
                    className="font-mono text-[11px] text-[var(--slate)] transition-colors hover:text-[var(--vermilion)]"
                  >
                    Remove source
                  </button>
                </div>
              </>
            ) : (
              <div className="flex flex-1 items-center justify-center p-6 text-center text-[13px] text-[var(--slate)]">
                Select a source to inspect its ingestion stage and schema.
              </div>
            )}
          </aside>
        </motion.div>

        {/* Single-screen compact operational envelope bar */}
        <footer className="flex h-[38px] shrink-0 items-center justify-between border-t border-[var(--alloy)]/75 px-5 lg:px-8">
          <p className="mono-label truncate text-[11px]">
            LIMITS: 25 MiB / FILE · 300 PDF PAGES · 100K ROWS / SHEET · 1M CELLS
          </p>
          <p className="mono-label hidden text-[11px] sm:block">
            SQLITE WAL + QDRANT REBUILDABLE INDEX
          </p>
        </footer>
      </main>

      {/* Native <dialog> delete confirmation */}
      <dialog
        ref={deleteDialogRef}
        aria-labelledby="delete-doc-title"
        onClose={() => {
          if (deleteDialogRef.current) deleteDialogRef.current.returnValue = "";
        }}
        className="kinetic-dialog m-auto w-[min(440px,calc(100vw-32px))] rounded-[18px] border border-[var(--alloy)] bg-[var(--porcelain)] p-6 text-[var(--graphite)] shadow-xl"
      >
        <h1 id="delete-doc-title" className="text-[20px] font-medium tracking-[-0.02em]">
          Remove {pendingDelete?.displayName}?
        </h1>
        <p className="mt-2 text-[14px] leading-[1.55] text-[var(--slate)]">
          Deletion commits a tombstone, hides dependent assistant responses, and removes chunks,
          vectors, and snapshots from future runs.
        </p>
        <form method="dialog" className="mt-6 flex justify-end gap-2">
          <button
            value="cancel"
            autoFocus
            className="h-[40px] rounded-[10px] bg-[var(--titanium)] px-4 text-[14px] font-medium text-[var(--graphite)]"
          >
            Cancel
          </button>
          <button
            type="button"
            onClick={() => void confirmDelete()}
            className="h-[40px] rounded-[10px] bg-[var(--graphite)] px-4 text-[14px] font-medium text-[var(--porcelain)]"
          >
            Delete source
          </button>
        </form>
      </dialog>
    </div>
  );
}
