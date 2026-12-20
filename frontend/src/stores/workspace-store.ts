"use client";

import { create } from "zustand";
import type {
  CitationRef,
  ConversationSummary,
  ModelAlias,
  ProcessingPhase,
  ZeoMode,
} from "@/lib/schemas";

export type ComposerVisualState = "idle" | "attached" | "processing";

interface AttachedFileItem {
  id: string;
  name: string;
  revision?: number;
  /** Optional browser File reference held in memory for live upload to POST /api/v1/documents. */
  file?: File;
}

interface WorkspaceState {
  sidebarCollapsed: boolean;
  mobileSidebarOpen: boolean;
  mode: ZeoMode;
  model: ModelAlias;
  draft: string;
  attachments: AttachedFileItem[];
  composerState: ComposerVisualState;
  processingPhase: ProcessingPhase;
  searchOpen: boolean;
  settingsOpen: boolean;
  activeCitation: CitationRef | null;
  conversations: ConversationSummary[];
  reducedMotionOverride: boolean;
  allowFallback: boolean;
  /** Shared UI-only manual sheet selection per active workbook document ID. */
  selectedSheetIdsByDoc: Record<string, string[]>;

  setSidebarCollapsed: (collapsed: boolean) => void;
  toggleSidebar: () => void;
  setMobileSidebarOpen: (open: boolean) => void;
  setMode: (mode: ZeoMode) => void;
  setModel: (model: ModelAlias) => void;
  setDraft: (draft: string) => void;
  addAttachment: (file: AttachedFileItem) => void;
  removeAttachment: (id: string) => void;
  clearAttachments: () => void;
  setComposerState: (state: ComposerVisualState) => void;
  setProcessingPhase: (phase: ProcessingPhase) => void;
  setSearchOpen: (open: boolean) => void;
  setSettingsOpen: (open: boolean) => void;
  setActiveCitation: (citation: CitationRef | null) => void;
  addConversation: (conv: ConversationSummary) => void;
  setReducedMotionOverride: (value: boolean) => void;
  setAllowFallback: (value: boolean) => void;
  toggleSheetSelection: (documentId: string, sheetId: string) => void;
  setSelectedSheetIds: (documentId: string, sheetIds: string[]) => void;
  clearSheetSelections: (documentId: string) => void;
  resetLocalDraft: () => void;
}

export const useWorkspaceStore = create<WorkspaceState>((set) => ({
  sidebarCollapsed: false,
  mobileSidebarOpen: false,
  mode: "auto",
  model: "auto",
  draft: "",
  attachments: [],
  composerState: "idle",
  processingPhase: "perception",
  searchOpen: false,
  settingsOpen: false,
  activeCitation: null,
  conversations: [],
  reducedMotionOverride: false,
  allowFallback: false,
  selectedSheetIdsByDoc: {},

  setSidebarCollapsed: (collapsed) => set({ sidebarCollapsed: collapsed }),
  toggleSidebar: () => set((s) => ({ sidebarCollapsed: !s.sidebarCollapsed })),
  setMobileSidebarOpen: (open) => set({ mobileSidebarOpen: open }),
  setMode: (mode) => set({ mode }),
  setModel: (model) => set({ model }),
  setDraft: (draft) =>
    set((s) => ({
      draft,
      composerState:
        s.composerState === "processing"
          ? "processing"
          : draft.trim().length > 0 || s.attachments.length > 0
            ? "attached"
            : "idle",
    })),
  addAttachment: (file) =>
    set((s) => {
      if (s.attachments.some((a) => a.name === file.name)) return s;
      const next = [...s.attachments, file];
      return {
        attachments: next,
        composerState: s.composerState === "processing" ? "processing" : "attached",
      };
    }),
  removeAttachment: (id) =>
    set((s) => {
      const next = s.attachments.filter((a) => a.id !== id);
      return {
        attachments: next,
        composerState:
          s.composerState === "processing"
            ? "processing"
            : next.length > 0 || s.draft.trim().length > 0
              ? "attached"
              : "idle",
      };
    }),
  clearAttachments: () =>
    set((s) => ({
      attachments: [],
      composerState:
        s.composerState === "processing"
          ? "processing"
          : s.draft.trim().length > 0
            ? "attached"
            : "idle",
    })),
  setComposerState: (composerState) => set({ composerState }),
  setProcessingPhase: (processingPhase) => set({ processingPhase }),
  setSearchOpen: (searchOpen) => set({ searchOpen }),
  setSettingsOpen: (settingsOpen) => set({ settingsOpen }),
  setActiveCitation: (activeCitation) => set({ activeCitation }),
  addConversation: (conv) =>
    set((s) => ({
      conversations: [conv, ...s.conversations.filter((c) => c.id !== conv.id)],
    })),
  setReducedMotionOverride: (reducedMotionOverride) => set({ reducedMotionOverride }),
  setAllowFallback: (allowFallback) => set({ allowFallback }),
  toggleSheetSelection: (documentId, sheetId) =>
    set((s) => {
      const current = s.selectedSheetIdsByDoc[documentId] ?? [];
      const exists = current.includes(sheetId);
      const next = exists
        ? current.filter((id) => id !== sheetId)
        : [...current, sheetId];
      return {
        selectedSheetIdsByDoc: {
          ...s.selectedSheetIdsByDoc,
          [documentId]: next,
        },
      };
    }),
  setSelectedSheetIds: (documentId, sheetIds) =>
    set((s) => ({
      selectedSheetIdsByDoc: {
        ...s.selectedSheetIdsByDoc,
        [documentId]: Array.from(new Set(sheetIds)),
      },
    })),
  clearSheetSelections: (documentId) =>
    set((s) => {
      const copy = { ...s.selectedSheetIdsByDoc };
      delete copy[documentId];
      return { selectedSheetIdsByDoc: copy };
    }),
  resetLocalDraft: () =>
    set({
      draft: "",
      attachments: [],
      composerState: "idle",
      mode: "auto",
      model: "auto",
      allowFallback: false,
      reducedMotionOverride: false,
    }),
}));
