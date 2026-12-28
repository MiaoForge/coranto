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
});
