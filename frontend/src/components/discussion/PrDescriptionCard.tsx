import { tr } from "../../i18n";
import { GithubAvatar } from "../GithubAvatar";
import {
  ImmersiveTranslatedBody,
  TranslateActionButton,
  useInlineTranslation,
} from "../InlineTranslation";
import { ReviewText } from "../ReviewText";
import {
  Reply,
} from "lucide-react";
import type {
  DiscussionMessageDto,
} from "../../generated";
import {
  type CodeAnchor,
} from "../../store/uiStore";
import {
  formatFileRefLabel,
} from "../../utils/discussion";
import { formatDate } from "./discussionHelpers";

export function PrDescriptionCard({
  description,
  itemId,
  latestRevision,
  onCommentReply,
  onJumpToCode,
}: {
  description: DiscussionMessageDto;
  itemId: string;
  latestRevision: string;
  onCommentReply?: (message: DiscussionMessageDto, source: HTMLElement) => void;
  onJumpToCode: (anchor: CodeAnchor) => void;
}) {
  const translation = useInlineTranslation(description.body);
  return (
    <article aria-label={tr("PR 描述")} className="space-y-2">
      <header className="flex items-center gap-2 text-ui-sm text-[#62626B]">
        <GithubAvatar name={description.author_login || description.author_name} />
        <strong className="text-[#1D1D1F]">@{description.author_login || description.author_name}</strong>
        <span>{formatDate(description.sent_at)}</span>
        <div className="ml-auto flex items-center gap-1.5">
          {description.body.trim() && (
            <TranslateActionButton state={translation} />
          )}
          <button type="button" className="inline-flex items-center gap-1 hover:text-[#0062C4]"
            onClick={(event) => onCommentReply?.(description, event.currentTarget)}>
            <Reply size={14} />{tr("回复")}
          </button>
        </div>
      </header>
      <div className="text-ui leading-[1.7] [overflow-wrap:anywhere]">
        {description.body.trim() ? (
          <ImmersiveTranslatedBody state={translation} markdown>
            <ReviewText text={description.body} />
          </ImmersiveTranslatedBody>
        ) : (
          tr("暂无 PR 描述")
        )}
      </div>
      {description.file_refs.length > 0 && (
        <div className="flex flex-wrap gap-2">
          {description.file_refs.map((ref) => (
            <button key={formatFileRefLabel(ref)} type="button"
              className="font-mono-code text-ui-sm text-[#0062C4] hover:underline"
              onClick={() => onJumpToCode({
                itemId, revision: latestRevision, sourceRevision: description.revision,
                filePath: ref.path, startLine: ref.start_line, endLine: ref.end_line,
              })}>
              {formatFileRefLabel(ref)}
            </button>
          ))}
        </div>
      )}
    </article>
  );
}

