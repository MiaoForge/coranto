import { describe, expect, it, vi } from "vitest";
import { render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { UnreadUpdatesToast } from "../components/UnreadUpdatesToast";
import { DiscussionTab } from "../components/DiscussionTab";
import type { InboxItemSummaryDto, ItemDiscussionResponse } from "../generated";

const ITEM: InboxItemSummaryDto = {
  id: "item-1",
  repo_id: "repo-1",
  repo_slug: "llvm/llvm-project",
  repo_display_name: "LLVM",
  protocol: "github_pr",
  external_id: "pr:42",
  role: "authored",
  title: "Fix clang frontend diagnostics",
  author_name: "Alice",
  latest_revision: "abc1234",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 5,
  pr_number: 42,
  has_unread_updates: true,
  unread_comment_count: 2,
  has_new_commits: true,
  last_seen_updated_at: 1000,
  created_at: 900,
  updated_at: 2000,
};

describe("Unread updates toast and discussion divider", () => {
  it("renders floating unread alert, jumps to PR, and supports dismiss and mark-all-read", async () => {
    const user = userEvent.setup();
    const onOpenItem = vi.fn();
    const onViewAllUnread = vi.fn();
    const onMarkAllRead = vi.fn();

    render(
      <UnreadUpdatesToast
        items={[ITEM]}
        total={1}
        selectedItemId={null}
        onOpenItem={onOpenItem}
        onViewAllUnread={onViewAllUnread}
        onMarkAllRead={onMarkAllRead}
      />,
    );

    expect(screen.getByText("与我相关有 1 条新动态")).toBeVisible();
    expect(screen.getByText("+2 新讨论 · 有新提交")).toBeVisible();

    await user.click(screen.getByRole("button", { name: /Fix clang frontend diagnostics.*llvm\/llvm-project#42/ }));
    expect(onOpenItem).toHaveBeenCalledWith(ITEM);

    await user.click(screen.getByRole("button", { name: "收起" }));
    expect(screen.queryByText("查看全部未读")).toBeNull();
    await user.click(screen.getByRole("button", { name: /与我相关有 1 条新动态/ }));
    expect(screen.getByText("查看全部未读")).toBeVisible();

    await user.click(screen.getByText("查看全部未读"));
    expect(onViewAllUnread).toHaveBeenCalledTimes(1);

    await user.click(screen.getByText("全部标为已读"));
    expect(onMarkAllRead).toHaveBeenCalledWith(["item-1"]);
    expect(screen.queryByText("与我相关有 1 条新动态")).toBeNull();
  });

  it("marks messages posted after lastSeenUpdatedAt in DiscussionTab", () => {
    const discussion: ItemDiscussionResponse = {
      item_id: "item-1",
      protocol: "github_pr",
      messages: [
        {
          id: "c1",
          author_name: "Alice",
          author_login: "alice",
          body: "Older comment",
          sent_at: 900,
          depth: 0,
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        {
          id: "c2",
          author_name: "Bob",
          author_login: "bob",
          body: "Fresh review reply",
          sent_at: 1500,
          depth: 0,
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
    };

    render(
      <QueryClientProvider client={new QueryClient()}>
        <DiscussionTab
          protocol="github_pr"
          itemId="item-1"
          latestRevision="abc1234"
          lastSeenUpdatedAt={1000}
          detail={null}
          discussion={discussion}
          isLoading={false}
          errorMessage={null}
          onJumpToCode={vi.fn()}
          onReplyToFloor={vi.fn()}
        />
      </QueryClientProvider>,
    );

    expect(screen.getByRole("separator", { name: "上次查看后的新消息" })).toBeVisible();
    expect(screen.getByText("新")).toBeVisible();
  });
});
