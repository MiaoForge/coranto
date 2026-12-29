import { QueryClient } from "@tanstack/react-query";
import { afterEach, describe, expect, it, vi } from "vitest";
import { CorantoApiClient, CorantoApiError } from "../api/client";
import { decodeDraftDryRunResponse, decodeSeriesPreflightResponse } from "../api/decoders";
import {
  buildPtyWebSocketUrl,
  buildWebSocketUrl,
  CorantoWsClient,
  invalidateQueriesForWsEvent,
  parsePtyServerFrame,
  parseWsServerEvent,
  queryKeys,
} from "../api/ws";
import type { InboxItemSummaryDto } from "../generated";

const SAMPLE_ITEM: InboxItemSummaryDto = {
  id: "item-1",
  repo_id: "repo-1",
  repo_slug: "linux-riscv",
  repo_display_name: "Linux",
  protocol: "mailing_list",
  external_id: "series:1",
  role: "to_review",
  title: "riscv: cleanup",
  author_name: "Ada",
  latest_revision: "v2",
  status: "open",
  triage_state: "archived",
  message_or_comment_count: 2,
  created_at: 100,
  updated_at: 200,
};

function jsonResponse(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

describe("CorantoApiClient", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("uses relative /api/v1 URLs, same-origin credentials, and attaches CSRF header on mutations", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        jsonResponse({
          csrf_token: "csrf-secret-1",
          expires_at_unix_secs: 9999999999,
        }),
      )
      .mockResolvedValueOnce(jsonResponse({ item: SAMPLE_ITEM }))
      .mockResolvedValueOnce(
        jsonResponse({
          items: [],
          total: 0,
          limit: 50,
          offset: 0,
          has_more: false,
        }),
      );

    const client = new CorantoApiClient();
    const session = await client.createSession("boot-token");
    expect(session.csrf_token).toBe("csrf-secret-1");

    expect(fetchSpy).toHaveBeenNthCalledWith(
      1,
      "/api/v1/auth/session",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        body: JSON.stringify({ bootstrap_secret: "boot-token" }),
      }),
    );

    const mutated = await client.mutateTriage("item-1", { action: "archive" });
    expect(mutated.item.id).toBe("item-1");
    const mutationCall = fetchSpy.mock.calls[1];
    expect(mutationCall?.[0]).toBe("/api/v1/items/item-1/triage");
    const mutationHeaders = new Headers(mutationCall?.[1]?.headers);
    expect(mutationHeaders.get("X-Coranto-Csrf")).toBe("csrf-secret-1");
    expect(mutationCall?.[1]?.credentials).toBe("same-origin");

    await client.listInbox({ view: "to_review", q: "tlbflush", triage: "active" });
    const getCall = fetchSpy.mock.calls[2];
    expect(getCall?.[0]).toBe(
      "/api/v1/inbox?view=to_review&triage=active&q=tlbflush",
    );
    expect(new Headers(getCall?.[1]?.headers).get("X-Coranto-Csrf")).toBeNull();
  });

  it("sends null bootstrap_secret when createSession is called without a secret", async () => {
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      jsonResponse({
        csrf_token: "auto-csrf",
        expires_at_unix_secs: 9999999999,
      }),
    );

    const client = new CorantoApiClient();
    const session = await client.createSession();
    expect(session.csrf_token).toBe("auto-csrf");
    expect(client.getCsrfToken()).toBe("auto-csrf");
    expect(fetchSpy).toHaveBeenCalledWith(
      "/api/v1/auth/session",
      expect.objectContaining({
        method: "POST",
        credentials: "same-origin",
        body: JSON.stringify({ bootstrap_secret: null }),
      }),
    );
  });

  it("recovers CSRF token once via GET /api/v1/auth/session on 403 invalid_csrf", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        jsonResponse({ code: "invalid_csrf", message: "token mismatch" }, 403),
      )
      .mockResolvedValueOnce(
        jsonResponse({
          csrf_token: "fresh-csrf-token",
          expires_at_unix_secs: 9999999999,
        }),
      )
      .mockResolvedValueOnce(jsonResponse({ item: SAMPLE_ITEM }));

    const client = new CorantoApiClient();
    client.setCsrfToken("stale-token");
    const onUnauthorized = vi.fn();
    client.onUnauthorized(onUnauthorized);

    const res = await client.mutateTriage("item-1", { action: "archive" });
    expect(res.item.id).toBe("item-1");
    expect(client.getCsrfToken()).toBe("fresh-csrf-token");
    expect(onUnauthorized).not.toHaveBeenCalled();

    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/v1/auth/session",
      expect.objectContaining({ method: "GET", credentials: "same-origin" }),
    );
    const retryHeaders = new Headers(fetchSpy.mock.calls[2]?.[1]?.headers);
    expect(retryHeaders.get("X-Coranto-Csrf")).toBe("fresh-csrf-token");
  });

  it("notifies unauthorized when CSRF recovery fails with 401", async () => {
    vi.spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        jsonResponse({ code: "csrf_required", message: "missing csrf" }, 403),
      )
      .mockResolvedValueOnce(
        jsonResponse({ code: "unauthorized", message: "expired" }, 401),
      );

    const client = new CorantoApiClient();
    const onUnauthorized = vi.fn();
    client.onUnauthorized(onUnauthorized);

    await expect(
      client.mutateTriage("item-1", { action: "archive" }),
    ).rejects.toBeInstanceOf(CorantoApiError);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    expect(client.getCsrfToken()).toBeNull();
  });

  it("clears CSRF and notifies unauthorized on double-403 DELETE retry exhaustion", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(
        jsonResponse({ code: "invalid_csrf", message: "stale" }, 403),
      )
      .mockResolvedValueOnce(
        jsonResponse({
          csrf_token: "rotated-csrf",
          expires_at_unix_secs: 9999999999,
        }),
      )
      .mockResolvedValueOnce(
        jsonResponse({ code: "invalid_csrf", message: "rotated again" }, 403),
      );

    const client = new CorantoApiClient();
    client.setCsrfToken("initial-csrf");
    const onUnauthorized = vi.fn();
    client.onUnauthorized(onUnauthorized);

    await expect(client.deleteRepo("repo-1")).rejects.toBeInstanceOf(
      CorantoApiError,
    );
    expect(fetchSpy).toHaveBeenCalledTimes(3);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    expect(client.getCsrfToken()).toBeNull();
  });

  it("rejects malformed HTTP JSON payloads with invalid_response error", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      jsonResponse({ csrf_token: 12345 }),
    );

    const client = new CorantoApiClient();
    await expect(client.getSession()).rejects.toMatchObject({
      code: "invalid_response",
    });
  });

  it("clears CSRF token and notifies unauthorized listener on HTTP 401", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      jsonResponse({ code: "unauthorized", message: "expired session" }, 401),
    );

    const client = new CorantoApiClient();
    client.setCsrfToken("old-token");
    const onUnauthorized = vi.fn();
    client.onUnauthorized(onUnauthorized);

    await expect(client.getInfo()).rejects.toBeInstanceOf(CorantoApiError);
    expect(onUnauthorized).toHaveBeenCalledTimes(1);
    expect(client.getCsrfToken()).toBeNull();
  });
});

