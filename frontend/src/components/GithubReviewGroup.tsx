import { tr, currentLocale } from "../i18n";
import { GithubAvatar } from "./GithubAvatar";
import { useHighlightedLines } from "../utils/shiki";
import { useUiStore } from "../store/uiStore";
import { useState, useEffect, useId, type ReactNode } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  CheckCircle2,
  ChevronDown,
  ChevronRight,
  FileCode2,
} from "lucide-react";
import type {
  DiscussionMessageDto as Message,
  GithubThreadOperation,
  ItemDetailResponse,
  OutboundPayloadDto,
} from "../generated";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import type { CodeAnchor } from "../store/uiStore";
import { normalizeDiffSide } from "../utils/discussion";
import { refreshReview } from "../utils/refreshReview";
import { OutboundConfirmModal } from "./OutboundConfirmModal";
import {
  ImmersiveTranslatedBody,
  TranslateActionButton,
  useInlineTranslation,
} from "./InlineTranslation";
import { ReviewEditor } from "./ReviewEditor";
import { ReviewText } from "./ReviewText";

import type { Group } from "../utils/githubReview";
interface Props {
  detail: ItemDetailResponse;
  onJumpToCode: (anchor: CodeAnchor) => void;
}

function Byline({
  message,
  author,
  actions,
  children,
}: {
  message: Message;
  author?: string;
  actions?: ReactNode;
  children?: ReactNode;
}) {
  const name = message.author_login || message.author_name;
  return (
    <div className="flex flex-wrap items-center gap-2 text-ui-sm text-[#62626B]">
      <GithubAvatar name={name} />
      <strong className="text-[#1D1D1F]">{name}</strong>
      {children}
      <span>
        {children ? tr("回复于") : message.thread_id ? tr("评论于") : tr("评审于")}{" "}
        {new Date(message.sent_at * 1000).toLocaleString(currentLocale())}
      </span>
      <div className="ml-auto flex items-center gap-2">
        {actions}
        {author && author === name && (
          <span className="rounded-full border border-black/15 px-2 text-xs">
            {tr("作者")}
          </span>
        )}
      </div>
    </div>
  );
}

const labels = {
  get reply() { return tr("发送回复"); },
  get resolve() { return tr("解决讨论"); },
  get reopen() { return tr("重新打开讨论"); },
};
const options = {
  allow_human_signed_off_by: false,
  allow_human_tested_by: false,
};

function HighlightedCode({ file, code }: { file: string; code: string }) {
  const [tokens] = useHighlightedLines(file, [code.slice(1)]);
  return (
    <>
      {code[0]}
      {tokens?.map((token, i) => (
        <span key={i} style={{ color: token.color }}>
          {token.content}
        </span>
      )) ?? code.slice(1)}
    </>
  );
}

function ThreadMessageRow({
  m,
  prefix,
  depth,
  active,
  target,
  author,
  pinned,
  setHovered,
  setPinned,
}: {
  m: Message;
  prefix: string;
  depth: number;
  active: boolean;
  target?: Message;
  author?: string;
  pinned: string | null;
  setHovered: (id: string | null) => void;
  setPinned: (id: string | null) => void;
}) {
  const translation = useInlineTranslation(m.body);
  return (
    <li
      id={prefix + m.id}
      style={{ marginLeft: Math.min(depth, 4) * 32 }}
      className={`relative space-y-2 px-4 py-3 transition-colors ${target ? "border-t border-black/10" : ""} ${active ? "bg-[#EAF4FF]" : ""}`}
    >
      {target && (
        <span
          aria-hidden
          className="absolute -left-1 -top-3 h-9 w-4 rounded-bl-lg border-b-2 border-l-2 border-[#BCCBDD]"
        />
      )}
      <Byline
        message={m}
        author={author}
        actions={
          m.body.trim() ? <TranslateActionButton state={translation} /> : null
        }
      >
        {target && (
          <button
            type="button"
            aria-controls={prefix + target.id}
            aria-pressed={pinned === target.id}
            className="text-[#0062C4] hover:underline aria-pressed:underline"
            onMouseEnter={() => setHovered(target.id)}
            onMouseLeave={() => setHovered(null)}
            onFocus={() => setHovered(target.id)}
            onBlur={() => setHovered(null)}
            onClick={() => {
              if (pinned !== target.id)
                document
                  .getElementById(prefix + target.id)
                  ?.scrollIntoView?.({ block: "nearest" });
              setPinned(pinned === target.id ? null : target.id);
            }}
          >
            <span aria-hidden>↩ </span>{tr("回复 @")}
            {target.author_login || target.author_name}
          </button>
        )}
      </Byline>
      <ImmersiveTranslatedBody state={translation} markdown>
        <ReviewText text={m.body} />
      </ImmersiveTranslatedBody>
    </li>
  );
}

