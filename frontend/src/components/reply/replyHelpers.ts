import { tr } from "../../i18n";
import type {
  DiscussionMessageDto,
  DraftDryRunResponse,
  DraftInlineCommentDto,
  GithubReviewDecision,
  OutboundMailDeliveryDto,
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendValidationOptionsDto,
  VerificationRunDto,
} from "../../generated";
import {
  type OutboundPreflightSnapshot,
} from "../OutboundConfirmModal";
import { type ReplyTarget } from "../../store/uiStore";
import {
  type MarginCommentDraft,
} from "../../utils/marginLayout";

export const EMPTY_MARGIN_DRAFTS: MarginCommentDraft[] = [];
export const EMPTY_ID_LIST: string[] = [];
export const EMPTY_MESSAGES: DiscussionMessageDto[] = [];
export const EMPTY_BUILD_RUNS: VerificationRunDto[] = [];
export const EMPTY_MAIL_DELIVERIES: OutboundMailDeliveryDto[] = [];
export const AUTOSAVE_DELAY_MS = 350;

export interface ReplyConfirmSession {
  mode: "send" | "resume";
  snapshotKey: string;
  payload: OutboundPayloadDto;
  originalPayload?: OutboundPayloadDto;
  options: PreSendValidationOptionsDto;
  preflight: OutboundPreflightSnapshot;
  previewText?: string | null;
  transport: OutboundMailTransport;
  resumeDeliveryId?: string;
}

export function marginDraftSeenKey(draft: MarginCommentDraft): string {
  return `${draft.id}:${draft.updatedAt}:${draft.body}`;
}

export function replyTargetTokenKey(target: ReplyTarget): string {
  return target.nonce !== undefined
    ? `nonce:${target.nonce}`
    : `floor:${target.floorId}`;
}

export const REVIEW_DECISIONS: ReadonlyArray<{
  id: GithubReviewDecision;
  label: string;
}> = [
  { id: "comment", label: "Comment" },
  { id: "approve", label: "Approve" },
  { id: "request_changes", label: "Request changes" },
];


export function formatLineLabel(c: DraftInlineCommentDto): string {
  const range =
    c.end_line !== undefined && c.end_line > c.start_line
      ? `${c.file_path}:${c.start_line}-${c.end_line}`
      : `${c.file_path}:${c.start_line}`;
  return `${range} (${c.diff_side === "RIGHT" ? tr("新侧") : tr("旧侧")})`;
}

export function formatDryRunNotice(result: DraftDryRunResponse): string {
  const target = result.protocol === "github_pr" ? tr("GitHub 评论") : tr("邮件");
  const auditNote = tr("校验快照（audit_log #{0}）已写入 SQLite", result.dry_run_audit_id);
  if (!result.ok) {
    return tr("只读演练（Dry-Run）：发现 {0} 项错误、{1} 项警告；{2}，不会向外部发送任何{3}。", result.errors.length, result.warnings.length, auditNote, target);
  }
  if (result.warnings.length > 0) {
    return tr("只读演练（Dry-Run）：通过校验但有 {0} 项警告；{1}，不会向外部发送任何{2}。", result.warnings.length, auditNote, target);
  }
  return tr("只读演练（Dry-Run）：{0}，不会向外部发送任何{1}。", auditNote, target);
}

export function findMessageById(
  messages: ReadonlyArray<DiscussionMessageDto>,
  messageId: string | undefined,
): DiscussionMessageDto | null {
  if (!messageId) {
    return null;
  }
  const clean = messageId.trim().replace(/^<|>$/g, "");
  return messages.find((m) => m.message_id === clean) ?? null;
}

