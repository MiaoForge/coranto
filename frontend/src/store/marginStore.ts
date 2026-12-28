import { create } from "zustand";
import {
  marginScopeKey,
  type AiSuggestionFixture,
  type MarginCommentDraft,
  type MarginSeverity,
} from "../utils/marginLayout";

const STORAGE_KEY = "coranto.marginState.v1";

interface PersistedMarginState {
  draftsByScope: Record<string, MarginCommentDraft[]>;
  adoptedSuggestionIdsByScope: Record<string, string[]>;
  dismissedSuggestionIdsByScope: Record<string, string[]>;
  /** Local tombstones for drafts explicitly deleted/returned in DiffTab so
   * ReplyTab removes them without wiping SQLite drafts in another browser
   * that simply has empty localStorage. */
  deletedDraftIdsByScope: Record<string, string[]>;
}

const EMPTY_STATE: PersistedMarginState = {
  draftsByScope: {},
  adoptedSuggestionIdsByScope: {},
  dismissedSuggestionIdsByScope: {},
  deletedDraftIdsByScope: {},
};

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function decodeSeverity(value: unknown): MarginSeverity | undefined {
  if (value === "high" || value === "note") {
    return value;
  }
  return undefined;
}

function decodeDraft(value: unknown): MarginCommentDraft | null {
  if (!isRecord(value)) {
    return null;
  }
  const id = typeof value.id === "string" ? value.id : null;
  const itemId = typeof value.itemId === "string" ? value.itemId : null;
  const revision = typeof value.revision === "string" ? value.revision : null;
  const filePath = typeof value.filePath === "string" ? value.filePath : null;
  const side =
    value.side === "old" || value.side === "new" ? value.side : null;
  const startLine =
    typeof value.startLine === "number" && Number.isFinite(value.startLine)
      ? value.startLine
      : null;
  const endLine =
    typeof value.endLine === "number" && Number.isFinite(value.endLine)
      ? value.endLine
      : null;
  const body = typeof value.body === "string" ? value.body : null;
  const origin =
    value.origin === "manual" || value.origin === "ai" ? value.origin : null;
  const updatedAt =
    typeof value.updatedAt === "number" && Number.isFinite(value.updatedAt)
      ? value.updatedAt
      : null;

  if (
    id === null ||
    itemId === null ||
    revision === null ||
    filePath === null ||
    side === null ||
    startLine === null ||
    endLine === null ||
    body === null ||
    origin === null ||
    updatedAt === null
  ) {
    return null;
  }

  return {
    id,
    itemId,
    revision,
    filePath,
    side,
    startLine,
    endLine,
    patchIndex:
      typeof value.patchIndex === "number" ? value.patchIndex : undefined,
    messageId:
      typeof value.messageId === "string" ? value.messageId : undefined,
    body,
    origin,
    sourceSuggestionId:
      typeof value.sourceSuggestionId === "string"
        ? value.sourceSuggestionId
        : undefined,
    sourceLabel:
      typeof value.sourceLabel === "string" ? value.sourceLabel : undefined,
    sourceTitle:
      typeof value.sourceTitle === "string" ? value.sourceTitle : undefined,
    sourceEvidence:
      typeof value.sourceEvidence === "string"
        ? value.sourceEvidence
        : undefined,
    severity: decodeSeverity(value.severity),
    updatedAt,
  };
}

function decodeStringArrayMap(value: unknown): Record<string, string[]> {
  if (!isRecord(value)) {
    return {};
  }
  const out: Record<string, string[]> = {};
  for (const [k, v] of Object.entries(value)) {
    if (Array.isArray(v)) {
      out[k] = v.filter((item): item is string => typeof item === "string");
    }
  }
  return out;
}

function loadPersistedMarginState(): PersistedMarginState {
  if (typeof window === "undefined") {
    return EMPTY_STATE;
  }
  try {
    const raw = window.localStorage.getItem(STORAGE_KEY);
    if (!raw) {
      return EMPTY_STATE;
    }
    const parsed: unknown = JSON.parse(raw);
    if (!isRecord(parsed)) {
      return EMPTY_STATE;
    }
    const draftsByScope: Record<string, MarginCommentDraft[]> = {};
    if (isRecord(parsed.draftsByScope)) {
      for (const [scope, list] of Object.entries(parsed.draftsByScope)) {
        if (!Array.isArray(list)) {
          continue;
        }
        const decoded: MarginCommentDraft[] = [];
        for (const entry of list) {
          const d = decodeDraft(entry);
          if (d) {
            decoded.push(d);
          }
        }
        if (decoded.length > 0) {
          draftsByScope[scope] = decoded;
        }
      }
    }
    return {
      draftsByScope,
      adoptedSuggestionIdsByScope: decodeStringArrayMap(
        parsed.adoptedSuggestionIdsByScope,
      ),
      dismissedSuggestionIdsByScope: decodeStringArrayMap(
        parsed.dismissedSuggestionIdsByScope,
      ),
      deletedDraftIdsByScope: decodeStringArrayMap(
        parsed.deletedDraftIdsByScope,
      ),
    };
  } catch {
    return EMPTY_STATE;
  }
}

