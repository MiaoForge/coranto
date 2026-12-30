import { create } from "zustand";
import type { AgentContextAttachment, AgentModelSelection, AgentProviderChoice } from "../generated";

interface Draft {
  text?: string;
  provider?: AgentProviderChoice;
  model?: AgentModelSelection | null;
  contexts?: AgentContextAttachment[];
}

// Keep unsent prompts in memory only. A change of PR or patch revision must not
// attach a draft (or its model and context overrides) to another review.
export const useAgentDrafts = create<Record<string, Draft>>(() => ({}));

export function useAgentDraft(itemId: string, revision: string) {
  const key = JSON.stringify([itemId, revision]);
  const draft = useAgentDrafts(s => s[key]);
  function update(patch: Draft) {
    useAgentDrafts.setState(s => ({ [key]: { ...s[key], ...patch } }));
  }
  return {
    prompt: draft?.text ?? "",
    chosenProvider: draft?.provider ?? "codex",
    chosenModel: draft?.model,
    chosenContexts: draft?.contexts,
    setPrompt: (text: string) => update({ text }),
    clearSent: (sent: string) => {
      if (useAgentDrafts.getState()[key]?.text?.trim() === sent) update({ text: "" });
    },
    setProvider: (provider: AgentProviderChoice) => update({ provider }),
    setModel: (model: AgentModelSelection | null | undefined) => update({ model }),
    setContexts: (contexts: AgentContextAttachment[]) => update({ contexts }),
  };
}