describe("WebSocket helpers", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  });

  it("derives ws:// and wss:// URLs from window.location", () => {
    expect(
      buildWebSocketUrl({ protocol: "http:", host: "127.0.0.1:13737" }),
    ).toBe("ws://127.0.0.1:13737/api/v1/ws");
    expect(
      buildWebSocketUrl({ protocol: "https:", host: "coranto.example.test" }),
    ).toBe("wss://coranto.example.test/api/v1/ws");
    expect(
      buildPtyWebSocketUrl(
        { cwd: "linux/item-1", cols: 100, rows: 30 },
        { protocol: "http:", host: "localhost:13737" },
      ),
    ).toBe("ws://localhost:13737/api/v1/pty/ws?cwd=linux%2Fitem-1&cols=100&rows=30");
    expect(
      parsePtyServerFrame(
        JSON.stringify({
          type: "ready",
          payload: { session_id: "s1", cwd: "/wt", cols: 80, rows: 24 },
        }),
      )?.type,
    ).toBe("ready");
    expect(parsePtyServerFrame(JSON.stringify({ type: "bogus", payload: {} }))).toBeNull();
  });

  it("validates server events strictly and drops malformed payloads", () => {
    expect(parseWsServerEvent("not-json")).toBeNull();
    expect(parseWsServerEvent(JSON.stringify({ type: "unknown", payload: {} }))).toBeNull();
    expect(
      parseWsServerEvent(
        JSON.stringify({
          type: "sync_progress",
          payload: { repo_id: "r1", stage: "fetch", message: { bad: true } },
        }),
      ),
    ).toBeNull();
    expect(
      parseWsServerEvent(
        JSON.stringify({
          type: "sync_completed",
          payload: { repo_id: "r1", status: "bogus", items_touched: 1, synced_at: 2 },
        }),
      ),
    ).toBeNull();

    const parsed = parseWsServerEvent(
      JSON.stringify({
        type: "triage_updated",
        payload: {
          item_id: "i1",
          repo_id: "r1",
          triage_state: "archived",
          updated_at: 42,
        },
      }),
    );
    expect(parsed?.type).toBe("triage_updated");

    const viewedEvent = parseWsServerEvent(
      JSON.stringify({
        type: "file_viewed_updated",
        payload: {
          item_id: "i1",
          repo_id: "r1",
          revision: "v2",
          file_path: "src/a.rs",
          viewed: true,
          updated_at: 99,
        },
      }),
    );
    expect(viewedEvent?.type).toBe("file_viewed_updated");
    expect(
      parseWsServerEvent(
        JSON.stringify({
          type: "file_viewed_updated",
          payload: { item_id: "i1", viewed: "not-a-bool" },
        }),
      ),
    ).toBeNull();
  });

  it("invalidates expected query keys on typed daemon events, reconnect ready, and lag", () => {
    const queryClient = new QueryClient();
    const spy = vi.spyOn(queryClient, "invalidateQueries");

    invalidateQueriesForWsEvent(
      queryClient,
      {
        type: "sync_completed",
        payload: {
          repo_id: "repo-1",
          status: "succeeded",
          items_touched: 3,
          synced_at: 200,
        },
      },
      { activeItemId: "item-9" },
    );
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.inbox });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.pinnedRepos });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.subscriptions });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDetail("item-9") });

    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.agentSuggestions("item-9") });
    spy.mockClear();
    invalidateQueriesForWsEvent(
      queryClient,
      { type: "ready", payload: { version: "0.1.0", api_version: "v1" } },
      { isReconnectReady: true, activeItemId: "item-9" },
    );
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.inbox });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDetail("item-9") });

    spy.mockClear();
    invalidateQueriesForWsEvent(
      queryClient,
      { type: "error", payload: { code: "events_lagged", message: "dropped" } },
      { activeItemId: "item-9" },
    );
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.pinnedRepos });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDetail("item-9") });

    spy.mockClear();
    invalidateQueriesForWsEvent(queryClient, {
      type: "file_viewed_updated",
      payload: {
        item_id: "item-9",
        repo_id: "repo-1",
        revision: "v2",
        file_path: "src/a.rs",
        viewed: true,
        updated_at: 300,
      },
    });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDetail("item-9") });
    expect(spy).toHaveBeenCalledWith({ queryKey: queryKeys.itemDiff("item-9") });
  });

  it("stops reconnecting and fires onAuthExpired on close code 1008", () => {
    const closeListeners: Array<(ev: CloseEvent) => void> = [];
    const ctorSpy = vi.fn();
    class FakeWs {
      static readonly OPEN = 1;
      readyState = FakeWs.OPEN;
      constructor() {
        ctorSpy();
      }
      addEventListener(name: string, fn: (ev: CloseEvent) => void) {
        if (name === "close") {
          closeListeners.push(fn);
        }
      }
      send() {}
      close() {}
    }
    vi.stubGlobal("WebSocket", FakeWs);

    const onAuthExpired = vi.fn();
    const client = new CorantoWsClient({
      url: "ws://localhost/api/v1/ws",
      onEvent: vi.fn(),
      onAuthExpired,
    });
    client.connect();
    expect(ctorSpy).toHaveBeenCalledTimes(1);

    for (const listener of closeListeners) {
      listener(new CloseEvent("close", { code: 1008 }));
    }
    expect(onAuthExpired).toHaveBeenCalledTimes(1);
    expect(ctorSpy).toHaveBeenCalledTimes(1);
  });

  it("decodes structured reply draft fields and dismissed_inline_ids in state export", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValueOnce(
      jsonResponse({
        schema_version: 1,
        repositories: [],
        subscriptions: [],
        drafts: [
          {
            id: "reply-draft:item-ml",
            item_id: "item-ml",
            protocol: "mailing_list",
            target_revision: "v2",
            to_json: "[]",
            cc_json: "[]",
            body_text: "> old\n\nManual\n\nThanks",
            quote_block: "> old",
            manual_body: "Manual",
            closing_note: "Thanks",
            inline_comments_json: "[]",
            dismissed_inline_ids: ["thread:T1", "thread:T2"],
            trim_context: true,
            trailers_json: "[]",
            updated_at: 200,
          },
          {
            id: "reply-draft:legacy",
            item_id: "item-legacy",
            protocol: "github_pr",
            to_json: "[]",
            cc_json: "[]",
            body_text: "Legacy",
            inline_comments_json: "[]",
            trim_context: false,
            trailers_json: "[]",
            updated_at: 100,
          },
        ],
        viewed_files: [],
        triage_overrides: [],
        role_overrides: [],
        build_recipes: [],
      }),
    );

    const client = new CorantoApiClient();
    const exported = await client.exportState();
    expect(exported.drafts[0]).toMatchObject({
      quote_block: "> old",
      manual_body: "Manual",
      closing_note: "Thanks",
      dismissed_inline_ids: ["thread:T1", "thread:T2"],
    });
    expect(exported.drafts[1]).toMatchObject({
      quote_block: "",
      manual_body: "",
      closing_note: "",
      dismissed_inline_ids: [],
    });
  });

  it("preserves total_patches, in_reply_to, and references when decoding mailing_list_series payloads", () => {
    const preflight = decodeSeriesPreflightResponse({
      ok: true,
      payload_sha256: "a".repeat(64),
      dry_run_audit_id: 99,
      errors: [],
      warnings: [],
      payload: {
        kind: "mailing_list_series",
        item_id: "series-1",
        cover_letter: "Cover text",
        patches: [
          {
            index: 1,
            subject: "[PATCH v2 1/3] foo",
            body: "diff --git a/foo b/foo",
          },
        ],
        to: ["maintainer@example.org"],
        cc: ["list@example.org"],
        trailers: [{ key: "Reviewed-by", value: "Alice <alice@example.org>" }],
        target_revision: "v2",
        total_patches: 3,
        in_reply_to: "<v1-cover@example.org>",
        references: ["<v1-cover@example.org>", "<v1-patch1@example.org>"],
      },
    });
    expect(preflight.payload.kind).toBe("mailing_list_series");
    if (preflight.payload.kind === "mailing_list_series") {
      expect(preflight.payload.total_patches).toBe(3);
      expect(preflight.payload.in_reply_to).toBe("<v1-cover@example.org>");
      expect(preflight.payload.references).toEqual([
        "<v1-cover@example.org>",
        "<v1-patch1@example.org>",
      ]);
    }

    const dryRun = decodeDraftDryRunResponse({
      ok: true,
      protocol: "mailing_list",
      action_kind: "mailing_list_reply",
      payload_sha256: "b".repeat(64),
      dry_run_audit_id: 100,
      preview_text: "Subject: Re: foo",
      payload: {
        kind: "mailing_list_reply",
        item_id: "ml-1",
        subject: "Re: foo",
        in_reply_to: "msg-1@example.org",
        references: ["msg-0@example.org", "msg-1@example.org"],
        to: ["author@example.org"],
        cc: ["list@example.org"],
        body_72col: "Looks good.",
        trailers: [],
        target_revision: "v2",
      },
      errors: [],
      warnings: [],
      read_only_notice: "Dry-run preview only.",
    });
    expect(dryRun.payload.kind).toBe("mailing_list_reply");
    if (dryRun.payload.kind === "mailing_list_reply") {
      expect(dryRun.payload.in_reply_to).toBe("msg-1@example.org");
      expect(dryRun.payload.references).toEqual([
        "msg-0@example.org",
        "msg-1@example.org",
      ]);
      expect(dryRun.payload.target_revision).toBe("v2");
    }
  });

  it("calls outbound history endpoints and invalidates queries on outbound WS events", async () => {
    const fetchSpy = vi
      .spyOn(globalThis, "fetch")
      .mockResolvedValueOnce(jsonResponse([]))
      .mockResolvedValueOnce(jsonResponse([]));

    const client = new CorantoApiClient();
    await client.listItemOutboundMailDeliveries("ml-1");
    await client.listItemGithubReviewSubmissions("pr-1");
    expect(fetchSpy).toHaveBeenNthCalledWith(
      1,
      "/api/v1/items/ml-1/outbound/mail/deliveries",
      expect.objectContaining({ method: "GET", credentials: "same-origin" }),
    );
    expect(fetchSpy).toHaveBeenNthCalledWith(
      2,
      "/api/v1/items/pr-1/outbound/github/submissions",
      expect.objectContaining({ method: "GET", credentials: "same-origin" }),
    );

    const queryClient = new QueryClient();
    const invSpy = vi.spyOn(queryClient, "invalidateQueries");
    const mailEv = parseWsServerEvent(
      JSON.stringify({
        type: "outbound_mail_updated",
        payload: {
          item_id: "ml-1",
          delivery_id: "dlv-1",
          status: "partial_failure",
          updated_at: 123,
        },
      }),
    );
    expect(mailEv?.type).toBe("outbound_mail_updated");
    if (mailEv) {
      invalidateQueriesForWsEvent(queryClient, mailEv);
    }
    expect(invSpy).toHaveBeenCalledWith({
      queryKey: queryKeys.outboundMailDeliveries("ml-1"),
    });

    const ghEv = parseWsServerEvent(
      JSON.stringify({
        type: "github_review_submitted",
        payload: {
          item_id: "pr-1",
          submission_id: "ghsub-1",
          status: "submitted",
          updated_at: 124,
        },
      }),
    );
    expect(ghEv?.type).toBe("github_review_submitted");
    if (ghEv) {
      invalidateQueriesForWsEvent(queryClient, ghEv);
    }
    expect(invSpy).toHaveBeenCalledWith({
      queryKey: queryKeys.outboundGithubSubmissions("pr-1"),
    });
  });
});
