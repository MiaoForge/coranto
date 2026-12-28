import type { EnsembleStance } from "../generated";

/**
 * Deterministic `useMarginStore` suggestion identity shared by `EnsemblePanel`
 * and Diff margin drafts so adopt/return state persists across panel toggles.
 */
export function ensembleSuggestionId(
  runId: string,
  clusterId: string,
  stance?: EnsembleStance,
): string {
  return `ensemble:${runId}:${clusterId}:${stance ?? "primary"}`;
}
