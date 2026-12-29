import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { SeriesPrepModal } from "../components/SeriesPrepModal";
import type {
  InboxItemSummaryDto,
  SaveCoverLetterResponse,
  SeriesCheckpatchResponse,
  SeriesMaintainersResponse,
  SeriesPreflightResponse,
  SeriesPrepResponse,
  SeriesReorderResponse,
} from "../generated";

const MAIL_ITEM: InboxItemSummaryDto = {
  id: "ml-1",
  repo_id: "repo-1",
  repo_slug: "linux/kernel",
  repo_display_name: "Linux",
  protocol: "mailing_list",
  external_id: "series-26",
  role: "authored",
  title: "sched: improve fairness",
  author_name: "Alice",
  author_email: "alice@example.com",
  latest_revision: "v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 2,
  created_at: 1699990000,
  updated_at: 1700000000,
};

const PREP_RESPONSE: SeriesPrepResponse = {
  item_id: "ml-1",
  worktree_available: true,
  worktree_path: "/home/user/.coranto/wt/linux/ml-1",
  base_commit: "0123456789abcdef0123456789abcdef01234567",
  commits: [
    {
      oid: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
      index: 1,
      total: 2,
      subject: "alpha: add helper",
      author: "Alice <alice@example.com>",
      trailers: [{ key: "Reviewed-by", value: "Bob <bob@example.com>" }],
    },
    {
      oid: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
      index: 2,
      total: 2,
      subject: "beta: add worker",
      author: "Alice <alice@example.com>",
      trailers: [],
    },
  ],
  cover_letter: {
    subject: "sched: improve fairness",
    version: 2,
    body_72col: "Short summary.",
    changelog: [{ version: "v2", notes: "- Add test" }],
    to: ["Linus <torvalds@linux-foundation.org>"],
    cc: ["linux-kernel@vger.kernel.org"],
    trailers: [],
  },
  tools: {
    b4: { available: true, source: "system" },
    get_maintainer: { available: true, source: "worktree" },
    checkpatch: { available: true, source: "worktree" },
  },
};

function renderModal(item: InboxItemSummaryDto | null = MAIL_ITEM) {
  const client = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  return render(
    <QueryClientProvider client={client}>
      <SeriesPrepModal open={true} item={item} onClose={vi.fn()} />
    </QueryClientProvider>,
  );
}

