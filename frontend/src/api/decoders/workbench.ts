import type {
  IndexStatus,
  SourceResponse,
  WorkbenchResponse,
  WorkspaceSession,
} from "../../generated";
import {
  asRecord,
  decodeStringItem,
  optNumber,
  optString,
  reqArray,
  reqBoolean,
  reqNumber,
  reqString,
  reqStringArray,
} from "./primitives";
import {
  decodeDiffFile,
} from "./diff";

export function decodeWorkspaceSession(value: unknown, label = "WorkspaceSession"): WorkspaceSession {
  const obj = asRecord(value, label);
  return { full_access: reqBoolean(obj, "full_access", label), item_id: reqString(obj, "item_id", label), revision: reqString(obj, "revision", label) };
}

export function decodeWorkbench(value: unknown): WorkbenchResponse {
  const label = "WorkbenchResponse";
  const obj = asRecord(value, label);
  return {
    checkout: reqString(obj, "checkout", label),
    checkouts: reqArray(obj.checkouts, "checkouts", (entry, name) => {
      const w = asRecord(entry, name);
      return { path: reqString(w, "path", name), branch: reqString(w, "branch", name) };
    }),
    upstream: optString(obj, "upstream", label) ?? null,
    ahead: optNumber(obj, "ahead", label) ?? null,
    behind: optNumber(obj, "behind", label) ?? null,
    local_branches: reqArray(obj.local_branches, "local_branches", decodeStringItem),
    branches: reqArray(obj.branches, "branches", decodeStringItem),
    commits: reqArray(obj.commits, "commits", decodeStringItem),
    head: reqString(obj, "head", label),
    base: reqString(obj, "base", label),
    target: reqString(obj, "target", label),
    fingerprint: reqString(obj, "fingerprint", label),
    files: reqArray(obj.files, "files", decodeDiffFile),
    item_id: optString(obj, "item_id", label) ?? null,
    revision: optString(obj, "revision", label) ?? null,
  };
}

export function decodeSource(value:unknown): SourceResponse {
  const label = "SourceResponse";
  const obj = asRecord(value, label);
  return {
    ...(obj.symbols != null ? {symbols: decodeSymbols(obj.symbols)} : {}),
    ...(obj.analysis != null ? {analysis: decodeAnalysis(obj.analysis)} : {}),
    directories: reqArray(obj.directories, "directories", decodeStringItem),
    files: reqArray(obj.files, "files", decodeStringItem),
    content: optString(obj, "content", label) ?? null,
    version: optString(obj, "version", label) ?? null,
  };
}

function decodeAnalysis(value: unknown) {
  const obj = asRecord(value, "SourceAnalysis");
  const legend = reqStringArray(obj.legend, "legend");
  const tokens = reqArray(obj.tokens, "tokens", (item, label) => {
    if (typeof item !== "number" || !Number.isSafeInteger(item) || item < 0 || item > 0xffffffff)
      throw new Error(label);
    return item;
  });
  if (tokens.length % 5 || tokens.some((n,i) => i % 5 === 3 && n >= legend.length))
    throw new Error("Invalid semantic tokens");
  return {
    database: reqString(obj, "database", "SourceAnalysis"),
    tokens, legend,
    diagnostics: reqArray(obj.diagnostics, "diagnostics", (item, label) => {
      const d = asRecord(item, label);
      return {
        line: reqNumber(d,"line",label), column: reqNumber(d,"column",label),
        end_line: reqNumber(d,"end_line",label), end_column: reqNumber(d,"end_column",label),
        severity: reqNumber(d,"severity",label), message: reqString(d,"message",label),
      };
    }),
  };
}

function decodeSymbols(value: unknown) {
  const obj = asRecord(value, "SourceSymbols");
  return {
    ...(obj.hover != null ? { hover: reqString(obj, "hover", "SourceSymbols") } : {}),
    incomplete: reqBoolean(obj, "incomplete", "SourceSymbols"),
    locations: reqArray(obj.locations, "locations", (item, label) => {
      const d = asRecord(item, label);
      return {
        path: reqString(d, "path", label),
        line: reqNumber(d, "line", label),
        column: reqNumber(d, "column", label),
        end_line: reqNumber(d, "end_line", label),
        end_column: reqNumber(d, "end_column", label),
      };
    }),
    completions: reqArray(obj.completions, "completions", (item, label) => {
      const d = asRecord(item, label);
      return {
        label: reqString(d, "label", label),
        insert: reqString(d, "insert", label),
        snippet: reqBoolean(d, "snippet", label),
        detail: reqString(d, "detail", label),
        rank: reqString(d, "rank", label),
        kind: reqNumber(d, "kind", label),
        start: optNumber(d, "start", label) ?? null,
        end: optNumber(d, "end", label) ?? null,
      };
    }),
  };
}

export function decodeIndexStatus(value: unknown): IndexStatus {
  const label = "IndexStatus";
  const o = asRecord(value, label);
  function progress(value: unknown) {
    const p = asRecord(value, label);
    const num = (k: string) => reqNumber(p, k, label);
    return {
      phase: reqString(p, "phase", label), file_status: reqString(p, "file_status", label),
      completed: num("completed"), total: num("total"), queued: num("queued"),
      indexed: num("indexed"), failed: num("failed"), logs: reqStringArray(p.logs, "logs"),
    };
  }
  return {
    running: reqBoolean(o, "running", label), checked: reqNumber(o,"checked",label),
    current: optString(o,"current",label) ?? null, mounted: optString(o,"mounted",label) ?? null,
    service: progress(o.service), publisher: progress(o.publisher),
    snapshots: reqArray(o.snapshots, "snapshots", item => {
      const s = asRecord(item, label);
      const num = (k: string) => reqNumber(s, k, label);
      const str = (k: string) => reqString(s, k, label);
      return {
        key: str("key"), revision: str("revision"), config: str("config"), version: str("version"),
        commands: num("commands"), shards: num("shards"), failed: num("failed"),
        bytes: num("bytes"), published: num("published"),
      };
    }),
  };
}
