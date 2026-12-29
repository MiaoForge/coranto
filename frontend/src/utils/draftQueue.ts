import type { SaveReplyDraftRequest } from "../generated";
import type { MarginCommentDraft } from "./marginLayout";

/**
 * Module-level per-item serialized write queue and ephemeral coordination state
 * for reply drafts.
 *
 * - Immediately bumps a monotonic `generation` on every user edit (not only
 *   when the 350ms debounce fires) so an older in-flight PUT resolving during
 *   a debounce window NEVER clears `dirty` or drops pending keystrokes.
 * - Retains `latestSnapshot`, `deleteInFlight`, `latestCleared`, and
 *   `lastDeleteError` so a quick remount waits for in-flight operations and
 *   NEVER treats a failed `DELETE` as cleared or overwrites freshly edited text
 *   with a stale GET response.
 * - Tracks consumed `replyTarget` tokens and suppressed margin draft
 *   fingerprints across tab switches / remounts.
 */

interface ItemQueueState {
  tail: Promise<void>;
  generation: number;
  inFlightCount: number;
  idleWaiterCount: number;
  pendingTimer: number | null;
  pendingRun: (() => void) | null;
  latestSnapshot: SaveReplyDraftRequest | null;
  deleteInFlight: boolean;
  latestCleared: boolean;
  lastDeleteError: string | null;
  /** Tracks whether a snapshot has not yet been confirmed by the server. */
  hasUncommittedEdit: boolean;
}

const stateByItem = new Map<string, ItemQueueState>();
const consumedReplyTargetKeysByItem = new Map<string, Set<string>>();
const suppressedMarginFingerprintsByItem = new Map<string, Map<string, string>>();

function getOrCreate(itemId: string): ItemQueueState {
  let state = stateByItem.get(itemId);
  if (!state) {
    state = {
      tail: Promise.resolve(),
      generation: 0,
      inFlightCount: 0,
      idleWaiterCount: 0,
      pendingTimer: null,
      pendingRun: null,
      latestSnapshot: null,
      deleteInFlight: false,
      latestCleared: false,
      lastDeleteError: null,
      hasUncommittedEdit: false,
    };
    stateByItem.set(itemId, state);
  }
  return state;
}

export function marginDraftFingerprint(draft: MarginCommentDraft): string {
  return `${draft.updatedAt}:${draft.side}:${draft.startLine}:${draft.endLine}:${draft.body}`;
}

export function suppressMarginDrafts(
  itemId: string,
  drafts: ReadonlyArray<MarginCommentDraft>,
): void {
  const map = new Map<string, string>();
  for (const d of drafts) {
    map.set(d.id, marginDraftFingerprint(d));
  }
  if (map.size > 0) {
    suppressedMarginFingerprintsByItem.set(itemId, map);
  } else {
    suppressedMarginFingerprintsByItem.delete(itemId);
  }
}

export function getSuppressedMarginFingerprints(
  itemId: string,
): ReadonlyMap<string, string> | undefined {
  return suppressedMarginFingerprintsByItem.get(itemId);
}

export function hasConsumedReplyTarget(itemId: string, key: string): boolean {
  return consumedReplyTargetKeysByItem.get(itemId)?.has(key) ?? false;
}

export function markReplyTargetConsumed(itemId: string, key: string): void {
  let set = consumedReplyTargetKeysByItem.get(itemId);
  if (!set) {
    set = new Set();
    consumedReplyTargetKeysByItem.set(itemId, set);
  }
  set.add(key);
}

/**
 * Synchronously advances generation on a user edit and records the latest
 * snapshot before debounce timers fire.
 */
export function recordDraftEdit(
  itemId: string,
  snapshot: SaveReplyDraftRequest,
): number {
  const st = getOrCreate(itemId);
  st.generation += 1;
  st.latestSnapshot = snapshot;
  st.deleteInFlight = false;
  st.latestCleared = false;
  st.lastDeleteError = null;
  st.hasUncommittedEdit = true;
  return st.generation;
}

/**
 * Marks a DELETE request as in-flight and explicitly records the current
 * editor snapshot so a DELETE failure rolls back to the actual pre-delete
 * content (never an obsolete historical snapshot from an earlier session).
 */
export function beginDraftDelete(
  itemId: string,
  currentSnapshot?: SaveReplyDraftRequest,
): number {
  const st = getOrCreate(itemId);
  st.generation += 1;
  st.deleteInFlight = true;
  st.lastDeleteError = null;
  if (currentSnapshot !== undefined) {
    st.latestSnapshot = currentSnapshot;
  }
  return st.generation;
}

/**
 * Drops any obsolete historical `latestSnapshot` when a fresh server GET
 * supersedes an already-saved previous session snapshot.
 */
export function clearQueueSnapshot(itemId: string): void {
  const st = stateByItem.get(itemId);
  if (!st || st.hasUncommittedEdit || st.inFlightCount > 0) {
    return;
  }
  st.latestSnapshot = null;
}

/**
 * Updates the queued hydration snapshot after a serialized out-of-band save
 * (such as a Changes margin mutation saved inside `enqueueDraftOperation`)
 * without overwriting any newer uncommitted editor edits, pending debounced
 * saves, or in-flight deletes.
 */
export function reconcileSavedDraftSnapshot(
  itemId: string,
  snapshot: SaveReplyDraftRequest,
): void {
  const st = stateByItem.get(itemId);
  if (
    !st ||
    st.hasUncommittedEdit ||
    st.deleteInFlight ||
    st.pendingTimer !== null
  ) {
    return;
  }
  st.latestCleared = false;
  st.lastDeleteError = null;
  if (
    st.latestSnapshot !== null ||
    st.idleWaiterCount > 0 ||
    st.inFlightCount > 0
  ) {
    st.latestSnapshot = snapshot;
  }
}