describe("SeriesPrepModal", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
  });

  it("edits cover letter with 72-column warning, changelog, and saves draft", async () => {
    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue(PREP_RESPONSE);
    const saveRes: SaveCoverLetterResponse = {
      draft_id: "cover-letter:ml-1",
      audit_id: 42,
      cover_letter: PREP_RESPONSE.cover_letter,
      line_warnings: [
        {
          code: "line_exceeds_72_cols",
          field: "body_72col:line_1",
          severity: "warning",
          message: "line is 80 columns",
        },
      ],
    };
    const saveSpy = vi
      .spyOn(apiClient, "saveCoverLetter")
      .mockResolvedValue(saveRes);

    renderModal();

    const bodyInput = await screen.findByLabelText("Cover Letter 正文");
    await screen.findByDisplayValue("Short summary.");
    fireEvent.change(bodyInput, { target: { value: "x".repeat(80) } });
    expect(screen.getByText("1 行超过 72 列")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "保存 Cover Letter 草稿" }));
    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText(/audit #42/)).toBeInTheDocument();
  });

  it("reorders commits with up/down buttons and applies permutation", async () => {
    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue(PREP_RESPONSE);
    const reorderRes: SeriesReorderResponse = {
      method: "git_cherry_pick",
      b4_prep_detected: true,
      audit_id: 77,
      commits: [
        { ...PREP_RESPONSE.commits[1]!, index: 1, total: 2 },
        { ...PREP_RESPONSE.commits[0]!, index: 2, total: 2 },
      ],
    };
    const reorderSpy = vi
      .spyOn(apiClient, "reorderSeries")
      .mockResolvedValue(reorderRes);

    renderModal();
    await screen.findByLabelText("Cover Letter 正文");

    fireEvent.click(screen.getByRole("tab", { name: /调序/ }));
    expect(screen.getByText("alpha: add helper")).toBeInTheDocument();
    expect(screen.getByText("beta: add worker")).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "上移补丁 beta: add worker" }),
    );
    fireEvent.click(screen.getByRole("button", { name: "应用新顺序" }));

    await waitFor(() => {
      expect(reorderSpy).toHaveBeenCalledWith("ml-1", {
        ordered_oids: [
          "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
          "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        ],
        base_commit: undefined,
      });
    });
    expect(await screen.findByText(/audit #77/)).toBeInTheDocument();
  });

  it("runs get_maintainer, checkpatch, and read-only preflight dry-run preview", async () => {
    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue(PREP_RESPONSE);

    const maintRes: SeriesMaintainersResponse = {
      available: true,
      to: [
        {
          name: "Alice Maint",
          email: "alice@example.com",
          formatted: "Alice Maint <alice@example.com>",
          roles: ["maintainer:SCHED"],
        },
      ],
      cc: [
        {
          email: "linux-kernel@vger.kernel.org",
          formatted: "linux-kernel@vger.kernel.org",
          roles: ["open list"],
        },
      ],
      raw_count: 2,
    };
    vi.spyOn(apiClient, "runSeriesMaintainers").mockResolvedValue(maintRes);

    const cpRes: SeriesCheckpatchResponse = {
      available: true,
      patches_checked: 2,
      error_count: 0,
      warning_count: 1,
      check_count: 0,
      diagnostics: [
        {
          patch_index: 1,
          file: "alpha.c",
          line: 12,
          severity: "warning",
          rule: "LINE_LENGTH",
          message: "line length exceeds 80 columns",
        },
      ],
    };
    vi.spyOn(apiClient, "runSeriesCheckpatch").mockResolvedValue(cpRes);

    const preflightRes: SeriesPreflightResponse = {
      ok: true,
      payload_sha256: "abcdef0123456789abcdef0123456789abcdef0123456789abcdef0123456789",
      dry_run_audit_id: 99,
      errors: [],
      warnings: [],
      payload: {
        kind: "mailing_list_series",
        item_id: "ml-1",
        cover_letter: "Subject: [PATCH v2 0/2] sched: improve fairness\n\nShort summary.\n",
        patches: [
          { index: 1, subject: "[PATCH 1/2] alpha: add helper", body: "patch 1" },
          { index: 2, subject: "[PATCH 2/2] beta: add worker", body: "patch 2" },
        ],
        to: ["Alice Maint <alice@example.com>"],
        cc: ["linux-kernel@vger.kernel.org"],
        trailers: [],
      },
    };
    vi.spyOn(apiClient, "runSeriesPreflight").mockResolvedValue(preflightRes);

    renderModal();
    await screen.findByLabelText("Cover Letter 正文");

    fireEvent.click(screen.getByRole("tab", { name: "收件人解析" }));
    fireEvent.click(screen.getByRole("button", { name: "运行 get_maintainer.pl" }));
    expect(
      await screen.findByText("Alice Maint <alice@example.com>"),
    ).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "Checkpatch" }));
    fireEvent.click(screen.getByRole("button", { name: "运行 checkpatch.pl" }));
    expect(await screen.findByText("alpha.c:12")).toBeInTheDocument();
    expect(screen.getByText("LINE_LENGTH")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("tab", { name: "预检 Dry-Run" }));
    fireEvent.click(screen.getByRole("button", { name: "运行预检 Dry-Run" }));
    expect(
      await screen.findByText(preflightRes.payload_sha256),
    ).toBeInTheDocument();
    expect(screen.getByText("#99")).toBeInTheDocument();
    // Ensure there is no send/transmit mail button.
    expect(
      screen.queryByRole("button", { name: /发送邮件|Send/i }),
    ).not.toBeInTheDocument();
  });

  it("preserves quoted commas on save and deduplicates maintainers by email", async () => {
    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue({
      ...PREP_RESPONSE,
      cover_letter: {
        ...PREP_RESPONSE.cover_letter,
        to: ["alice@example.com"],
        cc: [],
      },
    });
    const saveSpy = vi.spyOn(apiClient, "saveCoverLetter").mockResolvedValue({
      draft_id: "cover-letter:ml-1",
      audit_id: 50,
      cover_letter: PREP_RESPONSE.cover_letter,
      line_warnings: [],
    });
    vi.spyOn(apiClient, "runSeriesMaintainers").mockResolvedValue({
      available: true,
      to: [
        {
          name: "Alice Maint",
          email: "ALICE@example.com",
          formatted: "Alice Maint <ALICE@example.com>",
          roles: ["maintainer:SCHED"],
        },
        {
          name: "\"Doe, Bob\"",
          email: "bob@example.com",
          formatted: "\"Doe, Bob\" <bob@example.com>",
          roles: ["maintainer:SCHED"],
        },
      ],
      cc: [],
      raw_count: 2,
    });

    renderModal();
    await screen.findByDisplayValue("alice@example.com");

    fireEvent.click(screen.getByRole("tab", { name: "收件人解析" }));
    fireEvent.click(screen.getByRole("button", { name: "运行 get_maintainer.pl" }));
    await screen.findByText("Alice Maint <ALICE@example.com>");
    fireEvent.click(screen.getByRole("button", { name: "合并到 Cover Letter" }));

    fireEvent.click(screen.getByRole("tab", { name: "Cover Letter" }));
    fireEvent.click(screen.getByRole("button", { name: "保存 Cover Letter 草稿" }));

    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
    });
    const savedPayload = saveSpy.mock.calls[0]?.[1];
    // Existing bare `alice@example.com` prevented duplicating `Alice Maint <ALICE@example.com>`,
    // and quoted `"Doe, Bob" <bob@example.com>` stayed intact as a single recipient!
    expect(savedPayload?.to).toEqual([
      "alice@example.com",
      "\"Doe, Bob\" <bob@example.com>",
    ]);
  });

  it("clears stale state and disables actions when switching items while loading", async () => {
    const itemB: InboxItemSummaryDto = {
      ...MAIL_ITEM,
      id: "ml-2",
      external_id: "series-27",
      title: "mm: second series",
    };

    let resolveB: ((res: SeriesPrepResponse) => void) | undefined;
    vi.spyOn(apiClient, "getSeriesPrep").mockImplementation((id) => {
      if (id === "ml-1") {
        return Promise.resolve(PREP_RESPONSE);
      }
      return new Promise<SeriesPrepResponse>((resolve) => {
        resolveB = resolve;
      });
    });

    const client = new QueryClient({
      defaultOptions: { queries: { retry: false } },
    });
    const { rerender } = render(
      <QueryClientProvider client={client}>
        <SeriesPrepModal open={true} item={MAIL_ITEM} onClose={vi.fn()} />
      </QueryClientProvider>,
    );
    await screen.findByDisplayValue("Short summary.");

    rerender(
      <QueryClientProvider client={client}>
        <SeriesPrepModal open={true} item={itemB} onClose={vi.fn()} />
      </QueryClientProvider>,
    );

    await waitFor(() => {
      const bodyInput = screen.getByLabelText("Cover Letter 正文");
      expect(bodyInput).toHaveValue("");
      expect(bodyInput).toBeDisabled();
    });
    expect(
      screen.getByRole("button", { name: "保存 Cover Letter 草稿" }),
    ).toBeDisabled();

    resolveB?.({
      ...PREP_RESPONSE,
      item_id: "ml-2",
      cover_letter: {
        ...PREP_RESPONSE.cover_letter,
        subject: "mm: second series",
        body_72col: "Item B body.",
      },
    });
    expect(await screen.findByDisplayValue("Item B body.")).toBeInTheDocument();
  });

  it("auto-saves dirty cover letter edits before running preflight and keeps changelog input focus", async () => {
    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue(PREP_RESPONSE);
    const saveSpy = vi.spyOn(apiClient, "saveCoverLetter").mockResolvedValue({
      draft_id: "cover-letter:ml-1",
      audit_id: 88,
      cover_letter: PREP_RESPONSE.cover_letter,
      line_warnings: [],
    });
    const preflightSpy = vi
      .spyOn(apiClient, "runSeriesPreflight")
      .mockResolvedValue({
        ok: true,
        payload_sha256: "0".repeat(64),
        dry_run_audit_id: 101,
        errors: [],
        warnings: [],
        payload: {
          kind: "mailing_list_series",
          item_id: "ml-1",
          patches: [],
          to: [],
          cc: [],
          trailers: [],
        },
      });

    renderModal();
    const clVersion = await screen.findByLabelText("Changelog 版本 1");
    clVersion.focus();
    fireEvent.change(clVersion, { target: { value: "v3" } });
    expect(document.activeElement).toBe(clVersion);

    fireEvent.click(screen.getByRole("tab", { name: "预检 Dry-Run" }));
    fireEvent.click(
      screen.getByRole("button", { name: "保存并运行预检 Dry-Run" }),
    );
    await waitFor(() => {
      expect(saveSpy).toHaveBeenCalledTimes(1);
      expect(preflightSpy).toHaveBeenCalledTimes(1);
    });
    expect(saveSpy.mock.invocationCallOrder[0]).toBeLessThan(
      preflightSpy.mock.invocationCallOrder[0] ?? 0,
    );
  });

  it("sends series, displays partial failure per-message outcomes, and resumes unsent patches with a fresh approval token", async () => {
    const fullSha = "a".repeat(64);
    const resumeSha = "b".repeat(64);
    const originalPayload = {
      kind: "mailing_list_series" as const,
      item_id: "ml-1",
      cover_letter: "Subject: [PATCH v2 0/2] sched: improve fairness\n\nCover.",
      patches: [
        {
          index: 1,
          subject: "[PATCH v2 1/2] alpha: add helper",
          body: "patch 1",
        },
        {
          index: 2,
          subject: "[PATCH v2 2/2] beta: add worker",
          body: "patch 2",
        },
      ],
      to: ["Linus <torvalds@linux-foundation.org>"],
      cc: ["linux-kernel@vger.kernel.org"],
      trailers: [],
      target_revision: "v2",
    };
    const unsentPayload = {
      ...originalPayload,
      cover_letter: undefined,
      total_patches: 2,
      in_reply_to: "<cover-0@coranto.invalid>",
      references: ["<cover-0@coranto.invalid>"],
    };
    const partialDelivery = {
      id: "dlv-series-partial",
      item_id: "ml-1",
      action_kind: "mailing_list_series" as const,
      transport: "git_send_email" as const,
      payload_sha256: fullSha,
      approval_token_id: "atok-1",
      status: "partial_failure" as const,
      total_messages: 3,
      sent_count: 1,
      failed_count: 1,
      error_summary: "SMTP 450 temporary failure on [1/2]",
      created_at: 1700000100,
      updated_at: 1700000105,
      messages: [
        {
          id: "m-0",
          delivery_id: "dlv-series-partial",
          sequence_index: 0,
          label: "[0/2]",
          message_id: "<cover-0@coranto.invalid>",
          subject: "[PATCH v2 0/2] sched: improve fairness",
          recipients: ["Linus <torvalds@linux-foundation.org>"],
          status: "sent" as const,
        },
        {
          id: "m-1",
          delivery_id: "dlv-series-partial",
          sequence_index: 1,
          label: "[1/2]",
          subject: "[PATCH v2 1/2] alpha: add helper",
          recipients: ["Linus <torvalds@linux-foundation.org>"],
          status: "failed" as const,
          error_message: "SMTP 450 temporary failure",
        },
        {
          id: "m-2",
          delivery_id: "dlv-series-partial",
          sequence_index: 2,
          label: "[2/2]",
          subject: "[PATCH v2 2/2] beta: add worker",
          recipients: ["Linus <torvalds@linux-foundation.org>"],
          status: "skipped_after_failure" as const,
        },
      ],
    };
    const resumedDelivery = {
      id: "dlv-series-resumed",
      item_id: "ml-1",
      action_kind: "mailing_list_series" as const,
      transport: "git_send_email" as const,
      payload_sha256: resumeSha,
      approval_token_id: "atok-2",
      status: "sent" as const,
      total_messages: 2,
      sent_count: 2,
      failed_count: 0,
      created_at: 1700000200,
      updated_at: 1700000205,
      messages: [
        {
          id: "rm-1",
          delivery_id: "dlv-series-resumed",
          sequence_index: 0,
          label: "[1/2]",
          subject: "[PATCH v2 1/2] alpha: add helper",
          recipients: ["Linus <torvalds@linux-foundation.org>"],
          status: "sent" as const,
        },
        {
          id: "rm-2",
          delivery_id: "dlv-series-resumed",
          sequence_index: 1,
          label: "[2/2]",
          subject: "[PATCH v2 2/2] beta: add worker",
          recipients: ["Linus <torvalds@linux-foundation.org>"],
          status: "sent" as const,
        },
      ],
    };

    vi.spyOn(apiClient, "getSeriesPrep").mockResolvedValue(PREP_RESPONSE);
    vi.spyOn(apiClient, "listItemOutboundMailDeliveries").mockResolvedValue([]);
    vi.spyOn(apiClient, "runSeriesPreflight").mockResolvedValue({
      ok: true,
      payload_sha256: fullSha,
      dry_run_audit_id: 201,
      errors: [],
      warnings: [],
      payload: originalPayload,
    });
    const approveSpy = vi
      .spyOn(apiClient, "approveOutbound")
      .mockResolvedValueOnce({
        token_id: "atok-1",
        approval_token: "token-initial",
        protocol: "mailing_list",
        action_kind: "mailing_list_series",
        payload_sha256: fullSha,
        created_at: 1700000100,
        expires_at: 1700000400,
        dry_run_audit_id: 201,
      })
      .mockResolvedValueOnce({
        token_id: "atok-2",
        approval_token: "token-resume-fresh",
        protocol: "mailing_list",
        action_kind: "mailing_list_series",
        payload_sha256: resumeSha,
        created_at: 1700000200,
        expires_at: 1700000500,
        dry_run_audit_id: 202,
      });
    const sendSpy = vi
      .spyOn(apiClient, "sendOutboundMail")
      .mockResolvedValue({
        delivery: partialDelivery,
        approval_audit_id: 202,
        outcome_audit_id: 203,
      });
    const resumePreflightSpy = vi
      .spyOn(apiClient, "resumeOutboundMailPreflight")
      .mockResolvedValue({
        delivery_id: "dlv-series-partial",
        transport: "git_send_email",
        original_payload: originalPayload,
        unsent_payload: unsentPayload,
        ok: true,
        payload_sha256: resumeSha,
        dry_run_audit_id: 202,
        errors: [],
        warnings: [],
      });
    const resumeSpy = vi
      .spyOn(apiClient, "resumeOutboundMail")
      .mockResolvedValue({
        delivery: resumedDelivery,
        approval_audit_id: 204,
        outcome_audit_id: 205,
      });

    renderModal();
    await screen.findByDisplayValue("Short summary.");
    fireEvent.click(screen.getByRole("tab", { name: "预检 Dry-Run" }));
    fireEvent.click(screen.getByRole("button", { name: "预检并发送系列" }));

    expect(
      await screen.findByRole("dialog", { name: "确认发送补丁系列" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "确认发送补丁系列" })).not.toHaveTextContent(fullSha);

    fireEvent.click(screen.getByRole("button", { name: "确认并发送补丁系列" }));
    await waitFor(() => {
      expect(sendSpy).toHaveBeenCalledWith({
        approval_token: "token-initial",
        transport: "git_send_email",
        payload: originalPayload,
        options: {
          allow_human_signed_off_by: false,
          allow_human_tested_by: false,
        },
      });
    });

    // Partial failure outcome is displayed with Resume CTA.
    expect(
      await screen.findByText(/投递状态：partial_failure/),
    ).toBeInTheDocument();
    expect(screen.getByText(/SMTP 450 temporary failure on \[1\/2\]/)).toBeInTheDocument();

    fireEvent.click(
      screen.getByRole("button", { name: "继续发送未成功补丁 (Resume)" }),
    );
    await waitFor(() => {
      expect(resumePreflightSpy).toHaveBeenCalledWith("dlv-series-partial", {
        options: {
          allow_human_signed_off_by: false,
          allow_human_tested_by: false,
        },
      });
    });
    expect(
      await screen.findByRole("dialog", {
        name: "确认继续发送未成功补丁 (Resume)",
      }),
    ).toBeInTheDocument();
    expect(screen.getByRole("dialog", { name: "确认继续发送未成功补丁 (Resume)" })).not.toHaveTextContent(resumeSha);

    fireEvent.click(
      screen.getByRole("button", { name: "确认并继续发送未成功补丁" }),
    );
    await waitFor(() => {
      expect(approveSpy).toHaveBeenCalledTimes(2);
      expect(approveSpy).toHaveBeenLastCalledWith({
        payload: unsentPayload,
        expected_payload_sha256: resumeSha,
        options: {
          allow_human_signed_off_by: false,
          allow_human_tested_by: false,
        },
        dry_run_audit_id: 202,
        human_confirmed: true,
      });
      expect(resumeSpy).toHaveBeenCalledWith("dlv-series-partial", {
        approval_token: "token-resume-fresh",
        transport: "git_send_email",
        payload: originalPayload,
        options: {
          allow_human_signed_off_by: false,
          allow_human_tested_by: false,
        },
      });
    });
    expect(await screen.findByText(/投递状态：sent（2\/2 已发送/)).toBeInTheDocument();
  });
});
