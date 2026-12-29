import { useEffect, useState } from "react";
import {
  AlertTriangle,
  CheckCircle2,
  GitPullRequest,
  Loader2,
  Mail,
  Send,
  ShieldCheck,
  X,
} from "lucide-react";
import type {
  OutboundMailTransport,
  OutboundPayloadDto,
  PreSendCheckResponse,
  PreSendIssueDto,
  PreSendValidationOptionsDto,
} from "../generated";
import { apiClient, CorantoApiError } from "../api/client";

export interface OutboundPreflightSnapshot {
  ok: boolean;
  payload_sha256: string;
  dry_run_audit_id: number;
  errors: ReadonlyArray<PreSendIssueDto>;
  warnings: ReadonlyArray<PreSendIssueDto>;
}

export interface OutboundConfirmExecutionInput {
  approvalToken: string;
  payloadSha256: string;
  transport: OutboundMailTransport;
}

export interface OutboundConfirmModalProps {
  open: boolean;
  title: string;
  payload: OutboundPayloadDto;
  options: PreSendValidationOptionsDto;
  /** Optional preflight snapshot already returned by the daemon for this exact payload. */
  preflight?: OutboundPreflightSnapshot | null;
  /** Optional formatted preview text (e.g. from `POST /items/:id/draft/dry-run`). */
  previewText?: string | null;
  /** Defaults to `git_send_email`. Locked when resuming or when `allowTransportChoice` is false. */
  initialTransport?: OutboundMailTransport;
  /** Whether the user can choose between `git send-email` and `b4 send`. */
  allowTransportChoice?: boolean;
  /** Whether `b4 send` is eligible for this series (requires ready worktree). */
  b4Available?: boolean;
  /** Marks this confirmation as resuming only the unsent subset of a partial failure. */
  isResume?: boolean;
  /** Optional resume delivery ID shown in the header for traceability. */
  resumeDeliveryId?: string | null;
  confirmLabel?: string;
  onClose: () => void;
  /** Called immediately after `POST /api/v1/outbound/approve` returns a single-use token. */
  onExecute: (input: OutboundConfirmExecutionInput) => Promise<void>;
  /** Called when the user clicks the stale-HEAD recheck action after a mismatch error. */
  onRecheckStaleHead?: () => void;
}

function decisionLabel(decision: "comment" | "approve" | "request_changes"): string {
  switch (decision) {
    case "approve":
      return "Approve";
    case "request_changes":
      return "Request changes";
    case "comment":
      return "Comment";
  }
}

function isStaleHeadError(err: unknown): boolean {
  if (err instanceof CorantoApiError) {
    return (
      err.code === "stale_head_sha" ||
      err.code === "head_sha_mismatch" ||
      err.message.toLowerCase().includes("head sha changed") ||
      err.message.toLowerCase().includes("stale head")
    );
  }
  return false;
}

/**
 * Reusable Gate-3 confirmation dialog shared by `ReplyTab` and `SeriesPrepModal`.
 *
 * Enforces the two-step approval flow:
 * 1. Runs (or displays) daemon preflight for the exact `OutboundPayloadDto` and
 *    blocks confirmation whenever any preflight error is present.
 * 2. Displays the exact outgoing headers, recipients, body/patches/inline
 *    comments, and canonical `SHA-256`, then requests a fresh single-use
 *    `approval_token` bound to that exact digest immediately before sending.
 *
 * Tokens are never cached or reused across edits or retries.
 */
