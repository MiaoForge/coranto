import { tr, currentLocale } from "../../i18n";
import type {
  AuthorChecklistEntryDto,
  CollectedTrailerDto,
  DiscussionMessageDto,
  TrailerProvenance,
} from "../../generated";

export function formatDate(unixSecs: number): string {
  return new Date(unixSecs * 1000).toLocaleString(currentLocale(), {
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
  });
}

export function formatDiffAnchorLabel(
  filePath: string,
  startLine: number,
  endLine?: number,
): string {
  return endLine !== undefined && endLine !== startLine
    ? `${filePath}:${startLine}-${endLine}`
    : `${filePath}:${startLine}`;
}

export const llvmSummaryMarker = "<!--LLVM PR SUMMARY COMMENT-->";

export function premergeReportTitle(login: string | null | undefined, body: string) {
  if (!/^github-actions(?:\[bot\])?$/i.test(login ?? "")) return undefined;
  const title = body.trimStart().match(
    /^<!--PREMERGE ADVISOR COMMENT:[^\n]*?-->\s*#+[ \t]+(?::[\w-]+:[ \t]+)?([^\r\n]+Test Results)/i,
  )?.[1];
  if (!title) return undefined;
  // Only read the summary bullets, since the log can contain unrelated test counts.
  const summary = body.split(/^##\s/m, 1)[0] ?? "";
  const count = summary.match(/^\* (\d+ tests? failed)/im)?.[1]
    ?? summary.match(/^\* (\d+ tests? passed)/im)?.[1];
  return count ? `${title} · ${count}` : title;
}

export function firstSnippetLine(body: string): string {
  const line = body
    .split("\n")
    .map((l) => l.trim())
    .find((l) => l.length > 0 && !l.startsWith(">") && l !== llvmSummaryMarker);
  return line ?? body.trim().slice(0, 80);
}

export function computeVisibleTreeMessages(
  messages: ReadonlyArray<DiscussionMessageDto>,
  collapsedIds: ReadonlySet<string>,
): DiscussionMessageDto[] {
  const byId = new Map<string, DiscussionMessageDto>();
  for (const m of messages) {
    byId.set(m.id, m);
  }
  return messages.filter((msg) => {
    let cursor = msg.parent_id;
    const seen = new Set<string>();
    while (cursor && !seen.has(cursor)) {
      seen.add(cursor);
      if (collapsedIds.has(cursor)) {
        return false;
      }
      cursor = byId.get(cursor)?.parent_id;
    }
    return true;
  });
}

export function checklistKindLabel(kind: AuthorChecklistEntryDto["kind"]): string {
  switch (kind) {
    case "failing_check":
      return tr("CI 失败");
    case "reviewer_comment":
      return tr("审稿意见");
    case "reviewer_reply":
      return tr("审稿回复");
  }
}

export function provenanceBadge(provenance: TrailerProvenance): {
  label: string;
  className: string;
} {
  switch (provenance) {
    case "community_collected_via_b4":
      return {
        label: tr("社区回填"),
        className:
          "bg-[#0071E3]/[0.09] text-[#0058B0] border border-[#0071E3]/20",
      };
    case "local_daemon_verified":
      return {
        label: tr("本地验证"),
        className:
          "bg-[#1A7F37]/[0.10] text-[#116329] border border-[#1A7F37]/20",
      };
    case "human_manual":
      return {
        label: tr("人工填写"),
        className: "bg-black/[0.05] text-[#4B4B50] border border-black/[0.08]",
      };
  }
}

export function mergeDistinctTrailers(
  a: ReadonlyArray<CollectedTrailerDto>,
  b: ReadonlyArray<CollectedTrailerDto>,
): CollectedTrailerDto[] {
  const seen = new Set<string>();
  const out: CollectedTrailerDto[] = [];
  for (const t of [...a, ...b]) {
    const key = `${t.key.toLowerCase()}|${t.value.trim()}|${t.provenance}|${t.commit_sha ?? ""}`;
    if (!seen.has(key)) {
      seen.add(key);
      out.push(t);
    }
  }
  return out;
}

