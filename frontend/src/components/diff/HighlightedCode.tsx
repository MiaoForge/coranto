import {
  type HighlightToken,
} from "../../utils/shiki";

export function HighlightedCode({
  tokens,
  content,
  wrap = false,
}: {
  tokens?: ReadonlyArray<HighlightToken>;
  content: string;
  wrap?: boolean;
}) {
  const lineTokens = tokens ?? [{ content }];

  return (
    <span
      className={
        wrap
          ? "whitespace-pre-wrap break-words min-w-0"
          : "whitespace-pre min-w-0"
      }
    >
      {lineTokens.map((tok, idx) => (
        <span
          key={idx}
          style={tok.color ? { color: tok.color } : undefined}
        >
          {tok.content}
        </span>
      ))}
    </span>
  );
}