export function OutboundConfirmModal({
  open,
  title,
  payload,
  options,
  preflight: preflightProp = null,
  previewText = null,
  initialTransport = "git_send_email",
  allowTransportChoice = false,
  b4Available = false,
  isResume = false,
  resumeDeliveryId = null,
  confirmLabel,
  onClose,
  onExecute,
  onRecheckStaleHead,
}: OutboundConfirmModalProps) {
  const [preflight, setPreflight] = useState<OutboundPreflightSnapshot | null>(
    preflightProp,
  );
  const [preflightLoading, setPreflightLoading] = useState(false);
  const [preflightError, setPreflightError] = useState<string | null>(null);
  const [transport, setTransport] = useState<OutboundMailTransport>(
    initialTransport,
  );
  const [submitting, setSubmitting] = useState(false);
  const [submitError, setSubmitError] = useState<string | null>(null);
  const [staleHeadDetected, setStaleHeadDetected] = useState(false);

  const payloadKey = JSON.stringify(payload);
  const optionsKey = JSON.stringify(options);

  useEffect(() => {
    if (!open) {
      return;
    }
    setTransport(initialTransport);
    setSubmitting(false);
    setSubmitError(null);
    setStaleHeadDetected(false);
    setPreflightError(null);

    if (preflightProp) {
      setPreflight(preflightProp);
      setPreflightLoading(false);
      return;
    }

    let cancelled = false;
    setPreflight(null);
    setPreflightLoading(true);
    void apiClient
      .outboundDryRun({ payload, options })
      .then((res: PreSendCheckResponse) => {
        if (cancelled) {
          return;
        }
        setPreflight({
          ok: res.ok,
          payload_sha256: res.payload_sha256,
          dry_run_audit_id: res.dry_run_audit_id,
          errors: res.errors,
          warnings: res.warnings,
        });
      })
      .catch((err: unknown) => {
        if (cancelled) {
          return;
        }
        setPreflightError(
          err instanceof Error ? err.message : "预检请求失败，已阻止确认发送",
        );
      })
      .finally(() => {
        if (!cancelled) {
          setPreflightLoading(false);
        }
      });

    return () => {
      cancelled = true;
    };
    // Depend on serialized keys so inline object literals do not re-trigger preflight loops.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, payloadKey, optionsKey, preflightProp, initialTransport]);

  if (!open) {
    return null;
  }

  const canConfirm =
    !preflightLoading &&
    preflight !== null &&
    preflight.ok &&
    preflight.errors.length === 0 &&
    !preflightError &&
    !submitting;

  const isMail = payload.kind !== "github_pr_review";
  const resolvedConfirmLabel =
    confirmLabel ??
    (isResume
      ? "确认并继续发送未成功补丁"
      : payload.kind === "github_pr_review"
        ? "确认并提交 GitHub Review"
        : payload.kind === "mailing_list_series"
          ? "确认并发送补丁系列"
          : "确认并发送回信");

  const handleConfirm = async () => {
    if (!canConfirm || !preflight) {
      return;
    }
    setSubmitting(true);
    setSubmitError(null);
    setStaleHeadDetected(false);

    try {
      // Gate 3: always issue a brand-new single-use token bound to this exact SHA-256.
      const approved = await apiClient.approveOutbound({
        payload,
        expected_payload_sha256: preflight.payload_sha256,
        options,
        dry_run_audit_id: preflight.dry_run_audit_id,
        human_confirmed: true,
      });

      // Immediately execute the outbound send/submit with the freshly issued token;
      // never store or reuse it in state/storage.
      await onExecute({
        approvalToken: approved.approval_token,
        payloadSha256: approved.payload_sha256,
        transport,
      });
    } catch (err: unknown) {
      if (isStaleHeadError(err)) {
        setStaleHeadDetected(true);
      }
      setSubmitError(err instanceof Error ? err.message : "发送或提交失败");
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-[60] bg-black/[0.28] flex items-center justify-center p-4"
      onClick={(e) => {
        if (e.target === e.currentTarget && !submitting) {
          onClose();
        }
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="raycast-glass animate-pop w-full max-w-[780px] max-h-[88vh] rounded-[14px] flex flex-col overflow-hidden bg-white"
      >
        <div className="px-5 py-3.5 hairline-b flex items-center justify-between gap-3 shrink-0 bg-white/90">
          <div className="flex items-center gap-2.5 min-w-0">
            {isMail ? (
              <Mail className="w-4 h-4 text-[#0071E3] shrink-0" />
            ) : (
              <GitPullRequest className="w-4 h-4 text-[#0071E3] shrink-0" />
            )}
            <div className="min-w-0">
              <h2 className="text-[14.5px] font-semibold text-[#1D1D1F] truncate">
                {title}
              </h2>
              <p className="text-[11px] text-[#6E6E73] truncate">
                Gate 3 人工确认 · 单次 approval_token 严格绑定下方精确载荷 SHA-256
                {isResume && resumeDeliveryId
                  ? ` · Resume ${resumeDeliveryId}`
                  : ""}
              </p>
            </div>
          </div>
          <button
            type="button"
            aria-label="关闭确认弹窗"
            disabled={submitting}
            className="p-1 rounded-[6px] text-[#86868B] hover:text-[#1D1D1F] hover:bg-black/[0.04] cursor-pointer disabled:opacity-40"
            onClick={onClose}
          >
            <X className="w-4 h-4" />
          </button>
        </div>

        <div className="flex-1 overflow-y-auto p-5 space-y-4 bg-[#FAFAFB]/70">
          {/* Step 1: Preflight status */}
          <section
            aria-label="预检结果"
            className="rounded-[10px] border border-black/[0.08] bg-white p-4 space-y-2.5"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-2 text-[12.5px] font-semibold">
                {preflightLoading ? (
                  <>
                    <Loader2 className="w-4 h-4 animate-spin text-[#0071E3]" />
                    <span className="text-[#1D1D1F]">
                      步骤 1/2：正在执行守护进程预检…
                    </span>
                  </>
                ) : preflightError || (preflight && !preflight.ok) ? (
                  <>
                    <AlertTriangle className="w-4 h-4 text-[#CF222E]" />
                    <span className="text-[#CF222E]">
                      步骤 1/2：预检未通过（已阻止确认发送）
                    </span>
                  </>
                ) : (
                  <>
                    <CheckCircle2 className="w-4 h-4 text-[#1A7F37]" />
                    <span className="text-[#1A7F37]">
                      步骤 1/2：预检通过，请核对精确内容
                    </span>
                  </>
                )}
              </div>
              {preflight && (
                <span className="font-mono-code text-[11px] text-[#6E6E73]">
                  audit_log #{preflight.dry_run_audit_id}
                </span>
              )}
            </div>

            {preflightError && (
              <div
                role="alert"
                className="rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 px-3 py-2 text-[12px] text-[#7C1D24]"
              >
                {preflightError}
              </div>
            )}

            {preflight && preflight.errors.length > 0 && (
              <ul
                role="alert"
                className="rounded-[8px] bg-[#FFF3F2] border border-[#CF222E]/20 px-3 py-2 space-y-1 text-[12px] text-[#7C1D24]"
              >
                {preflight.errors.map((err, idx) => (
                  <li key={`${err.code}:${err.field}:${idx}`}>
                    <code className="font-mono-code font-medium">{err.field}</code>:{" "}
                    {err.message}
                  </li>
                ))}
              </ul>
            )}

            {preflight && preflight.warnings.length > 0 && (
              <ul className="rounded-[8px] bg-[#FFF8EB] border border-[#FF9500]/25 px-3 py-2 space-y-1 text-[12px] text-[#8A4B00]">
                {preflight.warnings.map((warn, idx) => (
                  <li key={`${warn.code}:${warn.field}:${idx}`}>
                    <code className="font-mono-code font-medium">{warn.field}</code>:{" "}
                    {warn.message}
                  </li>
                ))}
              </ul>
            )}

            {preflight && (
              <div className="rounded-[8px] bg-[#F5F5F7] border border-black/[0.06] px-3 py-2 space-y-0.5">
                <div className="text-[10.5px] font-medium text-[#6E6E73]">
                  Payload SHA-256 指纹
                </div>
                <code
                  data-testid="outbound-payload-sha256"
                  className="block font-mono-code text-[11.5px] text-[#1D1D1F] break-all select-all"
                >
                  {preflight.payload_sha256}
                </code>
              </div>
            )}
          </section>

          {/* Step 2: Exact outgoing payload review */}
          <section
            aria-label="待发送精确内容"
            className="rounded-[10px] border border-black/[0.08] bg-white p-4 space-y-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex items-center gap-1.5 text-[12.5px] font-semibold text-[#1D1D1F]">
                <ShieldCheck className="w-4 h-4 text-[#0071E3]" />
                <span>步骤 2/2：核对待发送精确内容</span>
              </div>
              {isResume && (
                <span className="px-2 py-0.5 rounded-full bg-[#FFF8EB] border border-[#FF9500]/30 text-[11px] font-medium text-[#8A4B00]">
                  仅发送未成功补丁
                </span>
              )}
            </div>

            {payload.kind === "mailing_list_reply" && (
              <div className="space-y-3 text-[12px]">
                <dl className="grid grid-cols-1 sm:grid-cols-[110px_1fr] gap-y-1.5 gap-x-3">
                  <dt className="text-[#86868B]">Subject</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.subject}
                  </dd>
                  <dt className="text-[#86868B]">To</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.to.length > 0 ? payload.to.join(", ") : "（空）"}
                  </dd>
                  <dt className="text-[#86868B]">Cc</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.cc.length > 0 ? payload.cc.join(", ") : "（无）"}
                  </dd>
                  <dt className="text-[#86868B]">In-Reply-To</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.in_reply_to ?? "（顶层邮件）"}
                  </dd>
                  {payload.trailers.length > 0 && (
                    <>
                      <dt className="text-[#86868B]">Trailers</dt>
                      <dd className="font-mono-code text-[#1D1D1F] space-y-0.5">
                        {payload.trailers.map((t, idx) => (
                          <div key={`${t.key}:${idx}`}>
                            {t.key}: {t.value}
                          </div>
                        ))}
                      </dd>
                    </>
                  )}
                </dl>
                <div className="space-y-1">
                  <div className="text-[11px] font-medium text-[#6E6E73]">
                    72 列纯文本正文
                  </div>
                  <pre className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] px-3 py-2.5 font-mono-code text-[11.5px] leading-[1.6] text-[#1D1D1F] overflow-x-auto whitespace-pre-wrap max-h-[260px]">
                    {previewText ?? payload.body_72col}
                  </pre>
                </div>
              </div>
            )}

            {payload.kind === "mailing_list_series" && (
              <div className="space-y-3 text-[12px]">
                {allowTransportChoice && (
                  <div className="flex flex-wrap items-center gap-2">
                    <span className="text-[#6E6E73]">发送通道：</span>
                    <div role="group" aria-label="邮件发送通道" className="seg-track">
                      <button
                        type="button"
                        aria-pressed={transport === "git_send_email"}
                        className={`seg-btn text-[11.5px] py-0.5 px-2.5 ${
                          transport === "git_send_email" ? "active" : ""
                        }`}
                        onClick={() => setTransport("git_send_email")}
                      >
                        git send-email
                      </button>
                      <button
                        type="button"
                        disabled={!b4Available}
                        title={
                          b4Available
                            ? "通过 b4 send 发送已准备的补丁系列"
                            : "需要已准备的隔离 b4 Worktree"
                        }
                        aria-pressed={transport === "b4_send"}
                        className={`seg-btn text-[11.5px] py-0.5 px-2.5 disabled:opacity-40 disabled:cursor-not-allowed ${
                          transport === "b4_send" ? "active" : ""
                        }`}
                        onClick={() => setTransport("b4_send")}
                      >
                        b4 send
                      </button>
                    </div>
                  </div>
                )}

                <dl className="grid grid-cols-1 sm:grid-cols-[110px_1fr] gap-y-1.5 gap-x-3">
                  <dt className="text-[#86868B]">发送通道</dt>
                  <dd className="font-mono-code text-[#1D1D1F]">
                    {transport === "b4_send" ? "b4 send" : "git send-email"}
                  </dd>
                  <dt className="text-[#86868B]">To</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.to.length > 0 ? payload.to.join(", ") : "（空）"}
                  </dd>
                  <dt className="text-[#86868B]">Cc</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.cc.length > 0 ? payload.cc.join(", ") : "（无）"}
                  </dd>
                  {payload.in_reply_to && (
                    <>
                      <dt className="text-[#86868B]">In-Reply-To</dt>
                      <dd className="font-mono-code text-[#1D1D1F] break-all">
                        {payload.in_reply_to}
                      </dd>
                    </>
                  )}
                  <dt className="text-[#86868B]">补丁数量</dt>
                  <dd className="font-mono-code text-[#1D1D1F]">
                    {payload.patches.length}
                    {payload.total_patches !== undefined &&
                    payload.total_patches !== payload.patches.length
                      ? `（原系列共 ${payload.total_patches} 个）`
                      : ""}
                    {payload.cover_letter ? " + Cover Letter" : ""}
                  </dd>
                  {payload.trailers.length > 0 && (
                    <>
                      <dt className="text-[#86868B]">Trailers</dt>
                      <dd className="font-mono-code text-[#1D1D1F] space-y-0.5">
                        {payload.trailers.map((t, idx) => (
                          <div key={`${t.key}:${idx}`}>
                            {t.key}: {t.value}
                          </div>
                        ))}
                      </dd>
                    </>
                  )}
                </dl>

                {payload.cover_letter && (
                  <div className="space-y-1">
                    <div className="text-[11px] font-medium text-[#6E6E73]">
                      Cover Letter 预览
                    </div>
                    <pre className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] px-3 py-2 font-mono-code text-[11.5px] leading-[1.55] text-[#1D1D1F] overflow-x-auto whitespace-pre-wrap max-h-[180px]">
                      {payload.cover_letter}
                    </pre>
                  </div>
                )}

                <div className="space-y-1">
                  <div className="text-[11px] font-medium text-[#6E6E73]">
                    有序补丁列表（{payload.patches.length}）
                  </div>
                  <ol className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] divide-y divide-black/[0.05] max-h-[180px] overflow-y-auto">
                    {payload.patches.map((patch) => (
                      <li
                        key={patch.index}
                        className="px-3 py-1.5 font-mono-code text-[11.5px] text-[#1D1D1F]"
                      >
                        [{patch.index}/{payload.total_patches ?? payload.patches.length}]{" "}
                        {patch.subject}
                      </li>
                    ))}
                  </ol>
                </div>
              </div>
            )}

            {payload.kind === "github_pr_review" && (
              <div className="space-y-3 text-[12px]">
                <dl className="grid grid-cols-1 sm:grid-cols-[110px_1fr] gap-y-1.5 gap-x-3">
                  <dt className="text-[#86868B]">目标 PR</dt>
                  <dd className="font-mono-code text-[#1D1D1F]">
                    {payload.repo_slug} #{payload.pr_number}
                  </dd>
                  <dt className="text-[#86868B]">Head SHA</dt>
                  <dd className="font-mono-code text-[#1D1D1F] break-all">
                    {payload.head_sha}
                  </dd>
                  <dt className="text-[#86868B]">Review 决定</dt>
                  <dd>
                    <span
                      className={`inline-flex items-center px-2 py-0.5 rounded-[5px] text-[11px] font-medium ${
                        payload.decision === "approve"
                          ? "bg-[#F2FBF4] text-[#1A7F37]"
                          : payload.decision === "request_changes"
                            ? "bg-[#FFF1F0] text-[#CF222E]"
                            : "bg-[#F0F7FF] text-[#0058B3]"
                      }`}
                    >
                      {decisionLabel(payload.decision)}
                    </span>
                  </dd>
                  <dt className="text-[#86868B]">行内评论</dt>
                  <dd className="text-[#1D1D1F]">
                    {payload.inline_comments.length} 条
                  </dd>
                </dl>

                <div className="space-y-1">
                  <div className="text-[11px] font-medium text-[#6E6E73]">
                    Review 总结
                  </div>
                  <pre className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] px-3 py-2 text-[12px] leading-[1.6] text-[#1D1D1F] whitespace-pre-wrap max-h-[140px] overflow-y-auto">
                    {payload.summary || "（无顶层总结）"}
                  </pre>
                </div>

                {payload.inline_comments.length > 0 && (
                  <div className="space-y-1.5">
                    <div className="text-[11px] font-medium text-[#6E6E73]">
                      行内评论预览（{payload.inline_comments.length}）
                    </div>
                    <ul className="rounded-[8px] border border-black/[0.06] bg-[#FAFAFC] divide-y divide-black/[0.05] max-h-[200px] overflow-y-auto">
                      {payload.inline_comments.map((c, idx) => (
                        <li
                          key={`${c.file_path}:${c.start_line}:${idx}`}
                          className="px-3 py-2 space-y-1"
                        >
                          <div className="font-mono-code text-[11px] text-[#0058B3]">
                            {c.file_path}:
                            {c.end_line !== undefined && c.end_line > c.start_line
                              ? `${c.start_line}-${c.end_line}`
                              : c.start_line}{" "}
                            ({c.diff_side})
                          </div>
                          <p className="text-[11.5px] text-[#1D1D1F] whitespace-pre-wrap">
                            {c.body}
                          </p>
                        </li>
                      ))}
                    </ul>
                  </div>
                )}
              </div>
            )}
          </section>

          {submitError && (
            <div
              role="alert"
              className={`rounded-[10px] border px-4 py-3 space-y-2 text-[12px] ${
                staleHeadDetected
                  ? "border-[#FF9500]/45 bg-[#FFF8EB] text-[#8A4B00]"
                  : "border-[#CF222E]/25 bg-[#FFF3F2] text-[#7C1D24]"
              }`}
            >
              <div className="flex items-start gap-2 font-semibold">
                <AlertTriangle className="w-4 h-4 shrink-0 mt-0.5" />
                <span>
                  {staleHeadDetected
                    ? "PR HEAD SHA 已变更，已阻止提交至过期提交"
                    : "发送 / 提交失败"}
                </span>
              </div>
              <p className="whitespace-pre-wrap">{submitError}</p>
              {staleHeadDetected && onRecheckStaleHead && (
                <button
                  type="button"
                  className="px-3 py-1 rounded-[6px] bg-[#1D1D1F] text-white text-[11.5px] font-medium hover:bg-[#0071E3] cursor-pointer"
                  onClick={() => {
                    onClose();
                    onRecheckStaleHead();
                  }}
                >
                  重新检查并迁移到最新 HEAD
                </button>
              )}
            </div>
          )}
        </div>

        <div className="px-5 py-3.5 hairline-t bg-white/95 flex flex-wrap items-center justify-between gap-3 shrink-0">
          <p className="text-[11px] text-[#86868B]">
            确认将向守护进程申请单次 token 并立即执行外部发送；编辑草稿会使本次确认失效。
          </p>
          <div className="flex items-center gap-2 shrink-0">
            <button
              type="button"
              disabled={submitting}
              className="px-3.5 py-1.5 rounded-[8px] border border-black/[0.1] bg-white hover:bg-[#F5F5F7] text-[12.5px] font-medium text-[#1D1D1F] cursor-pointer disabled:opacity-40"
              onClick={onClose}
            >
              取消
            </button>
            <button
              type="button"
              disabled={!canConfirm}
              className="px-4 py-1.5 rounded-[8px] bg-[#1D1D1F] hover:bg-[#0071E3] text-white text-[12.5px] font-medium inline-flex items-center gap-1.5 cursor-pointer disabled:opacity-40 disabled:cursor-not-allowed transition-colors"
              onClick={() => void handleConfirm()}
            >
              {submitting ? (
                <Loader2 className="w-3.5 h-3.5 animate-spin" />
              ) : (
                <Send className="w-3.5 h-3.5" />
              )}
              <span>{submitting ? "正在授权并发送…" : resolvedConfirmLabel}</span>
            </button>
          </div>
        </div>
      </div>
    </div>
  );
}
