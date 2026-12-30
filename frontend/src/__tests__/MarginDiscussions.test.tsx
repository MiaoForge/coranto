import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { App } from "../App";
import { apiClient } from "../api/client";
import type {
  InboxItemSummaryDto,
  ItemDetailResponse,
  ItemDiffResponse,
  ItemDiscussionResponse,
} from "../generated";
import { useMarginStore } from "../store/marginStore";
import { useUiStore } from "../store/uiStore";
import { flattenDiffRows } from "../utils/diffLayout";
import { resolveDiffAnchor } from "../utils/discussion";
import {
  buildBezierConnectorPaths,
  buildDeterministicAiSuggestions,
  clusterMarginCards,
  computeNonCrossingMarginLayout,
} from "../utils/marginLayout";
import {
  enqueueDraftOperation,
  getQueuedDraftState,
  markDraftSaved,
  reconcileSavedDraftSnapshot,
  recordDraftEdit,
  resetDraftQueueForTests,
  waitForDraftQueueIdle,
} from "../utils/draftQueue";
import { buildMailingListInlineDraftSavePayload } from "../utils/replyComposer";

function evalCubicBezierY(y1: number, y2: number, t: number): number {
  const mt = 1 - t;
  return (
    mt * mt * mt * y1 +
    3 * mt * mt * t * y1 +
    3 * mt * t * t * y2 +
    t * t * t * y2
  );
}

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

function requireHtmlElement(el: Element | null, label: string): HTMLElement {
  if (!(el instanceof HTMLElement)) {
    throw new Error(`Expected HTMLElement for ${label}`);
  }
  return el;
}

function renderApp() {
  const qc = new QueryClient({ defaultOptions: { queries: { retry: false } } });
  return render(
    <QueryClientProvider client={qc}>
      <App />
    </QueryClientProvider>,
  );
}

const PR_ITEM: InboxItemSummaryDto = {
  id: "pr-margin-1",
  repo_id: "repo-1",
  repo_slug: "example/repo",
  repo_display_name: "Repo",
  protocol: "github_pr",
  external_id: "pr:42",
  role: "to_review",
  title: "Add margin discussion support",
  author_name: "grace",
  latest_revision: "sha-v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 2,
  created_at: 100,
  updated_at: 300,
};

const ML_ITEM: InboxItemSummaryDto = {
  id: "ml-margin-1",
  repo_id: "repo-ml",
  repo_slug: "linux-riscv",
  repo_display_name: "linux-riscv",
  protocol: "mailing_list",
  external_id: "series:tlb",
  role: "to_review",
  title: "[PATCH v2 1/1] riscv: guard empty tlb range",
  author_name: "Ada Lovelace",
  author_email: "ada@example.org",
  latest_revision: "v2",
  status: "open",
  triage_state: "inbox",
  message_or_comment_count: 2,
  created_at: 100,
  updated_at: 300,
};

const PR_DIFF: ItemDiffResponse = {
  item_id: "pr-margin-1",
  protocol: "github_pr",
  revision: "sha-v2",
  available_revisions: ["sha-v1", "sha-v2"],
  total_additions: 3,
  total_deletions: 1,
  viewed_count: 0,
  files: [
    {
      old_path: "src/tlb.rs",
      new_path: "src/tlb.rs",
      display_path: "src/tlb.rs",
      status: "modified",
      additions: 3,
      deletions: 1,
      viewed: false,
      hunks: [
        {
          header: "@@ -10,3 +10,5 @@",
          old_start: 10,
          old_lines: 3,
          new_start: 10,
          new_lines: 5,
          lines: [
            { kind: "context", old_line: 10, new_line: 10, content: "fn flush(start: u64, end: u64) {", no_newline_at_eof: false },
            { kind: "deletion", old_line: 11, content: "  let len = end - start;", no_newline_at_eof: false },
            { kind: "addition", new_line: 11, content: "  if end <= start { return; }", no_newline_at_eof: false },
            { kind: "addition", new_line: 12, content: "  let len = end - start;", no_newline_at_eof: false },
            { kind: "addition", new_line: 13, content: "  flush_range(start, len);", no_newline_at_eof: false },
            { kind: "context", old_line: 12, new_line: 14, content: "}", no_newline_at_eof: false },
          ],
        },
      ],
    },
  ],
};

const PR_DETAIL: ItemDetailResponse = {
  item: PR_ITEM,
  mail_message_count: 0,
  pr_comment_count: 2,
  pr_check_count: 0,
  navigation_targets: [
    { id: "src/tlb.rs", label: "src/tlb.rs", subtitle: "+3 -1", file_path: "src/tlb.rs" },
  ],
};

