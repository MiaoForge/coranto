import { tr } from "../i18n";
import { useLayoutEffect, useRef, useState, useImperativeHandle, type Ref, type ReactNode } from "react";
import { ChevronDown } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { apiClient } from "../api/client";
import type {
  DiscussionMessageDto,
  ItemDetailResponse,
  OutboundPayloadDto,
} from "../generated";
import { useUiStore } from "../store/uiStore";
import { refreshReview } from "../utils/refreshReview";
import { OutboundConfirmModal } from "./OutboundConfirmModal";
import { ReviewText } from "./ReviewText";
import { ReviewEditor } from "./ReviewEditor";

const options = {
  allow_human_signed_off_by: false,
  allow_human_tested_by: false,
};
type Comment = Extract<OutboundPayloadDto, { kind: "github_pr_comment" }>;

export interface GithubCommentHandle {
  compose: () => void;
  collapse: () => void;
  replyTo: (message: DiscussionMessageDto, source: HTMLElement) => void;
}

export function GithubComment({
  detail,
  hidden,
  modeSwitch,
  avoidReply,
  ref,
}: {
  detail: ItemDetailResponse;
  hidden: boolean;
  modeSwitch: ReactNode;
  avoidReply: (source: HTMLElement) => void | (() => void);
  ref: Ref<GithubCommentHandle>;
}) {
  const { item } = detail;
  const client = useQueryClient();
  const [target, setTarget] = useState<DiscussionMessageDto | null>(null);
  const excerpt = target?.body
    .split("\n")
    .find((line) => line.trim() && !line.trimStart().startsWith("<!--"));
  const topKey = item.id + ":comment";
  const key = target ? topKey + ":" + target.id : topKey;
  const mention = target?.author_login ? "@" + target.author_login + " " : "";
  const [mentionCleared, setMentionCleared] = useState(false);
  const body = useUiStore(
    (s) => s.threadReplies[key] ?? (mentionCleared ? "" : mention),
  );
  const topDraft = useUiStore((s) => s.threadReplies[topKey] ?? "");
  const update = useUiStore((s) => s.setThreadReply);
  const [pending, setPending] = useState<Comment | null>(null);
  const [notice, setNotice] = useState("");
  const [editing, setEditing] = useState(false);
  const [editorVersion, setEditorVersion] = useState(0);
  const replySource = useRef<HTMLElement | null>(null);
  useLayoutEffect(() => {
    if (!hidden && editing && target && replySource.current) {
      return avoidReply(replySource.current);
    }
  }, [avoidReply, hidden, editing, target, editorVersion]);

  function open(message: DiscussionMessageDto | null) {
    setTarget(message);
    setNotice("");
    setEditing(true);
    setEditorVersion((n) => n + 1);
    setMentionCleared(false);
  }
  useImperativeHandle(ref, () => ({
    replyTo(message, source) {
      replySource.current = source.closest("article") ?? source;
      open(message);
    },
    collapse: () => {
      if (!pending) setEditing(false);
    },
    compose: () => {
      if (!editing) open(null);
    },
  }));
  return (
    <section
      hidden={hidden}
      aria-label={tr("PR 普通评论")}
      className="min-w-0"
    >
      <div className="raycast-glass discussion-composer rounded-[18px] px-3 py-2 space-y-2">
        {editing ? (
          <>
            {target && (
              <div className="flex items-center gap-2 px-1.5 pt-1 text-ui-sm">
                <strong className="shrink-0">{tr("回复 @")}{target.author_login || target.author_name}</strong>
                <div className="min-w-0 line-clamp-1 text-[#62626B]">
                  <ReviewText text={excerpt ?? tr("原评论")} />
                </div>
                <button className="ml-auto shrink-0 text-[#0062C4]" onClick={() => open(null)}>
                  {tr("写顶层评论")}
                </button>
              </div>
            )}
            <ReviewEditor
              key={editorVersion}
              label={tr("普通评论")}
              translateMode="github_pr_comment"
              autoFocus
              floating={{
                modes: modeSwitch,
                actions: (
                  <>
                    <button aria-label={tr("收起")} title={tr("收起")} className="rounded-full p-1.5 text-[#62626B] hover:bg-black/5" onClick={() => setEditing(false)}>
                      <ChevronDown size={16} />
                    </button>
                    <button
                      title={tr("发布到 PR 讨论，不提交评审")}
                      disabled={!body.trim() || body.trim() === mention.trim()}
                      className="bg-[#0071E3] text-white rounded-full px-3 py-1.5 disabled:opacity-50"
                      onClick={() =>
                        setPending({
                          kind: "github_pr_comment",
                          item_id: item.id,
                          repo_slug: item.repo_slug,
                          pr_number:
                            item.pr_number ??
                            Number(item.external_id.replace(/^pr:/, "")),
                          head_sha: detail.head_sha ?? item.latest_revision,
                          body,
                        })
                      }
                    >
                      {tr("预检并评论")}
                    </button>
                  </>
                ),
              }}
              value={body}
              onChange={(value) => {
                setMentionCleared(true);
                update(key, value);
              }}
              placeholder={tr("写下评论，支持 Markdown")}
            />
          </>
        ) : (
          <div className="flex items-center gap-3 text-ui-sm">
            {modeSwitch}
            <button
              className="min-w-0 flex-1 truncate border-l border-black/10 pl-3 py-1.5 text-left text-ui text-[#62626B] hover:text-[#0071E3] cursor-text"
              onClick={() => open(null)}
            >
              {topDraft || tr("写下普通评论…")}
            </button>
            {target && body.trim() && body.trim() !== mention.trim() && (
              <button
                className="shrink-0 text-[#0062C4]"
                onClick={() => open(target)}
              >
                {tr("继续回复")}
              </button>
            )}
          </div>
        )}
        {notice && (
          <p role="status" className="text-ui-sm">
            {notice}
          </p>
        )}
      </div>
      {pending && (
        <OutboundConfirmModal
          open
          title={tr("发布普通评论")}
          options={options}
          payload={pending}
          previewText={
            target
              ? tr("PR 讨论 · 回复 @") + (target.author_login || target.author_name)
              : tr("PR 讨论")
          }
          confirmLabel={tr("确认并发布普通评论")}
          onClose={() => setPending(null)}
          onExecute={async ({ approvalToken }) => {
            await apiClient.submitGithubComment({
              approval_token: approvalToken,
              payload: pending,
              options,
            });
            if (useUiStore.getState().threadReplies[key] === pending.body) {
              update(key, "");
              setTarget(null);
              setEditing(false);
            }
            setPending(null);
            setNotice(tr("已发布，正在同步…"));
            try {
              await refreshReview(client, item);
              setNotice(tr("普通评论已发布。"));
            } catch {
              setNotice(tr("已发布到 GitHub，同步失败，请刷新核对。"));
            }
          }}
        />
      )}
    </section>
  );
}
