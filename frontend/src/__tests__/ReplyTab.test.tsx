import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { within, act, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import type {
  DraftInlineCommentDto,
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
  MailTrailer,
  ReplyDraftDto,
  SaveReplyDraftRequest,
} from "../generated";
import { useMarginStore } from "../store/marginStore";
import { useUiStore } from "../store/uiStore";
import { resetDraftQueueForTests } from "../utils/draftQueue";
import { marginScopeKey } from "../utils/marginLayout";
import {
  applyPrTargetedReply,
  buildMailingListQuoteBlock,
  buildMailingListReplyBody,
  findDefaultMlRootMessage,
  migratePrInlineComments,
  splitPersistedMlSections,
  syncPrInlineComments,
  wrap72,
} from "../utils/replyComposer";

class MockWebSocket {
  static readonly OPEN = 1;
  readyState = MockWebSocket.OPEN;
  addEventListener() {}
  send() {}
  close() {}
}

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isStringArray(value: unknown): value is string[] {
  return Array.isArray(value) && value.every((v) => typeof v === "string");
}

function isMailTrailerArray(value: unknown): value is MailTrailer[] {
  return (
    Array.isArray(value) &&
    value.every(
      (v) =>
        isRecord(v) &&
        typeof v["key"] === "string" &&
        typeof v["value"] === "string",
    )
  );
}

function isInlineCommentArray(value: unknown): value is DraftInlineCommentDto[] {
  return (
    Array.isArray(value) &&
    value.every(
      (v) =>
        isRecord(v) &&
        typeof v["file_path"] === "string" &&
        (v["diff_side"] === "LEFT" || v["diff_side"] === "RIGHT") &&
        typeof v["start_line"] === "number" &&
        typeof v["body"] === "string",
    )
  );
}

function decodeSaveRequestBody(raw: BodyInit | null | undefined): SaveReplyDraftRequest {
  if (typeof raw !== "string") {
    throw new Error("Expected string JSON request body");
  }
  const parsed: unknown = JSON.parse(raw);
  if (!isRecord(parsed)) {
    throw new Error("Expected JSON object");
  }
  const to = parsed["to"];
  const cc = parsed["cc"];
  const bodyText = parsed["body_text"];
  const inlineComments = parsed["inline_comments"];
  const trimContext = parsed["trim_context"];
  const trailers = parsed["trailers"];
  if (
    !isStringArray(to) ||
    !isStringArray(cc) ||
    typeof bodyText !== "string" ||
    !isInlineCommentArray(inlineComments) ||
    typeof trimContext !== "boolean" ||
    !isMailTrailerArray(trailers)
  ) {
    throw new Error("Invalid SaveReplyDraftRequest shape");
  }
  const reviewDecisionRaw = parsed["review_decision"];
  const reviewDecision =
    reviewDecisionRaw === "comment" ||
    reviewDecisionRaw === "approve" ||
    reviewDecisionRaw === "request_changes"
      ? reviewDecisionRaw
      : undefined;
  return {
    target_revision:
      typeof parsed["target_revision"] === "string"
        ? parsed["target_revision"]
        : undefined,
    target_message_id:
      typeof parsed["target_message_id"] === "string"
        ? parsed["target_message_id"]
        : undefined,
    reply_to_addr:
      typeof parsed["reply_to_addr"] === "string"
        ? parsed["reply_to_addr"]
        : undefined,
    subject:
      typeof parsed["subject"] === "string" ? parsed["subject"] : undefined,
    to,
    cc,
    review_decision: reviewDecision,
    body_text: bodyText,
    quote_block:
      typeof parsed["quote_block"] === "string"
        ? parsed["quote_block"]
        : undefined,
    manual_body:
      typeof parsed["manual_body"] === "string"
        ? parsed["manual_body"]
        : undefined,
    closing_note:
      typeof parsed["closing_note"] === "string"
        ? parsed["closing_note"]
        : undefined,
    inline_comments: inlineComments,
    dismissed_inline_ids: isStringArray(parsed["dismissed_inline_ids"])
      ? parsed["dismissed_inline_ids"]
      : [],
    trim_context: trimContext,
    trailers,
  };
}

function requireTextarea(el: HTMLElement): HTMLTextAreaElement {
  if (!(el instanceof HTMLTextAreaElement)) {
    throw new Error("Expected HTMLTextAreaElement");
  }
  return el;
}

function createDeferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function renderApp() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

const ML_ITEM: InboxItemSummaryDto = {
  id: "ml-reply-1",
  repo_id: "repo-ml",
  repo_slug: "linux-riscv",
  repo_display_name: "linux-riscv",
  protocol: "mailing_list",
  external_id: "series:tlb",
  role: "to_review",
  title: "[PATCH v2 0/1] riscv: guard empty tlb range",
  author_name: "Ada Lovelace",
  author_email: "ada@example.org",
  latest_revision: "v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 2,
  created_at: 100,
  updated_at: 300,
};

const PR_ITEM: InboxItemSummaryDto = {
  id: "pr-reply-1",
  repo_id: "repo-pr",
  repo_slug: "example/coranto",
  repo_display_name: "coranto",
  protocol: "github_pr",
  external_id: "pr:42",
  role: "to_review",
  title: "Add reply composer",
  author_name: "grace",
  latest_revision: "abcdef1234567",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 1,
  created_at: 100,
  updated_at: 300,
};

const ML_DIFF: ItemDiffResponse = {
  item_id: "ml-reply-1",
  protocol: "mailing_list",
  revision: "v2",
  available_revisions: ["v2"],
  total_additions: 2,
  total_deletions: 1,
  viewed_count: 0,
  files: [
    {
      old_path: "src/tlb.rs",
      new_path: "src/tlb.rs",
      display_path: "src/tlb.rs",
      status: "modified",
      additions: 2,
      deletions: 1,
      viewed: false,
      patch_index: 1,
      message_id: "patch-1@example.org",
      hunks: [
        {
          header: "@@ -1,10 +1,11 @@",
          old_start: 1,
          old_lines: 10,
          new_start: 1,
          new_lines: 11,
          lines: Array.from({ length: 10 }, (_, idx) => ({
            kind: idx === 8 ? ("addition" as const) : ("context" as const),
            old_line: idx === 8 ? undefined : idx + 1,
            new_line: idx + 1,
            content: `line_${idx + 1}();`,
            no_newline_at_eof: false,
          })),
        },
      ],
    },
  ],
};

const ML_DISCUSSION: ItemDiscussionResponse = {
  item_id: "ml-reply-1",
  protocol: "mailing_list",
  messages: [
    {
      id: "msg-cover",
      message_id: "cover-v2@example.org",
      depth: 0,
      author_name: "Ada Lovelace",
      author_address: "ada@example.org",
      subject: "[PATCH v2 0/1] riscv: guard empty tlb range",
      body: "Cover letter overview for the TLB range guard.",
      sent_at: 100,
      revision: "v2",
      patch_index: 0,
      is_reply: false,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
    {
      id: "msg-bob",
      message_id: "review-bob@example.org",
      parent_id: "msg-cover",
      depth: 1,
      author_name: "Bob Reviewer",
      author_address: "bob@example.org",
      subject: "Re: [PATCH v2 0/1] riscv: guard empty tlb range",
      body: "Please double-check integer overflow on empty ranges here.",
      sent_at: 200,
      revision: "v2",
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
  ],
};

const ML_DETAIL: ItemDetailResponse = {
  item: ML_ITEM,
  mail_message_count: 2,
  pr_comment_count: 0,
  pr_check_count: 0,
  navigation_targets: [
    {
      id: "p1",
      label: "[PATCH v2 1/1]",
      patch_index: 1,
      message_id: "patch-1@example.org",
    },
  ],
};

const PR_DETAIL: ItemDetailResponse = {
  item: PR_ITEM,
  mail_message_count: 0,
  pr_comment_count: 1,
  pr_check_count: 0,
  navigation_targets: [
    { id: "src/reply.ts", label: "src/reply.ts", file_path: "src/reply.ts" },
  ],
};

describe("replyComposer pure helpers", () => {
  it("wraps long prose at 72 columns while preserving quotes, markers, URLs, and trailers", () => {
    const long =
      "This is a deliberately long plain-text review comment that should wrap cleanly before column seventy-two without breaking words.";
    const wrapped = wrap72(long);
    for (const line of wrapped.split("\n")) {
      expect(line.length).toBeLessThanOrEqual(72);
    }
    const longUrl =
      "https://lore.kernel.org/linux-riscv/20261201000000.123456-1-ada@example.org/T/#u";
    expect(wrap72(longUrl)).toBe(longUrl);
    expect(wrap72("> " + long)).toBe("> " + long);
    expect(wrap72("[...]")).toBe("[...]");
    expect(wrap72("Reviewed-by: Very Long Reviewer Name <very.long.email@example.org>")).toBe(
      "Reviewed-by: Very Long Reviewer Name <very.long.email@example.org>",
    );

    // Issue #89: long `>` quotes (> 72 cols) and repeated internal spaces on
    // short lines stay intact alongside ordinary wrapped prose.
    const longQuote = `> ${long}`;
    expect(wrap72(`${longQuote}\nfoo    bar\n${long}`)).toBe(
      `${longQuote}\nfoo    bar\n${wrapped}`,
    );
  });

  it("generates inline > quotes with [...] trimming and zero @Author injection", () => {
    const body = buildMailingListReplyBody({
      diff: ML_DIFF,
      marginDrafts: [
        {
          id: "d1",
          itemId: "ml-reply-1",
          revision: "v2",
          filePath: "src/tlb.rs",
          side: "new",
          startLine: 9,
          endLine: 9,
          body: "Guard overflow here.",
          origin: "manual",
          updatedAt: 1,
        },
      ],
      trimContext: true,
      targetMessage: ML_DISCUSSION.messages[0],
      closingNote: "Looks clean overall.",
    });
    expect(body).toContain("> +line_9();");
    expect(body).toContain("Guard overflow here.");
    expect(body).toContain("[...]");
    expect(body).toContain("Looks clean overall.");
    expect(body).not.toContain("@Bob");

    const untrimmed = buildMailingListReplyBody({
      diff: ML_DIFF,
      marginDrafts: [],
      trimContext: false,
    });
    expect(untrimmed).not.toContain("[...]");
  });

  it("disambiguates multi-patch same-path comments and matches old-side context ends", () => {
    const multiPatchDiff: ItemDiffResponse = {
      item_id: "ml-multi",
      protocol: "mailing_list",
      revision: "v2",
      available_revisions: ["v2"],
      total_additions: 2,
      total_deletions: 1,
      viewed_count: 0,
      files: [
        {
          old_path: "src/a.rs",
          new_path: "src/a.rs",
          display_path: "src/a.rs",
          status: "modified",
          additions: 1,
          deletions: 0,
          viewed: false,
          patch_index: 1,
          message_id: "p1@example.org",
          hunks: [
            {
              header: "@@ -1,3 +1,4 @@",
              old_start: 1,
              old_lines: 3,
              new_start: 1,
              new_lines: 4,
              lines: [
                { kind: "context", old_line: 1, new_line: 1, content: "let x = 1;", no_newline_at_eof: false },
                { kind: "context", old_line: 2, new_line: 2, content: "let y = 2;", no_newline_at_eof: false },
                { kind: "context", old_line: 3, new_line: 3, content: "let z = 3;", no_newline_at_eof: false },
              ],
            },
          ],
        },
        {
          old_path: "src/a.rs",
          new_path: "src/a.rs",
          display_path: "src/a.rs",
          status: "modified",
          additions: 1,
          deletions: 1,
          viewed: false,
          patch_index: 2,
          message_id: "p2@example.org",
          hunks: [
            {
              header: "@@ -1,3 +1,3 @@",
              old_start: 1,
              old_lines: 3,
              new_start: 1,
              new_lines: 3,
              lines: [
                { kind: "context", old_line: 1, new_line: 1, content: "let x = 1;", no_newline_at_eof: false },
                { kind: "deletion", old_line: 2, content: "let old_y = 2;", no_newline_at_eof: false },
                { kind: "addition", new_line: 2, content: "let new_y = 2;", no_newline_at_eof: false },
                { kind: "context", old_line: 3, new_line: 10, content: "let tail = 3;", no_newline_at_eof: false },
              ],
            },
          ],
        },
      ],
    };

    const quote = buildMailingListQuoteBlock({
      diff: multiPatchDiff,
      marginDrafts: [
        {
          id: "d-p2-old-ctx",
          itemId: "ml-multi",
          revision: "v2",
          filePath: "src/a.rs",
          side: "old",
          startLine: 2,
          endLine: 3,
          body: "ONLY_ON_PATCH_TWO",
          origin: "manual",
          patchIndex: 2,
          messageId: "p2@example.org",
          updatedAt: 1,
        },
      ],
      trimContext: false,
    });
    expect(quote.match(/ONLY_ON_PATCH_TWO/g)).toHaveLength(1);
    expect(quote).toContain(">  let tail = 3;\n\nONLY_ON_PATCH_TWO");
  });

  it("picks cover/root message over later replies and splits persisted closing notes", () => {
    const root = findDefaultMlRootMessage(ML_DISCUSSION.messages);
    expect(root?.message_id).toBe("cover-v2@example.org");

    const sections = splitPersistedMlSections(
      "Handwritten prose.\n\n-- \nThanks for reviewing.",
    );
    expect(sections.manualBody).toBe("Handwritten prose.");
    expect(sections.closingNote).toBe("Thanks for reviewing.");
  });

  it("syncs PR inline comments incrementally without resurrecting deleted entries or overwriting hand edits", () => {
    const synced = syncPrInlineComments({
      current: [
        {
          id: "manual-1",
          file_path: "src/a.ts",
          diff_side: "RIGHT",
          start_line: 5,
          body: "Hand edited text",
          origin: "manual",
        },
        {
          id: "manual-2",
          file_path: "src/b.ts",
          diff_side: "RIGHT",
          start_line: 8,
          body: "Should be removed",
          origin: "manual",
        },
      ],
      marginDrafts: [
        {
          id: "manual-1",
          itemId: "pr-1",
          revision: "sha1",
          filePath: "src/a.ts",
          side: "new",
          startLine: 5,
          endLine: 5,
          body: "Stale margin text",
          origin: "manual",
          updatedAt: 1,
        },
        {
          id: "manual-2",
          itemId: "pr-1",
          revision: "sha1",
          filePath: "src/b.ts",
          side: "new",
          startLine: 8,
          endLine: 8,
          body: "Should stay removed",
          origin: "manual",
          updatedAt: 1,
        },
        {
          id: "manual-3",
          itemId: "pr-1",
          revision: "sha1",
          filePath: "src/c.ts",
          side: "new",
          startLine: 12,
          endLine: 12,
          body: "Brand new margin draft",
          origin: "manual",
          updatedAt: 2,
        },
      ],
      removedIds: new Set(["manual-2"]),
      editedIds: new Set(["manual-1"]),
    });

    expect(synced).toHaveLength(2);
    expect(synced[0]?.body).toBe("Hand edited text");
    expect(synced[1]?.id).toBe("manual-3");
    expect(synced[1]?.body).toBe("Brand new margin draft");
  });

  it("matches PR thread_id strictly, marks actual matched ID as user_edited, and picks version-scoped ML roots", () => {
    // Same file/side/line with T1/Bob already present -> replying to T2/Alice MUST NOT merge into T1.
    const t2Res = applyPrTargetedReply(
      [
        {
          id: "thread:T1",
          file_path: "src/a.rs",
          diff_side: "RIGHT",
          start_line: 10,
          body: "@bob first",
          origin: "manual",
          thread_id: "T1",
          user_edited: true,
        },
        {
          id: "manual-10",
          file_path: "src/a.rs",
          diff_side: "RIGHT",
          start_line: 10,
          body: "Manual note",
          origin: "manual",
        },
      ],
      {
        authorLogin: "alice",
        threadId: "T2",
        filePath: "src/a.rs",
        side: "new",
        startLine: 10,
      },
    );
    expect(t2Res.comments).toHaveLength(3);
    expect(t2Res.editedId).toBe("thread:T2");
    expect(t2Res.comments[0]?.body).toBe("@bob first");
    expect(t2Res.comments[1]?.body).toBe("Manual note");
    expect(t2Res.comments[2]?.thread_id).toBe("T2");
    expect(t2Res.comments[2]?.body).toBe("@alice ");

    // Matching an existing unthreaded manual comment marks its ACTUAL id (`manual-10`).
    const manualRes = applyPrTargetedReply(
      [
        {
          id: "manual-10",
          file_path: "src/a.rs",
          diff_side: "RIGHT",
          start_line: 10,
          body: "Manual note",
          origin: "manual",
        },
      ],
      {
        authorLogin: "carol",
        filePath: "src/a.rs",
        side: "new",
        startLine: 10,
      },
    );
    expect(manualRes.editedId).toBe("manual-10");
    expect(manualRes.comments[0]?.user_edited).toBe(true);
    expect(manualRes.comments[0]?.body).toBe("@carol Manual note");

    // Multi-version ML root selection scoped strictly to targetRevision (`v2` reroll replying to `v1`).
    const mvRoot = findDefaultMlRootMessage(
      [
        {
          id: "v1-cover",
          message_id: "cover-v1@example.org",
          depth: 0,
          author_name: "Ada",
          author_address: "ada@example.org",
          subject: "[PATCH v1 0/1] old",
          body: "v1",
          sent_at: 100,
          revision: "v1",
          patch_index: 0,
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        {
          id: "v2-cover",
          message_id: "cover-v2@example.org",
          parent_id: "v1-cover",
          depth: 1,
          author_name: "Ada",
          author_address: "ada@example.org",
          subject: "[PATCH v2 0/1] new",
          body: "v2",
          sent_at: 200,
          revision: "v2",
          patch_index: 0,
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
      "v2",
    );
    expect(mvRoot?.message_id).toBe("cover-v2@example.org");
  });

  it("keeps SQLite manual-* comments when localStorage is empty and protects user_edited entries", () => {
    const kept = syncPrInlineComments({
      current: [
        {
          id: "manual-123-1",
          file_path: "src/x.rs",
          diff_side: "RIGHT",
          start_line: 7,
          body: "Saved in another browser",
          origin: "manual",
        },
        {
          id: "manual-123-2",
          file_path: "src/y.rs",
          diff_side: "RIGHT",
          start_line: 9,
          body: "edited",
          origin: "manual",
          user_edited: true,
        },
      ],
      marginDrafts: [
        {
          id: "manual-123-2",
          itemId: "pr-1",
          revision: "sha1",
          filePath: "src/y.rs",
          side: "new",
          startLine: 9,
          endLine: 9,
          body: "original",
          origin: "manual",
          updatedAt: 1,
        },
      ],
      removedIds: new Set(),
      editedIds: new Set(),
    });
    expect(kept).toHaveLength(2);
    expect(kept[0]?.body).toBe("Saved in another browser");
    expect(kept[1]?.body).toBe("edited");
  });
});

describe("ReplyTab protocol-split composer (M1.7)", () => {
  beforeEach(() => {
    resetDraftQueueForTests();
    vi.stubGlobal("WebSocket", MockWebSocket);
    apiClient.setCsrfToken(null);
    useMarginStore.getState().resetAll();
    useUiStore.setState({
      selectedView: "all",
      triageFilter: "active",
      showArchived: false,
      selectedRepoId: null,
      selectedItemId: PR_ITEM.id,
      activePatchIndex: 0,
      pendingExplicitNav: null,
      activeTab: "reply",
      diffViewMode: "unified",
      lastCodeViewMode: "unified",
      fileTreeCollapsed: false,
      pendingCodeJump: null,
      codeJumpNotice: null,
      replyTarget: null,
      drawerCollapsed: false,
      commandPaletteOpen: false,
      shortcutsOpen: false,
      settingsOpen: false,
      publishPlaceholderOpen: false,
      searchQuery: "",
      toasts: [],
      wsConnected: false,
      authenticated: false,
      authPromptOpen: false,
    });
  });

  afterEach(() => {
    resetDraftQueueForTests();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("separates ML quote preview, handwritten prose, closing note, targeted participant quote, root reset, locked trailers, and strict inline_comments: []", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined;
    const savedBodies: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-ml", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/info") {
        return jsonResponse({
          name: "corantod",
          version: "0.1.0",
          api_version: "v1",
          bind_addr: "127.0.0.1:8080",
          static_assets_available: true,
          git_identity: "Real Dev <real.dev@example.org>",
        });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        savedBodies.push(body);
        storedDraft = {
          id: "reply-draft:ml-reply-1",
          item_id: "ml-reply-1",
          protocol: "mailing_list",
          target_revision: body.target_revision,
          target_message_id: body.target_message_id,
          reply_to_addr: body.reply_to_addr,
          subject: body.subject,
          to: body.to,
          cc: body.cc,
          body_text: body.body_text,
          quote_block: body.quote_block,
          manual_body: body.manual_body,
          closing_note: body.closing_note,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: body.trim_context,
          trailers: body.trailers,
          updated_at: 500,
        };
        return jsonResponse({ draft: storedDraft, audit_id: 11 });
      }
      if (url === "/api/v1/items/ml-reply-1/draft/dry-run" && method === "POST") {
        return jsonResponse({
          ok: true,
          protocol: "mailing_list",
          action_kind: "mailing_list_reply",
          payload_sha256: "a".repeat(64),
          dry_run_audit_id: 12,
          preview_text:
            "Subject: Re: [PATCH v2 0/1] riscv: guard empty tlb range\nIn-Reply-To: <review-bob@example.org>\nTo: bob@example.org\n\n> Please double-check integer overflow",
          payload: {
            kind: "mailing_list_reply",
            item_id: "ml-reply-1",
            subject: "Re: [PATCH v2 0/1] riscv: guard empty tlb range",
            in_reply_to: "review-bob@example.org",
            references: ["review-bob@example.org"],
            to: ["bob@example.org"],
            cc: ["ada@example.org"],
            body_72col: "> Please double-check integer overflow",
            trailers: [{ key: "Reviewed-by", value: "Reviewer <reviewer@example.org>" }],
            target_revision: "v2",
          },
          errors: [],
          warnings: [],
          read_only_notice: "Dry-run preview only; no email or GitHub review was sent.",
        });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: ML_ITEM.id });
    const view = renderApp();
    await screen.findByLabelText("To");
    // Default top-level root selects the cover letter, never Bob's reply.
    await waitFor(() => {
      expect(screen.getByLabelText("In-Reply-To")).toHaveValue("cover-v2@example.org");
    });

    // Write handwritten prose & closing note; toggling [...] must NOT wipe prose.
    const bodyArea = requireTextarea(screen.getByLabelText("Mailing List 72 列回信正文"));
    await user.type(bodyArea, "My handwritten analysis stays intact.");
    const closingArea = requireTextarea(screen.getByLabelText(/可选结语/));
    await user.type(closingArea, "Best regards, Reviewer.");
    await user.click(screen.getByLabelText("裁剪无关上下文"));
    expect(bodyArea.value).toBe("My handwritten analysis stays intact.");
    expect(closingArea.value).toBe("Best regards, Reviewer.");

    // Targeted reply to Bob quotes Bob's REAL message body (not full diff).
    act(() => {
      useUiStore.getState().setReplyTarget({
        protocol: "mailing_list",
        itemId: "ml-reply-1",
        revision: "v2",
        floorId: "msg-bob",
        authorLabel: "Bob Reviewer <bob@example.org>",
        targetMessageId: "review-bob@example.org",
        replyToAddress: "bob@example.org",
        subject: "[PATCH v2 0/1] riscv: guard empty tlb range",
      });
    });
    await waitFor(() => {
      expect(screen.getByLabelText("To")).toHaveValue("bob@example.org");
    });
    expect(screen.getByLabelText("In-Reply-To")).toHaveValue("review-bob@example.org");
    const quoteEditor = requireTextarea(screen.getByLabelText("引用区（可直接编辑）"));
    expect(quoteEditor.value).toContain("Bob Reviewer wrote:");
    expect(quoteEditor.value).toContain("Please double-check integer overflow");
    expect(quoteEditor.value).not.toContain("diff --git");
    expect(bodyArea.value).toBe("My handwritten analysis stays intact.");

    // Resetting to top-level restores cover-v2@example.org and Ada's address.
    await user.click(screen.getByRole("button", { name: "重置为顶层回复" }));
    expect(screen.getByLabelText("In-Reply-To")).toHaveValue("cover-v2@example.org");
    expect(screen.getByLabelText("To")).toHaveValue("ada@example.org");

    // Gate 2 locked trailers stay disabled.
    expect(screen.getByText("Signed-off-by:")).toBeInTheDocument();
    expect(screen.getByText("(规范锁定)")).toBeInTheDocument();
    expect(screen.getByText("Tested-by:")).toBeInTheDocument();

    // Wait for daemon git_identity to hydrate Trailer identity (never hardcoded fake).
    await waitFor(() => {
      expect(screen.getByLabelText("Trailer 署名")).toHaveValue(
        "Real Dev <real.dev@example.org>",
      );
    });
    await user.click(screen.getByText("Reviewed-by:"));
    await user.click(screen.getByRole("button", { name: "Dry-Run 校验与预览" }));
    const previewPanel = await screen.findByLabelText("Dry-Run 校验预览");
    expect(previewPanel).toHaveTextContent("校验通过（只读演练）");
    expect(previewPanel).toHaveTextContent("audit_log #12");
    // Issue #118: UI renders frontend-owned localized notice instead of daemon prose verbatim.
    expect(previewPanel).toHaveTextContent("不会向外部发送任何邮件");
    expect(previewPanel).not.toHaveTextContent("Dry-run preview only; no email or GitHub review was sent.");

    // Editing payload immediately hides stale Dry-Run badge.
    await user.type(bodyArea, " Extra edit.");
    expect(screen.queryByLabelText("Dry-Run 校验预览")).not.toBeInTheDocument();

    // ML payload always sends empty inline_comments and separates closing note with plain blank lines (no `-- `).
    expect(savedBodies.length).toBeGreaterThanOrEqual(1);
    const lastSaved = savedBodies[savedBodies.length - 1]!;
    expect(lastSaved.inline_comments).toEqual([]);
    expect(lastSaved.trailers).toEqual([
      { key: "Reviewed-by", value: "Real Dev <real.dev@example.org>" },
    ]);

    // Unmounting within 350ms immediately flushes the pending PUT snapshot.
    const countBeforeUnmount = savedBodies.length;
    view.unmount();
    await waitFor(() => {
      expect(savedBodies.length).toBeGreaterThan(countBeforeUnmount);
    });
    const flushed = savedBodies[savedBodies.length - 1]!;
    expect(flushed.body_text).toContain("My handwritten analysis stays intact. Extra edit.");
    expect(flushed.body_text).toContain("\n\nBest regards, Reviewer.");
    expect(flushed.body_text).not.toContain("-- ");
  });

  it("blocks auto-save overwrite when GET /draft fails and recovers on retry", async () => {
    const user = userEvent.setup();
    let getFailed = true;
    const putCalls: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-err", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        if (getFailed) {
          return jsonResponse({ code: "db_error", message: "sqlite busy" }, 500);
        }
        return jsonResponse({
          draft: {
            id: "reply-draft:ml-reply-1",
            item_id: "ml-reply-1",
            protocol: "mailing_list",
            target_revision: "v2",
            to: ["ada@example.org"],
            cc: [],
            body_text: "Preserved SQLite draft.",
            inline_comments: [],
            dismissed_inline_ids: [],
            trim_context: true,
            trailers: [],
            updated_at: 500,
          },
        });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        putCalls.push(decodeSaveRequestBody(init?.body));
        return jsonResponse({ code: "unexpected", message: "must not overwrite" }, 500);
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: ML_ITEM.id });
    renderApp();
    const alert = await screen.findByRole("alert");
    expect(alert).toHaveTextContent("读取已保存草稿失败，已阻止覆盖");
    expect(putCalls).toHaveLength(0);

    getFailed = false;
    await user.click(screen.getByRole("button", { name: "重试" }));
    await waitFor(() => {
      expect(screen.getByLabelText("Mailing List 72 列回信正文")).toHaveValue(
        "Preserved SQLite draft.",
      );
    });
    expect(putCalls).toHaveLength(0);
  });

  it("does not silently redirect stale PR Approve draft to new HEAD and resets decision on migration", async () => {
    const user = userEvent.setup();
    const savedBodies: SaveReplyDraftRequest[] = [];

    const staleDraft: ReplyDraftDto = {
      id: "reply-draft:pr-reply-1",
      item_id: "pr-reply-1",
      protocol: "github_pr",
      target_revision: "oldsha0000001",
      to: [],
      cc: [],
      review_decision: "approve",
      body_text: "Approved on old SHA.",
      inline_comments: [
        {
          id: "old-c1",
          file_path: "src/old.rs",
          diff_side: "RIGHT",
          start_line: 20,
          body: "Looks good on old SHA.",
          origin: "manual",
        },
      ],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 400,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-stale", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: staleDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        savedBodies.push(body);
        return jsonResponse({
          draft: { ...staleDraft, ...body, updated_at: 500 },
          audit_id: 31,
        });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const banner = await screen.findByRole("alert");
    expect(banner).toHaveTextContent("oldsha0000001");
    expect(banner).toHaveTextContent("abcdef1234567");
    expect(screen.getByRole("button", { name: "Dry-Run 校验与预览" })).toBeDisabled();
    expect(savedBodies).toHaveLength(0);

    await user.click(screen.getByRole("button", { name: "迁移并重置审核决定" }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Comment" })).toHaveAttribute(
        "aria-pressed",
        "true",
      );
      expect(screen.getByRole("button", { name: "Approve" })).toHaveAttribute(
        "aria-pressed",
        "false",
      );
      expect(savedBodies.length).toBeGreaterThanOrEqual(1);
    });
    const migrated = savedBodies[savedBodies.length - 1]!;
    expect(migrated.target_revision).toBe("abcdef1234567");
    expect(migrated.review_decision).toBe("comment");
  });

  it("attaches PR @mention only to target thread inline comment, keeps deleted list empty, and prevents delayed PUT from resurrecting deleted draft", async () => {
    const user = userEvent.setup();
    const delayedPut = createDeferred<Response>();
    const delayedPutStarted = createDeferred<void>();
    let delayNextPut = false;
    let storedDraft: ReplyDraftDto | undefined;
    const savedBodies: SaveReplyDraftRequest[] = [];

    useMarginStore.getState().saveDraft({
      id: "m-pr-1",
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      filePath: "src/reply.ts",
      side: "new",
      startLine: 42,
      endLine: 44,
      body: "Guard empty recipient list.",
      origin: "manual",
      updatedAt: 200,
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-pr", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        savedBodies.push(body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 500,
        };
        if (delayNextPut) {
          delayNextPut = false;
          delayedPutStarted.resolve();
          return delayedPut.promise;
        }
        return jsonResponse({ draft: storedDraft, audit_id: 21 });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "DELETE") {
        storedDraft = undefined;
        return jsonResponse({ deleted: true, audit_id: 29 });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    expect(await screen.findByText("src/reply.ts:42-44 (新侧)")).toBeInTheDocument();

    // Targeted reply on thread `th-b` (`src/b.rs:20`) creates a dedicated inline
    // comment with `@bob`, leaving `src/reply.ts:42-44` untouched.
    act(() => {
      useUiStore.getState().setReplyTarget({
        protocol: "github_pr",
        itemId: "pr-reply-1",
        revision: "abcdef1234567",
        floorId: "pr-c-b",
        authorLabel: "@bob",
        authorLogin: "bob",
        threadId: "th-b",
        filePath: "src/b.rs",
        side: "new",
        startLine: 20,
      });
    });
    expect(await screen.findByText("src/b.rs:20 (新侧)")).toBeInTheDocument();
    expect(screen.getByLabelText("行内评论 src/b.rs:20 (新侧)")).toHaveValue("@bob ");
    expect(screen.getByLabelText("行内评论 src/reply.ts:42-44 (新侧)")).toHaveValue(
      "Guard empty recipient list.",
    );

    // Deleting both inline comments keeps the list empty (does not fall back to stale data).
    await user.click(screen.getByRole("button", { name: "移除行内评论 src/b.rs:20 (新侧)" }));
    await user.click(screen.getByRole("button", { name: "移除行内评论 src/reply.ts:42-44 (新侧)" }));
    expect(screen.getByText("行内评论（0 条）")).toBeInTheDocument();

    // In-flight slow PUT followed by DELETE must serialize cleanly and NOT resurrect the draft.
    delayNextPut = true;
    await user.type(screen.getByLabelText("PR Review 总结"), "Temporary summary");
    await delayedPutStarted.promise;
    await user.click(screen.getByRole("button", { name: "清空草稿" }));
    delayedPut.resolve(
      jsonResponse({
        draft: {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: "abcdef1234567",
          to: [],
          cc: [],
          review_decision: "comment",
          body_text: "Resurrected ghost draft",
          inline_comments: [],
          dismissed_inline_ids: [],
          trim_context: false,
          trailers: [],
          updated_at: 499,
        },
        audit_id: 22,
      }),
    );
    await waitFor(() => {
      expect(screen.getByLabelText("PR Review 总结")).toHaveValue("");
      expect(screen.getByLabelText("草稿保存状态")).toHaveTextContent("尚未保存");
    });
    expect(storedDraft).toBeUndefined();
    expect(savedBodies.length).toBeGreaterThanOrEqual(1);
  });

  it("ignores late Dry-Run responses from older snapshots", async () => {
    const user = userEvent.setup();
    vi.spyOn(apiClient, "getGithubAuthStatus").mockResolvedValue({
      gh_available: true,
      active_account: "Grace",
      accounts: [{host: "github.com", username: "Grace", active: true, scopes: []}],
    });
    const slowDryRun = createDeferred<Response>();
    let dryRunCall = 0;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-dr", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: undefined });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        return jsonResponse({
          draft: {
            id: "reply-draft:pr-reply-1",
            item_id: "pr-reply-1",
            protocol: "github_pr",
            target_revision: body.target_revision,
            to: [],
            cc: [],
            review_decision: body.review_decision,
            body_text: body.body_text,
            inline_comments: body.inline_comments,
            dismissed_inline_ids: body.dismissed_inline_ids,
            trim_context: false,
            trailers: [],
            updated_at: 500,
          },
          audit_id: 40,
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft/dry-run" && method === "POST") {
        dryRunCall += 1;
        if (dryRunCall === 1) {
          return slowDryRun.promise;
        }
        return jsonResponse({
          ok: true,
          protocol: "github_pr",
          action_kind: "github_pr_review",
          payload_sha256: "2".repeat(64),
          dry_run_audit_id: 42,
          preview_text: "LATEST_PREVIEW",
          payload: {
            kind: "github_pr_review",
            item_id: "pr-reply-1",
            repo_slug: "example/coranto",
            pr_number: 42,
            head_sha: "abcdef1234567",
            decision: "comment",
            summary: "Second",
            inline_comments: [],
          },
          errors: [],
          warnings: [],
          read_only_notice: "只读演练",
        });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse({...PR_DETAIL, pr_author_login: "grace"});
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const summary = await screen.findByLabelText("PR Review 总结");
    // The inbox role is to_review; the authenticated author still cannot self-approve.
    expect(await screen.findByText(/你是此 PR 的作者/)).toBeVisible();
    expect(screen.getByRole("button", {name: "Approve"})).toBeDisabled();
    expect(screen.getByRole("button", {name: "Request changes"})).toBeDisabled();
    expect(screen.getByRole("button", {name: "Comment"})).toBeEnabled();
    await user.type(summary, "First");
    await user.click(screen.getByRole("button", { name: "Dry-Run 校验与预览" }));
    await waitFor(() => expect(dryRunCall).toBe(1));

    await user.type(summary, " Second");
    // Resolve stale Dry-Run AFTER the payload changed — must NOT render stale preview!
    slowDryRun.resolve(
      jsonResponse({
        ok: true,
        protocol: "github_pr",
        action_kind: "github_pr_review",
        payload_sha256: "1".repeat(64),
        dry_run_audit_id: 41,
        preview_text: "STALE_PREVIEW",
        payload: {
          kind: "github_pr_review",
          item_id: "pr-reply-1",
          repo_slug: "example/coranto",
          pr_number: 42,
          head_sha: "abcdef1234567",
          decision: "comment",
          summary: "First",
          inline_comments: [],
        },
        errors: [],
        warnings: [],
        read_only_notice: "只读演练",
      }),
    );
    await new Promise((r) => setTimeout(r, 30));
    expect(screen.queryByLabelText("Dry-Run 校验预览")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Dry-Run 校验与预览" }));
    const panel = await screen.findByLabelText("Dry-Run 校验预览");
    expect(panel).toHaveTextContent("example/coranto #42");
    expect(within(panel).getByText("Second")).toBeVisible();
    expect(within(panel).getByText("LATEST_PREVIEW")).not.toBeVisible();
    await user.click(within(panel).getByText("查看原始 JSON"));
    expect(within(panel).getByText("LATEST_PREVIEW")).toBeVisible();
    expect(panel).not.toHaveTextContent("STALE_PREVIEW");
  });

  it("keeps dirty across earlier PUT completion, flushes AB on unmount, and hydrates AB on immediate remount over stale GET", async () => {
    const user = userEvent.setup();
    const putA = createDeferred<Response>();
    const putAStarted = createDeferred<void>();
    const putAB = createDeferred<Response>();
    const putABStarted = createDeferred<void>();
    const putPayloads: string[] = [];
    let putIndex = 0;

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-q", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        // Deliberately return stale empty GET on remount!
        return jsonResponse({ draft: undefined });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putPayloads.push(body.body_text);
        putIndex += 1;
        if (putIndex === 1) {
          putAStarted.resolve();
          return putA.promise;
        }
        putABStarted.resolve();
        return putAB.promise;
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view1 = renderApp();
    const summary1 = await screen.findByLabelText("PR Review 总结");
    await user.type(summary1, "A");
    await putAStarted.promise;

    // Type `B` while PUT `A` is in-flight; resolve PUT `A` before AB's 350ms timer expires.
    await user.type(summary1, "B");
    putA.resolve(
      jsonResponse({
        draft: {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: "abcdef1234567",
          to: [],
          cc: [],
          review_decision: "comment",
          body_text: "A",
          inline_comments: [],
          dismissed_inline_ids: [],
          trim_context: false,
          trailers: [],
          updated_at: 500,
        },
        audit_id: 1,
      }),
    );
    await new Promise((r) => setTimeout(r, 20));
    expect(screen.getByLabelText("草稿保存状态")).toHaveTextContent("未保存更改");

    // Unmounting before 350ms MUST flush PUT `AB`, and immediate remount MUST hydrate `AB`.
    view1.unmount();
    await putABStarted.promise;
    expect(putPayloads).toEqual(["A", "AB"]);

    const view2 = renderApp();
    // Wait until remounted ReplyTab is actually mounted and waiting on the in-flight PUT `AB`.
    expect(await screen.findByText("正在加载草稿…")).toBeInTheDocument();
    putAB.resolve(
      jsonResponse({
        draft: {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: "abcdef1234567",
          to: [],
          cc: [],
          review_decision: "comment",
          body_text: "AB",
          inline_comments: [],
          dismissed_inline_ids: [],
          trim_context: false,
          trailers: [],
          updated_at: 501,
        },
        audit_id: 2,
      }),
    );
    await waitFor(() => {
      expect(screen.getByLabelText("PR Review 总结")).toHaveValue("AB");
    });
    view2.unmount();
  });

  it("persists PR edited and dismissed inline comments across remount without localStorage wipe or resurrection", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined = {
      id: "reply-draft:pr-reply-1",
      item_id: "pr-reply-1",
      protocol: "github_pr",
      target_revision: "abcdef1234567",
      to: [],
      cc: [],
      review_decision: "comment",
      body_text: "",
      inline_comments: [
        {
          id: "manual-123-1",
          file_path: "src/remote.rs",
          diff_side: "RIGHT",
          start_line: 15,
          body: "From another browser",
          origin: "manual",
        },
      ],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 500,
    };
    const putCalls: SaveReplyDraftRequest[] = [];

    useMarginStore.getState().saveDraft({
      id: "manual-local-1",
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      filePath: "src/local.rs",
      side: "new",
      startLine: 8,
      endLine: 8,
      body: "original",
      origin: "manual",
      updatedAt: 200,
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-pr-persist", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putCalls.push(body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 600,
        };
        return jsonResponse({ draft: storedDraft, audit_id: 99 });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view1 = renderApp();
    // Remote SQLite comment preserved verbatim alongside local margin draft.
    expect(await screen.findByLabelText("行内评论 src/remote.rs:15 (新侧)")).toHaveValue(
      "From another browser",
    );
    const localBox = screen.getByLabelText("行内评论 src/local.rs:8 (新侧)");
    expect(localBox).toHaveValue("original");

    // Edit local comment and delete remote comment; unmount flushes both with metadata.
    await user.clear(localBox);
    await user.type(localBox, "edited");
    await user.click(screen.getByRole("button", { name: "移除行内评论 src/remote.rs:15 (新侧)" }));
    view1.unmount();

    await waitFor(() => {
      expect(putCalls.length).toBeGreaterThanOrEqual(1);
    });
    const lastPut = putCalls[putCalls.length - 1]!;
    expect(lastPut.dismissed_inline_ids).toContain("manual-123-1");
    expect(lastPut.inline_comments.find((c) => c.id === "manual-local-1")?.user_edited).toBe(true);

    // Remount: edited text MUST stay "edited" (never reverted to "original") and deleted remote MUST stay gone.
    renderApp();
    expect(await screen.findByLabelText("行内评论 src/local.rs:8 (新侧)")).toHaveValue("edited");
    expect(screen.queryByLabelText("行内评论 src/remote.rs:15 (新侧)")).not.toBeInTheDocument();
  });

  it("restores ML 3-section boundaries without duplicating diffs on trim toggle and migrates stale v1 draft to v2 root", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined = {
      id: "reply-draft:ml-reply-1",
      item_id: "ml-reply-1",
      protocol: "mailing_list",
      target_revision: "v1",
      target_message_id: "cover-v1@example.org",
      reply_to_addr: "ada@example.org",
      subject: "Re: [PATCH v1 0/1] old",
      to: ["ada@example.org"],
      cc: [],
      body_text: "> diff --git a/src/tlb.rs b/src/tlb.rs\n> +old\n\nMy manual note.\n\n-- \nBye.",
      quote_block: "> diff --git a/src/tlb.rs b/src/tlb.rs\n> +old",
      manual_body: "My manual note.",
      closing_note: "Bye.",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: true,
      trailers: [],
      updated_at: 400,
    };
    const mvDiscussion: ItemDiscussionResponse = {
      item_id: "ml-reply-1",
      protocol: "mailing_list",
      messages: [
        {
          id: "m-v1-cover",
          message_id: "cover-v1@example.org",
          depth: 0,
          author_name: "Ada Lovelace",
          author_address: "ada@example.org",
          subject: "[PATCH v1 0/1] old",
          body: "v1 cover",
          sent_at: 100,
          revision: "v1",
          patch_index: 0,
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        ...ML_DISCUSSION.messages,
      ],
    };
    const putCalls: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-ml-mv", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(mvDiscussion);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putCalls.push(body);
        storedDraft = {
          id: "reply-draft:ml-reply-1",
          item_id: "ml-reply-1",
          protocol: "mailing_list",
          target_revision: body.target_revision,
          target_message_id: body.target_message_id,
          reply_to_addr: body.reply_to_addr,
          subject: body.subject,
          to: body.to,
          cc: body.cc,
          body_text: body.body_text,
          quote_block: body.quote_block,
          manual_body: body.manual_body,
          closing_note: body.closing_note,
          inline_comments: [],
          dismissed_inline_ids: [],
          trim_context: body.trim_context,
          trailers: body.trailers,
          updated_at: 600,
        };
        return jsonResponse({ draft: storedDraft, audit_id: 77 });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: ML_ITEM.id });
    const view = renderApp();
    // All 3 ML sections restored independently; stale v1 banner displayed.
    expect(await screen.findByLabelText("Mailing List 72 列回信正文")).toHaveValue("My manual note.");
    expect(screen.getByLabelText(/可选结语/)).toHaveValue("Bye.");
    expect(requireTextarea(screen.getByLabelText("引用区（可直接编辑）")).value).toContain("> +old");
    expect(screen.getByRole("alert")).toHaveTextContent("v1");

    // Migrate stale v1 draft to v2: target_message_id & subject switch to v2 cover while manual prose stays intact.
    await user.click(screen.getByRole("button", { name: "迁移并重置审核决定" }));
    expect(screen.getByLabelText("In-Reply-To")).toHaveValue("cover-v2@example.org");
    expect(screen.getByLabelText("Subject")).toHaveValue(
      "Re: [PATCH v2 0/1] riscv: guard empty tlb range",
    );
    expect(screen.getByLabelText("Mailing List 72 列回信正文")).toHaveValue("My manual note.");

    // Toggle trim off: MUST produce at most ONE `diff --git` block (no duplicate diff!).
    await user.click(screen.getByLabelText("裁剪无关上下文"));
    view.unmount();

    await waitFor(() => {
      expect(putCalls.length).toBeGreaterThanOrEqual(1);
    });
    const lastPut = putCalls[putCalls.length - 1]!;
    expect(lastPut.target_revision).toBe("v2");
    expect(lastPut.target_message_id).toBe("cover-v2@example.org");
    expect(lastPut.manual_body).toBe("My manual note.");
    expect(lastPut.closing_note).toBe("Bye.");
    const diffOccurrences = lastPut.body_text.match(/diff --git/g) ?? [];
    expect(diffOccurrences).toHaveLength(1);
  });

  it("suppresses pre-existing PR margin drafts after DELETE so no auto-PUT recreates the cleared draft", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined;
    let putCount = 0;

    useMarginStore.getState().saveDraft({
      id: "manual-keep-1",
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      filePath: "src/reply.ts",
      side: "new",
      startLine: 10,
      endLine: 10,
      body: "Old margin note",
      origin: "manual",
      updatedAt: 200,
    });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-del-sup", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        putCount += 1;
        const body = decodeSaveRequestBody(init?.body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 500,
        };
        return jsonResponse({ draft: storedDraft, audit_id: putCount });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "DELETE") {
        storedDraft = undefined;
        return jsonResponse({ deleted: true, audit_id: 99 });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view1 = renderApp();
    expect(await screen.findByLabelText("行内评论 src/reply.ts:10 (新侧)")).toHaveValue("Old margin note");
    await user.type(screen.getByLabelText("PR Review 总结"), "Initial summary");
    await waitFor(() => expect(putCount).toBe(1));

    await user.click(screen.getByRole("button", { name: "清空草稿" }));
    await waitFor(() => {
      expect(screen.getByText("行内评论（0 条）")).toBeInTheDocument();
      expect(storedDraft).toBeUndefined();
    });

    // Wait longer than the 350ms autosave debounce: NO second PUT may fire.
    await new Promise((r) => setTimeout(r, 420));
    expect(putCount).toBe(1);
    expect(screen.getByText("行内评论（0 条）")).toBeInTheDocument();
    view1.unmount();

    // Remount keeps suppressed old margin draft out of the empty draft.
    renderApp();
    expect(await screen.findByText("行内评论（0 条）")).toBeInTheDocument();
    expect(putCount).toBe(1);
  });

  it("consumes replyTarget strictly once across tab switches and remounts without clearing dismissed_inline_ids", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined;
    const putBodies: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-once", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putBodies.push(body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 500,
        };
        return jsonResponse({ draft: storedDraft, audit_id: putBodies.length });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    await screen.findByLabelText("PR Review 总结");
    act(() => {
      useUiStore.getState().setReplyTarget({
        protocol: "github_pr",
        itemId: "pr-reply-1",
        revision: "abcdef1234567",
        floorId: "pr-c-t1",
        authorLabel: "@bob",
        authorLogin: "bob",
        threadId: "T1",
        filePath: "src/a.rs",
        side: "new",
        startLine: 10,
      });
    });
    expect(await screen.findByLabelText("行内评论 src/a.rs:10 (新侧)")).toHaveValue("@bob ");

    // Delete the targeted inline comment -> persists dismissed_inline_ids=["thread:T1"].
    await user.click(screen.getByRole("button", { name: "移除行内评论 src/a.rs:10 (新侧)" }));
    await waitFor(() => {
      expect(storedDraft?.dismissed_inline_ids).toContain("thread:T1");
    });
    const putsAfterDelete = putBodies.length;

    // Switch away to 讨论 and back to 回信 twice -> MUST NOT replay old replyTarget or resurrect @bob.
    for (let i = 0; i < 2; i += 1) {
      act(() => useUiStore.getState().setActiveTab("thread"));
      act(() => useUiStore.getState().setActiveTab("reply"));
      expect(await screen.findByText("行内评论（0 条）")).toBeInTheDocument();
    }
    await new Promise((r) => setTimeout(r, 80));
    expect(putBodies).toHaveLength(putsAfterDelete);
    expect(storedDraft?.dismissed_inline_ids).toContain("thread:T1");
    view.unmount();
  });

  it("removes locally deleted/returned marginStore drafts via tombstones while keeping remote SQLite comments", async () => {
    const user = userEvent.setup();
    const scope = marginScopeKey("pr-reply-1", "abcdef1234567");
    useMarginStore.getState().saveDraft({
      id: "manual-local-del",
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      filePath: "src/local.rs",
      side: "new",
      startLine: 5,
      endLine: 5,
      body: "Local manual comment",
      origin: "manual",
      updatedAt: 200,
    });
    useMarginStore.getState().saveDraft({
      id: "ai-local-ret",
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      filePath: "src/ai.rs",
      side: "new",
      startLine: 12,
      endLine: 12,
      body: "Adopted AI suggestion",
      origin: "ai",
      updatedAt: 210,
    });

    let storedDraft: ReplyDraftDto | undefined = {
      id: "reply-draft:pr-reply-1",
      item_id: "pr-reply-1",
      protocol: "github_pr",
      target_revision: "abcdef1234567",
      to: [],
      cc: [],
      review_decision: "comment",
      body_text: "Init",
      inline_comments: [
        {
          id: "manual-remote-keep",
          file_path: "src/remote.rs",
          diff_side: "RIGHT",
          start_line: 3,
          body: "From another browser",
          origin: "manual",
        },
        {
          id: "manual-local-del",
          file_path: "src/local.rs",
          diff_side: "RIGHT",
          start_line: 5,
          body: "Local manual comment",
          origin: "manual",
        },
        {
          id: "ai-local-ret",
          file_path: "src/ai.rs",
          diff_side: "RIGHT",
          start_line: 12,
          body: "Adopted AI suggestion",
          origin: "ai",
          user_edited: true,
        },
      ],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 400,
    };
    const putBodies: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-tomb", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putBodies.push(body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 500,
        };
        return jsonResponse({ draft: storedDraft, audit_id: putBodies.length });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Delete manual draft & return AI draft via real marginStore actions (DiffTab path).
    act(() => {
      useMarginStore.getState().deleteDraft(scope, "manual-local-del");
      useMarginStore.getState().returnDraftToMargin(scope, "ai-local-ret");
    });

    renderApp();
    expect(await screen.findByLabelText("行内评论 src/remote.rs:3 (新侧)")).toHaveValue(
      "From another browser",
    );
    expect(screen.queryByLabelText("行内评论 src/local.rs:5 (新侧)")).not.toBeInTheDocument();
    expect(screen.queryByLabelText("行内评论 src/ai.rs:12 (新侧)")).not.toBeInTheDocument();

    await user.type(screen.getByLabelText("PR Review 总结"), " updated");
    await waitFor(() => expect(putBodies.length).toBeGreaterThanOrEqual(1));
    const savedIds = putBodies[putBodies.length - 1]!.inline_comments.map((c) => c.id);
    expect(savedIds).toEqual(["manual-remote-keep"]);
  });

  it("rolls back in-flight DELETE failure on remount, restores old draft, and shows error alert", async () => {
    const user = userEvent.setup();
    const deleteDeferred = createDeferred<Response>();
    const deleteStarted = createDeferred<void>();
    const existingDraft: ReplyDraftDto = {
      id: "reply-draft:pr-reply-1",
      item_id: "pr-reply-1",
      protocol: "github_pr",
      target_revision: "abcdef1234567",
      to: [],
      cc: [],
      review_decision: "comment",
      body_text: "old",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 400,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-del-fail", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: existingDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "DELETE") {
        deleteStarted.resolve();
        return deleteDeferred.promise;
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view1 = renderApp();
    expect(await screen.findByLabelText("PR Review 总结")).toHaveValue("old");
    await user.click(screen.getByRole("button", { name: "清空草稿" }));
    await deleteStarted.promise;
    view1.unmount();

    // Immediately remount while DELETE is still in-flight; GET returns "old", then DELETE fails.
    const view2 = renderApp();
    expect(await screen.findByText("正在加载草稿…")).toBeInTheDocument();
    deleteDeferred.resolve(
      jsonResponse({ code: "db_error", message: "disk full" }, 500),
    );
    await waitFor(() => {
      expect(screen.getByLabelText("PR Review 总结")).toHaveValue("old");
      expect(screen.getByRole("alert")).toHaveTextContent("disk full");
    });
    view2.unmount();
  });

  it("rolls back DELETE failure to server snapshot B (never obsolete historical A) and saves B!", async () => {
    const user = userEvent.setup();
    const deleteDeferred = createDeferred<Response>();
    const deleteStarted = createDeferred<void>();
    let serverBody = "";
    const putBodies: string[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-del-b", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        if (!serverBody) {
          return jsonResponse({ draft: undefined });
        }
        return jsonResponse({
          draft: {
            id: "reply-draft:pr-reply-1",
            item_id: "pr-reply-1",
            protocol: "github_pr",
            target_revision: "abcdef1234567",
            to: [],
            cc: [],
            review_decision: "comment",
            body_text: serverBody,
            inline_comments: [],
            dismissed_inline_ids: [],
            trim_context: false,
            trailers: [],
            updated_at: 400,
          },
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        serverBody = body.body_text;
        putBodies.push(body.body_text);
        return jsonResponse({
          draft: {
            id: "reply-draft:pr-reply-1",
            item_id: "pr-reply-1",
            protocol: "github_pr",
            target_revision: "abcdef1234567",
            to: [],
            cc: [],
            review_decision: "comment",
            body_text: serverBody,
            inline_comments: [],
            dismissed_inline_ids: [],
            trim_context: false,
            trailers: [],
            updated_at: 500,
          },
          audit_id: putBodies.length,
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "DELETE") {
        deleteStarted.resolve();
        return deleteDeferred.promise;
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Client 1 saves `A` and unmounts.
    const view1 = renderApp();
    await user.type(await screen.findByLabelText("PR Review 总结"), "A");
    await waitFor(() => expect(serverBody).toBe("A"));
    view1.unmount();

    // Another client updates server draft to `B`.
    serverBody = "B";

    // Remount reads `B`, initiates DELETE, unmounts while in-flight.
    const view2 = renderApp();
    expect(await screen.findByLabelText("PR Review 总结")).toHaveValue("B");
    await user.click(screen.getByRole("button", { name: "清空草稿" }));
    await deleteStarted.promise;
    view2.unmount();

    // Immediately remount while DELETE is in-flight; GET returns `B`, then DELETE fails.
    const view3 = renderApp();
    expect(await screen.findByText("正在加载草稿…")).toBeInTheDocument();
    deleteDeferred.resolve(
      jsonResponse({ code: "db_error", message: "delete rejected" }, 500),
    );
    await waitFor(() => {
      expect(screen.getByLabelText("PR Review 总结")).toHaveValue("B");
      expect(screen.getByRole("alert")).toHaveTextContent("delete rejected");
    });

    // Appending `!` MUST save `B!`, never obsolete `A!`.
    await user.type(screen.getByLabelText("PR Review 总结"), "!");
    await waitFor(() => expect(putBodies[putBodies.length - 1]).toBe("B!"));
    view3.unmount();
  });

  it("atomically un-dismisses and re-inserts a targeted PR thread when user explicitly clicks reply again with a new nonce", async () => {
    const user = userEvent.setup();
    let storedDraft: ReplyDraftDto | undefined;
    const putBodies: SaveReplyDraftRequest[] = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-retarget", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
          files: [],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: storedDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        putBodies.push(body);
        storedDraft = {
          id: "reply-draft:pr-reply-1",
          item_id: "pr-reply-1",
          protocol: "github_pr",
          target_revision: body.target_revision,
          to: [],
          cc: [],
          review_decision: body.review_decision,
          body_text: body.body_text,
          inline_comments: body.inline_comments,
          dismissed_inline_ids: body.dismissed_inline_ids,
          trim_context: false,
          trailers: [],
          updated_at: 500,
        };
        return jsonResponse({ draft: storedDraft, audit_id: putBodies.length });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    await screen.findByLabelText("PR Review 总结");
    const targetPayload = {
      protocol: "github_pr" as const,
      itemId: "pr-reply-1",
      revision: "abcdef1234567",
      floorId: "pr-c-t1",
      authorLabel: "@bob",
      authorLogin: "bob",
      threadId: "T1",
      filePath: "src/a.rs",
      side: "new" as const,
      startLine: 10,
    };

    // First targeted reply -> delete -> dismissed_inline_ids contains "thread:T1".
    act(() => useUiStore.getState().setReplyTarget(targetPayload));
    expect(await screen.findByLabelText("行内评论 src/a.rs:10 (新侧)")).toHaveValue("@bob ");
    await user.click(screen.getByRole("button", { name: "移除行内评论 src/a.rs:10 (新侧)" }));
    await waitFor(() => {
      expect(storedDraft?.dismissed_inline_ids).toContain("thread:T1");
    });

    // User explicitly clicks reply on T1 AGAIN (fresh nonce) -> MUST atomically
    // un-dismiss AND keep `@bob ` inserted (never filtered out in same commit).
    act(() => useUiStore.getState().setReplyTarget(targetPayload));
    expect(await screen.findByLabelText("行内评论 src/a.rs:10 (新侧)")).toHaveValue("@bob ");
    await waitFor(() => {
      expect(storedDraft?.dismissed_inline_ids).toEqual([]);
      expect(storedDraft?.inline_comments).toHaveLength(1);
      expect(storedDraft?.inline_comments[0]?.body).toBe("@bob ");
    });
    view.unmount();
  });

  it("remaps uniquely shifted PR inline comments and flags uncertain locations on head migration", () => {
    const newDiff: ItemDiffResponse = {
      item_id: "pr-mig",
      protocol: "github_pr",
      revision: "new-sha",
      available_revisions: ["old-sha", "new-sha"],
      total_additions: 4,
      total_deletions: 0,
      viewed_count: 0,
      files: [
        {
          old_path: "src/app.rs",
          new_path: "src/app.rs",
          display_path: "src/app.rs",
          status: "modified",
          additions: 4,
          deletions: 0,
          viewed: false,
          hunks: [
            {
              header: "@@ -10,4 +10,5 @@",
              old_start: 10,
              old_lines: 4,
              new_start: 10,
              new_lines: 5,
              lines: [
                { kind: "context", old_line: 10, new_line: 10, content: "let unique_anchor = 42;", no_newline_at_eof: false },
                { kind: "context", old_line: 11, new_line: 11, content: "let dup = true;", no_newline_at_eof: false },
                { kind: "addition", new_line: 12, content: "let changed_code = 99;", no_newline_at_eof: false },
                { kind: "context", old_line: 12, new_line: 13, content: "let dup = true;", no_newline_at_eof: false },
                { kind: "addition", new_line: 14, content: "let shifted_line = 7;", no_newline_at_eof: false },
              ],
            },
          ],
        },
      ],
    };

    const result = migratePrInlineComments({
      newDiff,
      comments: [
        {
          id: "c-unchanged",
          file_path: "src/app.rs",
          diff_side: "RIGHT",
          start_line: 10,
          body: "Unchanged comment",
          code_context: "let unique_anchor = 42;",
        },
        {
          id: "c-shifted",
          file_path: "src/app.rs",
          diff_side: "RIGHT",
          start_line: 120,
          body: "Shifted comment",
          code_context: "let shifted_line = 7;",
        },
        {
          id: "c-changed",
          file_path: "src/app.rs",
          diff_side: "RIGHT",
          start_line: 12,
          body: "Changed code comment",
          code_context: "let old_code = 1;",
        },
        {
          id: "c-ambiguous",
          file_path: "src/app.rs",
          diff_side: "RIGHT",
          start_line: 99,
          body: "Ambiguous comment",
          code_context: "let dup = true;",
        },
        {
          id: "c-removed-file",
          file_path: "src/deleted.rs",
          diff_side: "RIGHT",
          start_line: 5,
          body: "Deleted file comment",
          code_context: "fn gone() {}",
        },
      ],
    });

    expect(result.comments.find((c) => c.id === "c-unchanged")?.start_line).toBe(10);
    expect(result.uncertainById["c-unchanged"]).toBeUndefined();

    expect(result.comments.find((c) => c.id === "c-shifted")?.start_line).toBe(14);
    expect(result.relocatedById["c-shifted"]?.reason).toBe("remapped");
    expect(result.uncertainById["c-shifted"]).toBeUndefined();

    expect(result.comments.find((c) => c.id === "c-changed")?.body).toBe("Changed code comment");
    expect(result.uncertainById["c-changed"]?.reason).toBe("content_changed");

    expect(result.comments.find((c) => c.id === "c-ambiguous")?.body).toBe("Ambiguous comment");
    expect(result.uncertainById["c-ambiguous"]?.reason).toBe("ambiguous_match");

    expect(result.comments.find((c) => c.id === "c-removed-file")?.body).toBe("Deleted file comment");
    expect(result.uncertainById["c-removed-file"]?.reason).toBe("file_missing");
  });

  it("blocks Dry-Run after migrating a PR draft with uncertain locations until reviewer confirms", async () => {
    const user = userEvent.setup();
    const staleDraft: ReplyDraftDto = {
      id: "reply-draft:pr-reply-1",
      item_id: "pr-reply-1",
      protocol: "github_pr",
      target_revision: "oldsha-head",
      to: [],
      cc: [],
      review_decision: "approve",
      body_text: "Approved on old head",
      inline_comments: [
        {
          id: "c-shifted",
          file_path: "src/reply.ts",
          diff_side: "RIGHT",
          start_line: 120,
          body: "Check shifted helper.",
          origin: "manual",
          code_context: "export function guardEmpty() {}",
        },
        {
          id: "c-uncertain",
          file_path: "src/removed.ts",
          diff_side: "RIGHT",
          start_line: 15,
          body: "Do not lose this comment text.",
          origin: "manual",
          code_context: "const removed = true;",
        },
      ],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 400,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-mig", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-reply-1/discussion") {
        return jsonResponse({ item_id: "pr-reply-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-reply-1/diff")) {
        return jsonResponse({
          item_id: "pr-reply-1",
          protocol: "github_pr",
          revision: "abcdef1234567",
          available_revisions: ["abcdef1234567"],
          total_additions: 1,
          total_deletions: 0,
          viewed_count: 0,
          files: [
            {
              old_path: "src/reply.ts",
              new_path: "src/reply.ts",
              display_path: "src/reply.ts",
              status: "modified",
              additions: 1,
              deletions: 0,
              viewed: false,
              hunks: [
                {
                  header: "@@ -149,1 +149,2 @@",
                  old_start: 149,
                  old_lines: 1,
                  new_start: 149,
                  new_lines: 2,
                  lines: [
                    { kind: "addition", new_line: 150, content: "export function guardEmpty() {}", no_newline_at_eof: false },
                  ],
                },
              ],
            },
          ],
        });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: staleDraft });
      }
      if (url === "/api/v1/items/pr-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        return jsonResponse({ draft: { ...staleDraft, ...body, updated_at: 600 }, audit_id: 9 });
      }
      if (url === "/api/v1/items/pr-reply-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    await screen.findByRole("button", { name: "迁移并重置审核决定" });
    await user.click(screen.getByRole("button", { name: "迁移并重置审核决定" }));

    // Shifted comment remapped 120 -> 150 with notice badge.
    expect(await screen.findByText("src/reply.ts:150 (新侧)")).toBeInTheDocument();
    expect(screen.getByText("已重映射")).toBeInTheDocument();

    // Missing file comment preserves body, flags uncertain location, and blocks Dry-Run.
    expect(screen.getByLabelText("行内评论 src/removed.ts:15 (新侧)")).toHaveValue(
      "Do not lose this comment text.",
    );
    expect(screen.getByText("位置待确认")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Dry-Run 校验与预览" })).toBeDisabled();

    // Confirming the uncertain location unblocks Dry-Run.
    await user.click(screen.getByRole("button", { name: "确认位置无误 src/removed.ts:15 (新侧)" }));
    await waitFor(() => {
      expect(screen.getByRole("button", { name: "Dry-Run 校验与预览" })).toBeEnabled();
    });
    view.unmount();
  });

  it("enables Tested-by for a verified passing build, warns on blank identity, and passes allow_human_tested_by (#169)", async () => {
    const user = userEvent.setup();
    const dryRunOptions: Array<{ allow_human_signed_off_by: boolean; allow_human_tested_by: boolean }> = [];
    const savedPayloads: SaveReplyDraftRequest[] = [];

    useUiStore.setState({ selectedItemId: "ml-reply-1", activeTab: "reply" });
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-169", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/info") {
        return jsonResponse({
          name: "corantod",
          version: "0.1.0",
          api_version: "v1",
          bind_addr: "127.0.0.1:8080",
          static_assets_available: true,
        });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/builds") {
        return jsonResponse({
          runs: [
            {
              id: "build-v2-ok",
              item_id: "ml-reply-1",
              repo_id: "repo-ml",
              revision: "v2",
              git_head_sha: "abcdef1234567",
              recipe_id: "r1",
              recipe_name: "QEMU smoke",
              worktree_id: "wt-1",
              worktree_path: "/tmp/wt",
              status: "passed",
              source: "daemon_recipe_runner",
              tested_by_eligible: true,
              worktree_tree_digest: "deadbeef",
              worktree_mutated_during_run: false,
              summary_text: "all passed",
              steps: [],
              started_at: 100,
              completed_at: 200,
            },
          ],
        });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: null });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        savedPayloads.push(body);
        return jsonResponse({
          draft: {
            id: "reply-draft:ml-reply-1",
            item_id: "ml-reply-1",
            protocol: "mailing_list",
            ...body,
            updated_at: 300,
          },
          audit_id: 1,
        });
      }
      if (url === "/api/v1/items/ml-reply-1/draft/dry-run" && method === "POST") {
        const reqBody = JSON.parse(typeof init?.body === "string" ? init.body : "{}") as {
          options: { allow_human_signed_off_by: boolean; allow_human_tested_by: boolean };
        };
        dryRunOptions.push(reqBody.options);
        return jsonResponse({
          ok: true,
          protocol: "mailing_list",
          action_kind: "mailing_list_reply",
          payload_sha256: "b".repeat(64),
          dry_run_audit_id: 21,
          preview_text: "ok",
          payload: {
            kind: "mailing_list_reply",
            item_id: "ml-reply-1",
            subject: "Re: test",
            references: [],
            to: ["ada@example.org"],
            cc: [],
            body_72col: "Tested fine.",
            trailers: [{ key: "Tested-by", value: "Alice <alice@example.org>" }],
            target_revision: "v2",
          },
          errors: [],
          warnings: [],
          read_only_notice: "Dry-run",
        });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    const identityInput = await screen.findByLabelText("Trailer 署名");
    expect(identityInput).toHaveValue("");
    expect(identityInput).toHaveAttribute("placeholder", "Name <email@example.org>");

    const testedByCheckbox = await screen.findByRole("checkbox", { name: /Tested-by:/ });
    await waitFor(() => {
      expect(testedByCheckbox).toBeEnabled();
    });

    await user.click(testedByCheckbox);
    expect(await screen.findByRole("alert")).toHaveTextContent("请填写署名身份");

    await user.type(identityInput, "Alice <alice@example.org>");
    await user.click(screen.getByRole("button", { name: "Dry-Run 校验与预览" }));
    await screen.findByLabelText("Dry-Run 校验预览");

    expect(dryRunOptions).toEqual([
      { allow_human_signed_off_by: false, allow_human_tested_by: true },
    ]);
    expect(savedPayloads[savedPayloads.length - 1]?.trailers).toEqual([
      { key: "Tested-by", value: "Alice <alice@example.org>" },
    ]);
    view.unmount();
  });

  it("edits quoted hunks inline, merges later margin drafts into restored quote_block, and avoids `-- ` separator (#170)", async () => {
    const user = userEvent.setup();
    const savedPayloads: SaveReplyDraftRequest[] = [];
    const savedDraft = {
      id: "reply-draft:ml-reply-1",
      item_id: "ml-reply-1",
      protocol: "mailing_list" as const,
      target_revision: "v2",
      target_message_id: "cover-v2@example.org",
      reply_to_addr: "ada@example.org",
      subject: "Re: [PATCH v2 0/1] riscv: guard empty tlb range",
      to: ["ada@example.org"],
      cc: [],
      body_text: "> diff --git a/arch/riscv/mm/tlbflush.c b/arch/riscv/mm/tlbflush.c\n> +return;",
      quote_block: "> diff --git a/arch/riscv/mm/tlbflush.c b/arch/riscv/mm/tlbflush.c\n> +return;",
      manual_body: "Initial note.",
      closing_note: "Cheers.",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: true,
      trailers: [],
      updated_at: 400,
    };

    // Simulate a margin draft added in Changes after the reply draft was already saved.
    useMarginStore.getState().saveDraft({
      id: "manual-later-170",
      itemId: "ml-reply-1",
      revision: "v2",
      filePath: "arch/riscv/mm/tlbflush.c",
      side: "new",
      startLine: 11,
      endLine: 11,
      body: "Later margin comment from Changes.",
      origin: "manual",
      updatedAt: 500,
    });
    useUiStore.setState({ selectedItemId: "ml-reply-1", activeTab: "reply" });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-170", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/info") {
        return jsonResponse({
          name: "corantod",
          version: "0.1.0",
          api_version: "v1",
          bind_addr: "127.0.0.1:8080",
          static_assets_available: true,
        });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: savedDraft });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        savedPayloads.push(body);
        return jsonResponse({ draft: { ...savedDraft, ...body, updated_at: 600 }, audit_id: 2 });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    const quoteEditor = requireTextarea(await screen.findByLabelText("引用区（可直接编辑）"));
    await waitFor(() => {
      expect(quoteEditor.value).toContain("Later margin comment from Changes.");
    });

    await user.type(quoteEditor, "\nInline reply edited directly.");
    view.unmount();

    await waitFor(() => {
      expect(savedPayloads.length).toBeGreaterThanOrEqual(1);
    });
    const last = savedPayloads[savedPayloads.length - 1]!;
    expect(last.quote_block).toContain("Inline reply edited directly.");
    expect(last.body_text).toContain("Initial note.");
    expect(last.body_text).toContain("Cheers.");
    expect(last.body_text).not.toContain("-- ");
  });
});

