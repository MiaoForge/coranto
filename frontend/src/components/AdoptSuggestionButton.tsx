import { tr } from "../i18n";
import { useState } from "react";
import { useMarginStore } from "../store/marginStore";
import { marginScopeKey, type AiSuggestionFixture } from "../utils/marginLayout";

interface Props {
  suggestion: AiSuggestionFixture;
  className: string;
  disabled?: boolean;
  onAdopt: () => void;
}

// Different runs assign different IDs even when they flag the same line.
// Let people compare wording before recording two distinct issues there.
export function AdoptSuggestionButton({ suggestion: s, className, disabled, onAdopt }: Props) {
  const scope = marginScopeKey(s.itemId, s.revision);
  const drafts = useMarginStore(state => state.draftsByScope[scope]);
  const [comparing, setComparing] = useState(false);
  const matches = drafts?.filter(d =>
    d.filePath === s.filePath && d.side === s.side &&
    d.startLine === s.startLine && d.endLine === s.endLine &&
    d.patchIndex === s.patchIndex && d.messageId === s.messageId
  ) ?? [];
  const duplicate = matches.some(d => d.sourceSuggestionId === s.id ||
    d.body.trim() === s.draftText?.trim() ||
    d.body.trim() === `${s.title}\n${s.detail}`.trim());
  if (!matches.length) {
    return <button type="button" className={className} disabled={disabled} onClick={onAdopt}>{tr("采纳到草稿")}</button>;
  }
  if (!comparing) {
    return <button type="button" className={className} disabled={disabled}
      onClick={() => setComparing(true)}>{duplicate ? tr("已在草稿中") : tr("对比已有草稿")}</button>;
  }
  return (
    <div className="min-w-0 flex-1 rounded-lg border border-black/10 bg-white p-2 text-ui-sm">
      <strong>{duplicate ? tr("这条建议已在草稿中") : tr("同一位置已有草稿")}</strong>
      <div className="my-2 max-h-32 overflow-auto">
        {matches.map(d => <p key={d.id} className="whitespace-pre-wrap break-words py-1">{d.body}</p>)}
      </div>
      <div className="flex flex-wrap items-center gap-2">
        <button type="button" className={className} onClick={() => setComparing(false)}>{tr("保留原稿")}</button>
        {!duplicate && <button type="button" disabled={disabled} className="text-[#0062C4]"
          onClick={onAdopt}>{tr("作为不同问题另存")}</button>}
      </div>
    </div>
  );
}
