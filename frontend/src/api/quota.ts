import type { QueryClient } from "@tanstack/react-query";
import { apiClient } from "./client";
import type { UsageReport } from "../generated";

export const quotaProviders = ["codex", "agy"];
/** Periodic background refresh cadence matching the daemon's 300s auto-probe TTL. */
export const QUOTA_REFRESH_INTERVAL_MS = 5 * 60_000;
const key = (provider: string) => ["agent-usage", provider, "limits"];

// Keep the SQLite read separate so a cold start and a simultaneous page open
// can share it without suppressing the subsequent revalidation.
export async function seedQuota(client: QueryClient, provider: string) {
  const queryKey = key(provider);
  if (client.getQueryData(queryKey)) return;
  const cached = await client.fetchQuery({
    queryKey: [...queryKey, "cached"],
    queryFn: () => apiClient.agentUsage(provider, "limits", "cached"),
    retry: false,
    gcTime: 0,
  });
  if (cached.windows.length) {
    client.setQueryData<UsageReport>(queryKey, (current) => current ?? cached);
  }
}

export function quotaQuery(client: QueryClient, provider: string) {
  return {
    queryKey: key(provider),
    queryFn: async () => {
      await seedQuota(client, provider).catch(() => undefined);
      return apiClient.agentUsage(provider, "limits", "auto");
    },
    refetchOnWindowFocus: true,
    refetchInterval: QUOTA_REFRESH_INTERVAL_MS,
    refetchIntervalInBackground: false,
    staleTime: 0,
    retry: false,
    gcTime: 1800000,
  };
}

export async function refreshQuota(client: QueryClient, provider: string, completed?: number) {
  if (!quotaProviders.includes(provider)) return;
  const queryKey = key(provider);
  // A probe started before a turn completed may not include that turn.
  const pending = client.getQueryCache().find({ queryKey, exact: true })?.promise;
  if (pending) await pending.catch(() => undefined);
  await client.prefetchQuery({
    queryKey,
    queryFn: () => apiClient.agentUsage(provider, "limits", completed == null ? "manual" : { completed }),
    retry: false,
    staleTime: 0,
    gcTime: 1800000,
  });
}
