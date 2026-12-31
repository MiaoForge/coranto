import type { SourceLocation } from "../store/sourceBuffers";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { BuildTab } from "./BuildTab";
import type { WorktreeDto } from "../generated";

export function LocalBuild({
  tree,
  onSource,
}: {
  tree: WorktreeDto;
  onSource: (where: SourceLocation) => void;
}) {
  const client = useQueryClient();
  const { item_id: itemId, repo_id: repoId, applied_revision: revision } = tree;
  const recipes = useQuery({
    queryKey: queryKeys.recipes(repoId),
    queryFn: () => apiClient.listRecipes(repoId),
  });
  const builds = useQuery({
    queryKey: queryKeys.itemBuilds(itemId),
    queryFn: () => apiClient.listItemBuilds(itemId),
    refetchInterval: (q) =>
      q.state.data?.runs.some((r) => r.status === "running") ? 2000 : false,
  });
  const refresh = () =>
    client.invalidateQueries({ queryKey: queryKeys.itemBuilds(itemId) });
  const start = useMutation({
    mutationFn: (id: string) => apiClient.startBuild(itemId, { recipe_id: id }),
    onSuccess: refresh,
  });
  const stop = useMutation({
    mutationFn: (id: string) => apiClient.cancelBuild(id),
    onSuccess: refresh,
  });
  const update = () =>
    client.invalidateQueries({ queryKey: queryKeys.recipes(repoId) });
  const error = start.error ?? stop.error ?? builds.error ?? recipes.error;
  return (
    <BuildTab
      onSource={onSource}
      currentRevision={revision}
      itemId={itemId}
      repoId={repoId}
      recipes={recipes.data ?? []}
      runs={builds.data?.runs ?? []}
      worktree={tree}
      pendingJump={null}
      isLoading={recipes.isLoading || builds.isLoading}
      isStarting={start.isPending}
      isCancelling={stop.isPending}
      isPreparingWorktree={false}
      errorMessage={error?.message ?? null}
      onClearPendingJump={() => {}}
      onPrepareWorktree={() => void refresh()}
      onStartBuild={(id) => start.mutate(id)}
      onCancelBuild={(id) => stop.mutate(id)}
      onCreateRecipe={async (payload) => {
        await apiClient.createRecipe(repoId, payload);
        await update();
      }}
      onUpdateRecipe={async (id, payload) => {
        await apiClient.updateRecipe(id, payload);
        await update();
      }}
      onDeleteRecipe={async (id) => {
        await apiClient.deleteRecipe(id);
        await update();
      }}
    />
  );
}
