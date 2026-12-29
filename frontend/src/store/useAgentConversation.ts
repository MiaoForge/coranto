import { useMemo } from "react";
import type { AgentRunDto } from "../generated";
import { conversation } from "../utils/agentConversation";
import { useUiStore } from "./uiStore";

function restoreSelection(key: string) {
  try {
    const stored = sessionStorage.getItem(key);
    return stored === null ? undefined : stored || null;
  } catch { return undefined; }
}

// Both the transcript and the margin follow the selected branch. Only the
// Coranto turn ID is stored in this tab. Native handles stay in the daemon.
export function useAgentConversation(itemId: string, revision: string, history?: AgentRunDto[]) {
  const key = JSON.stringify(["coranto.agent.selection", itemId, revision]);
  const stored = useUiStore(s => s.agentSelections[key]);
  const selection = useMemo(() => stored === undefined ? restoreSelection(key) : stored, [key, stored]);
  function selectRun(id: string | null) {
    useUiStore.setState(s => ({ agentSelections: { ...s.agentSelections, [key]: id } }));
    try { sessionStorage.setItem(key, id ?? ""); } catch { /* Private browsing. */ }
  }

  const branch = useMemo(() => {
    const runs = [...(history ?? [])].reverse();
    const leaf = selection === undefined ? runs.find(r => r.provider === "codex") ?? runs[0]
      : runs.find(r => r.run_id === selection);
    const turns = conversation(runs, leaf);
    const ids = new Set(turns.map(r => r.session_id));
    // Legacy suggestions may predate stored turns. Explicit /new is always empty.
    const legacy = !runs.length && selection === undefined;
    const inSession = (entry: { session_id: string }) => legacy || ids.has(entry.session_id);
    return { runs, leaf, turns, inSession };
  }, [history, selection]);
  return { ...branch, selectRun };
}
