import { useEffect, useRef } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import type { IndexAction, IndexProgress } from "../generated";
export function busy(p?: IndexProgress) {
  return p && ["preparing", "loading", "indexing"].includes(p.phase);
}
export function useIndex(repo: string, enabled = true) {
  const client = useQueryClient();
  const queryKey = ["clangd-index", repo];
  const query = useQuery({
    queryKey,
    enabled,
    queryFn: ({ signal }) => apiClient.clangdIndex(repo, "status", signal),
    refetchInterval: (q) =>
      q.state.data?.running || busy(q.state.data?.service) ? 1200 : 15000,
    retry: false,
  });
  const running = useRef(false);
  useEffect(() => {
    if (running.current && !query.data?.running)
      void client.invalidateQueries({ queryKey: ["project-storage"] });
    running.current = !!query.data?.running;
  }, [client, query.data?.running]);
  const mutation = useMutation({
    mutationFn: (action: IndexAction) => apiClient.clangdIndex(repo, action),
    onMutate: () => client.cancelQueries({ queryKey }),
    onSuccess: (data, action) => {
      client.setQueryData(queryKey, data);
      if (action === "prune")
        void client.invalidateQueries({ queryKey: ["project-storage"] });
    },
  });
  return {
    data: query.data,
    refetch: query.refetch,
    mutation,
    error: mutation.error ?? query.error,
  };
}
