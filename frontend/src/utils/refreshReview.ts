import { tr } from "../i18n";
import type { QueryClient } from "@tanstack/react-query";
import type { InboxItemSummaryDto } from "../generated";
import { queryKeys } from "../api/ws";
import { syncRepository } from "../store/repoSync";

export async function refreshReview(
  client: QueryClient,
  item: InboxItemSummaryDto,
) {
  const result = await syncRepository(item.repo_id);
  await Promise.all(
    [
      queryKeys.itemDetail(item.id),
      queryKeys.itemDiscussion(item.id),
      queryKeys.agentSuggestions(item.id),
      queryKeys.inbox,
    ].map((queryKey) => client.invalidateQueries({ queryKey })),
  );
  if (result.status === "failed") throw new Error(tr("同步失败"));
}
