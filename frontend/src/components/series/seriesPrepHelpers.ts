import { tr } from "../../i18n";
import {
  AlertTriangle,
  FileText,
  ListOrdered,
  ShieldCheck,
  Users,
} from "lucide-react";
import type {
  CheckpatchSeverity,
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendValidationOptionsDto,
} from "../../generated";
import {
  type OutboundPreflightSnapshot,
} from "../OutboundConfirmModal";

export type PrepSection =
  | "cover"
  | "reorder"
  | "maintainers"
  | "checkpatch"
  | "preflight";

export interface ChangelogRow {
  id: string;
  version: string;
  notes: string;
}

export interface SeriesConfirmSession {
  mode: "send" | "resume";
  payload: OutboundPayloadDto;
  originalPayload?: OutboundPayloadDto;
  options: PreSendValidationOptionsDto;
  preflight: OutboundPreflightSnapshot;
  transport: OutboundMailTransport;
  resumeDeliveryId?: string;
}

export const DEFAULT_SERIES_VALIDATION_OPTIONS: PreSendValidationOptionsDto = {
  allow_human_signed_off_by: false,
  allow_human_tested_by: false,
};


export const SECTION_ITEMS: ReadonlyArray<{
  id: PrepSection;
  label: string;
  Icon: typeof FileText;
}> = [
  { id: "cover", label: "Cover Letter", Icon: FileText },
  { id: "reorder", get label() { return tr("调序 (↑/↓)"); }, Icon: ListOrdered },
  { id: "maintainers", get label() { return tr("收件人解析"); }, Icon: Users },
  { id: "checkpatch", label: "Checkpatch", Icon: AlertTriangle },
  { id: "preflight", get label() { return tr("预检 Dry-Run"); }, Icon: ShieldCheck },
];

let nextChangelogRowId = 1;
export function createChangelogRow(version: string, notes: string): ChangelogRow {
  const id = `cl-${nextChangelogRowId}`;
  nextChangelogRowId += 1;
  return { id, version, notes };
}

/**
 * Splits recipient textarea content strictly on newlines so quoted RFC 5322
 * display names like `"Doe, Alice" <alice@example.com>` stay intact and a
 * comma-separated line cannot silently multiply recipients.
 */
export function splitRecipients(raw: string): string[] {
  return raw
    .split(/\r?\n/)
    .map((entry) => entry.trim())
    .filter((entry) => entry.length > 0);
}

export function extractNormalizedEmail(addr: string): string {
  const trimmed = addr.trim();
  const lt = trimmed.indexOf("<");
  const gt = trimmed.lastIndexOf(">");
  if (lt !== -1 && gt > lt) {
    return trimmed.slice(lt + 1, gt).trim().toLowerCase();
  }
  return trimmed.toLowerCase();
}

export function mergeUnique(
  existing: ReadonlyArray<string>,
  incoming: ReadonlyArray<string>,
): string[] {
  const seen = new Set(existing.map(extractNormalizedEmail));
  const out = [...existing];
  for (const addr of incoming) {
    const key = extractNormalizedEmail(addr);
    if (!seen.has(key)) {
      seen.add(key);
      out.push(addr);
    }
  }
  return out;
}

export function countLongLines(body: string): number {
  let count = 0;
  for (const line of body.split(/\r?\n/)) {
    const trimmed = line.trim();
    if (
      !trimmed.includes(" ") &&
      (trimmed.startsWith("http://") || trimmed.startsWith("https://"))
    ) {
      continue;
    }
    if ([...line].length > 72) {
      count += 1;
    }
  }
  return count;
}

export function severityBadgeClass(severity: CheckpatchSeverity): string {
  switch (severity) {
    case "error":
      return "bg-[#FFF1F0] text-[#CF222E] border-[#CF222E]/20";
    case "warning":
      return "bg-[#FFF8EB] text-[#9A5B00] border-[#FF9500]/25";
    case "check":
      return "bg-[#F0F7FF] text-[#0058B3] border-[#0071E3]/20";
  }
}

