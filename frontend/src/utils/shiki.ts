import { useEffect, useMemo, useState } from "react";
import { createHighlighter, type BundledLanguage, type Highlighter } from "shiki";

export interface HighlightToken {
  content: string;
  color?: string;
}

const SHIKI_THEME = "github-light";

const EXTENSION_TO_LANG: Readonly<Record<string, BundledLanguage>> = {
  rs: "rust",
  c: "c",
  h: "c",
  cc: "cpp",
  cpp: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  ts: "typescript",
  tsx: "tsx",
  js: "javascript",
  jsx: "jsx",
  mjs: "javascript",
  cjs: "javascript",
  py: "python",
  go: "go",
  sh: "bash",
  bash: "bash",
  json: "json",
  toml: "toml",
  sql: "sql",
  md: "markdown",
  yaml: "yaml",
  yml: "yaml",
  css: "css",
  html: "html",
};

let highlighterPromise: Promise<Highlighter> | null = null;
const loadedLangPromises = new Map<BundledLanguage, Promise<boolean>>();

export function detectShikiLanguage(filePath: string): BundledLanguage | null {
  const base = filePath.split("/").pop() ?? filePath;
  const dotIdx = base.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === base.length - 1) {
    return null;
  }
  const ext = base.slice(dotIdx + 1).toLowerCase();
  return EXTENSION_TO_LANG[ext] ?? null;
}

function getHighlighterInstance(): Promise<Highlighter> {
  if (!highlighterPromise) {
    highlighterPromise = createHighlighter({
      themes: [SHIKI_THEME],
      langs: [],
    });
  }
  return highlighterPromise;
}

export async function ensureLanguageLoaded(
  lang: BundledLanguage,
): Promise<boolean> {
  const existing = loadedLangPromises.get(lang);
  if (existing) {
    return existing;
  }
  const promise = getHighlighterInstance()
    .then(async (hl) => {
      if (!hl.getLoadedLanguages().includes(lang)) {
        await hl.loadLanguage(lang);
      }
      return true;
    })
    .catch(() => false);
  loadedLangPromises.set(lang, promise);
  return promise;
}

export function tokenizeLinesSync(
  hl: Highlighter,
  lang: BundledLanguage,
  lines: ReadonlyArray<string>,
): HighlightToken[][] {
  if (lines.length === 0) {
    return [];
  }
  try {
    const result = hl.codeToTokens(lines.join("\n"), {
      lang,
      theme: SHIKI_THEME,
    });
    return result.tokens.map((lineTokens) =>
      lineTokens.map((tok) => ({
        content: tok.content,
        color: tok.color,
      })),
    );
  } catch {
    return lines.map((content) => [{ content }]);
  }
}

/**
 * React hook returning per-line Shiki syntax tokens for a file, with an
 * immediate plain-text fallback while the grammar loads or for unknown types.
 */
export function useHighlightedLines(
  filePath: string,
  lines: ReadonlyArray<string>,
): ReadonlyArray<ReadonlyArray<HighlightToken>> {
  const lang = useMemo(() => detectShikiLanguage(filePath), [filePath]);
  const [hlState, setHlState] = useState<{
    lang: BundledLanguage;
    hl: Highlighter;
  } | null>(null);

  useEffect(() => {
    if (!lang) {
      setHlState(null);
      return;
    }
    let cancelled = false;
    void ensureLanguageLoaded(lang).then(async (ok) => {
      if (!ok || cancelled) {
        return;
      }
      try {
        const hl = await getHighlighterInstance();
        if (!cancelled) {
          setHlState({ lang, hl });
        }
      } catch {
        // Keep plain-text fallback silently.
      }
    });
    return () => {
      cancelled = true;
    };
  }, [lang]);

  return useMemo(() => {
    if (!lang || !hlState || hlState.lang !== lang) {
      return lines.map((content) => [{ content }]);
    }
    return tokenizeLinesSync(hlState.hl, lang, lines);
  }, [hlState, lang, lines]);
}
