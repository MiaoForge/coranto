import { tr } from "../i18n";
import type { PrRefreshRequest } from "../generated";

export type RefreshIntervals = Omit<PrRefreshRequest, "item_id">;

export const refreshFields = [
  { key: "active_seconds", get title() { return tr("当前 PR · CI 运行中"); }, get description() { return tr("也适用于暂无 CI 结果的 PR。"); }, values: [15, 30, 60, 120, 300] },
  { key: "settled_seconds", get title() { return tr("当前 PR · CI 已结束"); }, get description() { return tr("检查提交、讨论、评审和合并状态。"); }, values: [30, 60, 120, 300, 600] },
  { key: "personal_seconds", get title() { return tr("与我相关"); }, get description() { return tr("查找新评审请求及我提交或参与的 PR 更新。"); }, values: [60, 120, 300, 600, 900] },
  { key: "inbox_seconds", get title() { return tr("全部信箱"); }, get description() { return tr("获取最近更新的开放 PR 首页。"); }, values: [60, 120, 300, 600, 900, 1800] },
  { key: "reconcile_seconds", get title() { return tr("完整校准个人队列"); }, get description() { return tr("逐页核对成员，检查合并、关闭和移出队列的 PR。"); }, values: [300, 600, 900, 1800, 3600] },
  { key: "detail_seconds", get title() { return tr("完整校准当前 PR"); }, get description() { return tr("重新读取详情，补充摘要中未体现的评论编辑等变化。"); }, values: [300, 600, 900, 1800, 3600] },
] as const satisfies ReadonlyArray<{ key: keyof RefreshIntervals; title: string; description: string; values: readonly number[] }>;

export const defaultIntervals: RefreshIntervals = {
  active_seconds: 30, settled_seconds: 60, personal_seconds: 120,
  inbox_seconds: 300, reconcile_seconds: 900, detail_seconds: 1800,
};

export function readIntervals(value: unknown): RefreshIntervals {
  const result = { ...defaultIntervals };
  if (!value || typeof value !== "object") return result;
  for (const { key, values } of refreshFields) {
    const seconds: unknown = Reflect.get(value, key);
    if (typeof seconds === "number" && values.some((n) => n === seconds)) result[key] = seconds;
  }
  return result;
}
