import { tr, currentLocale } from "../i18n";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import type { InboxItemSummaryDto, ItemDiscussionResponse, ItemDiffResponse } from "../generated";
import { useUiStore } from "../store/uiStore";

// The listing may already refer to a different head. Keep these reads separate
// from live queries so a late SQLite response cannot replace the new snapshot.
export function CachedPrPreview({ item, revision, error, retry }: {
  item: InboxItemSummaryDto;
  revision: string;
  error: Error | null;
  retry: () => void;
}) {
  const client = useQueryClient();
  const showDiff = useUiStore(s => s.activeTab === "diff");
  const setTab = useUiStore(s => s.setActiveTab);
  const key = ["pr-preview", item.id, revision, item.updated_at];
  const discussion = useQuery({
    queryKey: [...key, "discussion"],
    queryFn: () => apiClient.getItemDiscussion(item.id),
    placeholderData: () => client.getQueryData<ItemDiscussionResponse>(queryKeys.itemDiscussion(item.id)),
    enabled: !showDiff,
    retry: false,
  });
  const diff = useQuery({
    queryKey: [...key, "diff"],
    queryFn: () => apiClient.getItemDiff(item.id, revision),
    placeholderData: () => client.getQueryData<ItemDiffResponse>(queryKeys.itemDiff(item.id, revision)),
    enabled: showDiff,
    retry: false,
  });
  const current = showDiff ? diff : discussion;
  return (
    <main className="canvas-sheet relative flex min-w-0 flex-1 flex-col overflow-hidden">
      <header className="hairline-b flex flex-wrap items-center gap-3 px-5 py-3 text-ui-sm">
        <div className="seg-track">
          <button className={`seg-btn ${!showDiff ? "active" : ""}`} aria-pressed={!showDiff} onClick={() => setTab("thread")}>{tr("讨论")}</button>
          <button className={`seg-btn ${showDiff ? "active" : ""}`} aria-pressed={showDiff} onClick={() => setTab("diff")}>{tr("改动")}</button>
        </div>
        <span className="text-slate-500">{tr("本地快照 ·")} {revision.slice(0, 10)} {tr("· 只读")}</span>
        <span role="status" className="ml-auto text-slate-500" title={error?.message}>
          {error ? tr("更新失败，已保留本地快照") : tr("正在后台更新…")}
        </span>
        {error && <button className="text-blue-600" onClick={retry}>{tr("重试更新")}</button>}
      </header>
      <div key={showDiff ? "diff" : "thread"} className="min-h-0 flex-1 overflow-auto">
        <div className="mx-auto max-w-6xl space-y-3 px-6 py-5">
          <h2 className="text-lg font-semibold">{item.title}</h2>
          {current.isLoading && <p>{tr("正在读取本地快照…")}</p>}
          {current.isError && <p>{current.error.message}</p>}
          {showDiff ? diff.data?.files.map(file => (
            <details key={file.display_path} className="overflow-hidden rounded-lg border border-black/10">
              <summary className="cursor-pointer bg-slate-50 px-3 py-2 font-mono text-xs">
                {file.display_path} · +{file.additions} −{file.deletions}
              </summary>
              <pre className="overflow-x-auto p-3 text-xs">{file.hunks.map(hunk =>
                [hunk.header, ...hunk.lines.map(line =>
                  (line.kind === "addition" ? "+" : line.kind === "deletion" ? "-" : " ") + line.content
                )].join("\n")
              ).join("\n")}</pre>
            </details>
          )) : discussion.data?.messages.map(message => (
            <article key={message.id} className="rounded-lg border border-black/10 px-4 py-3">
              <div className="mb-2 text-xs font-medium text-slate-500">
                {message.author_name} · {new Date(message.sent_at * 1000).toLocaleString(currentLocale())}
                {message.file_path && <span className="ml-2 font-mono">{message.file_path}</span>}
              </div>
              <p className="whitespace-pre-wrap break-words text-ui-sm">{message.body}</p>
            </article>
          ))}
        </div>
      </div>
    </main>
  );
}
