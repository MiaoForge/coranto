import { useQuery } from "@tanstack/react-query";
import { apiClient } from "./client";
import type { AgentProviderChoice } from "../generated";

export function useProviderCatalog(
  provider: AgentProviderChoice,
  enabled: boolean,
) {
  return useQuery({
    queryKey: ["agent-catalog", provider],
    queryFn: () => {
      if (provider === "ensemble") throw new Error("No ensemble catalog");
      return apiClient.probeProvider({ provider, test: false });
    },
    enabled: enabled && provider !== "ensemble" && provider !== "codex",
    staleTime: 60 * 60_000,
    retry: false,
  });
}
