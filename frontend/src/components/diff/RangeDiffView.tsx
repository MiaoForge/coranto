import { tr } from "../../i18n";
import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  ChevronDown,
  ChevronRight,
  GitCompare,
} from "lucide-react";
import { apiClient } from "../../api/client";
import { queryKeys } from "../../api/ws";
import {
  formatUnavailableReason,
} from "../../utils/diffLayout";
import { rangeStatusBadge } from "./diffTabHelpers";

export function RangeDiffView({
  itemId,
  availableRevisions,
}: {
  itemId: string;
  availableRevisions: ReadonlyArray<string>;
}) {
  const defaultFrom =
    availableRevisions.length >= 2
      ? availableRevisions[availableRevisions.length - 2] ?? ""
      : availableRevisions[0] ?? "";
  const defaultTo =
    availableRevisions.length >= 1
      ? availableRevisions[availableRevisions.length - 1] ?? ""
      : "";

  const [fromRevision, setFromRevision] = useState(defaultFrom);
  const [toRevision, setToRevision] = useState(defaultTo);
  const [fromBase, setFromBase] = useState("");
  const [fromHead, setFromHead] = useState("");
  const [toBase, setToBase] = useState("");
  const [toHead, setToHead] = useState("");
  const [expandedEntry, setExpandedEntry] = useState<number | null>(null);

  useEffect(() => {
    setFromRevision(defaultFrom);
    setToRevision(defaultTo);
    setExpandedEntry(null);
  }, [defaultFrom, defaultTo, itemId]);

  const overridesKey = `${fromBase}|${fromHead}|${toBase}|${toHead}`;
  const queryEnabled = fromRevision.trim().length > 0 && toRevision.trim().length > 0;

  const rangeQuery = useQuery({
    queryKey: queryKeys.rangeDiff(itemId, fromRevision, toRevision, overridesKey),
    queryFn: () =>
      apiClient.getRangeDiff(itemId, {
        fromRevision,
        toRevision,
        fromBase,
        fromHead,
        toBase,
        toHead,
      }),
    enabled: queryEnabled,
  });

  return (
    <div className="p-4 space-y-4">
      <div className="flex flex-wrap items-center gap-2 text-[12px]">
        <GitCompare className="w-4 h-4 text-[#6E6E73]" />
        {availableRevisions.length === 1 ? (
          <span className="min-w-0 break-all">
            {tr("当前版本")} <code className="font-mono-code">{defaultTo}</code>
          </span>
        ) : availableRevisions.length > 1 && (
          <>
            <label className="text-[#6E6E73]">
              {tr("旧版本")}
              <select
                aria-label={tr("range-diff 旧版本")}
                value={fromRevision}
                onChange={(e) => setFromRevision(e.target.value)}
                className="ml-1.5 h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11.5px] outline-none"
              >
                {availableRevisions.map((rev) => (
                  <option key={rev} value={rev}>
                    {rev}
                  </option>
                ))}
              </select>
            </label>
            <span className="text-[#86868B]">→</span>
            <label className="text-[#6E6E73]">
              {tr("新版本")}
              <select
                aria-label={tr("range-diff 新版本")}
                value={toRevision}
                onChange={(e) => setToRevision(e.target.value)}
                className="ml-1.5 h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11.5px] outline-none"
              >
                {availableRevisions.map((rev) => (
                  <option key={rev} value={rev}>
                    {rev}
                  </option>
                ))}
              </select>
            </label>
          </>
        )}
      </div>

      <details className="text-[11.5px] text-[#6E6E73]">
        <summary className="cursor-pointer hover:text-[#1D1D1F] select-none">
          {tr("显式基线 / Commit 覆盖（Mailing List 可选）")}
        </summary>
        <div className="mt-2 grid grid-cols-2 sm:grid-cols-4 gap-2">
          <input
            type="text"
            value={fromBase}
            onChange={(e) => setFromBase(e.target.value)}
            placeholder="from_base SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={fromHead}
            onChange={(e) => setFromHead(e.target.value)}
            placeholder="from_head SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={toBase}
            onChange={(e) => setToBase(e.target.value)}
            placeholder="to_base SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
          <input
            type="text"
            value={toHead}
            onChange={(e) => setToHead(e.target.value)}
            placeholder="to_head SHA"
            className="h-[28px] px-2 rounded-[6px] bg-white border border-black/[0.10] font-mono-code text-[11px] outline-none"
          />
        </div>
      </details>

      {queryEnabled && fromRevision === toRevision && !fromBase && !fromHead && !toBase && !toHead && (
        <p className="text-[12px] text-[#606067]">
          {availableRevisions.length === 1
            ? tr("只有一个版本，请指定基线与提交。")
            : tr("请选择不同版本或指定基线与提交。")}
        </p>
      )}

      {!queryEnabled && (
        <div className="px-4 py-6 rounded-[8px] bg-white border border-black/[0.06] text-center text-[12.5px] text-[#6E6E73]">
          {tr("需要至少一个可用版本才能计算 git range-diff。")}
        </div>
      )}

      {rangeQuery.isLoading && (
        <div className="px-4 py-6 text-center text-[12.5px] text-[#86868B]">
          {tr("正在计算 git range-diff…")}
        </div>
      )}

      {rangeQuery.error instanceof Error && (
        <div
          role="alert"
          className="px-4 py-3 rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 text-[12px] text-[#7C1D24]"
        >
          {rangeQuery.error.message}
        </div>
      )}

      {rangeQuery.data && !rangeQuery.data.available && (
        <div
          role="status"
          aria-label={tr("range-diff 不可用")}
          className="px-4 py-4 rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 text-[12.5px] text-[#8A4B00]"
        >
          <div className="font-medium">
            {formatUnavailableReason(rangeQuery.data.unavailable_reason)}
          </div>
          {rangeQuery.data.unavailable_reason === "local_repo_unset" ? (
            <p className="mt-1">{tr("请在「设置 → 仓库接入」中填写本地 Git 仓库路径。")}</p>
          ) : rangeQuery.data.unavailable_message && (
            <p className="mt-1 text-[12px] opacity-90">
              {rangeQuery.data.unavailable_message}
            </p>
          )}
        </div>
      )}

      {rangeQuery.data && rangeQuery.data.available && (
        <div className="space-y-2">
          {rangeQuery.data.entries.length === 0 ? (
            <div className="px-4 py-5 rounded-[8px] bg-white border border-black/[0.06] text-center text-[12.5px] text-[#6E6E73]">
              {tr("两个版本范围之间没有差异条目。")}
            </div>
          ) : (
            rangeQuery.data.entries.map((entry, idx) => {
              const badge = rangeStatusBadge(entry.status);
              const isOpen = expandedEntry === idx;
              return (
                <div
                  key={`${idx}-${entry.title}`}
                  className="rounded-[8px] bg-white border border-black/[0.07] overflow-hidden"
                >
                  <button
                    type="button"
                    aria-expanded={isOpen}
                    className="w-full px-3.5 py-2.5 flex items-center justify-between gap-3 text-left hover:bg-[#FAFAFC] cursor-pointer"
                    onClick={() => setExpandedEntry(isOpen ? null : idx)}
                  >
                    <div className="flex items-center gap-2 min-w-0">
                      <span
                        className={`font-mono-code text-[11px] font-semibold px-1.5 py-0.5 rounded-[4px] shrink-0 ${badge.className}`}
                      >
                        {badge.symbol} {badge.label}
                      </span>
                      <span className="font-mono-code text-[11px] text-[#86868B] shrink-0">
                        {entry.old_index ?? "-"}:{entry.old_sha?.slice(0, 7) ?? "-------"} →{" "}
                        {entry.new_index ?? "-"}:{entry.new_sha?.slice(0, 7) ?? "-------"}
                      </span>
                      <span className="text-[12.5px] font-medium text-[#1D1D1F] truncate">
                        {entry.title}
                      </span>
                    </div>
                    {isOpen ? (
                      <ChevronDown className="w-3.5 h-3.5 text-[#86868B] shrink-0" />
                    ) : (
                      <ChevronRight className="w-3.5 h-3.5 text-[#86868B] shrink-0" />
                    )}
                  </button>
                  {isOpen && entry.raw_diff && (
                    <pre className="px-4 py-3 border-t border-black/[0.06] bg-[#FAFAFC] font-mono-code text-code text-[#24292F] overflow-x-auto whitespace-pre">
                      {entry.raw_diff}
                    </pre>
                  )}
                </div>
              );
            })
          )}
        </div>
      )}
    </div>
  );
}

