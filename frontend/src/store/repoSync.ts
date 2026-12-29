import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";
import type { SyncRunResultDto } from "../generated";
import { apiClient } from "../api/client";

type Outcome = Pick<SyncRunResultDto, "repo_id" | "status" | "items_touched" | "synced_at">;

interface SyncHistory {
  recent: Record<string, Outcome>;
  pending: Record<string, boolean>;
  record: (result: Outcome) => void;
  forget: (id: string) => void;
}

// Only remember results observed in this browser. Never persist errors, paths or in-flight requests.
export const useRepoSync = create<SyncHistory>()(persist((set) => ({
  recent: {},
  pending: {},
  record: ({ repo_id, status, items_touched, synced_at }) => set(({ recent }) => ({
    recent: { ...recent, [repo_id]: { repo_id, status, items_touched, synced_at } },
  })),
  forget: (id) => set((state) => {
    const recent = { ...state.recent };
    delete recent[id];
    return { recent };
  }),
}), {
  name: "coranto-repo-sync-v1",
  storage: createJSONStorage(() => ({
    getItem(key) {
      try { return window.localStorage.getItem(key); } catch { return null; }
    },
    setItem(key, value) {
      try { window.localStorage.setItem(key, value); } catch { /* Keep the in-memory result. */ }
    },
    removeItem(key) {
      try { window.localStorage.removeItem(key); } catch { /* Storage may be disabled. */ }
    },
  })),
  partialize: ({ recent }) => ({ recent }),
}));

export async function syncRepository(id: string) {
  const markPending = (value: boolean) => useRepoSync.setState(({ pending }) => ({
    pending: { ...pending, [id]: value },
  }));
  markPending(true);
  try {
    const result = await apiClient.syncRepo(id);
    useRepoSync.getState().record(result);
    return result;
  } catch (error) {
    useRepoSync.getState().record({
      repo_id: id, status: "failed", items_touched: 0, synced_at: Math.floor(Date.now() / 1000),
    });
    throw error;
  } finally {
    markPending(false);
  }
}
