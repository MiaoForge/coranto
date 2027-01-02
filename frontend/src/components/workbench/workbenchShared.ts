import { useQuery } from "@tanstack/react-query";
import { apiClient } from "../../api/client";
import { tr } from "../../i18n";
import type {
  LocalScope,
  WorkbenchRequest,
} from "../../generated";

export const control =
  "rounded-lg border border-black/10 bg-white/80 px-2 py-1.5 min-w-0 text-ui-sm";
export const button =
  "flex items-center justify-center gap-1.5 rounded-md px-2 py-1.5 hover:bg-black/5 disabled:opacity-40";
export const primary =
  "rounded-lg bg-[#1d1d1f] text-white px-3 py-1.5 flex items-center justify-center gap-2 font-medium hover:bg-black disabled:opacity-40";
export const initial: Omit<WorkbenchRequest, "operation"> = {
  checkout: null,
  scope: "unstaged",
  target: null,
  base: null,
};
export function scopeName(scope: LocalScope) {
  return {
    working: tr("全部改动"),
    unstaged: tr("未暂存"),
    staged: tr("已暂存"),
    commit: tr("单个提交"),
    branch: tr("分支对比"),
    merge: tr("合并预览"),
  }[scope];
}

export type Params = typeof initial;
export function useChanges(
  id: string,
  params: Params,
  enabled = true,
  fallbackPoll = false,
) {
  return useQuery({
    queryKey: ["local-changes", id, params],
    queryFn: () =>
      apiClient.workbench(id, { ...params, operation: { action: "inspect" } }),
    retry: false,
    staleTime: 0,
    refetchOnWindowFocus: true,
    refetchInterval: fallbackPoll ? 5000 : false,
    refetchIntervalInBackground: false,
    enabled,
  });
}
