"use client";

import { useRef, useState } from "react";
import Link from "next/link";
import { Menu, PanelLeftOpen, Trash2, Upload } from "lucide-react";
import { FocusSidebar } from "@/components/layout/focus-sidebar";
import { ModelSelector } from "@/components/layout/model-selector";
import { useWorkspaceStore } from "@/stores/workspace-store";
import { INITIAL_DOCUMENTS, SALES_SCHEMA_PREVIEW } from "@/lib/fixtures";
import { formatBytes } from "@/lib/format";
import type { DocumentRecord, ImportStage } from "@/lib/schemas";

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

export default function DataControlPage() {
  const [docs, setDocs] = useState<DocumentRecord[]>(INITIAL_DOCUMENTS);
  const [pendingDelete, setPendingDelete] = useState<DocumentRecord | null>(null);
  const deleteDialogRef = useRef<HTMLDialogElement | null>(null);
  const uploadInputRef = useRef<HTMLInputElement | null>(null);

  const sidebarCollapsed = useWorkspaceStore((s) => s.sidebarCollapsed);
  const toggleSidebar = useWorkspaceStore((s) => s.toggleSidebar);
  const setMobileSidebarOpen = useWorkspaceStore((s) => s.setMobileSidebarOpen);

  const openDeleteModal = (doc: DocumentRecord) => {
    setPendingDelete(doc);
    deleteDialogRef.current?.showModal();
  };

  const confirmDelete = () => {
    if (!pendingDelete) return;
    setDocs((prev) => prev.filter((d) => d.id !== pendingDelete.id));
    setPendingDelete(null);
    deleteDialogRef.current?.close();
  };

  const handleUpload = (files: FileList | null) => {
    if (!files || files.length === 0) return;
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
    setDocs((prev) => [...additions, ...prev]);
  };

  return (
    <div className="flex min-h-dvh w-full bg-[var(--titanium)]">
      <FocusSidebar />

      <main className="flex min-h-dvh min-w-0 flex-1 flex-col">
        <header className="flex h-[84px] shrink-0 items-center justify-between px-6 lg:pl-[36px] lg:pr-[53px]">
          <div className="flex items-center gap-3">
            <button
              type="button"
              onClick={() => setMobileSidebarOpen(true)}
              aria-label="Open navigation menu"
              className="inline-flex size-8 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:hidden"
            >
              <Menu className="size-4" />
            </button>
            {sidebarCollapsed && (
              <button
                type="button"
                onClick={toggleSidebar}
                aria-label="Expand sidebar"
                className="hidden size-8 items-center justify-center rounded-md text-[var(--graphite)] hover:bg-[var(--porcelain)] lg:inline-flex"
              >
                <PanelLeftOpen className="size-4" />
              </button>
            )}
            <ModelSelector />
          </div>
          <p className="mono-label">DATA CONTROL</p>
        </header>

        <div className="mx-auto w-full max-w-[1040px] px-6 pb-20 pt-4 lg:px-10">
          <div className="flex flex-wrap items-end justify-between gap-4 border-b border-[var(--alloy)] pb-6">
            <div>
              <p className="mono-label text-[11px] uppercase">Owner-scoped sources</p>
              <h1 className="mt-2 font-sans text-[36px] font-medium leading-tight tracking-[-0.035em] text-[var(--graphite)]">
                Documents &amp; Datasets
              </h1>
            </div>
            <div>
              <input
                ref={uploadInputRef}
                type="file"
                multiple
                accept=".pdf,.txt,.docx,.csv,.xlsx"
                className="sr-only"
                onChange={(e) => handleUpload(e.target.files)}
              />
              <button
                type="button"
                onClick={() => uploadInputRef.current?.click()}
                className="inline-flex h-[44px] items-center gap-2 rounded-[10px] bg-[var(--vermilion)] px-5 font-sans text-[15px] font-medium text-[var(--graphite)] transition-all hover:brightness-95"
              >
                <Upload className="size-4" aria-hidden="true" />
                Upload file
              </button>
            </div>
          </div>

          {/* Documents table */}
          <section className="mt-6 overflow-x-auto">
            <table className="w-full min-w-[640px] border-collapse text-left">
              <thead>
                <tr className="border-b border-[var(--alloy)]">
                  <th className="mono-label pb-3 font-normal">SOURCE</th>
                  <th className="mono-label pb-3 font-normal">KIND</th>
                  <th className="mono-label pb-3 font-normal">REV</th>
                  <th className="mono-label pb-3 font-normal">STAGE</th>
                  <th className="mono-label pb-3 font-normal">SIZE</th>
                  <th className="mono-label pb-3 text-right font-normal">ACTION</th>
                </tr>
              </thead>
              <tbody className="divide-y divide-[var(--alloy)]">
                {docs.map((doc) => (
                  <tr key={doc.id} className="transition-colors hover:bg-[var(--porcelain)]/50">
                    <td className="py-4 pr-4">
                      <p className="font-sans text-[16px] font-medium text-[var(--graphite)]">
                        {doc.displayName}
                      </p>
                      <p className="mono-label mt-0.5 text-[12px]">{doc.pagesOrRows}</p>
                    </td>
                    <td className="mono-label py-4 pr-4 uppercase">{doc.kind}</td>
                    <td className="mono-label py-4 pr-4 tabular-nums">v{doc.revision}</td>
                    <td className="py-4 pr-4">
                      <span
                        className={`inline-flex items-center rounded-md px-2 py-0.5 font-mono text-[12px] ${
                          doc.stage === "ready"
                            ? "bg-[var(--porcelain)] text-[var(--graphite)]"
                            : "bg-[var(--alloy)]/50 text-[var(--graphite)]"
                        }`}
                      >
                        {STAGE_LABEL[doc.stage]}
                      </span>
                    </td>
                    <td className="mono-label py-4 pr-4 tabular-nums">
                      {formatBytes(doc.sizeBytes)}
                    </td>
                    <td className="py-4 text-right">
                      <button
                        type="button"
                        onClick={() => openDeleteModal(doc)}
                        aria-label={`Delete ${doc.displayName}`}
                        className="inline-flex size-8 items-center justify-center rounded-md text-[var(--slate)] transition-colors hover:bg-[var(--porcelain)] hover:text-[var(--vermilion)]"
                      >
                        <Trash2 className="size-4" />
                      </button>
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </section>

          {/* Schema Preview Card — Sales.xlsx acceptance fixture */}
          <section className="mt-12 rounded-[18px] bg-[var(--porcelain)] p-6">
            <div className="flex flex-wrap items-start justify-between gap-4 border-b border-[var(--alloy)] pb-4">
              <div>
                <p className="mono-label text-[11px] uppercase">Schema preview · sealed snapshot</p>
                <h2 className="mt-1 font-sans text-[22px] font-medium tracking-[-0.02em] text-[var(--graphite)]">
                  Sales.xlsx · {SALES_SCHEMA_PREVIEW.sheetName} ({SALES_SCHEMA_PREVIEW.range})
                </h2>
              </div>
              <Link
                href="/chat/quarterly-revenue"
                className="inline-flex h-[38px] items-center rounded-[9px] bg-[var(--titanium)] px-4 text-[14px] font-medium text-[var(--graphite)] transition-colors hover:bg-[var(--alloy)]/60"
              >
                Open quarterly chart ↗
              </Link>
            </div>

            <div className="mt-4 overflow-x-auto">
              <table className="w-full border-collapse text-left text-[14px]">
                <thead>
                  <tr className="border-b border-[var(--alloy)]">
                    <th className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">ID</th>
                    <th className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">
                      Column
                    </th>
                    <th className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">Type</th>
                    <th className="mono-label pb-2.5 pr-4 text-[11px] uppercase font-normal">
                      Nulls
                    </th>
                    <th className="mono-label pb-2.5 text-[11px] uppercase font-normal">Notes</th>
                  </tr>
                </thead>
                <tbody className="divide-y divide-[var(--alloy)]/60">
                  {SALES_SCHEMA_PREVIEW.columns.map((col) => (
                    <tr key={col.id}>
                      <td className="mono-label py-3 pr-4">{col.id}</td>
                      <td className="py-3 pr-4 font-medium text-[var(--graphite)]">
                        {col.originalName}
                      </td>
                      <td className="mono-label py-3 pr-4">{col.type}</td>
                      <td className="mono-label py-3 pr-4 tabular-nums">{col.nullCount}</td>
                      <td className="py-3 text-[13px] text-[var(--slate)]">{col.notes}</td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>

            <ul className="mt-4 grid gap-2 border-t border-[var(--alloy)]/70 pt-4">
              {SALES_SCHEMA_PREVIEW.warnings.map((w) => (
                <li key={w} className="font-mono text-[12px] text-[var(--slate)]">
                  · {w}
                </li>
              ))}
            </ul>
          </section>
        </div>
      </main>

      {/* Native <dialog> delete confirmation (Modern Web Guidance) */}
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
            onClick={confirmDelete}
            className="h-[40px] rounded-[10px] bg-[var(--graphite)] px-4 text-[14px] font-medium text-[var(--porcelain)]"
          >
            Delete source
          </button>
        </form>
      </dialog>
    </div>
  );
}