/**
 * Confirms a DELETE request succeeded on the server for `gen`.
 */
export function confirmDraftDeleted(itemId: string, gen: number): boolean {
  const st = stateByItem.get(itemId);
  if (!st || st.generation !== gen) {
    return false;
  }
  st.deleteInFlight = false;
  st.latestCleared = true;
  st.latestSnapshot = null;
  st.hasUncommittedEdit = false;
  st.lastDeleteError = null;
  return true;
}

/**
 * Rolls back an in-flight DELETE failure so mounted and remounted editors
 * retain the server's existing draft and display the failure error.
 */
export function rollbackDraftDelete(
  itemId: string,
  gen: number,
  errorMessage: string,
): boolean {
  const st = stateByItem.get(itemId);
  if (!st || st.generation !== gen) {
    return false;
  }
  st.deleteInFlight = false;
  st.latestCleared = false;
  st.lastDeleteError = errorMessage;
  return true;
}

export function markDraftSaved(itemId: string, gen: number): boolean {
  const st = stateByItem.get(itemId);
  if (!st || st.generation !== gen) {
    return false;
  }
  st.hasUncommittedEdit = false;
  st.latestCleared = false;
  st.deleteInFlight = false;
  st.lastDeleteError = null;
  if (st.inFlightCount === 0 && st.idleWaiterCount === 0) {
    st.latestSnapshot = null;
  }
  return true;
}

export function isLatestDraftGeneration(itemId: string, gen: number): boolean {
  const st = stateByItem.get(itemId);
  return (st?.generation ?? 0) === gen;
}

export interface QueuedDraftStateView {
  hasPending: boolean;
  inFlightCount: number;
  hasUncommittedEdit: boolean;
  latestSnapshot: SaveReplyDraftRequest | null;
  deleteInFlight: boolean;
  latestCleared: boolean;
  lastDeleteError: string | null;
}

export function getQueuedDraftState(itemId: string): QueuedDraftStateView {
  const st = stateByItem.get(itemId);
  if (!st) {
    return {
      hasPending: false,
      inFlightCount: 0,
      hasUncommittedEdit: false,
      latestSnapshot: null,
      deleteInFlight: false,
      latestCleared: false,
      lastDeleteError: null,
    };
  }
  return {
    hasPending: st.pendingTimer !== null,
    inFlightCount: st.inFlightCount,
    hasUncommittedEdit: st.hasUncommittedEdit,
    latestSnapshot: st.latestSnapshot,
    deleteInFlight: st.deleteInFlight,
    latestCleared: st.latestCleared,
    lastDeleteError: st.lastDeleteError,
  };
}

export function enqueueDraftOperation<T>(
  itemId: string,
  op: () => Promise<T>,
): Promise<T> {
  const st = getOrCreate(itemId);
  st.inFlightCount += 1;
  const next = st.tail.catch(() => undefined).then(op);
  const tail = next.then(
    () => undefined,
    () => undefined,
  );
  st.tail = tail;
  void tail.finally(() => {
    st.inFlightCount = Math.max(0, st.inFlightCount - 1);
    if (
      st.inFlightCount === 0 &&
      st.idleWaiterCount === 0 &&
      !st.hasUncommittedEdit &&
      !st.deleteInFlight
    ) {
      // Only clear once no remount waiter is reading the just-finished
      // snapshot; a fresh server GET also calls `clearQueueSnapshot`.
      st.latestSnapshot = null;
    }
  });
  return next;
}

export async function waitForDraftQueueIdle(itemId: string): Promise<void> {
  const st = stateByItem.get(itemId);
  if (!st) {
    return;
  }
  st.idleWaiterCount += 1;
  try {
    let seen = st.tail;
    while (true) {
      await seen;
      const latest = stateByItem.get(itemId);
      if (!latest || latest.tail === seen || latest.inFlightCount === 0) {
        return;
      }
      seen = latest.tail;
    }
  } finally {
    const latest = stateByItem.get(itemId);
    if (latest) {
      latest.idleWaiterCount = Math.max(0, latest.idleWaiterCount - 1);
    }
  }
}

export function scheduleDraftSave(
  itemId: string,
  delayMs: number,
  run: () => void,
): void {
  const st = getOrCreate(itemId);
  if (st.pendingTimer !== null) {
    window.clearTimeout(st.pendingTimer);
  }
  st.pendingRun = run;
  st.pendingTimer = window.setTimeout(() => {
    st.pendingTimer = null;
    const cb = st.pendingRun;
    st.pendingRun = null;
    if (cb) {
      cb();
    }
  }, delayMs);
}

export function cancelPendingDraftSave(itemId: string): void {
  const st = stateByItem.get(itemId);
  if (!st) {
    return;
  }
  if (st.pendingTimer !== null) {
    window.clearTimeout(st.pendingTimer);
    st.pendingTimer = null;
  }
  st.pendingRun = null;
}

export function flushPendingDraftSave(itemId: string): void {
  const st = stateByItem.get(itemId);
  if (!st || st.pendingTimer === null) {
    return;
  }
  window.clearTimeout(st.pendingTimer);
  st.pendingTimer = null;
  const cb = st.pendingRun;
  st.pendingRun = null;
  if (cb) {
    cb();
  }
}

export function resetDraftQueueForTests(): void {
  for (const st of stateByItem.values()) {
    if (st.pendingTimer !== null) {
      window.clearTimeout(st.pendingTimer);
    }
  }
  stateByItem.clear();
  consumedReplyTargetKeysByItem.clear();
  suppressedMarginFingerprintsByItem.clear();
}
