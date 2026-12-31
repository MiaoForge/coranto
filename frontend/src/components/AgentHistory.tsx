import { useContext } from "react";
import { SourceLinks, linkSourceFiles } from "../utils/sourceLinks";
import type { Root } from "hast";
import { tr, currentLocale } from "../i18n";
import { AgentTimeline } from "./AgentTimeline";
import { CircleCheck, CircleAlert, Loader2, CornerDownRight, Sparkles } from "lucide-react";
import type { AgentReviewCommentDto, AgentRunDto, VerificationRunDto } from "../generated";
import { restoreReviewParagraphs } from "../utils/reviewParagraphs";
import { ReviewText } from "./ReviewText";

const labels = {
  get pending() { return tr("等待启动"); }, get running() { return tr("运行中"); }, get completed() { return tr("已完成"); },
  get cancelled() { return tr("已停止"); }, get failed() { return tr("运行失败"); },
};

function ReviewProgress({run}: {run: AgentRunDto}) {
  const planned = run.review_steps?.some(step => /^基线 [0-9a-f]+ · /.test(step));
  const steps = run.review_steps?.filter(step =>
    !planned || !step.endsWith(tr("等待 Agent 规划验证")));
  if (!steps) return null;
  return (
    <section aria-label={tr("独立评审进度")} className="rounded-xl border border-black/5 bg-[#F7F9FC] px-3 py-2.5 text-ui-sm">
      <h4 className="mb-2 font-medium">{tr("独立评审 ·")} {run.revision.slice(0, 12)}</h4>
      <ol className="space-y-1.5 text-[#495464]">
        {steps.map((step, index) => {
          const last = index === steps.length - 1;
          const warning = /验证失败|未全部通过|验证异常|验证未能|退出码 [1-9]|没有启用|合并冲突|未运行|未完成|不可用/.test(step) || (last && ["failed", "cancelled"].includes(run.status));
          const running = last && run.status === "running";
          return <li key={index} className="flex items-center gap-2">
            {warning ? <CircleAlert size={15} className="shrink-0 text-amber-700"/> :
              running ? <Loader2 size={15} className="shrink-0 animate-spin text-[#0071E3]"/> :
                <CircleCheck size={15} className="shrink-0 text-emerald-700"/>}
            <span className={warning ? "break-all text-amber-800" : "break-all"}>{step}</span>
          </li>;
        })}
      </ol>
    </section>
  );
}

// Prompts stay plain text, even when they contain Markdown or pasted code.
function UserMessage({ text }: { text: string }) {
  const source = useContext(SourceLinks);
  if (!source) return text;
  const tree: Root = {type:"root",children:[{type:"text",value:text}]};
  linkSourceFiles()(tree);
  return <ReviewText text={text} tree={tree}/>;
}

export function AgentHistory({ comments, runs, disabled, restore, follow, builds, openLog, reading, pause }: {
  reading: boolean;
  pause: () => void;
  builds: readonly VerificationRunDto[];
  openLog: (id: string) => void;
  comments: AgentReviewCommentDto[];
  runs: AgentRunDto[];
  disabled: boolean;
  restore: (run: AgentRunDto) => void;
  follow: (run: AgentRunDto) => void;
}) {
  const inWorkbench = useContext(SourceLinks);
  return (
    <div aria-label={tr("任务记录")} role="group" className="space-y-5 px-1 py-2">
      {runs.map((run) => (
        <article key={run.run_id} className="space-y-3 text-ui [overflow-wrap:anywhere]">
          <div className="ml-auto w-fit max-w-[88%] rounded-2xl rounded-br-md bg-[#EBF2FC] px-4 py-2.5 whitespace-pre-wrap leading-relaxed"><UserMessage text={run.prompt}/></div>
          <header className="flex items-center gap-2 text-ui-sm text-[#666672]">
            <span className="rounded-lg bg-[#18243A] p-1.5 text-white"><Sparkles size={14}/></span>
            <strong className="capitalize text-[#20212A]">{run.provider}</strong>
            <span className={run.status === "failed" ? "text-[#B42318]" : ""}>{labels[run.status]}</span>
            {!run.activity?.length && run.completed_at != null && <span>· {Math.max(0, run.completed_at - run.started_at)} {tr("秒")}</span>}
            {!inWorkbench && run.session_mode && (
              <span title={run.session_mode} className={run.session_mode === "history"
                ? "rounded-md bg-amber-50 px-2 py-0.5 text-xs text-amber-800"
                : "rounded-md bg-blue-50 px-2 py-0.5 text-xs text-blue-800"}>
                {run.session_mode === "history" ? tr("历史问答回放") :
                  run.session_mode === "session/new" ? tr("新建会话") : tr("原生会话已恢复")}
              </span>
            )}
            <time className="ml-auto text-xs" title={new Date(run.started_at * 1000).toLocaleString(currentLocale())}>
              {new Date(run.started_at * 1000).toLocaleString(currentLocale(),inWorkbench ? {hour:"2-digit",minute:"2-digit"}:undefined)}
            </time>
          </header>
          <ReviewProgress run={run}/>
          <AgentTimeline run={run} builds={builds} openLog={openLog} reading={reading} pause={pause}/>
          <ReviewResponse run={run} comments={comments}/>
          {run.status === "completed" && (
            <>
              {!run.response && <p>{tr("任务结束，未返回文字总结。")}</p>}
              <button type="button" disabled={disabled} onClick={() => follow(run)}
                className="flex items-center gap-1 rounded-lg px-2 py-1 text-ui-sm text-[#0062C4] hover:bg-blue-50 disabled:opacity-50">
                <CornerDownRight size={14}/>{tr("追问")}
              </button>
            </>
          )}
          {run.status === "failed" && <p role="alert" className="text-[#B42318]">{run.error || tr("未收到失败原因")}</p>}
          {(run.status === "failed" || run.status === "cancelled") && (
            <button type="button" disabled={disabled} onClick={() => restore(run)}
              className="text-[#0062C4] disabled:text-[#86868B]">
              {disabled ? tr("输入框空闲后可恢复指令") : tr("恢复指令以重试")}
            </button>
          )}
        </article>
      ))}
    </div>
  );
}

function ReviewResponse({run, comments}: {run: AgentRunDto; comments: AgentReviewCommentDto[]}) {
  const text = run.response && run.review_steps?.length && run.status === "completed"
    ? restoreReviewParagraphs(run.response) : run.response;
  const response = text && <div className="leading-relaxed"><ReviewText text={text} /></div>;
  if (!run.review_steps?.length || run.status !== "completed") return response;

  const local = comments.filter(c => c.session_id === run.session_id);
  const published = local.filter(c => c.status === "submitted").length;
  // Older providers sometimes reported recording MCP findings as a successful
  // submission. Preserve the transcript, but separate it from actual receipts.
  const claimsPublication = /成功提交|已(?:经)?(?:提交|发布|发送)(?!到本地)|\b(?:successfully |I |have |were )(?:submitted|published|posted)\b/i.test(run.response ?? "");
  return <>
    <div className="border-l-2 border-blue-300 pl-2 text-ui-sm text-[#485769]">
      {local.length > 0 && <p className="font-semibold">{tr("已记录到本地")} {local.length} {tr("条 · 已发布")} {published} {tr("条")}</p>}
      <p>{tr("Agent 仅记录本地建议，发布状态以建议卡片为准。")}</p>
    </div>
    {claimsPublication ? <details>
      <summary className="cursor-pointer text-ui-sm text-[#0062C4]">{tr("查看 Agent 原始回复")}</summary>
      {response}
    </details> : response}
  </>;
}
