import { create } from "zustand";

export interface NavEntry {
  path: string;
  line?: number;
  column?: number;
}

export interface NavigationHistory {
  entries: NavEntry[];
  index: number;
}

export const EMPTY_HISTORY: NavigationHistory = { entries: [], index: -1 };
const MAX_HISTORY_ENTRIES = 100;

function sameEntry(a: NavEntry, b: NavEntry): boolean {
  return (
    a.path === b.path &&
    (a.line ?? 0) === (b.line ?? 0) &&
    (a.column ?? 0) === (b.column ?? 0)
  );
}

function patchCurrentCursor(
  entries: NavEntry[],
  index: number,
  cursor: NavEntry | null,
): NavEntry[] {
  if (!cursor || index < 0 || index >= entries.length) {
    return entries;
  }
  const current = entries[index]!;
  if (current.path !== cursor.path) {
    return entries;
  }
  if (current.line === cursor.line && current.column === cursor.column) {
    return entries;
  }
  const next = entries.slice();
  next[index] = {
    path: current.path,
    line: cursor.line,
    column: cursor.column,
  };
  return next;
}

/**
 * Records a navigation jump in the VS Code style per-checkout history stack.
 * Updates the previous entry with the last cursor position before pushing,
 * truncates any forward entries, deduplicates identical consecutive locations,
 * and caps the stack at `MAX_HISTORY_ENTRIES`.
 */
export function pushHistory(
  history: NavigationHistory,
  target: NavEntry,
  currentCursor: NavEntry | null = null,
): NavigationHistory {
  const normalized: NavEntry = {
    path: target.path,
    ...(target.line ? { line: target.line } : {}),
    ...(target.column ? { column: target.column } : {}),
  };

  const base = patchCurrentCursor(history.entries, history.index, currentCursor);
  const current = history.index >= 0 ? base[history.index] : undefined;
  if (current && sameEntry(current, normalized)) {
    return base === history.entries
      ? history
      : { entries: base, index: history.index };
  }

  let next = base.slice(0, history.index + 1);
  next.push(normalized);
  if (next.length > MAX_HISTORY_ENTRIES) {
    next = next.slice(next.length - MAX_HISTORY_ENTRIES);
  }
  return { entries: next, index: next.length - 1 };
}

/**
 * Steps backward (`delta = -1`) or forward (`delta = 1`) in the history stack.
 * Saves the current cursor position on the active entry before moving so
 * stepping back in the opposite direction returns to the exact line/column.
 */
export function stepHistory(
  history: NavigationHistory,
  delta: -1 | 1,
  currentCursor: NavEntry | null = null,
): { history: NavigationHistory; target: NavEntry } | null {
  const nextIndex = history.index + delta;
  if (nextIndex < 0 || nextIndex >= history.entries.length) {
    return null;
  }
  const entries = patchCurrentCursor(
    history.entries,
    history.index,
    currentCursor,
  );
  const target = entries[nextIndex]!;
  return {
    history: { entries, index: nextIndex },
    target,
  };
}

export const useWorkbenchHistory = create<{
  byRoot: Record<string, NavigationHistory>;
  push: (root: string, target: NavEntry, currentCursor?: NavEntry | null) => void;
  step: (
    root: string,
    delta: -1 | 1,
    currentCursor?: NavEntry | null,
  ) => NavEntry | null;
  seed: (root: string, target: NavEntry) => void;
}>((set, get) => ({
  byRoot: {},
  push: (root, target, currentCursor = null) =>
    set((state) => {
      const current = state.byRoot[root] ?? EMPTY_HISTORY;
      const next = pushHistory(current, target, currentCursor);
      if (next === current) return state;
      return { byRoot: { ...state.byRoot, [root]: next } };
    }),
  step: (root, delta, currentCursor = null) => {
    const current = get().byRoot[root] ?? EMPTY_HISTORY;
    const stepped = stepHistory(current, delta, currentCursor);
    if (!stepped) return null;
    set((state) => ({
      byRoot: { ...state.byRoot, [root]: stepped.history },
    }));
    return stepped.target;
  },
  seed: (root, target) =>
    set((state) => {
      const current = state.byRoot[root];
      if (current && current.entries.length > 0) return state;
      return {
        byRoot: {
          ...state.byRoot,
          [root]: pushHistory(EMPTY_HISTORY, target, null),
        },
      };
    }),
}));