describe("Wave F3 outbound approval, send, submit & history", () => {
  beforeEach(() => {
    vi.restoreAllMocks();
    vi.stubGlobal("WebSocket", MockWebSocket);
    resetDraftQueueForTests();
    useMarginStore.setState({ draftsByScope: {}, deletedDraftIdsByScope: {} });
    useUiStore.setState({
      authenticated: true,
      selectedItemId: null,
      activeTab: "reply",
      replyTarget: null,
    });
  });

  afterEach(() => {
    vi.unstubAllGlobals();
  });

  it("sends a mailing list reply via Gate 3 confirmation, shows per-message outcome, and invalidates confirmation on draft edit", async () => {
    const user = userEvent.setup();
    const sha = "d".repeat(64);
    const savedDraft: ReplyDraftDto = {
      id: "reply-draft:ml-reply-1",
      item_id: "ml-reply-1",
      protocol: "mailing_list",
      target_revision: "v2",
      target_message_id: "msg-root@example.org",
      reply_to_addr: "alice@example.org",
      subject: "Re: [PATCH v2] riscv: cleanup",
      to: ["alice@example.org"],
      cc: ["linux-riscv@lists.infradead.org"],
      body_text: "Looks good.",
      quote_block: "> old",
      manual_body: "Looks good.",
      closing_note: "",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: true,
      trailers: [],
      updated_at: 200,
    };

    let deliveryHistory: unknown[] = [
      {
        id: "dlv-past-1",
        item_id: "ml-reply-1",
        action_kind: "mailing_list_reply",
        transport: "git_send_email",
        payload_sha256: "9".repeat(64),
        approval_token_id: "atok-old",
        status: "sent",
        total_messages: 1,
        sent_count: 1,
        failed_count: 0,
        created_at: 1700000000,
        updated_at: 1700000005,
        messages: [
          {
            id: "msg-past-1",
            delivery_id: "dlv-past-1",
            sequence_index: 0,
            label: "[reply]",
            message_id: "<past-1@coranto.invalid>",
            subject: "Re: [PATCH v1] riscv: cleanup",
            recipients: ["alice@example.org"],
            status: "sent",
          },
        ],
      },
    ];

    const approveSpy = vi.fn().mockReturnValue({
      token_id: "atok-new",
      approval_token: "fresh-ml-token",
      protocol: "mailing_list",
      action_kind: "mailing_list_reply",
      payload_sha256: sha,
      created_at: 1700000100,
      expires_at: 1700000400,
      dry_run_audit_id: 55,
    });
    const sendSpy = vi.fn();

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-f3", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/info") {
        return jsonResponse({
          name: "corantod",
          version: "0.1.0",
          api_version: "v1",
          bind_addr: "127.0.0.1:8080",
          static_assets_available: true,
        });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/builds") {
        return jsonResponse({ runs: [] });
      }
      if (url === "/api/v1/items/ml-reply-1/outbound/mail/deliveries") {
        return jsonResponse(deliveryHistory);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: savedDraft });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        return jsonResponse({ draft: { ...savedDraft, ...body, updated_at: 300 }, audit_id: 2 });
      }
      if (url === "/api/v1/items/ml-reply-1/draft/dry-run" && method === "POST") {
        return jsonResponse({
          ok: true,
          protocol: "mailing_list",
          action_kind: "mailing_list_reply",
          payload_sha256: sha,
          dry_run_audit_id: 55,
          preview_text: "Subject: Re: [PATCH v2] riscv: cleanup\n\nLooks good.",
          payload: {
            kind: "mailing_list_reply",
            item_id: "ml-reply-1",
            subject: "Re: [PATCH v2] riscv: cleanup",
            in_reply_to: "msg-root@example.org",
            references: ["msg-root@example.org"],
            to: ["alice@example.org"],
            cc: ["linux-riscv@lists.infradead.org"],
            body_72col: "Looks good.",
            trailers: [],
            target_revision: "v2",
          },
          errors: [],
          warnings: [],
          read_only_notice: "Dry-run only",
        });
      }
      if (url === "/api/v1/outbound/approve" && method === "POST") {
        return jsonResponse(approveSpy(init?.body), 201);
      }
      if (url === "/api/v1/outbound/mail/send" && method === "POST") {
        sendSpy(init?.body);
        const sentDelivery = {
          id: "dlv-new-1",
          item_id: "ml-reply-1",
          action_kind: "mailing_list_reply",
          transport: "git_send_email",
          payload_sha256: sha,
          approval_token_id: "atok-new",
          status: "sent",
          total_messages: 1,
          sent_count: 1,
          failed_count: 0,
          created_at: 1700000101,
          updated_at: 1700000102,
          messages: [
            {
              id: "msg-new-1",
              delivery_id: "dlv-new-1",
              sequence_index: 0,
              label: "[reply]",
              message_id: "<new-1@coranto.invalid>",
              subject: "Re: [PATCH v2] riscv: cleanup",
              recipients: ["alice@example.org"],
              status: "sent",
            },
          ],
        };
        deliveryHistory = [sentDelivery, ...deliveryHistory];
        return jsonResponse({
          delivery: sentDelivery,
          approval_audit_id: 56,
          outcome_audit_id: 57,
        });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: "ml-reply-1", activeTab: "reply" });
    renderApp();

    // Past delivery persisted on daemon is shown immediately on mount.
    expect(await screen.findByText("dlv-past-1")).toBeInTheDocument();

    // Open confirm modal via preflight -> send button.
    await user.click(screen.getByRole("button", { name: "预检并发送回信" }));
    expect(
      await screen.findByRole("dialog", { name: "确认发送 Mailing List 回信" }),
    ).toBeInTheDocument();
    expect(screen.getByRole("dialog")).not.toHaveTextContent(sha);

    // Confirm and send.
    await user.click(screen.getByRole("button", { name: "确认并发送回信" }));

    await waitFor(() => {
      expect(approveSpy).toHaveBeenCalledTimes(1);
      expect(sendSpy).toHaveBeenCalledTimes(1);
    });
    expect(await screen.findByText(/投递状态：sent/)).toBeInTheDocument();
    const historySection = screen.getByRole("region", { name: /历史发信记录/ });
    expect(await within(historySection).findByText("dlv-new-1")).toBeInTheDocument();
    expect(screen.getAllByText(/<new-1@coranto\.invalid>/).length).toBeGreaterThanOrEqual(1);
  });

  it("invalidates an open confirmation modal as soon as the draft is edited", async () => {
    const user = userEvent.setup();
    const sha = "e".repeat(64);
    const savedDraft: ReplyDraftDto = {
      id: "reply-draft:ml-reply-1",
      item_id: "ml-reply-1",
      protocol: "mailing_list",
      target_revision: "v2",
      target_message_id: "msg-root@example.org",
      reply_to_addr: "alice@example.org",
      subject: "Re: [PATCH v2] riscv: cleanup",
      to: ["alice@example.org"],
      cc: [],
      body_text: "Initial",
      quote_block: "",
      manual_body: "Initial",
      closing_note: "",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: true,
      trailers: [],
      updated_at: 200,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-inv", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/info") {
        return jsonResponse({
          name: "corantod",
          version: "0.1.0",
          api_version: "v1",
          bind_addr: "127.0.0.1:8080",
          static_assets_available: true,
        });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-reply-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-reply-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-reply-1/builds") {
        return jsonResponse({ runs: [] });
      }
      if (url === "/api/v1/items/ml-reply-1/outbound/mail/deliveries") {
        return jsonResponse([]);
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "GET") {
        return jsonResponse({ draft: savedDraft });
      }
      if (url === "/api/v1/items/ml-reply-1/draft" && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        return jsonResponse({ draft: { ...savedDraft, ...body, updated_at: 300 }, audit_id: 2 });
      }
      if (url === "/api/v1/items/ml-reply-1/draft/dry-run" && method === "POST") {
        return jsonResponse({
          ok: true,
          protocol: "mailing_list",
          action_kind: "mailing_list_reply",
          payload_sha256: sha,
          dry_run_audit_id: 66,
          preview_text: "Initial",
          payload: {
            kind: "mailing_list_reply",
            item_id: "ml-reply-1",
            subject: "Re: [PATCH v2] riscv: cleanup",
            in_reply_to: "msg-root@example.org",
            references: [],
            to: ["alice@example.org"],
            cc: [],
            body_72col: "Initial",
            trailers: [],
            target_revision: "v2",
          },
          errors: [],
          warnings: [],
          read_only_notice: "Dry-run only",
        });
      }
      if (url === "/api/v1/items/ml-reply-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: "ml-reply-1", activeTab: "reply" });
    renderApp();

    const bodyEditor = await screen.findByLabelText("Mailing List 72 列回信正文");
    await user.click(screen.getByRole("button", { name: "预检并发送回信" }));
    expect(
      await screen.findByRole("dialog", { name: "确认发送 Mailing List 回信" }),
    ).toBeInTheDocument();

    // Editing the underlying draft immediately invalidates and closes the modal.
    act(() => {
      const setter = Object.getOwnPropertyDescriptor(
        HTMLTextAreaElement.prototype,
        "value",
      )?.set;
      setter?.call(bodyEditor, "Edited after preflight");
      bodyEditor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await waitFor(() => {
      expect(
        screen.queryByRole("dialog", { name: "确认发送 Mailing List 回信" }),
      ).not.toBeInTheDocument();
    });
  });

  it("submits batched GitHub PR review, surfaces past submissions, and handles stale HEAD warning", async () => {
    const user = userEvent.setup();
    const headSha = "1".repeat(40);
    const prItem: InboxItemSummaryDto = { ...PR_ITEM, latest_revision: headSha };
    const prDetail: ItemDetailResponse = {
      ...PR_DETAIL,
      item: prItem,
      head_sha: headSha,
    };
    const sha = "f".repeat(64);
    let submitCount = 0;
    let submissions: unknown[] = [
      {
        id: "ghsub-past-1",
        item_id: prItem.id,
        repo_slug: prItem.repo_slug,
        pr_number: 42,
        head_sha: "0".repeat(40),
        decision: "comment",
        payload_sha256: "8".repeat(64),
        approval_token_id: "atok-old",
        status: "submitted",
        github_review_id: "777",
        github_html_url: "https://github.com/torvalds/linux/pull/42#pullrequestreview-777",
        inline_comment_count: 1,
        created_at: 1700000000,
        updated_at: 1700000001,
      },
    ];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-gh", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [prItem], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === `/api/v1/items/${prItem.id}/discussion`) {
        return jsonResponse({ item_id: prItem.id, protocol: "github_pr", messages: [] });
      }
      if (url.startsWith(`/api/v1/items/${prItem.id}/diff`)) {
        return jsonResponse({
          item_id: prItem.id,
          protocol: "github_pr",
          revision: headSha,
          available_revisions: [headSha],
          files: [],
          total_additions: 0,
          total_deletions: 0,
          viewed_count: 0,
        });
      }
      if (url === `/api/v1/items/${prItem.id}/outbound/github/submissions`) {
        return jsonResponse(submissions);
      }
      if (url === `/api/v1/items/${prItem.id}/draft` && method === "GET") {
        return jsonResponse({
          draft: {
            id: `reply-draft:${prItem.id}`,
            item_id: prItem.id,
            protocol: "github_pr",
            target_revision: headSha,
            to: [],
            cc: [],
            review_decision: "approve",
            body_text: "LGTM",
            inline_comments: [],
            dismissed_inline_ids: [],
            trim_context: false,
            trailers: [],
            updated_at: 200,
          },
        });
      }
      if (url === `/api/v1/items/${prItem.id}/draft` && method === "PUT") {
        const body = decodeSaveRequestBody(init?.body);
        return jsonResponse({
          draft: {
            id: `reply-draft:${prItem.id}`,
            item_id: prItem.id,
            protocol: "github_pr",
            ...body,
            updated_at: 300,
          },
          audit_id: 2,
        });
      }
      if (url === `/api/v1/items/${prItem.id}/draft/dry-run` && method === "POST") {
        return jsonResponse({
          ok: true,
          protocol: "github_pr",
          action_kind: "github_pr_review",
          payload_sha256: sha,
          dry_run_audit_id: 77,
          preview_text: "LGTM",
          payload: {
            kind: "github_pr_review",
            item_id: prItem.id,
            repo_slug: prItem.repo_slug,
            pr_number: 42,
            head_sha: headSha,
            decision: "approve",
            summary: "LGTM",
            inline_comments: [],
          },
          errors: [],
          warnings: [],
          read_only_notice: "Dry-run only",
        });
      }
      if (url === "/api/v1/outbound/approve" && method === "POST") {
        return jsonResponse(
          {
            token_id: `atok-gh-${submitCount + 1}`,
            approval_token: `tok-gh-${submitCount + 1}`,
            protocol: "github_pr",
            action_kind: "github_pr_review",
            payload_sha256: sha,
            created_at: 1700000100,
            expires_at: 1700000400,
            dry_run_audit_id: 77,
          },
          201,
        );
      }
      if (url === "/api/v1/outbound/github/review" && method === "POST") {
        submitCount += 1;
        if (submitCount === 1) {
          return jsonResponse(
            {
              code: "stale_head_sha",
              message: "PR head SHA changed from 11111111 to 22222222",
            },
            409,
          );
        }
        const created = {
          id: "ghsub-new-2",
          item_id: prItem.id,
          repo_slug: prItem.repo_slug,
          pr_number: 42,
          head_sha: headSha,
          decision: "approve",
          payload_sha256: sha,
          approval_token_id: "atok-gh-2",
          status: "submitted",
          github_review_id: "888",
          github_html_url: "https://github.com/torvalds/linux/pull/42#pullrequestreview-888",
          inline_comment_count: 0,
          created_at: 1700000200,
          updated_at: 1700000201,
        };
        submissions = [created, ...submissions];
        return jsonResponse(
          {
            submission: created,
            head_freshness: {
              payload_head_sha: headSha,
              db_head_sha: headSha,
              live_head_sha: headSha,
              is_fresh: true,
            },
            approval_audit_id: 78,
            result_audit_id: 79,
          },
          201,
        );
      }
      if (url === `/api/v1/items/${prItem.id}`) {
        return jsonResponse(prDetail);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    useUiStore.setState({ selectedItemId: prItem.id, activeTab: "reply" });
    renderApp();

    // Past GitHub submission rendered on mount.
    expect(await screen.findByText(/review #777/)).toBeInTheDocument();

    expect(screen.queryByText(/sha256:/i)).toBeNull();
    expect(screen.queryByTitle("8".repeat(64))).toBeNull();

    // First attempt returns 409 stale_head_sha.
    await user.click(screen.getByRole("button", { name: "预检并提交 Review" }));
    await user.click(
      await screen.findByRole("button", { name: "确认并提交 GitHub Review" }),
    );
    expect(
      await screen.findByText(/PR HEAD SHA 已变更，已阻止提交至过期提交/),
    ).toBeInTheDocument();

    await user.click(
      screen.getByRole("button", { name: "重新检查并迁移到最新 HEAD" }),
    );
    expect(
      await screen.findByText(/检测到 PR HEAD SHA 已更新/),
    ).toBeInTheDocument();

    // Second attempt succeeds and refreshes history.
    await user.click(screen.getByRole("button", { name: "预检并提交 Review" }));
    await user.click(
      await screen.findByRole("button", { name: "确认并提交 GitHub Review" }),
    );
    expect(await screen.findByText(/GitHub Review 已处理/)).toBeInTheDocument();
    expect(await screen.findByText(/review #888/)).toBeInTheDocument();
  });
});
