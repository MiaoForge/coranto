import { create } from "zustand";
import { createJSONStorage, persist } from "zustand/middleware";

const checkouts: Record<string, string> = {};
export const useWorkbenchLayout = create(
  persist(
    () => ({
      left: 310,
      right: 448,
      hidden: false,
      split: false,
      repoId: "",
      checkouts,
    }),
    {
      name: "coranto.workbench.layout.v1",
      storage: createJSONStorage(() => ({
        getItem(key) {
          try {
            return window.localStorage.getItem(key);
          } catch {
            return null;
          }
        },
        setItem(key, value) {
          try {
            window.localStorage.setItem(key, value);
          } catch {
            /* In-memory layout remains available. */
          }
        },
        removeItem(key) {
          try {
            window.localStorage.removeItem(key);
          } catch {
            /* Storage may be blocked. */
          }
        },
      })),
    },
  ),
);
