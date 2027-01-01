import { create } from "zustand";
import type { AgentReviewCommentDto } from "../generated";

export type Disk = { content: string; version: string };
export type Buffer = Disk & {
  root: string;
  path: string;
  draft: string;
  external?: Disk;
  saving?: boolean;
  error?: string;
};
export type SourceLocation = {
  path: string;
  line?: number;
  column?: number;
  suggestion?: AgentReviewCommentDto;
};
export function bufferKey(root: string, path: string) {
  return JSON.stringify([root, path]);
}
export const useBuffers = create<{
  tabs: Record<string, Buffer>;
  activePaths: Record<string, string>;
}>(() => ({
  activePaths: {},
  tabs: {},
}));
// Restore only the tab. Monaco owns its view state, including any moves
// made after a line jump or suggestion was opened.
export function lastSource(root: string): SourceLocation | null {
  const { activePaths, tabs } = useBuffers.getState();
  const path = activePaths[root];
  return path && tabs[bufferKey(root, path)] ? { path } : null;
}
export function updateBuffer(
  key: string,
  next: (old: Buffer | undefined) => Buffer | undefined,
) {
  useBuffers.setState((state) => {
    const tabs = { ...state.tabs };
    const buffer = next(tabs[key]);
    if (buffer) tabs[key] = buffer;
    else delete tabs[key];
    return { tabs };
  });
}
export function dirty(b: Buffer) {
  return b.draft !== b.content;
}
export function reconcile(b: Buffer, disk: Disk): Buffer {
  if (disk.version === b.version)
    return { ...b, external: undefined, error: undefined };
  if (dirty(b) && b.draft !== disk.content)
    return { ...b, external: disk, error: undefined };
  return {
    ...b,
    ...disk,
    draft: disk.content,
    external: undefined,
    error: undefined,
  };
}
// Do not store repository text in localStorage. Keep dirty buffers across
// workbench navigation and protect them on a real window unload.
if (typeof window !== "undefined") {
  const guard = (event: BeforeUnloadEvent) => {
    event.preventDefault();
    event.returnValue = true;
  };
  useBuffers.subscribe(({ tabs }) => {
    if (Object.values(tabs).some(dirty))
      window.addEventListener("beforeunload", guard);
    else window.removeEventListener("beforeunload", guard);
  });
}

export function replacement(text: string, comment: AgentReviewCommentDto) {
  if (
    comment.side !== "new" ||
    comment.line_start < 1 ||
    comment.line_end < comment.line_start
  )
    return null;
  const blocks = [
    ...comment.suggested_comment.matchAll(
      /^\x60{3}suggestion[ \t]*\r?\n([\s\S]*?)^\x60{3}[ \t]*\r?$/gm,
    ),
  ];
  const block = blocks[0]?.[1];
  if (block === undefined || blocks.length !== 1) return null;
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const lines = text.split(eol);
  if (comment.line_end > lines.length) return null;
  const from = comment.line_start - 1;
  const before = lines.slice(from, comment.line_end).join("\n");
  if (
    !before.trim() ||
    before !==
      comment.evidence_snippet.replace(/\r\n/g, "\n").replace(/\n$/, "")
  )
    return null;
  const after = block.replace(/\r\n/g, "\n").replace(/\n$/, "");
  return {
    before,
    after,
    text: [
      ...lines.slice(0, from),
      ...(block ? after.split("\n") : []),
      ...lines.slice(comment.line_end),
    ].join(eol),
  };
}

// Read on explicit attachment only. Do not copy selections on every cursor event.
export const sourceSelections = new Map<string, () => string | undefined>();
