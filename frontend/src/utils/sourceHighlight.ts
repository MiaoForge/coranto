import {
  EncodedTokenMetadata,
  INITIAL,
  type StateStack,
} from "@shikijs/vscode-textmate";
import type { BundledLanguage, Highlighter } from "shiki";
import { SHIKI_THEME } from "./shiki";

// Translate TextMate color IDs to Monaco scopes. Their binary token formats
// differ, but the immutable TextMate stack already implements Monaco's IState.
export function sourceHighlight(hl: Highlighter, lang: BundledLanguage) {
  const { colorMap } = hl.setTheme(SHIKI_THEME);
  const grammar = hl.getLanguage(lang);
  const rules = colorMap.flatMap((foreground, id) =>
    foreground ? [{ token: `tm${id}`, foreground: foreground.slice(1) }] : [],
  );
  const provider = {
    getInitialState: () => INITIAL,
    tokenize(line: string, state: StateStack) {
      if (line.length >= 20000)
        return { tokens: [{ startIndex: 0, scopes: "" }], endState: state };
      const result = grammar.tokenizeLine2(line, state, 100);
      const tokens = [];
      for (let i = 0; i < result.tokens.length; i += 2) {
        const startIndex = result.tokens[i];
        const metadata = result.tokens[i + 1];
        if (startIndex === undefined || metadata === undefined) break;
        tokens.push({
          startIndex,
          scopes: `tm${EncodedTokenMetadata.getForeground(metadata)}`,
        });
      }
      return { tokens, endState: result.ruleStack };
    },
  };
  return { rules, provider };
}