function persistMarginState(state: PersistedMarginState): void {
  if (typeof window === "undefined") {
    return;
  }
  try {
    window.localStorage.setItem(STORAGE_KEY, JSON.stringify(state));
  } catch {
    // Ignore storage quota or private-mode errors gracefully.
  }
}

let nextDraftCounter = 1;

export function generateDraftId(prefix: "manual" | "ai"): string {
  const id = `${prefix}-${Date.now()}-${nextDraftCounter}`;
  nextDraftCounter += 1;
  return id;
}

export interface MarginStoreState extends PersistedMarginState {
  // Ephemeral unsaved edit buffers lifted out of virtualized draft rows so
  // scrolling off-screen never discards in-progress text.
  editingDraftsByScope: Record<string, Record<string, string>>;
  saveDraft: (draft: MarginCommentDraft) => void;
  deleteDraft: (scopeKey: string, draftId: string) => void;
  adoptSuggestion: (suggestion: AiSuggestionFixture) => MarginCommentDraft;
  returnDraftToMargin: (scopeKey: string, draftId: string) => void;
  dismissSuggestion: (scopeKey: string, suggestionId: string) => void;
  startEditingDraft: (scopeKey: string, draftId: string, initialBody: string) => void;
  updateEditingDraft: (scopeKey: string, draftId: string, body: string) => void;
  cancelEditingDraft: (scopeKey: string, draftId: string) => void;
  hydrateFromStorage: () => void;
  resetAll: () => void;
}

const initial = loadPersistedMarginState();

