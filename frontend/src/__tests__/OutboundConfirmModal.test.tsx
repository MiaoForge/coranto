import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient, CorantoApiError } from "../api/client";
import { OutboundConfirmModal } from "../components/OutboundConfirmModal";
import type {
  OutboundPayloadDto,
  PreSendValidationOptionsDto,
} from "../generated";

const DEFAULT_OPTIONS: PreSendValidationOptionsDto = {
  allow_human_signed_off_by: false,
  allow_human_tested_by: false,
};

const ML_REPLY_PAYLOAD: OutboundPayloadDto = {
  kind: "mailing_list_reply",
  item_id: "ml-1",
  subject: "Re: [PATCH] sched: improve fairness",
  in_reply_to: "msg-0@example.org",
  references: ["msg-0@example.org"],
  to: ["alice@example.org"],
  cc: ["linux-kernel@vger.kernel.org"],
  body_72col: "Looks good to me.",
  trailers: [{ key: "Reviewed-by", value: "Bob <bob@example.org>" }],
  target_revision: "v1",
};

const PR_REVIEW_PAYLOAD: OutboundPayloadDto = {
  kind: "github_pr_review",
  item_id: "pr-1",
  repo_slug: "owner/repo",
  pr_number: 42,
  head_sha: "1111111111111111111111111111111111111111",
  decision: "request_changes",
  summary: "Please address the race condition.",
  inline_comments: [
    {
      file_path: "src/lib.rs",
      diff_side: "RIGHT",
      start_line: 12,
      body: "Use atomic store here.",
    },
  ],
};

describe("OutboundConfirmModal", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("blocks confirmation when daemon preflight fails and displays errors and warnings", async () => {
    const sha = "a".repeat(64);
    const dryRunSpy = vi.spyOn(apiClient, "outboundDryRun").mockResolvedValue({
      ok: false,
      protocol: "mailing_list",
      action_kind: "mailing_list_reply",
      payload_sha256: sha,
      dry_run_audit_id: 11,
      errors: [
        {
          code: "missing_recipient",
          field: "to",
          severity: "error",
          message: "at least one recipient is required",
        },
      ],
      warnings: [
        {
          code: "line_wrap",
          field: "body_72col",
          severity: "warning",
          message: "line 3 exceeds 72 columns",
        },
      ],
    });
    const approveSpy = vi.spyOn(apiClient, "approveOutbound");
    const onExecute = vi.fn().mockResolvedValue(undefined);

    render(
      <OutboundConfirmModal
        open={true}
        title="确认发送 Mailing List 回信"
        payload={ML_REPLY_PAYLOAD}
        options={DEFAULT_OPTIONS}
        onClose={vi.fn()}
        onExecute={onExecute}
      />,
    );

    await waitFor(() => {
      expect(dryRunSpy).toHaveBeenCalledTimes(1);
    });
    expect(
      await screen.findByText(/at least one recipient is required/),
    ).toBeInTheDocument();
    expect(screen.getByText(/line 3 exceeds 72 columns/)).toBeInTheDocument();
    expect(screen.getByTestId("outbound-payload-sha256")).toHaveTextContent(sha);

    const confirmBtn = screen.getByRole("button", { name: "确认并发送回信" });
    expect(confirmBtn).toBeDisabled();
    fireEvent.click(confirmBtn);
    expect(approveSpy).not.toHaveBeenCalled();
    expect(onExecute).not.toHaveBeenCalled();
  });

  it("shows exact outgoing content + SHA-256 and issues a single-use approval token on confirm", async () => {
    const sha = "b".repeat(64);
    const approveSpy = vi.spyOn(apiClient, "approveOutbound").mockResolvedValue({
      token_id: "atok-1",
      approval_token: "single-use-secret-1",
      protocol: "mailing_list",
      action_kind: "mailing_list_reply",
      payload_sha256: sha,
      created_at: 100,
      expires_at: 400,
      dry_run_audit_id: 22,
    });
    const onExecute = vi.fn().mockResolvedValue(undefined);

    render(
      <OutboundConfirmModal
        open={true}
        title="确认发送 Mailing List 回信"
        payload={ML_REPLY_PAYLOAD}
        options={DEFAULT_OPTIONS}
        preflight={{
          ok: true,
          payload_sha256: sha,
          dry_run_audit_id: 22,
          errors: [],
          warnings: [],
        }}
        onClose={vi.fn()}
        onExecute={onExecute}
      />,
    );

    expect(
      screen.getByText("Re: [PATCH] sched: improve fairness"),
    ).toBeInTheDocument();
    expect(screen.getByText("alice@example.org")).toBeInTheDocument();
    expect(
      screen.getByText("linux-kernel@vger.kernel.org"),
    ).toBeInTheDocument();
    expect(screen.getByText("msg-0@example.org")).toBeInTheDocument();
    expect(
      screen.getByText("Reviewed-by: Bob <bob@example.org>"),
    ).toBeInTheDocument();
    expect(screen.getByText("Looks good to me.")).toBeInTheDocument();
    expect(screen.getByTestId("outbound-payload-sha256")).toHaveTextContent(sha);

    fireEvent.click(screen.getByRole("button", { name: "确认并发送回信" }));

    await waitFor(() => {
      expect(approveSpy).toHaveBeenCalledWith({
        payload: ML_REPLY_PAYLOAD,
        expected_payload_sha256: sha,
        options: DEFAULT_OPTIONS,
        dry_run_audit_id: 22,
        human_confirmed: true,
      });
      expect(onExecute).toHaveBeenCalledWith({
        approvalToken: "single-use-secret-1",
        payloadSha256: sha,
        transport: "git_send_email",
      });
    });
  });

  it("alerts on stale HEAD SHA errors and triggers the recheck callback", async () => {
    const sha = "c".repeat(64);
    vi.spyOn(apiClient, "approveOutbound").mockResolvedValue({
      token_id: "atok-2",
      approval_token: "single-use-secret-2",
      protocol: "github_pr",
      action_kind: "github_pr_review",
      payload_sha256: sha,
      created_at: 100,
      expires_at: 400,
      dry_run_audit_id: 33,
    });
    const onExecute = vi
      .fn()
      .mockRejectedValue(
        new CorantoApiError(
          409,
          "stale_head_sha",
          "PR head SHA changed from 11111111 to 22222222",
        ),
      );
    const onClose = vi.fn();
    const onRecheck = vi.fn();

    render(
      <OutboundConfirmModal
        open={true}
        title="确认提交 GitHub PR Review"
        payload={PR_REVIEW_PAYLOAD}
        options={DEFAULT_OPTIONS}
        preflight={{
          ok: true,
          payload_sha256: sha,
          dry_run_audit_id: 33,
          errors: [],
          warnings: [],
        }}
        onClose={onClose}
        onExecute={onExecute}
        onRecheckStaleHead={onRecheck}
      />,
    );

    expect(screen.getByText("owner/repo #42")).toBeInTheDocument();
    expect(screen.getByText("Request changes")).toBeInTheDocument();
    expect(screen.getByText(/Use atomic store here\./)).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "确认并提交 GitHub Review" }),
    );

    expect(
      await screen.findByText(/PR HEAD SHA 已变更，已阻止提交至过期提交/),
    ).toBeInTheDocument();
    fireEvent.click(
      screen.getByRole("button", { name: "重新检查并迁移到最新 HEAD" }),
    );
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(onRecheck).toHaveBeenCalledTimes(1);
  });
});