function ThreadMessages({
  messages,
  author,
}: {
  messages: Message[];
  author?: string;
}) {
  const prefix = useId();
  const [hovered, setHovered] = useState<string | null>(null);
  const [pinned, setPinned] = useState<string | null>(null);
  // The daemon returns parents first. Ignore the PR body's parent link outside this thread.
  const seen = new Map<string, { message: Message; depth: number }>();
  return (
    <ol aria-label={tr("行内讨论")} className="border-t border-black/10">
      {messages.map((m) => {
        const parent = m.parent_id ? seen.get(m.parent_id) : undefined;
        const depth = parent ? parent.depth + 1 : 0;
        seen.set(m.id, { message: m, depth });
        const active = (hovered ?? pinned) === m.id;
        const target = parent?.message;
        return (
          <ThreadMessageRow
            key={m.id}
            m={m}
            prefix={prefix}
            depth={depth}
            active={active}
            target={target}
            author={author}
            pinned={pinned}
            setHovered={setHovered}
            setPinned={setPinned}
          />
        );
      })}
    </ol>
  );
}

function Thread({
  messages,
  threadId,
  detail,
  onJumpToCode,
}: Props & { messages: Message[]; threadId: string }) {
  const root = messages[0];
  const { item } = detail;
  const client = useQueryClient();
  const [collapsed, setCollapsed] = useState(root?.is_resolved ?? false);
  const [editing, setEditing] = useState(false);
  const key = item.id + ":" + threadId;
  const body = useUiStore((s) => s.threadReplies[key] ?? "");
  const update = useUiStore((s) => s.setThreadReply);
  const setBody = (value: string) => update(key, value);
  const focus = useUiStore((s) => s.threadToFocus === threadId);
  useEffect(() => {
    if (!focus) return;
    setCollapsed(false);
    setEditing(true);
    useUiStore.setState({ threadToFocus: null });
  }, [focus]);
  const [notice, setNotice] = useState("");
  const [pending, setPending] = useState<Extract<
    OutboundPayloadDto,
    { kind: "github_review_thread" }
  > | null>(null);
  if (!root) return null;
  const prepare = (operation: GithubThreadOperation) =>
    setPending({
      kind: "github_review_thread",
      operation,
      item_id: item.id,
      repo_slug: item.repo_slug,
      pr_number: Number(item.external_id.replace(/^pr:/, "")),
      head_sha: detail.head_sha ?? item.latest_revision,
      thread_id: threadId,
      body: operation === "reply" ? body : "",
    });
  const line = root.end_line ?? root.start_line;
  const location = [
    root.file_path,
    line &&
      (root.start_line && root.start_line !== line
        ? tr("第 {0}–{1} 行", root.start_line, line)
        : tr("第 {0} 行", line)),
  ]
    .filter(Boolean)
    .join("  ");
  const code = root.diff_hunk?.replace(/\n+$/, "").split("\n").at(-1);
  const action = root.is_resolved ? "reopen" : "resolve";
  return (
    <section className="overflow-hidden rounded-lg border border-black/15">
      <div className="flex flex-wrap items-center gap-2 bg-[#F6F8FA] px-3 py-2 text-ui-sm">
        <button
          type="button"
          className="flex min-w-0 items-center gap-2 text-left font-mono-code hover:underline"
          aria-expanded={!collapsed}
          onClick={() => setCollapsed(!collapsed)}
        >
          {collapsed ? <ChevronRight size={16} /> : <ChevronDown size={16} />}
          <span className="break-all">{location || tr("行内讨论")}</span>
        </button>
        {collapsed && (
          <span className="text-[#62626B]">{messages.length} {tr("条消息")}</span>
        )}
        {collapsed && root.is_resolved && (
          <button
            className="text-[#0062C4] hover:underline"
            onClick={() => prepare("reopen")}
          >
            {tr("重新打开讨论")}
          </button>
        )}
        {root.is_outdated && <span>{tr("已过时")}</span>}
        {root.is_resolved && (
          <span className="flex items-center gap-1 text-[#1A7F37]">
            <CheckCircle2 size={14} />
            {tr("已解决")}
          </span>
        )}
        {root.file_path && root.start_line && !root.is_outdated && (
          <button
            className="ml-auto flex shrink-0 items-center gap-1 text-[#0062C4] hover:underline"
            onClick={() =>
              onJumpToCode({
                itemId: item.id,
                revision: item.latest_revision,
                sourceRevision: root.revision,
                filePath: root.file_path ?? "",
                side: normalizeDiffSide(root.diff_side),
                startLine: root.start_line ?? 1,
                endLine: root.end_line,
                threadId,
              })
            }
          >
            <FileCode2 size={15} />
            {tr("查看改动")}
          </button>
        )}
      </div>
      {!collapsed && (
        <>
          {code && !code.startsWith("@@") && (
            <pre
              className={`overflow-x-auto px-3 py-1.5 font-mono-code text-[13px] ${code.startsWith("+") ? "bg-[#DAFBE1]" : code.startsWith("-") ? "bg-[#FFEBE9]" : "bg-[#F6F8FA]"}`}
            >
              <span className="mr-4 select-none text-[#526071]">{line}</span>
              <HighlightedCode file={root.file_path ?? ""} code={code} />
            </pre>
          )}
          <ThreadMessages messages={messages} author={detail.pr_author_login} />
          <div className="space-y-2 border-t border-black/10 bg-[#F6F8FA] p-2.5">
            {editing && (
              <ReviewEditor
                label={tr("回复讨论")}
                translateMode="github_pr_comment"
                value={body}
                onChange={setBody}
                autoFocus
                placeholder={tr("写下回复，支持 Markdown")}
              />
            )}
            <div className="flex flex-wrap items-center justify-end gap-2 text-ui-sm">
              {editing ? (
                <>
                  <button onClick={() => setEditing(false)}>{tr("收起")}</button>
                  <button
                    disabled={!body.trim()}
                    className="rounded-md bg-[#0071E3] px-3 py-1.5 text-white disabled:opacity-50"
                    onClick={() => prepare("reply")}
                  >
                    {tr("预检并回复")}
                  </button>
                </>
              ) : (
                <button
                  className="min-w-0 flex-1 truncate rounded-md border border-black/15 bg-white px-3 py-1.5 text-left text-[#62626B]"
                  onClick={() => setEditing(true)}
                >
                  {body || tr("写下回复…")}
                </button>
              )}
              <button
                className="rounded-md border border-black/15 bg-white px-3 py-1.5 font-medium"
                onClick={() => prepare(action)}
              >
                {labels[action]}
              </button>
            </div>
          </div>
        </>
      )}
      {notice && (
        <p role="status" className="px-4 py-2 text-ui-sm">
          {notice}
        </p>
      )}
      {pending && (
        <OutboundConfirmModal
          open
          title={labels[pending.operation]}
          payload={pending}
          options={options}
          previewText={location}
          threadContext={`@${root.author_login || root.author_name} · ${root.body}`}
          confirmLabel={tr("确认并{0}", labels[pending.operation])}
          onClose={() => setPending(null)}
          onExecute={async ({ approvalToken }) => {
            await apiClient.submitGithubThread({
              approval_token: approvalToken,
              options,
              payload: pending,
            });
            if (
              pending.operation === "reply" &&
              useUiStore.getState().threadReplies[key] === pending.body
            ) {
              setBody("");
              setEditing(false);
            }
            if (pending.operation === "reopen") setCollapsed(false);
            setPending(null);
            setNotice(tr("已提交到 GitHub，正在同步…"));
            try {
              // The daemon has already committed the confirmed thread state.
              // Show it even if the full repository sync is slow or unavailable.
              if (pending.operation !== "reply") {
                await client.invalidateQueries({
                  queryKey: queryKeys.itemDiscussion(item.id),
                });
              }
              await refreshReview(client, item);
              setNotice("");
            } catch {
              setNotice(tr("已提交到 GitHub，同步失败，请刷新后核对。"));
            }
          }}
        />
      )}
    </section>
  );
}

export function GithubReviewGroup({
  group,
  ...props
}: Props & { group: Group }) {
  const summary = group.summary;
  const summaryTranslation = useInlineTranslation(summary?.body ?? "");
  const threads = Array.from(group.threads, ([id, messages]) => (
    <Thread key={id} messages={messages} threadId={id} {...props} />
  ));
  if (!summary) return <div className="space-y-3">{threads}</div>;
  return (
    <article className="min-w-0 overflow-hidden rounded-xl border border-black/15 bg-white">
      <header className="border-b border-black/10 bg-[#F6F8FA] px-4 py-2.5">
        <Byline
          message={summary}
          author={props.detail.pr_author_login}
          actions={
            summary.body.trim() ? (
              <TranslateActionButton state={summaryTranslation} />
            ) : null
          }
        />
      </header>
      <div className="space-y-4 p-4">
        <div>
          <ImmersiveTranslatedBody state={summaryTranslation} markdown>
            <ReviewText text={summary.body} />
          </ImmersiveTranslatedBody>
        </div>
        {threads}
      </div>
    </article>
  );
}
