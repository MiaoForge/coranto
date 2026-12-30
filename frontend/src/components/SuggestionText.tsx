import { tr } from "../i18n";
import { ReviewText } from "./ReviewText";

interface SuggestionTextProps {
  impact?: string;
  evidence?: string;
  draft: string;
}

export function SuggestionText({ impact, evidence, draft }: SuggestionTextProps) {
  return (
    <div className="space-y-2 text-ui-sm leading-[1.55] text-[#303036] [overflow-wrap:anywhere]">
      {evidence?.trim() && (
        <pre className="rounded-md bg-black/[0.045] px-2 py-1.5 font-mono-code text-ui-meta whitespace-pre-wrap">
          <code>{evidence}</code>
        </pre>
      )}
      {impact?.trim() && impact.trim() !== draft.trim() && (
        <div>
          <div className="mb-0.5 text-ui-meta font-semibold text-[#55555F]">{tr("问题影响")}</div>
          <ReviewText text={impact} />
        </div>
      )}
      <div aria-label={tr("拟发布评论")} role="group" className="border-t border-black/[0.09] pt-2">
        <div className="mb-1 text-ui-meta font-semibold text-[#0058B3]">{tr("拟发布评论")}</div>
        <ReviewText text={draft} />
      </div>
    </div>
  );
}