const PR_DISCUSSION: ItemDiscussionResponse = {
  item_id: "pr-margin-1",
  protocol: "github_pr",
  messages: [
    {
      id: "pr-c1",
      depth: 0,
      author_name: "Bob",
      author_login: "bob-dev",
      body: "Good guard, should we also log when start == end?",
      sent_at: 200,
      revision: "sha-v2",
      is_reply: false,
      thread_id: "thread-11",
      file_path: "src/tlb.rs",
      diff_side: "RIGHT",
      start_line: 11,
      end_line: 11,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
    {
      id: "pr-c2",
      parent_id: "pr-c1",
      depth: 1,
      author_name: "Alice",
      author_login: "alice-m",
      body: "No, keep the hot path silent.",
      sent_at: 260,
      revision: "sha-v2",
      is_reply: true,
      thread_id: "thread-11",
      file_path: "src/tlb.rs",
      diff_side: "RIGHT",
      start_line: 11,
      end_line: 11,
      is_resolved: false,
      is_outdated: false,
      file_refs: [],
    },
  ],
};

const ML_DIFF: ItemDiffResponse = {
  ...PR_DIFF,
  item_id: "ml-margin-1",
  protocol: "mailing_list",
  revision: "v2",
  available_revisions: ["v1", "v2"],
};

const ML_DETAIL: ItemDetailResponse = {
  item: ML_ITEM,
  mail_message_count: 2,
  pr_comment_count: 0,
  pr_check_count: 0,
  navigation_targets: [
    { id: "p1", label: "[PATCH v2 1/1] riscv: guard empty tlb range", patch_index: 1 },
  ],
};

const ML_DISCUSSION: ItemDiscussionResponse = {
  item_id: "ml-margin-1",
  protocol: "mailing_list",
  messages: [
    {
      id: "ml-m1",
      message_id: "review-1@example.org",
      depth: 0,
      author_name: "Linus Reviewer",
      author_address: "linus@example.org",
      subject: "Re: [PATCH v2 1/1] riscv: guard empty tlb range",
      body: "See src/tlb.rs:11 for the overflow check.",
      sent_at: 210,
      revision: "v2",
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [{ path: "src/tlb.rs", start_line: 11 }],
    },
    {
      id: "ml-m2",
      message_id: "review-2@example.org",
      parent_id: "ml-m1",
      depth: 1,
      author_name: "Ada Lovelace",
      author_address: "ada@example.org",
      subject: "Re: [PATCH v2 1/1] riscv: guard empty tlb range",
      body: "Agreed, I will keep src/tlb.rs:11 as early return.",
      sent_at: 240,
      revision: "v2",
      is_reply: true,
      is_resolved: false,
      is_outdated: false,
      file_refs: [{ path: "src/tlb.rs", start_line: 11 }],
    },
  ],
};

describe("marginLayout pure geometry and clustering", () => {
  it("lays out dense unsorted cards monotonically with zero overlap and zero Bézier crossings", () => {
    const dense = [
      { id: "c4", anchorY: 22, cardHeight: 140, severity: "note" as const, rowOrder: 4 },
      { id: "c1", anchorY: 10, cardHeight: 120, severity: "high" as const, rowOrder: 1 },
      { id: "c3", anchorY: 15, cardHeight: 90, severity: "note" as const, rowOrder: 3 },
      { id: "c2", anchorY: 15, cardHeight: 160, severity: "high" as const, rowOrder: 2 },
    ];
    const placements = computeNonCrossingMarginLayout(dense, {
      gap: 12,
      anchorOffset: 26,
      connectorOffset: 22,
      minTop: 0,
    });

    expect(placements.map((p) => p.id)).toEqual(["c1", "c2", "c3", "c4"]);
    for (let i = 1; i < placements.length; i += 1) {
      const prev = placements[i - 1]!;
      const curr = placements[i]!;
      expect(curr.cardTop).toBeGreaterThanOrEqual(prev.cardTop + prev.cardHeight + 12);
      expect(curr.connectorStartY).toBeGreaterThan(prev.connectorStartY);
      expect(curr.connectorEndY).toBeGreaterThan(prev.connectorEndY);
    }

    const curves = buildBezierConnectorPaths(placements, 600, 640);
    expect(curves).toHaveLength(4);
    for (let i = 0; i < curves.length; i += 1) {
      for (let j = i + 1; j < curves.length; j += 1) {
        const a = curves[i]!;
        const b = curves[j]!;
        for (let step = 0; step <= 20; step += 1) {
          const t = step / 20;
          expect(evalCubicBezierY(a.y1, a.y2, t)).toBeLessThan(
            evalCubicBezierY(b.y1, b.y2, t),
          );
        }
      }
    }
  });

  it("merges same-line community thread and AI fixture into one card and breaks cycles safely", () => {
    const flattened = flattenDiffRows(PR_DIFF.files, "unified", new Set(), {}, new Set());
    const ai = buildDeterministicAiSuggestions(PR_DIFF);
    expect(ai).toHaveLength(1);
    expect(ai[0]?.startLine).toBe(11);

    const cyclicDiscussion: ItemDiscussionResponse = {
      item_id: "pr-margin-1",
      protocol: "github_pr",
      messages: [
        { ...PR_DISCUSSION.messages[0]!, parent_id: "pr-c2" },
        PR_DISCUSSION.messages[1]!,
      ],
    };

    const cards = clusterMarginCards(
      PR_DIFF,
      flattened,
      cyclicDiscussion,
      ai,
      new Set(),
      new Set(),
    );
    // Line 11 merges both community thread messages AND the AI fixture into 1 card.
    expect(cards).toHaveLength(1);
    expect(cards[0]?.threadNodes).toHaveLength(2);
    expect(cards[0]?.suggestions).toHaveLength(1);

    // Adopting the AI suggestion removes only the AI block, preserving community thread.
    const adoptedCards = clusterMarginCards(
      PR_DIFF,
      flattened,
      PR_DISCUSSION,
      ai,
      new Set([ai[0]!.id]),
      new Set(),
    );
    expect(adoptedCards).toHaveLength(1);
    expect(adoptedCards[0]?.threadNodes).toHaveLength(2);
    expect(adoptedCards[0]?.suggestions).toHaveLength(0);
  });

  it("merges replacement lines on new side with AI, preserves per-floor reply ranges, and inherits/clusters ML replies safely", () => {
    const flattened = flattenDiffRows(ML_DIFF.files, "unified", new Set(), {}, new Set());
    const mlAi = buildDeterministicAiSuggestions(ML_DIFF);

    // (a) Blocking #1: side-less ML ref at replacement line 11 resolves to `new` side
    // and merges into ONE card with the AI fixture (no split deletion card).
    const mlMerged = clusterMarginCards(ML_DIFF, flattened, ML_DISCUSSION, mlAi, new Set(), new Set());
    expect(mlMerged).toHaveLength(1);
    expect(mlMerged[0]?.anchor.side).toBe("new");
    expect(mlMerged[0]?.lineKey).toBe("0:0:2");
    expect(mlMerged[0]?.threadNodes).toHaveLength(2);
    expect(mlMerged[0]?.suggestions).toHaveLength(1);

    // (b) Blocking #2: two PR threads sharing line 11 (t0: 11..11, t1: 11..13) keep
    // independent `anchorOverride` ranges even though the card header aggregates 11..13.
    const rangeDiscussion: ItemDiscussionResponse = {
      item_id: "pr-margin-1",
      protocol: "github_pr",
      messages: [
        {
          id: "t0",
          depth: 0,
          author_name: "Bob",
          author_login: "bob",
          body: "Single line 11",
          sent_at: 100,
          revision: "sha-v2",
          is_reply: false,
          thread_id: "th-0",
          file_path: "src/tlb.rs",
          diff_side: "RIGHT",
          start_line: 11,
          end_line: 11,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        {
          id: "t1",
          depth: 0,
          author_name: "Carol",
          author_login: "carol",
          body: "Range 11-13",
          sent_at: 120,
          revision: "sha-v2",
          is_reply: false,
          thread_id: "th-1",
          file_path: "src/tlb.rs",
          diff_side: "RIGHT",
          start_line: 11,
          end_line: 13,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
    };
    const prFlat = flattenDiffRows(PR_DIFF.files, "unified", new Set(), {}, new Set());
    const prCards = clusterMarginCards(PR_DIFF, prFlat, rangeDiscussion, [], new Set(), new Set());
    expect(prCards).toHaveLength(1);
    expect(prCards[0]?.anchor.startLine).toBe(11);
    expect(prCards[0]?.anchor.endLine).toBe(13);
    const t0Node = prCards[0]?.threadNodes.find((n) => n.id === "t0");
    const t1Node = prCards[0]?.threadNodes.find((n) => n.id === "t1");
    expect(t0Node?.anchorOverride?.startLine).toBe(11);
    expect(t0Node?.anchorOverride?.endLine).toBe(11);
    expect(t1Node?.anchorOverride?.startLine).toBe(11);
    expect(t1Node?.anchorOverride?.endLine).toBe(13);

    // (c) Blocking #3: ML reply without `file_refs` inherits parent anchor, neighboring
    // same-hunk line 12 merges into parent card keeping its own line 12, and cross-revision
    // reply does NOT inherit.
    const mlBranchDiscussion: ItemDiscussionResponse = {
      item_id: "ml-margin-1",
      protocol: "mailing_list",
      messages: [
        ML_DISCUSSION.messages[0]!,
        {
          id: "ml-no-ref",
          message_id: "review-no-ref@example.org",
          parent_id: "ml-m1",
          depth: 1,
          author_name: "Grace",
          author_address: "grace@example.org",
          subject: "Re: [PATCH v2 1/1] riscv: guard empty tlb range",
          body: "Agreed.",
          sent_at: 250,
          revision: "v2",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        {
          id: "ml-neighbor",
          message_id: "review-12@example.org",
          parent_id: "ml-m1",
          depth: 1,
          author_name: "Kent",
          author_address: "kent@example.org",
          subject: "Re: [PATCH v2 1/1] riscv: guard empty tlb range",
          body: "Also check src/tlb.rs:12.",
          sent_at: 260,
          revision: "v2",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [{ path: "src/tlb.rs", start_line: 12 }],
        },
        {
          id: "ml-cross-rev",
          message_id: "review-v1@example.org",
          parent_id: "ml-m1",
          depth: 1,
          author_name: "Old",
          author_address: "old@example.org",
          subject: "Re: [PATCH v1 1/1] riscv: guard empty tlb range",
          body: "Stale revision reply.",
          sent_at: 270,
          revision: "v1",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
    };
    const branchCards = clusterMarginCards(
      ML_DIFF,
      flattened,
      mlBranchDiscussion,
      [],
      new Set(),
      new Set(),
    );
    expect(branchCards).toHaveLength(1);
    const ids = branchCards[0]?.threadNodes.map((n) => n.id);
    expect(ids).toEqual(["ml-m1", "ml-no-ref", "ml-neighbor"]);
    expect(branchCards[0]?.threadNodes.find((n) => n.id === "ml-neighbor")?.anchorOverride?.startLine).toBe(12);
    expect(branchCards[0]?.threadNodes.find((n) => n.id === "ml-no-ref")?.message.message_id).toBe(
      "review-no-ref@example.org",
    );
  });

  it("enforces round-2 anchor consistency, multi-ref isolation, PR protocol boundary, and merged AI redirect", () => {
    const mlFlat = flattenDiffRows(ML_DIFF.files, "unified", new Set(), {}, new Set());
    const prFlat = flattenDiffRows(PR_DIFF.files, "unified", new Set(), {}, new Set());

    // (1) Shared `resolveDiffAnchor` prefers `new` side (0:0:2) on replacement line 11,
    // matching right-margin clustering exactly.
    const deepLinkRes = resolveDiffAnchor(ML_DIFF, {
      itemId: "ml-margin-1",
      revision: "v2",
      filePath: "src/tlb.rs",
      startLine: 11,
    });
    expect(deepLinkRes.status).toBe("matched");
    if (deepLinkRes.status === "matched") {
      expect(deepLinkRes.primaryLineKey).toBe("0:0:2");
      expect(deepLinkRes.lineKeys).toEqual(["0:0:2"]);
    }

    // (2) Multi-ref message keeps distinct `anchorOverride` per card, and unanchored
    // child reply does NOT arbitrarily inherit the first ref of a multi-ref parent.
    const multiRefDisc: ItemDiscussionResponse = {
      item_id: "ml-margin-1",
      protocol: "mailing_list",
      messages: [
        {
          id: "ml-multi",
          message_id: "multi@example.org",
          depth: 0,
          author_name: "Reviewer",
          author_address: "rev@example.org",
          subject: "[PATCH v2 1/1] tlb",
          body: "Check src/tlb.rs:11 and src/tlb.rs:14.",
          sent_at: 100,
          revision: "v2",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [
            { path: "src/tlb.rs", start_line: 11 },
            { path: "src/tlb.rs", start_line: 14 },
          ],
        },
        {
          id: "ml-multi-child",
          message_id: "multi-child@example.org",
          parent_id: "ml-multi",
          depth: 1,
          author_name: "Author",
          author_address: "ada@example.org",
          subject: "Re: [PATCH v2 1/1] tlb",
          body: "Will update both.",
          sent_at: 120,
          revision: "v2",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
    };
    const multiCards = clusterMarginCards(ML_DIFF, mlFlat, multiRefDisc, [], new Set(), new Set());
    expect(multiCards).toHaveLength(2);
    const card11 = multiCards.find((c) => c.anchor.startLine === 11);
    const card14 = multiCards.find((c) => c.anchor.startLine === 14);
    expect(card11?.threadNodes).toHaveLength(1);
    expect(card11?.threadNodes[0]?.anchorOverride?.startLine).toBe(11);
    expect(card14?.threadNodes).toHaveLength(1);
    expect(card14?.threadNodes[0]?.anchorOverride?.startLine).toBe(14);

    // (3) GitHub PR protocol boundary: PR body's display-layer `parent_id` must NOT
    // pull ordinary issue comments or independent review threads into line 11.
    const prBoundaryDisc: ItemDiscussionResponse = {
      item_id: "pr-margin-1",
      protocol: "github_pr",
      messages: [
        {
          id: "pr-body:pr-margin-1",
          depth: 0,
          author_name: "Author",
          author_login: "grace",
          body: "Body mentions src/tlb.rs:11",
          sent_at: 100,
          revision: "sha-v2",
          is_reply: false,
          is_resolved: false,
          is_outdated: false,
          file_refs: [{ path: "src/tlb.rs", start_line: 11 }],
        },
        {
          id: "pr-issue-comment",
          parent_id: "pr-body:pr-margin-1",
          depth: 1,
          author_name: "Spectator",
          author_login: "spec",
          body: "LGTM overall!",
          sent_at: 110,
          revision: "sha-v2",
          is_reply: true,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
        {
          id: "pr-thread-12",
          parent_id: "pr-body:pr-margin-1",
          depth: 1,
          author_name: "Bob",
          author_login: "bob",
          body: "Thread comment on line 12",
          sent_at: 120,
          revision: "sha-v2",
          is_reply: true,
          thread_id: "thread-12",
          file_path: "src/tlb.rs",
          diff_side: "RIGHT",
          start_line: 12,
          end_line: 12,
          is_resolved: false,
          is_outdated: false,
          file_refs: [],
        },
      ],
    };
    const prBoundaryCards = clusterMarginCards(
      PR_DIFF,
      prFlat,
      prBoundaryDisc,
      [],
      new Set(),
      new Set(),
    );
    expect(prBoundaryCards).toHaveLength(2);
    expect(prBoundaryCards[0]?.anchor.startLine).toBe(11);
    expect(prBoundaryCards[0]?.threadNodes.map((n) => n.id)).toEqual(["pr-body:pr-margin-1"]);
    expect(prBoundaryCards[1]?.anchor.startLine).toBe(12);
    expect(prBoundaryCards[1]?.threadNodes.map((n) => n.id)).toEqual(["pr-thread-12"]);

    // (4) AI suggestion on child line 11 follows ±3 branch merge into parent card 12,
    // while keeping its own original `startLine: 11` for adoption.
    const parent12Child11Disc: ItemDiscussionResponse = {
      item_id: "ml-margin-1",
      protocol: "mailing_list",
      messages: [
        {
          ...ML_DISCUSSION.messages[0]!,
          id: "ml-p12",
          file_refs: [{ path: "src/tlb.rs", start_line: 12 }],
        },
        {
          ...ML_DISCUSSION.messages[1]!,
          id: "ml-c11",
          parent_id: "ml-p12",
          file_refs: [{ path: "src/tlb.rs", start_line: 11 }],
        },
      ],
    };
    const ai11 = buildDeterministicAiSuggestions(ML_DIFF);
    expect(ai11[0]?.startLine).toBe(11);
    const mergedWithAi = clusterMarginCards(
      ML_DIFF,
      mlFlat,
      parent12Child11Disc,
      ai11,
      new Set(),
      new Set(),
    );
    expect(mergedWithAi).toHaveLength(1);
    expect(mergedWithAi[0]?.anchor.startLine).toBe(12);
    expect(mergedWithAi[0]?.threadNodes.map((n) => n.id)).toEqual(["ml-p12", "ml-c11"]);
    expect(mergedWithAi[0]?.suggestions).toHaveLength(1);
    expect(mergedWithAi[0]?.suggestions[0]?.startLine).toBe(11);
  });

  it("keeps mailing list reply identities and multi-ref uniqueness invariant when a second file is collapsed and re-expanded", () => {
    const twoFileMlDiff: ItemDiffResponse = {
      ...ML_DIFF,
      files: [
        ML_DIFF.files[0]!,
        {
          old_path: "src/b.rs",
          new_path: "src/b.rs",
          display_path: "src/b.rs",
          status: "modified",
          additions: 1,
          deletions: 0,
          viewed: false,
          hunks: [
            {
              header: "@@ -10,3 +10,4 @@",
              old_start: 10,
              old_lines: 3,
              new_start: 10,
              new_lines: 4,
              lines: [
                { kind: "context", old_line: 10, new_line: 10, content: "fn b() {", no_newline_at_eof: false },
                { kind: "context", old_line: 11, new_line: 11, content: "  step_one();", no_newline_at_eof: false },
                { kind: "addition", new_line: 12, content: "  step_two();", no_newline_at_eof: false },
                { kind: "context", old_line: 12, new_line: 13, content: "}", no_newline_at_eof: false },
              ],
            },
          ],
        },
      ],
    };

    const expandedFlat = flattenDiffRows(twoFileMlDiff.files, "unified", new Set(), {}, new Set());
    const collapsedSecondFlat = flattenDiffRows(twoFileMlDiff.files, "unified", new Set([1]), {}, new Set());
    const reexpandedFlat = flattenDiffRows(twoFileMlDiff.files, "unified", new Set(), {}, new Set());

    // Scenario 1: parent refs `src/tlb.rs:11`, child explicitly refs `src/b.rs:12`.
    const crossFileDisc: ItemDiscussionResponse = {
      item_id: "ml-margin-1",
      protocol: "mailing_list",
      messages: [
        {
          ...ML_DISCUSSION.messages[0]!,
          id: "p-tlb",
          file_refs: [{ path: "src/tlb.rs", start_line: 11 }],
        },
        {
          ...ML_DISCUSSION.messages[1]!,
          id: "c-b",
          parent_id: "p-tlb",
          file_refs: [{ path: "src/b.rs", start_line: 12 }],
        },
      ],
    };

    const c1Expanded = clusterMarginCards(twoFileMlDiff, expandedFlat, crossFileDisc, [], new Set(), new Set());
    expect(c1Expanded).toHaveLength(2);
    expect(c1Expanded[0]?.threadNodes.map((n) => n.id)).toEqual(["p-tlb"]);
    expect(c1Expanded[1]?.threadNodes.map((n) => n.id)).toEqual(["c-b"]);
    expect(c1Expanded[1]?.threadNodes[0]?.anchorOverride?.filePath).toBe("src/b.rs");
    expect(c1Expanded[1]?.threadNodes[0]?.anchorOverride?.startLine).toBe(12);

    // Collapsing `src/b.rs` must NOT pull `c-b` into `p-tlb`'s card or overwrite its anchor.
    const c1Collapsed = clusterMarginCards(twoFileMlDiff, collapsedSecondFlat, crossFileDisc, [], new Set(), new Set());
    expect(c1Collapsed).toHaveLength(1);
    expect(c1Collapsed[0]?.anchor.filePath).toBe("src/tlb.rs");
    expect(c1Collapsed[0]?.threadNodes.map((n) => n.id)).toEqual(["p-tlb"]);

    // Re-expanding `src/b.rs` restores both cards identically.
    const c1Restored = clusterMarginCards(twoFileMlDiff, reexpandedFlat, crossFileDisc, [], new Set(), new Set());
    expect(c1Restored).toHaveLength(2);
    expect(c1Restored[1]?.threadNodes.map((n) => n.id)).toEqual(["c-b"]);
    expect(c1Restored[1]?.threadNodes[0]?.anchorOverride?.filePath).toBe("src/b.rs");
    expect(c1Restored[1]?.threadNodes[0]?.anchorOverride?.startLine).toBe(12);

    // Scenario 2: parent refs BOTH `src/tlb.rs:11` and `src/b.rs:12`; child has no refs (`Agreed`).
    const multiFileParentDisc: ItemDiscussionResponse = {
      item_id: "ml-margin-1",
      protocol: "mailing_list",
      messages: [
        {
          ...ML_DISCUSSION.messages[0]!,
          id: "p-both",
          file_refs: [
            { path: "src/tlb.rs", start_line: 11 },
            { path: "src/b.rs", start_line: 12 },
          ],
        },
        {
          ...ML_DISCUSSION.messages[1]!,
          id: "c-agreed",
          parent_id: "p-both",
          body: "Agreed",
          file_refs: [],
        },
      ],
    };

    const c2Expanded = clusterMarginCards(twoFileMlDiff, expandedFlat, multiFileParentDisc, [], new Set(), new Set());
    expect(c2Expanded).toHaveLength(2);
    expect(c2Expanded[0]?.threadNodes.map((n) => n.id)).toEqual(["p-both"]);
    expect(c2Expanded[1]?.threadNodes.map((n) => n.id)).toEqual(["p-both"]);

    // Collapsing `src/b.rs` must NOT degrade `p-both` into a single-ref parent or pull `c-agreed`.
    const c2Collapsed = clusterMarginCards(twoFileMlDiff, collapsedSecondFlat, multiFileParentDisc, [], new Set(), new Set());
    expect(c2Collapsed).toHaveLength(1);
    expect(c2Collapsed[0]?.threadNodes.map((n) => n.id)).toEqual(["p-both"]);

    const c2Restored = clusterMarginCards(twoFileMlDiff, reexpandedFlat, multiFileParentDisc, [], new Set(), new Set());
    expect(c2Restored).toHaveLength(2);
    expect(c2Restored[0]?.threadNodes.map((n) => n.id)).toEqual(["p-both"]);
    expect(c2Restored[1]?.threadNodes.map((n) => n.id)).toEqual(["p-both"]);
  });
});

describe("DiffTab margin discussions, manual range comments, and reversible AI suggestions (M1.6c)", () => {
  const storageMap = new Map<string, string>();
  const origLocalStorageDesc = Object.getOwnPropertyDescriptor(
    window,
    "localStorage",
  );

  beforeEach(() => {
    sessionStorage.clear();
    useUiStore.setState({agentSelections: {}});
    storageMap.clear();
    Object.defineProperty(window, "localStorage", {
      configurable: true,
      value: {
        getItem: (k: string) => storageMap.get(k) ?? null,
        setItem: (k: string, v: string) => {
          storageMap.set(k, v);
        },
        removeItem: (k: string) => {
          storageMap.delete(k);
        },
        clear: () => {
          storageMap.clear();
        },
        key: (idx: number) => Array.from(storageMap.keys())[idx] ?? null,
        get length() {
          return storageMap.size;
        },
      },
    });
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
      activeTab: "diff",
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
    if (origLocalStorageDesc) {
      Object.defineProperty(window, "localStorage", origLocalStorageDesc);
    }
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("supports single/multi-line comments (+ expand 1 line & Shift+Click), localStorage persistence, edit and delete", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(PR_DIFF);
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view1 = renderApp();
    // Click `+` on line 11 (new side).
    const addBtn11 = await screen.findByRole("button", { name: "在 src/tlb.rs:11 (new) 添加评论" });
    await user.click(addBtn11);
    expect(within(requireHtmlElement(document.querySelector('[data-inline-composer="true"]'), "composer")).getByText("src/tlb.rs:11")).toBeInTheDocument();

    // Extend range by 1 line -> 11-12, then Shift+Click line 13 -> 11-13.
    await user.click(screen.getByRole("button", { name: "扩展 1 行" }));
    expect(within(requireHtmlElement(document.querySelector('[data-inline-composer="true"]'), "composer")).getByText("src/tlb.rs:11-12")).toBeInTheDocument();

    const line13 = document.querySelector('[data-line-number="13"]');
    expect(line13).not.toBeNull();
    await user.keyboard("{Shift>}");
    await user.click(line13!);
    await user.keyboard("{/Shift}");
    expect(within(requireHtmlElement(document.querySelector('[data-inline-composer="true"]'), "composer")).getByText("src/tlb.rs:11-13")).toBeInTheDocument();
    expect(document.querySelectorAll('[data-in-comment-range="true"]').length).toBe(3);

    await user.type(screen.getByLabelText("人工行间评论输入"), "Check overflow guard range");
    await user.click(screen.getByRole("button", { name: "保存草稿" }));
    expect(await screen.findByText("Check overflow guard range")).toBeInTheDocument();
    expect(within(requireHtmlElement(document.querySelector('[data-draft-origin="manual"]'), "manual draft")).getByText("src/tlb.rs:11-13")).toBeInTheDocument();

    // Verify persisted in localStorage across cold reload (re-hydrate from storage).
    expect(window.localStorage.getItem("coranto.marginState.v1")).toContain(
      "Check overflow guard range",
    );
    view1.unmount();
    useMarginStore.setState({
      draftsByScope: {},
      adoptedSuggestionIdsByScope: {},
      dismissedSuggestionIdsByScope: {},
    });
    useMarginStore.getState().hydrateFromStorage();

    renderApp();
    expect(await screen.findByText("Check overflow guard range")).toBeInTheDocument();

    // Edit and delete draft.
    const draftCard = requireHtmlElement(
      document.querySelector('[data-draft-origin="manual"]'),
      "manual draft",
    );
    await user.click(within(draftCard).getByRole("button", { name: "编辑" }));
    const editBox = screen.getByLabelText("编辑行间草稿");
    await user.clear(editBox);
    await user.type(editBox, "Updated range note");
    await user.click(within(draftCard).getByRole("button", { name: "保存" }));
    expect(await screen.findByText("Updated range note")).toBeInTheDocument();

    await user.click(within(draftCard).getByRole("button", { name: "删除" }));
    await waitFor(() => {
      expect(screen.queryByText("Updated range note")).not.toBeInTheDocument();
    });
  });

  it("extends old-side composer onto context line with Shift+Click and preserves body on invalid cross-side click", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse({ item_id: "pr-margin-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(PR_DIFF);
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    // Open composer on old side line 11 (deletion) and type draft body.
    await user.click(await screen.findByRole("button", { name: "在 src/tlb.rs:11 (old) 添加评论" }));
    const textarea = screen.getByLabelText("人工行间评论输入");
    await user.type(textarea, "old side draft");

    // Shift+Click context line (`old_line: 12 / new_line: 14`): must map to `old 12` and keep body!
    const ctxClosingLine = requireHtmlElement(
      document.querySelector('[data-line-kind="context"][data-line-number="14"]'),
      "closing context line",
    );
    await user.keyboard("{Shift>}");
    await user.click(ctxClosingLine);
    await user.keyboard("{/Shift}");

    const composerEl = requireHtmlElement(
      document.querySelector('[data-inline-composer="true"]'),
      "composer",
    );
    expect(within(composerEl).getByText("src/tlb.rs:11-12")).toBeInTheDocument();
    expect(within(composerEl).getByText("旧侧 (-)")).toBeInTheDocument();
    expect(screen.getByLabelText("人工行间评论输入")).toHaveValue("old side draft");

    // Invalid Shift+Click on addition-only line (`new 11`) must keep range & typed text untouched!
    const addLine11 = requireHtmlElement(
      document.querySelector('[data-line-kind="addition"][data-line-number="11"]'),
      "addition line 11",
    );
    await user.keyboard("{Shift>}");
    await user.click(addLine11);
    await user.keyboard("{/Shift}");
    expect(within(composerEl).getByText("src/tlb.rs:11-12")).toBeInTheDocument();
    expect(screen.getByLabelText("人工行间评论输入")).toHaveValue("old side draft");
  });

  it("culls off-screen connectors at high scrollTop and preserves unsaved inline draft edits across virtualization unmounts", async () => {
    const user = userEvent.setup();
    const bigLines = Array.from({ length: 1000 }, (_, i) => ({
      kind: i === 0 ? ("addition" as const) : ("context" as const),
      old_line: i === 0 ? undefined : i,
      new_line: i + 1,
      content: `const item_${i + 1} = ${i + 1};`,
      no_newline_at_eof: false,
    }));
    const bigDiff: ItemDiffResponse = {
      item_id: "pr-margin-1",
      protocol: "github_pr",
      revision: "sha-v2",
      available_revisions: ["sha-v2"],
      total_additions: 1,
      total_deletions: 0,
      viewed_count: 0,
      files: [
        {
          old_path: "src/big.ts",
          new_path: "src/big.ts",
          display_path: "src/big.ts",
          status: "modified",
          additions: 1,
          deletions: 0,
          viewed: false,
          hunks: [
            {
              header: "@@ -1,999 +1,1000 @@",
              old_start: 1,
              old_lines: 999,
              new_start: 1,
              new_lines: 1000,
              lines: bigLines,
            },
          ],
        },
      ],
    };

    const clientHeightSpy = vi
      .spyOn(HTMLElement.prototype, "clientHeight", "get")
      .mockReturnValue(200);
    const clientWidthSpy = vi
      .spyOn(HTMLElement.prototype, "clientWidth", "get")
      .mockReturnValue(900);
    const origGetRect = HTMLElement.prototype.getBoundingClientRect;
    const rectSpy = vi
      .spyOn(HTMLElement.prototype, "getBoundingClientRect")
      .mockImplementation(function (this: HTMLElement) {
        if (this.getAttribute("aria-label") === "Diff 代码区") {
          return {
            x: 0,
            y: 0,
            top: 0,
            left: 0,
            right: 600,
            bottom: 200,
            width: 600,
            height: 200,
            toJSON: () => ({}),
          };
        }
        return origGetRect.call(this);
      });

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url.includes("/agent/suggestions") && method === "GET") {
        return jsonResponse({
          item_id: "pr-margin-1",
          revision: bigDiff.revision,
          comments: [
            {
              suggestion_id: "sug-big-1",
              session_id: "sess-big-1",
              item_id: "pr-margin-1",
              revision: bigDiff.revision,
              file_path: "src/big.ts",
              line_start: 1,
              line_end: 1,
              side: "new",
              severity: "note",
              category: "correctness",
              title: "Check line 1 initialization",
              body: "Ensure value is initialized cleanly.",
              suggested_comment: "Double check initialization order.",
              provider: "codex",
              evidence_snippet: "src/big.ts:1 const x = 1;",
              status: "open",
              created_at: 100,
            },
          ],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url === "/api/v1/agent/suggestions/sug-big-1/decision" && method === "POST") {
        return jsonResponse({
          suggestion_id: "sug-big-1",
          item_id: "pr-margin-1",
          revision: bigDiff.revision,
          decision: "adopt",
          status: "adopted",
          audit_id: 1,
          updated_at: 101,
        });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse({ item_id: "pr-margin-1", protocol: "github_pr", messages: [] });
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(bigDiff);
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse({
          ...PR_DETAIL,
          navigation_targets: [{ id: "src/big.ts", label: "src/big.ts", file_path: "src/big.ts" }],
        });
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    try {
      renderApp();
      const rail = await screen.findByLabelText("行间讨论与 AI 建议");
      const codeArea = requireHtmlElement(screen.getByLabelText("Diff 代码区"), "Diff 代码区");

      // Adopt line-1 AI suggestion and type an unsaved edit.
      await user.click(await within(rail).findByRole("button", { name: "采纳到草稿" }));
      const draftCard = await waitFor(() =>
        requireHtmlElement(document.querySelector('[data-draft-origin="ai"]'), "ai draft"),
      );
      await user.click(within(draftCard).getByRole("button", { name: "编辑" }));
      const editBox = screen.getByLabelText("编辑行间草稿");
      await user.clear(editBox);
      await user.type(editBox, "edited version");

      // Scroll far down (unmounting row 1 & the draft card); verify no phantom connectors remain.
      codeArea.scrollTop = 10000;
      codeArea.dispatchEvent(new Event("scroll"));
      await waitFor(() => {
        expect(document.querySelector('[data-draft-origin="ai"]')).toBeNull();
        expect(document.querySelectorAll("path[data-connector-id]").length).toBe(0);
      });

      // Scroll back to top: draft remounts STILL in edit mode with unsaved text intact!
      codeArea.scrollTop = 0;
      codeArea.dispatchEvent(new Event("scroll"));
      await waitFor(() => {
        expect(screen.getByLabelText("编辑行间草稿")).toHaveValue("edited version");
      });
    } finally {
      rectSpy.mockRestore();
      clientHeightSpy.mockRestore();
      clientWidthSpy.mockRestore();
    }
  });

  it("shows no simulated Fixture AI findings when no agent review has run", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "pr-margin-1",
          revision: PR_DIFF.revision,
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(PR_DIFF);
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const rail = await screen.findByLabelText("行间讨论与 AI 建议");
    expect(within(rail).getByText("Good guard, should we also log when start == end?")).toBeInTheDocument();
    expect(screen.queryByText(/Fixture/i)).not.toBeInTheDocument();
    expect(screen.queryByText("建议核验边界与空值处理路径")).not.toBeInTheDocument();
    expect(within(rail).queryByRole("button", { name: "采纳到草稿" })).not.toBeInTheDocument();
  });

  it("renders merged discussion + real AI card with SVG connectors, highlights parent floor, adopts/returns suggestion, and hands off PR targeted reply", async () => {
    const user = userEvent.setup();
    let suggestionStatus: "open" | "adopted" | "dismissed" = "open";
    const decisions: string[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url.includes("/agent/suggestions") && method === "GET") {
        const current = {
          suggestion_id: "sug-real-1",
          session_id: "sess-1",
          item_id: "pr-margin-1",
          revision: PR_DIFF.revision,
          file_path: "src/tlb.rs",
          line_start: 11,
          line_end: 11,
          side: "new",
          severity: "high",
          category: "correctness",
          title: "建议核验边界与空值处理路径",
          body: "请确认 **空区间** 的边界行为。",
          suggested_comment: "建议在 `start == end` 时提前返回并补充断言。",
          provider: "codex",
          evidence_snippet: "src/tlb.rs:11 if start == end",
          status: suggestionStatus,
          created_at: 100,
        };
        return jsonResponse({
          item_id: "pr-margin-1",
          revision: PR_DIFF.revision,
          comments: [
            current,
            { ...current, session_id: "old", suggestion_id: "older", title: "Older review", status: "open" },
          ],
          build_notes: [],
          active_runs: ["old", "sess-1"].map((id, index) => ({
            run_id: "turn-" + id, session_id: id, item_id: "pr-margin-1", revision: PR_DIFF.revision,
            provider: "codex", contexts: [], prompt: "review " + id, response: "done",
            status: "completed", stage: "completed", progress_message: "done", started_at: index,
          })),
        });
      }
      if (url === "/api/v1/agent/suggestions/sug-real-1/decision" && method === "POST") {
        const body = JSON.parse(String(init?.body ?? "{}")) as { decision: string };
        decisions.push(body.decision);
        suggestionStatus =
          body.decision === "adopt"
            ? "adopted"
            : body.decision === "dismiss"
              ? "dismissed"
              : "open";
        return jsonResponse({
          suggestion_id: "sug-real-1",
          item_id: "pr-margin-1",
          revision: PR_DIFF.revision,
          decision: body.decision,
          status: suggestionStatus,
          audit_id: 1,
          updated_at: 101,
        });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse({
          ...PR_DISCUSSION,
          messages: PR_DISCUSSION.messages.map((message) =>
            message.id === "pr-c2"
              ? { ...message, body: "See [docs](https://example.org/doc) and `code`. [local](file:///tmp/doc)" }
              : message,
          ),
        });
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(PR_DIFF);
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    renderApp();
    const rail = await screen.findByLabelText("行间讨论与 AI 建议");
    expect(await within(rail).findByText("建议核验边界与空值处理路径")).toBeInTheDocument();
    expect(within(rail).getByText("空区间").tagName).toBe("STRONG");
    expect(within(rail).getByText("src/tlb.rs:11 if start == end").tagName).toBe("CODE");
    expect(within(rail).queryByText("Older review")).toBeNull();
    const panel = within(screen.getByRole("region", { name: "Agent 悬浮窗" }));
    await user.click(panel.getByRole("button", { name: "继续输入 Agent 指令" }));
    await user.click(panel.getByRole("button", { name: "历史会话" }));
    await user.click(panel.getByText("review old"));
    expect(within(rail).getByText("Older review")).toBeVisible();
    expect(within(rail).queryByText("建议核验边界与空值处理路径")).toBeNull();
    await user.click(panel.getByRole("button", { name: "定位到 src/tlb.rs:11" }));
    expect(await screen.findByLabelText("代码定位高亮")).toBeVisible();
    await user.click(panel.getByRole("button", { name: "继续输入 Agent 指令" }));
    await user.click(panel.getByRole("button", { name: "新会话" }));
    expect(screen.queryByLabelText("代码定位高亮")).toBeNull();
    expect(rail.querySelector("[data-ai-suggestion-id]")).toBeNull();
    await user.click(panel.getByRole("button", { name: "历史会话" }));
    await user.click(panel.getByText("review sess-1"));
    await user.click(panel.getByRole("button", { name: "收起 Agent 面板" }));
    const preview = within(rail).getByLabelText("拟发布评论");
    expect(within(preview).getByText("start == end").tagName).toBe("CODE");
    expect(preview).not.toHaveTextContent("空区间");
    const cards = rail.querySelectorAll("[data-margin-card]");
    expect(cards).toHaveLength(1);
    expect(within(rail).getByText("讨论 + AI")).toBeInTheDocument();
    expect(within(rail).getByText("Good guard, should we also log when start == end?")).toBeInTheDocument();
    expect(screen.queryByText(/Fixture/i)).not.toBeInTheDocument();

    expect(within(rail).getByRole("link", { name: "docs" })).toHaveAttribute("href", "https://example.org/doc");
    expect(within(rail).getByText("code").tagName).toBe("CODE");
    expect(within(rail).queryByRole("link", { name: "local" })).toBeNull();

    // Non-crossing SVG Bézier connector rendered.
    await waitFor(() => {
      const svg = screen.getByLabelText("批注连线");
      expect(svg.querySelectorAll("path[data-connector-id]")).toHaveLength(1);
    });

    // Hover & click `↩ 回复 Bob` highlights parent floor.
    const parentBtn = within(rail).getByRole("button", { name: "高亮父楼层 Bob" });
    await user.hover(parentBtn);
    expect(document.querySelector('[data-margin-msg-id="pr-c1"]')?.getAttribute("data-parent-highlighted")).toBe("true");
    await user.unhover(parentBtn);
    await user.click(parentBtn);
    expect(document.querySelector('[data-margin-msg-id="pr-c1"]')?.getAttribute("data-parent-highlighted")).toBe("true");

    // Adopt AI suggestion to inline draft -> AI block leaves right margin, community thread remains.
    await user.click(within(rail).getByRole("button", { name: "采纳到草稿" }));
    const adoptedDraft = await waitFor(() =>
      requireHtmlElement(document.querySelector('[data-draft-origin="ai"]'), "ai draft"),
    );
    await waitFor(() => {
      expect(decisions).toEqual(["adopt"]);
    });
    expect(within(rail).queryByText("建议核验边界与空值处理路径")).not.toBeInTheDocument();
    expect(within(rail).getByText("Good guard, should we also log when start == end?")).toBeInTheDocument();

    expect(adoptedDraft).not.toHaveTextContent("空区间");
    expect(adoptedDraft).toHaveTextContent("提前返回并补充断言");
    // Return adopted AI draft back to margin losslessly.
    await user.click(within(adoptedDraft).getByRole("button", { name: "退回右栏" }));
    expect(await within(rail).findByText("建议核验边界与空值处理路径")).toBeInTheDocument();
    await waitFor(() => {
      expect(decisions).toEqual(["adopt", "restore"]);
    });
    expect(document.querySelector('[data-draft-origin="ai"]')).toBeNull();

    // Targeted reply handoff preserves exact PR participant, threadId, and file:line anchor.
    await user.click(within(rail).getByRole("button", { name: "回复 Alice" }));
    expect(useUiStore.getState().activeTab).toBe("reply");
    const target = useUiStore.getState().replyTarget;
    expect(target?.protocol).toBe("github_pr");
    expect(target?.authorLogin).toBe("alice-m");
    expect(target?.threadId).toBe("thread-11");
    expect(target?.filePath).toBe("src/tlb.rs");
    expect(target?.startLine).toBe(11);
  });

  it("preserves exact Mailing List participant identity without injecting @Author and isolates drafts across revisions", async () => {
    const user = userEvent.setup();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input.toString();
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-1", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-margin-1/draft") {
        return jsonResponse({ draft: null });
      }
      if (url === "/api/v1/items/ml-margin-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-margin-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url === "/api/v1/items/ml-margin-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Seed a draft on an older revision `v1` and another item `other-item:v2` — must NOT leak into `ml-margin-1:v2`.
    useMarginStore.getState().saveDraft({
      id: "stale-v1",
      itemId: "ml-margin-1",
      revision: "v1",
      filePath: "src/tlb.rs",
      side: "new",
      startLine: 11,
      endLine: 11,
      body: "STALE_V1_DRAFT_SHOULD_NOT_SHOW",
      origin: "manual",
      updatedAt: 10,
    });
    useMarginStore.getState().saveDraft({
      id: "other-item-draft",
      itemId: "other-item",
      revision: "v2",
      filePath: "src/tlb.rs",
      side: "new",
      startLine: 11,
      endLine: 11,
      body: "OTHER_ITEM_DRAFT_SHOULD_NOT_SHOW",
      origin: "manual",
      updatedAt: 10,
    });

    useUiStore.setState({ selectedItemId: ML_ITEM.id });
    renderApp();
    const rail = await screen.findByLabelText("行间讨论与 AI 建议");
    expect(screen.queryByText("STALE_V1_DRAFT_SHOULD_NOT_SHOW")).not.toBeInTheDocument();
    expect(screen.queryByText("OTHER_ITEM_DRAFT_SHOULD_NOT_SHOW")).not.toBeInTheDocument();

    // Mailing List targeted reply preserves Message-ID & email address and NEVER injects `@Author:`.
    await user.click(within(rail).getByRole("button", { name: "回复 Linus Reviewer" }));
    expect(useUiStore.getState().activeTab).toBe("reply");
    const target = useUiStore.getState().replyTarget;
    expect(target?.protocol).toBe("mailing_list");
    expect(target?.targetMessageId).toBe("review-1@example.org");
    expect(target?.replyToAddress).toBe("linus@example.org");
    expect(target?.authorLogin).toBeUndefined();
    expect(target?.authorLabel).toBe("Linus Reviewer <linus@example.org>");
    expect(await screen.findByLabelText("To")).toHaveValue("linus@example.org");
    expect(screen.getByLabelText("In-Reply-To")).toHaveValue("review-1@example.org");
    const mailBody = screen.getByLabelText("Mailing List 72 列回信正文");
    expect(mailBody instanceof HTMLTextAreaElement ? mailBody.value : "").not.toContain("@Linus");
  });

  it("persists PR inline draft add/edit/delete from Changes without opening Reply and hydrates on a second client", async () => {
    const user = userEvent.setup();
    let serverDraft: {
      id: string;
      item_id: string;
      protocol: "github_pr";
      target_revision: string;
      to: string[];
      cc: string[];
      review_decision: "request_changes";
      body_text: string;
      inline_comments: Array<{
        id?: string;
        file_path: string;
        diff_side: "LEFT" | "RIGHT";
        start_line: number;
        end_line?: number;
        body: string;
        origin?: string;
        code_context?: string;
      }>;
      dismissed_inline_ids: string[];
      trim_context: boolean;
      trailers: [];
      updated_at: number;
    } = {
      id: "reply-draft:pr-margin-1",
      item_id: "pr-margin-1",
      protocol: "github_pr",
      target_revision: "sha-v2",
      to: [],
      cc: [],
      review_decision: "request_changes",
      body_text: "Existing top-level PR summary",
      inline_comments: [],
      dismissed_inline_ids: ["prev-dismissed"],
      trim_context: false,
      trailers: [],
      updated_at: 300,
    };
    const putCalls: Array<typeof serverDraft> = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-sync", expires_at_unix_secs: 9999999999 });
      }
      if (url === "/api/v1/repos/pinned" || url === "/api/v1/repos" || url.startsWith("/api/v1/subscriptions")) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [PR_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/pr-margin-1/draft" && method === "GET") {
        return jsonResponse({ draft: serverDraft });
      }
      if (url === "/api/v1/items/pr-margin-1/draft" && method === "PUT") {
        const parsed = JSON.parse(String(init?.body)) as typeof serverDraft;
        putCalls.push(parsed);
        serverDraft = {
          ...serverDraft,
          ...parsed,
          updated_at: serverDraft.updated_at + 10,
        };
        return jsonResponse({ draft: serverDraft, audit_id: putCalls.length });
      }
      if (url === "/api/v1/items/pr-margin-1/discussion") {
        return jsonResponse(PR_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/pr-margin-1/diff")) {
        return jsonResponse(PR_DIFF);
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "pr-margin-1",
          revision: "sha-v2",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url === "/api/v1/items/pr-margin-1") {
        return jsonResponse(PR_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    // Client A stays purely on Changes (`DiffTab`), never opens Reply.
    const clientA = renderApp();
    await user.click(
      await screen.findByRole("button", { name: "在 src/tlb.rs:12 (new) 添加评论" }),
    );
    await user.type(
      screen.getByLabelText("人工行间评论输入"),
      "Saved from Changes tab",
    );
    await user.click(screen.getByRole("button", { name: "保存草稿" }));

    await waitFor(() => {
      expect(putCalls).toHaveLength(1);
    });
    expect(putCalls[0]!.body_text).toBe("Existing top-level PR summary");
    expect(putCalls[0]!.review_decision).toBe("request_changes");
    expect(putCalls[0]!.dismissed_inline_ids).toEqual(["prev-dismissed"]);
    expect(putCalls[0]!.inline_comments).toHaveLength(1);
    expect(putCalls[0]!.inline_comments[0]!.body).toBe("Saved from Changes tab");
    expect(putCalls[0]!.inline_comments[0]!.code_context).toBe("  let len = end - start;");
    const savedId = putCalls[0]!.inline_comments[0]!.id!;

    // Edit inline draft in Changes -> persists updated body via PUT /draft.
    await user.click(screen.getByRole("button", { name: "编辑" }));
    const editBox = screen.getByLabelText("编辑行间草稿");
    await user.clear(editBox);
    await user.type(editBox, "Edited from Changes tab");
    await user.click(screen.getByRole("button", { name: "保存" }));

    await waitFor(() => {
      expect(putCalls).toHaveLength(2);
    });
    expect(putCalls[1]!.inline_comments[0]!.body).toBe("Edited from Changes tab");
    clientA.unmount();

    // Client B starts with completely empty local marginStore -> hydrates from itemDraft on Changes.
    useMarginStore.getState().resetAll();
    const clientB = renderApp();
    expect(await screen.findByText("Edited from Changes tab")).toBeInTheDocument();

    // Deleting on Client B persists removal and adds ID to dismissed_inline_ids.
    await user.click(screen.getByRole("button", { name: "删除" }));
    await waitFor(() => {
      expect(putCalls).toHaveLength(3);
    });
    expect(putCalls[2]!.inline_comments).toHaveLength(0);
    expect(putCalls[2]!.dismissed_inline_ids).toEqual(
      expect.arrayContaining(["prev-dismissed", savedId]),
    );
    clientB.unmount();
  });

  it("persists Mailing List margin drafts as a single plain-text reply without PR-only fields (#79)", async () => {
    const user = userEvent.setup();
    useUiStore.setState({
      selectedItemId: "ml-margin-1",
      activeTab: "diff",
      diffViewMode: "unified",
      authenticated: true,
    });

    const putPayloads: Array<{
      body_text: string;
      quote_block?: string;
      manual_body?: string;
      closing_note?: string;
      review_decision?: string;
      inline_comments: unknown[];
      dismissed_inline_ids: string[];
      subject?: string;
      to: string[];
      cc: string[];
    }> = [];

    let serverDraft = {
      id: "draft-ml-1",
      item_id: "ml-margin-1",
      protocol: "mailing_list" as const,
      target_revision: "v2",
      subject: "Re: [PATCH v2 1/1] mm: fix tlb flush",
      to: ["author@example.org"],
      cc: ["linux-mm@kvack.org"],
      body_text: "Existing intro",
      manual_body: "Existing intro",
      closing_note: "Thanks",
      inline_comments: [] as unknown[],
      dismissed_inline_ids: [] as string[],
      trim_context: false,
      trailers: [],
      updated_at: 400,
    };

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = typeof input === "string" ? input : input.toString();
      const method = init?.method ?? "GET";
      if (url === "/api/v1/auth/session") {
        return jsonResponse({ csrf_token: "csrf-ml-sync", expires_at_unix_secs: 9999999999 });
      }
      if (
        url === "/api/v1/repos/pinned" ||
        url === "/api/v1/repos" ||
        url.startsWith("/api/v1/subscriptions")
      ) {
        return url.includes("pinned") ? jsonResponse({ tiles: [] }) : jsonResponse([]);
      }
      if (url.startsWith("/api/v1/inbox")) {
        return jsonResponse({ items: [ML_ITEM], total: 1, limit: 50, offset: 0, has_more: false });
      }
      if (url === "/api/v1/items/ml-margin-1/draft" && method === "GET") {
        return jsonResponse({ draft: serverDraft });
      }
      if (url === "/api/v1/items/ml-margin-1/draft" && method === "PUT") {
        const parsed = JSON.parse(String(init?.body)) as (typeof putPayloads)[number];
        putPayloads.push(parsed);
        serverDraft = {
          ...serverDraft,
          body_text: parsed.body_text,
          inline_comments: [],
          dismissed_inline_ids: [],
          updated_at: serverDraft.updated_at + 10,
        };
        return jsonResponse({ draft: serverDraft, audit_id: putPayloads.length });
      }
      if (url === "/api/v1/items/ml-margin-1/discussion") {
        return jsonResponse(ML_DISCUSSION);
      }
      if (url.startsWith("/api/v1/items/ml-margin-1/diff")) {
        return jsonResponse(ML_DIFF);
      }
      if (url.includes("/agent/suggestions")) {
        return jsonResponse({
          item_id: "ml-margin-1",
          revision: "v2",
          comments: [],
          build_notes: [],
          active_runs: [],
        });
      }
      if (url === "/api/v1/items/ml-margin-1") {
        return jsonResponse(ML_DETAIL);
      }
      return jsonResponse({ code: "not_found", message: url }, 404);
    });

    const view = renderApp();
    await user.click(
      await screen.findByRole("button", { name: "在 src/tlb.rs:12 (new) 添加评论" }),
    );
    await user.type(
      screen.getByLabelText("人工行间评论输入"),
      "Check overflow on len here.",
    );
    await user.click(screen.getByRole("button", { name: "保存草稿" }));

    await waitFor(() => {
      expect(putPayloads).toHaveLength(1);
    });
    expect(putPayloads[0]!.inline_comments).toEqual([]);
    expect(putPayloads[0]!.dismissed_inline_ids).toEqual([]);
    expect(putPayloads[0]!.review_decision).toBeUndefined();
    expect(putPayloads[0]!.subject).toBe("Re: [PATCH v2 1/1] mm: fix tlb flush");
    expect(putPayloads[0]!.to).toEqual(["author@example.org"]);
    expect(putPayloads[0]!.quote_block).toContain("> +  let len = end - start;");
    expect(putPayloads[0]!.quote_block).toContain("Check overflow on len here.");
    expect(putPayloads[0]!.body_text).toContain("Check overflow on len here.");
    expect(putPayloads[0]!.body_text).toContain("Existing intro");
    expect(putPayloads[0]!.body_text).toContain("Thanks");
    view.unmount();
  });

  it("preserves another browser's quote comments, Reply edits, targeted participant quotes, and legacy ML sections (#79)", () => {
    const newDraft = {
      id: "manual-b-1",
      itemId: "ml-margin-1",
      revision: "v2",
      filePath: "src/tlb.rs",
      side: "new" as const,
      startLine: 12,
      endLine: 12,
      body: "Browser B comment on len.",
      origin: "manual" as const,
      anchorLineContent: "  let len = end - start;",
      updatedAt: 500,
    };

    // (a) Existing quote_block already contains Browser A's comment AND a direct Reply edit.
    const existingFromOtherBrowser = {
      id: "draft-ml-other",
      item_id: "ml-margin-1",
      protocol: "mailing_list" as const,
      target_revision: "v2",
      subject: "Re: [PATCH v2 1/1] mm: fix tlb flush",
      to: ["author@example.org"],
      cc: ["linux-mm@kvack.org"],
      body_text: "old",
      quote_block: [
        "> diff --git a/src/tlb.rs b/src/tlb.rs",
        "> -  flush_tlb(start, end);",
        "> +  if start >= end { return; }",
        "",
        "Browser A comment saved earlier.",
        "",
        "> +  let len = end - start;",
        "",
        "Hand-edited inline note in Reply.",
      ].join("\n"),
      manual_body: "Overall looks close.",
      closing_note: "Best",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 410,
    };

    const mergedAdd = buildMailingListInlineDraftSavePayload({
      existing: existingFromOtherBrowser,
      diff: ML_DIFF,
      revision: "v2",
      marginDrafts: [newDraft],
      mutation: { kind: "upsert", draft: newDraft },
    });
    expect(mergedAdd.skippedReason).toBeUndefined();
    if (!mergedAdd.skippedReason) {
      expect(mergedAdd.payload.quote_block).toContain("Browser A comment saved earlier.");
      expect(mergedAdd.payload.quote_block).toContain("Hand-edited inline note in Reply.");
      expect(mergedAdd.payload.quote_block).toContain("Browser B comment on len.");
      expect(mergedAdd.payload.manual_body).toBe("Overall looks close.");
      expect(mergedAdd.payload.closing_note).toBe("Best");
      expect(mergedAdd.payload.body_text).toContain("Browser A comment saved earlier.");
      expect(mergedAdd.payload.body_text).toContain("Browser B comment on len.");

      // Editing Browser B's comment updates only Browser B's comment in place.
      const editedDraft = { ...newDraft, body: "Browser B edited comment." };
      const mergedEdit = buildMailingListInlineDraftSavePayload({
        existing: {
          ...existingFromOtherBrowser,
          quote_block: mergedAdd.payload.quote_block,
          body_text: mergedAdd.payload.body_text,
        },
        diff: ML_DIFF,
        revision: "v2",
        marginDrafts: [editedDraft],
        mutation: { kind: "upsert", draft: editedDraft, previousDraft: newDraft },
      });
      expect(mergedEdit.skippedReason).toBeUndefined();
      if (!mergedEdit.skippedReason) {
        expect(mergedEdit.payload.quote_block).toContain("Browser A comment saved earlier.");
        expect(mergedEdit.payload.quote_block).toContain("Hand-edited inline note in Reply.");
        expect(mergedEdit.payload.quote_block).toContain("Browser B edited comment.");
        expect(mergedEdit.payload.quote_block).not.toContain("Browser B comment on len.");

        // Deleting Browser B's comment removes only Browser B's comment.
        const mergedDelete = buildMailingListInlineDraftSavePayload({
          existing: {
            ...existingFromOtherBrowser,
            quote_block: mergedEdit.payload.quote_block,
            body_text: mergedEdit.payload.body_text,
          },
          diff: ML_DIFF,
          revision: "v2",
          marginDrafts: [],
          mutation: { kind: "delete", draftId: editedDraft.id, previousDraft: editedDraft },
        });
        expect(mergedDelete.skippedReason).toBeUndefined();
        if (!mergedDelete.skippedReason) {
          expect(mergedDelete.payload.quote_block).toContain("Browser A comment saved earlier.");
          expect(mergedDelete.payload.quote_block).toContain("Hand-edited inline note in Reply.");
          expect(mergedDelete.payload.quote_block).not.toContain("Browser B edited comment.");
        }
      }
    }

    // (b) Targeted participant reply keeps the participant's quoted email instead of replacing with patch diff.
    const targetedReplyDraft = {
      id: "draft-ml-target",
      item_id: "ml-margin-1",
      protocol: "mailing_list" as const,
      target_revision: "v2",
      target_message_id: "<review-1@example.org>",
      reply_to_addr: "alice@example.org",
      subject: "Re: [PATCH v2 1/1] mm: fix tlb flush",
      to: ["alice@example.org"],
      cc: ["linux-mm@kvack.org"],
      body_text: "On Thu, Alice wrote:\n> Please verify edge case.",
      quote_block: "On Thu, Alice wrote:\n> Please verify edge case.",
      manual_body: "Good point.",
      closing_note: "",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 420,
    };

    const mergedTargeted = buildMailingListInlineDraftSavePayload({
      existing: targetedReplyDraft,
      diff: ML_DIFF,
      revision: "v2",
      marginDrafts: [newDraft],
      mutation: { kind: "upsert", draft: newDraft },
    });
    expect(mergedTargeted.skippedReason).toBeUndefined();
    if (!mergedTargeted.skippedReason) {
      expect(mergedTargeted.payload.target_message_id).toBe("<review-1@example.org>");
      expect(mergedTargeted.payload.quote_block).toContain("On Thu, Alice wrote:");
      expect(mergedTargeted.payload.quote_block).toContain("> Please verify edge case.");
      expect(mergedTargeted.payload.quote_block).not.toContain("> diff --git a/src/tlb.rs");
      expect(mergedTargeted.payload.quote_block).toContain("Browser B comment on len.");
    }

    // (c) Legacy Mailing List draft without structured section fields recovers manual_body and closing_note.
    const legacyDraft = {
      id: "draft-ml-legacy",
      item_id: "ml-margin-1",
      protocol: "mailing_list" as const,
      target_revision: "v2",
      subject: "Re: [PATCH v2 1/1] mm: fix tlb flush",
      to: ["author@example.org"],
      cc: [],
      body_text: "Legacy handwritten reply body.\n\n-- \nRegards, Reviewer",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
      updated_at: 430,
    };

    const mergedLegacy = buildMailingListInlineDraftSavePayload({
      existing: legacyDraft,
      diff: ML_DIFF,
      revision: "v2",
      marginDrafts: [newDraft],
      mutation: { kind: "upsert", draft: newDraft },
    });
    expect(mergedLegacy.skippedReason).toBeUndefined();
    if (!mergedLegacy.skippedReason) {
      expect(mergedLegacy.payload.manual_body).toBe("Legacy handwritten reply body.");
      expect(mergedLegacy.payload.closing_note).toBe("Regards, Reviewer");
      expect(mergedLegacy.payload.body_text).toContain("Legacy handwritten reply body.");
      expect(mergedLegacy.payload.body_text).toContain("Regards, Reviewer");
      expect(mergedLegacy.payload.body_text).toContain("Browser B comment on len.");
    }
  });

  it("reconciles draftQueue.latestSnapshot after Changes margin save without overwriting newer uncommitted edits (#79)", async () => {
    resetDraftQueueForTests();
    const itemId = "ml-queue-reconcile";
    const initialReplyPayload = {
      target_revision: "v2",
      to: ["author@example.org"],
      cc: [],
      body_text: "Initial reply body",
      quote_block: "> old quote",
      manual_body: "Initial reply body",
      closing_note: "",
      inline_comments: [],
      dismissed_inline_ids: [],
      trim_context: false,
      trailers: [],
    };
    const mergedChangesPayload = {
      ...initialReplyPayload,
      quote_block: "> old quote\n\nNew margin comment from Changes.",
      body_text: "> old quote\n\nNew margin comment from Changes.\n\nInitial reply body",
    };

    // 1. Reply has an in-flight PUT when user leaves Reply -> Changes -> returns to Reply.
    let releaseReplyPut!: () => void;
    const replyPutGate = new Promise<void>((resolve) => {
      releaseReplyPut = resolve;
    });
    const gen = recordDraftEdit(itemId, initialReplyPayload);
    const replyOp = enqueueDraftOperation(itemId, async () => {
      await replyPutGate;
      markDraftSaved(itemId, gen);
    });

    // 2. Changes queues its merged margin save right behind Reply's in-flight PUT.
    const changesOp = enqueueDraftOperation(itemId, async () => {
      reconcileSavedDraftSnapshot(itemId, mergedChangesPayload);
    });

    // 3. Reply remounts and waits for queue idle before hydrating from latestSnapshot.
    const idleWait = waitForDraftQueueIdle(itemId);
    releaseReplyPut();
    await Promise.all([replyOp, changesOp, idleWait]);

    const afterReconcile = getQueuedDraftState(itemId);
    expect(afterReconcile.latestSnapshot?.quote_block).toContain(
      "New margin comment from Changes.",
    );
    expect(afterReconcile.hasUncommittedEdit).toBe(false);

    // 4. Newer uncommitted edit must NEVER be overwritten by an out-of-band reconcile.
    const newerEdit = {
      ...mergedChangesPayload,
      manual_body: "Newer uncommitted typing",
    };
    recordDraftEdit(itemId, newerEdit);
    reconcileSavedDraftSnapshot(itemId, initialReplyPayload);
    expect(getQueuedDraftState(itemId).latestSnapshot?.manual_body).toBe(
      "Newer uncommitted typing",
    );
    resetDraftQueueForTests();
  });
});
