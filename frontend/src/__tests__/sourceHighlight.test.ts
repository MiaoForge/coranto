import { expect, it } from "vitest";
import { createHighlighter, createJavaScriptRegexEngine } from "shiki";
import { sourceHighlight } from "../utils/sourceHighlight";
import { SHIKI_THEME, tokenizeLinesSync } from "../utils/shiki";

it("uses the same C++ colors in Monaco and Diff across multi-line comments", async () => {
  const hl = await createHighlighter({
    themes: [SHIKI_THEME],
    langs: ["cpp"],
    engine: createJavaScriptRegexEngine(),
  });
  try {
    const { rules, provider } = sourceHighlight(hl, "cpp");
    const palette = new Map(rules.map((r) => [r.token, "#" + r.foreground]));
    const lines = [
      "/* description",
      "continued */",
      'bool Lexer::check() { return "text"; }',
    ];
    const diff = tokenizeLinesSync(hl, "cpp", lines);
    let state = provider.getInitialState();
    const colors = lines.map((line, index) => {
      const { tokens, endState } = provider.tokenize(line, state);
      state = endState;
      const result = tokens.flatMap((token, i) =>
        Array(
          line.slice(token.startIndex, tokens[i + 1]?.startIndex).length,
        ).fill(palette.get(token.scopes)),
      );
      expect(result).toEqual(
        diff[index]?.flatMap((t) => Array(t.content.length).fill(t.color)),
      );
      return result;
    });
    expect(colors[1]?.[0]).toEqual("#008000");
    expect(new Set(colors[2]).size).toBeGreaterThanOrEqual(5);
  } finally {
    hl.dispose();
  }
});