export const useMarginStore = create<MarginStoreState>((set, get) => ({
  ...initial,
  editingDraftsByScope: {},

  saveDraft: (draft) => {
    const scope = marginScopeKey(draft.itemId, draft.revision);
    set((state) => {
      const existing = state.draftsByScope[scope] ?? [];
      const idx = existing.findIndex((d) => d.id === draft.id);
      const updated =
        idx >= 0
          ? existing.map((d, i) => (i === idx ? draft : d))
          : [...existing, draft];
      const nextEditing = { ...state.editingDraftsByScope };
      const scopeEdits = nextEditing[scope];
      if (scopeEdits && draft.id in scopeEdits) {
        const copy = { ...scopeEdits };
        delete copy[draft.id];
        if (Object.keys(copy).length > 0) {
          nextEditing[scope] = copy;
        } else {
          delete nextEditing[scope];
        }
      }
      const nextDeleted = { ...state.deletedDraftIdsByScope };
      const scopeDeleted = nextDeleted[scope];
      if (scopeDeleted && scopeDeleted.includes(draft.id)) {
        const filtered = scopeDeleted.filter((id) => id !== draft.id);
        if (filtered.length > 0) {
          nextDeleted[scope] = filtered;
        } else {
          delete nextDeleted[scope];
        }
      }
      const next: PersistedMarginState = {
        draftsByScope: { ...state.draftsByScope, [scope]: updated },
        adoptedSuggestionIdsByScope: state.adoptedSuggestionIdsByScope,
        dismissedSuggestionIdsByScope: state.dismissedSuggestionIdsByScope,
        deletedDraftIdsByScope: nextDeleted,
      };
      persistMarginState(next);
      return { ...next, editingDraftsByScope: nextEditing };
    });
  },

  deleteDraft: (scopeKey, draftId) => {
    set((state) => {
      const existing = state.draftsByScope[scopeKey] ?? [];
      const target = existing.find((d) => d.id === draftId);
      const remaining = existing.filter((d) => d.id !== draftId);
      const nextDrafts = { ...state.draftsByScope };
      if (remaining.length > 0) {
        nextDrafts[scopeKey] = remaining;
      } else {
        delete nextDrafts[scopeKey];
      }

      const nextAdopted = { ...state.adoptedSuggestionIdsByScope };
      if (target?.sourceSuggestionId) {
        const filtered = (nextAdopted[scopeKey] ?? []).filter(
          (id) => id !== target.sourceSuggestionId,
        );
        if (filtered.length > 0) {
          nextAdopted[scopeKey] = filtered;
        } else {
          delete nextAdopted[scopeKey];
        }
      }

      const nextEditing = { ...state.editingDraftsByScope };
      const scopeEdits = nextEditing[scopeKey];
      if (scopeEdits && draftId in scopeEdits) {
        const copy = { ...scopeEdits };
        delete copy[draftId];
        if (Object.keys(copy).length > 0) {
          nextEditing[scopeKey] = copy;
        } else {
          delete nextEditing[scopeKey];
        }
      }

      const currentDeleted = state.deletedDraftIdsByScope[scopeKey] ?? [];
      const nextDeleted: PersistedMarginState["deletedDraftIdsByScope"] =
        currentDeleted.includes(draftId)
          ? state.deletedDraftIdsByScope
          : {
              ...state.deletedDraftIdsByScope,
              [scopeKey]: [...currentDeleted, draftId],
            };

      const next: PersistedMarginState = {
        draftsByScope: nextDrafts,
        adoptedSuggestionIdsByScope: nextAdopted,
        dismissedSuggestionIdsByScope: state.dismissedSuggestionIdsByScope,
        deletedDraftIdsByScope: nextDeleted,
      };
      persistMarginState(next);
      return { ...next, editingDraftsByScope: nextEditing };
    });
  },

  adoptSuggestion: (suggestion) => {
    const scope = marginScopeKey(suggestion.itemId, suggestion.revision);
    const existing = get().draftsByScope[scope] ?? [];
    const already = existing.find(
      (d) => d.sourceSuggestionId === suggestion.id,
    );
    if (already) {
      return already;
    }

    const draft: MarginCommentDraft = {
      id: generateDraftId("ai"),
      itemId: suggestion.itemId,
      revision: suggestion.revision,
      filePath: suggestion.filePath,
      side: suggestion.side,
      startLine: suggestion.startLine,
      endLine: suggestion.endLine,
      patchIndex: suggestion.patchIndex,
      messageId: suggestion.messageId,
      body: `${suggestion.title}\n${suggestion.detail}`,
      origin: "ai",
      sourceSuggestionId: suggestion.id,
      sourceLabel: suggestion.sourceLabel,
      sourceTitle: suggestion.title,
      sourceEvidence: suggestion.evidence,
      severity: suggestion.severity,
      updatedAt: Math.floor(Date.now() / 1000),
    };

    set((state) => {
      const currentDrafts = state.draftsByScope[scope] ?? [];
      const currentAdopted = state.adoptedSuggestionIdsByScope[scope] ?? [];
      const nextAdoptedList = currentAdopted.includes(suggestion.id)
        ? currentAdopted
        : [...currentAdopted, suggestion.id];
      const nextDeleted = { ...state.deletedDraftIdsByScope };
      const scopeDeleted = nextDeleted[scope];
      if (scopeDeleted && scopeDeleted.includes(draft.id)) {
        const filtered = scopeDeleted.filter((id) => id !== draft.id);
        if (filtered.length > 0) {
          nextDeleted[scope] = filtered;
        } else {
          delete nextDeleted[scope];
        }
      }
      const next: PersistedMarginState = {
        draftsByScope: {
          ...state.draftsByScope,
          [scope]: [...currentDrafts, draft],
        },
        adoptedSuggestionIdsByScope: {
          ...state.adoptedSuggestionIdsByScope,
          [scope]: nextAdoptedList,
        },
        dismissedSuggestionIdsByScope: state.dismissedSuggestionIdsByScope,
        deletedDraftIdsByScope: nextDeleted,
      };
      persistMarginState(next);
      return next;
    });

    return draft;
  },

  returnDraftToMargin: (scopeKey, draftId) => {
    // Reusing `deleteDraft` removes the inline draft and clears its
    // `sourceSuggestionId` from `adoptedSuggestionIdsByScope`, restoring the
    // original AI suggestion card losslessly to its right-margin position.
    get().deleteDraft(scopeKey, draftId);
  },

  dismissSuggestion: (scopeKey, suggestionId) => {
    set((state) => {
      const current = state.dismissedSuggestionIdsByScope[scopeKey] ?? [];
      if (current.includes(suggestionId)) {
        return state;
      }
      const next: PersistedMarginState = {
        draftsByScope: state.draftsByScope,
        adoptedSuggestionIdsByScope: state.adoptedSuggestionIdsByScope,
        dismissedSuggestionIdsByScope: {
          ...state.dismissedSuggestionIdsByScope,
          [scopeKey]: [...current, suggestionId],
        },
        deletedDraftIdsByScope: state.deletedDraftIdsByScope,
      };
      persistMarginState(next);
      return next;
    });
  },

  startEditingDraft: (scopeKey, draftId, initialBody) => {
    set((state) => ({
      editingDraftsByScope: {
        ...state.editingDraftsByScope,
        [scopeKey]: {
          ...(state.editingDraftsByScope[scopeKey] ?? {}),
          [draftId]: initialBody,
        },
      },
    }));
  },

  updateEditingDraft: (scopeKey, draftId, body) => {
    set((state) => ({
      editingDraftsByScope: {
        ...state.editingDraftsByScope,
        [scopeKey]: {
          ...(state.editingDraftsByScope[scopeKey] ?? {}),
          [draftId]: body,
        },
      },
    }));
  },

  cancelEditingDraft: (scopeKey, draftId) => {
    set((state) => {
      const scopeEdits = state.editingDraftsByScope[scopeKey];
      if (!scopeEdits || !(draftId in scopeEdits)) {
        return state;
      }
      const copy = { ...scopeEdits };
      delete copy[draftId];
      const nextEditing = { ...state.editingDraftsByScope };
      if (Object.keys(copy).length > 0) {
        nextEditing[scopeKey] = copy;
      } else {
        delete nextEditing[scopeKey];
      }
      return { editingDraftsByScope: nextEditing };
    });
  },

  hydrateFromStorage: () => {
    set({ ...loadPersistedMarginState(), editingDraftsByScope: {} });
  },

  resetAll: () => {
    persistMarginState(EMPTY_STATE);
    set({ ...EMPTY_STATE, editingDraftsByScope: {} });
  },
}));
