import { render, screen, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { apiClient } from "../api/client";
import { DiscussionTab } from "../components/DiscussionTab";
import type {
  AuthorIterationResultDto,
  B4TrailersUpdateResponse,
  ItemDetailResponse,
} from "../generated";

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

const AUTHORED_DETAIL: ItemDetailResponse = {
  item: {
    id: "ml-1",
    repo_id: "repo-linux",
    repo_slug: "linux",
    repo_display_name: "Linux",
    protocol: "mailing_list",
    external_id: "series-1",
    role: "authored",
    title: "riscv: fix probe return code",
    author_name: "Ada",
    author_email: "ada@example.org",
    latest_revision: "v3",
    status: "open",
    triage_state: "inbox",
    message_or_comment_count: 1,
    created_at: 1_700_000_000,
    updated_at: 1_700_000_100,
  },
  mail_message_count: 1,
  pr_comment_count: 0,
  pr_check_count: 0,
  navigation_targets: [],
  author_checklist: {
    item_id: "ml-1",
    protocol: "mailing_list",
    failing_check_count: 1,
    feedback_comment_count: 1,
    entries: [
      {
        id: "check:ci-1",
        kind: "failing_check",
        title: "ci/kunit",
        body: "KUnit suite failed on riscv64 defconfig",
        source_id: "ci-1",
        is_resolved: false,
        is_outdated: false,
        timestamp: 1_700_000_040,
        file_refs: [],
      },
      {
        id: "reply:r-1@example.org",
        kind: "reviewer_reply",
        title: "Return -EINVAL on empty mask",
        author: "Palmer Dabbelt",
        body: "Please check driver.c:12",
        source_id: "r-1@example.org",
        file_path: "driver.c",
        start_line: 12,
        is_resolved: false,
        is_outdated: false,
        timestamp: 1_700_000_050,
        file_refs: [],
      },
    ],
  },
};

const ITERATION_RESPONSE: AuthorIterationResultDto = {
  item_id: "ml-1",
  protocol: "mailing_list",
  version_bump: {
    protocol: "mailing_list",
    previous_revision: "v3",
    next_revision: "v4",
  },
  changelog_text:
    "Changes since v3:\n - Return -EINVAL on empty mask (Palmer Dabbelt, driver.c:12)",
  draft_id: "draft-author-ml-1",
  human_edit_audit_id: 2,
  ai_suggestion_audit_id: 1,
  worktree_path: "/home/u/.coranto/wt/linux/ml-1",
  modified_files: ["driver.c"],
  verification: {
    passed: true,
    exit_code: 0,
    command_label: "kunit check",
    digest_sha256: "a".repeat(64),
    summary: "kunit check passed (exit 0)",
    provenance: "local_daemon_verified",
  },
  agent_summary: "Updated driver.c.",
  addressed_feedback_count: 1,
  rejected_actions: [],
  trailers: [],
  never_pushed_or_sent: true,
};

const TRAILERS_RESPONSE: B4TrailersUpdateResponse = {
  item_id: "ml-1",
  worktree_path: "/home/u/.coranto/wt/linux/ml-1",
  trailers: [
    {
      key: "Reviewed-by",
      value: "Palmer Dabbelt <palmer@dabbelt.com>",
      provenance: "community_collected_via_b4",
      commit_sha: "abc123",
    },
    {
      key: "Tested-by",
      value: "Community CI <ci@linux.org>",
      provenance: "community_collected_via_b4",
      commit_sha: "abc123",
    },
    {
      key: "Tested-by",
      value: "Local Daemon <local@coranto>",
      provenance: "local_daemon_verified",
    },
  ],
  community_count: 2,
  local_verified_count: 1,
  human_manual_count: 0,
  raw_output_summary: "Updated 1 commit",
  audit_id: 3,
  updated_at: 1_700_000_200,
};

describe("Author Checklist iteration controls (M3.2)", () => {
  beforeEach(() => {
    apiClient.setCsrfToken("csrf-test");
  });

  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("allows checking feedback items, triggers fix+bump, shows editable changelog, and renders provenance badges", async () => {
    const user = userEvent.setup();
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async (input, init) => {
        const url = typeof input === "string" ? input : input.toString();
        if (url === "/api/v1/items/ml-1/author/iterate") {
          const body: unknown = JSON.parse(String(init?.body ?? "{}"));
          expect(body).toEqual(
            expect.objectContaining({
              selected_feedback_ids: ["reply:r-1@example.org"],
            }),
          );
          return jsonResponse(ITERATION_RESPONSE);
        }
        if (url === "/api/v1/items/ml-1/author/trailers/update") {
          return jsonResponse(TRAILERS_RESPONSE);
        }
        return jsonResponse({ code: "not_found", message: url }, 404);
      });

    render(
      <DiscussionTab
        protocol="mailing_list"
        itemId="ml-1"
        latestRevision="v3"
        detail={AUTHORED_DETAIL}
        discussion={{ item_id: "ml-1", protocol: "mailing_list", messages: [] }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );

    const checklist = screen.getByLabelText("作者迭代清单");
    const ciCheckbox = within(checklist).getByRole("checkbox", {
      name: "选择意见：ci/kunit",
    });
    expect(ciCheckbox).toBeChecked();
    await user.click(ciCheckbox);
    expect(ciCheckbox).not.toBeChecked();

    await user.click(
      within(checklist).getByRole("button", {
        name: "Let Agent fix per feedback & bump version",
      }),
    );

    const resultBox = await within(checklist).findByLabelText("作者迭代结果");
    expect(resultBox).toHaveTextContent("v3");
    expect(resultBox).toHaveTextContent("v4");
    expect(resultBox).toHaveTextContent("本地验证");

    const changelogInput = within(resultBox).getByLabelText<HTMLTextAreaElement>(
      "生成的 Changelog",
    );
    expect(changelogInput.value).toContain("Changes since v3:");
    await user.type(changelogInput, "\n - Verified edge case");
    expect(changelogInput.value).toContain("Verified edge case");

    await user.click(
      within(checklist).getByRole("button", {
        name: "Sync community trailers (b4 trailers -u)",
      }),
    );

    const trailersBox =
      await within(checklist).findByLabelText("已收集的 Trailers");
    expect(trailersBox).toHaveTextContent("Reviewed-by: Palmer Dabbelt");
    expect(trailersBox).toHaveTextContent("社区回填");
    expect(trailersBox).toHaveTextContent("Local Daemon <local@coranto>");
    expect(trailersBox).toHaveTextContent("本地验证");
    expect(trailersBox).toHaveTextContent("人工填写 0");
    expect(fetchSpy).toHaveBeenCalledTimes(2);
  });

  it("ignores stale responses when switching items and preserves checkboxes across refetch", async () => {
    const user = userEvent.setup();
    let resolveItemA!: (res: Response) => void;
    const itemAPromise = new Promise<Response>((resolve) => {
      resolveItemA = resolve;
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/items/ml-1/author/iterate") {
        return itemAPromise;
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const { rerender } = render(
      <DiscussionTab
        protocol="mailing_list"
        itemId="ml-1"
        latestRevision="v3"
        detail={AUTHORED_DETAIL}
        discussion={{ item_id: "ml-1", protocol: "mailing_list", messages: [] }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );

    const ciCheckbox = screen.getByRole("checkbox", {
      name: "选择意见：ci/kunit",
    });
    await user.click(ciCheckbox);
    expect(ciCheckbox).not.toBeChecked();

    // Background refetch producing a new array/object reference with same IDs keeps unchecked state!
    rerender(
      <DiscussionTab
        protocol="mailing_list"
        itemId="ml-1"
        latestRevision="v3"
        detail={{
          ...AUTHORED_DETAIL,
          author_checklist: {
            ...AUTHORED_DETAIL.author_checklist!,
            entries: [...AUTHORED_DETAIL.author_checklist!.entries],
          },
        }}
        discussion={{ item_id: "ml-1", protocol: "mailing_list", messages: [] }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );
    expect(
      screen.getByRole("checkbox", { name: "选择意见：ci/kunit" }),
    ).not.toBeChecked();

    // Start slow iteration on ml-1, switch to ml-2, then resolve ml-1.
    await user.click(
      screen.getByRole("button", {
        name: "Let Agent fix per feedback & bump version",
      }),
    );

    const detailB: ItemDetailResponse = {
      ...AUTHORED_DETAIL,
      item: { ...AUTHORED_DETAIL.item, id: "ml-2", title: "item B" },
      author_checklist: {
        ...AUTHORED_DETAIL.author_checklist!,
        item_id: "ml-2",
      },
    };
    rerender(
      <DiscussionTab
        protocol="mailing_list"
        itemId="ml-2"
        latestRevision="v3"
        detail={detailB}
        discussion={{ item_id: "ml-2", protocol: "mailing_list", messages: [] }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );

    // ml-2 must NOT show ml-1's loading state.
    expect(
      screen.getByRole("button", {
        name: "Let Agent fix per feedback & bump version",
      }),
    ).toBeEnabled();

    resolveItemA(jsonResponse(ITERATION_RESPONSE));
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.queryByLabelText("作者迭代结果")).not.toBeInTheDocument();
  });

  it("shows alert when daemon rejects forbidden agent action", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      jsonResponse(
        {
          code: "author_gate_blocked",
          message: "author guardrail blocked git push",
        },
        403,
      ),
    );

    render(
      <DiscussionTab
        protocol="mailing_list"
        itemId="ml-1"
        latestRevision="v3"
        detail={AUTHORED_DETAIL}
        discussion={{ item_id: "ml-1", protocol: "mailing_list", messages: [] }}
        isLoading={false}
        errorMessage={null}
        onJumpToCode={vi.fn()}
        onReplyToFloor={vi.fn()}
      />,
    );

    await user.click(
      screen.getByRole("button", {
        name: "Let Agent fix per feedback & bump version",
      }),
    );
    expect(await screen.findByRole("alert")).toHaveTextContent(
      "author guardrail blocked git push",
    );
  });
});
