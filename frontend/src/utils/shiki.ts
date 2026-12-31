import { useEffect, useMemo, useState } from "react";
import { createHighlighter, createJavaScriptRegexEngine, type BundledLanguage, type Highlighter } from "shiki";

export interface HighlightToken {
  content: string;
  color?: string;
}

export const SHIKI_THEME = "light-plus";

const EXTENSION_TO_LANG: Readonly<Record<string, BundledLanguage>> = {
  rs: "rust",
  c: "c",
  h: "cpp",
  cc: "cpp",
  cpp: "cpp",
  cxx: "cpp",
  hpp: "cpp",
  hh: "cpp",
  hxx: "cpp",
  inc: "cpp",
  ll: "llvm",
  s: "asm",
  asm: "asm",
  m: "objective-c",
  mm: "objective-cpp",
  cmake: "cmake",
  diff: "diff",
  patch: "diff",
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
const MAX_BLOCK_CACHE_ENTRIES = 500;
const blockTokenCache = new Map<string, ReadonlyArray<ReadonlyArray<HighlightToken>>>();

export function detectShikiLanguage(filePath: string): BundledLanguage | null {
  const base = filePath.split("/").pop() ?? filePath;
  if (base === "CMakeLists.txt") return "cmake";
  if (base === "Makefile" || base === "GNUmakefile") return "makefile";
  const dotIdx = base.lastIndexOf(".");
  if (dotIdx <= 0 || dotIdx === base.length - 1) {
    return null;
  }
  if (base.endsWith(".C")) return "cpp";
  const ext = base.slice(dotIdx + 1).toLowerCase();
  return EXTENSION_TO_LANG[ext] ?? null;
}

async function loadHighlighter(): Promise<Highlighter> {
  const options = { themes: [SHIKI_THEME], langs: [] };
  // The bundled Oniguruma loader needs Blob streams to inflate its WASM.
  if (typeof Blob !== "undefined" && typeof Blob.prototype.stream === "function") {
    try {
      return await createHighlighter(options);
    } catch {
      // Some embedded browsers restrict WASM. Keep the same theme and grammars.
    }
  }
  return createHighlighter({ ...options, engine: createJavaScriptRegexEngine() });
}

export function getHighlighterInstance(): Promise<Highlighter> {
  if (!highlighterPromise) {
    highlighterPromise = loadHighlighter().catch((error: unknown) => {
      highlighterPromise = null;
      throw error;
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
    .catch((error: unknown) => {
      // A failed lazy import must not disable highlighting for the whole session.
      loadedLangPromises.delete(lang);
      console.warn("Shiki grammar unavailable", lang, error);
      return false;
    });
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

export function tokenizeLinesCached(
  hl: Highlighter,
  lang: BundledLanguage,
  lines: ReadonlyArray<string>,
): ReadonlyArray<ReadonlyArray<HighlightToken>> {
  if (lines.length === 0) {
    return [];
  }
  const joined = lines.join("\n");
  const cacheKey = `${lang}\0${joined}`;
  const cached = blockTokenCache.get(cacheKey);
  if (cached) {
    return cached;
  }
  const tokens = tokenizeLinesSync(hl, lang, lines);
  if (blockTokenCache.size >= MAX_BLOCK_CACHE_ENTRIES) {
    const firstKey = blockTokenCache.keys().next().value;
    if (firstKey !== undefined) {
      blockTokenCache.delete(firstKey);
    }
  }
  blockTokenCache.set(cacheKey, tokens);
  return tokens;
}

export function clearShikiBlockCache(): void {
  blockTokenCache.clear();
}

export interface ShikiBatchHighlighter {
  highlighter: Highlighter | null;
  loadedLanguages: ReadonlySet<BundledLanguage>;
  tokenizeBlock: (
    filePath: string,
    lines: ReadonlyArray<string>,
  ) => ReadonlyArray<ReadonlyArray<HighlightToken>>;
}

/**
 * Loads all Shiki grammars needed for `filePaths` once and returns a cached
 * batch tokenizer so diff hunks tokenize in a single `codeToTokens` call per
 * hunk/block instead of once per line.
 */
export function useShikiBatchHighlighter(
  filePaths: ReadonlyArray<string>,
): ShikiBatchHighlighter {
  const uniqueLangs = useMemo(() => {
    const unique = new Map<string, BundledLanguage>();
    for (const filePath of filePaths) {
      const lang = detectShikiLanguage(filePath);
      if (lang) {
        unique.set(lang, lang);
      }
    }
    return Array.from(unique.entries())
      .sort(([a], [b]) => a.localeCompare(b))
      .map(([, lang]) => lang);
  }, [filePaths]);

  const langsKey = useMemo(() => uniqueLangs.join(","), [uniqueLangs]);

  const [state, setState] = useState<{
    hl: Highlighter | null;
    loaded: ReadonlySet<BundledLanguage>;
  }>({ hl: null, loaded: new Set() });

  useEffect(() => {
    if (uniqueLangs.length === 0) {
      return;
    }
    let cancelled = false;
    void Promise.all(
      uniqueLangs.map(async (lang) => ({
        lang,
        ok: await ensureLanguageLoaded(lang),
      })),
    ).then(async (results) => {
      if (cancelled) {
        return;
      }
      const ready = results
        .filter((r) => r.ok)
        .map((r) => r.lang);
      if (ready.length === 0) {
        return;
      }
      try {
        const hl = await getHighlighterInstance();
        if (!cancelled) {
          setState((prev) => {
            const nextLoaded = new Set(prev.loaded);
            let added = prev.hl !== hl;
            for (const lang of ready) {
              if (!nextLoaded.has(lang)) {
                nextLoaded.add(lang);
                added = true;
              }
            }
            return added ? { hl, loaded: nextLoaded } : prev;
          });
        }
      } catch {
        // Keep plain-text fallback silently.
      }
    });
    return () => {
      cancelled = true;
    };
  }, [langsKey, uniqueLangs]);

  const tokenizeBlock = useMemo(() => {
    return (
      filePath: string,
      lines: ReadonlyArray<string>,
    ): ReadonlyArray<ReadonlyArray<HighlightToken>> => {
      const lang = detectShikiLanguage(filePath);
      if (!lang || !state.hl || !state.loaded.has(lang)) {
        return lines.map((content) => [{ content }]);
      }
      return tokenizeLinesCached(state.hl, lang, lines);
    };
  }, [state.hl, state.loaded]);

  return {
    highlighter: state.hl,
    loadedLanguages: state.loaded,
    tokenizeBlock,
  };
}

/**
 * React hook returning per-line Shiki syntax tokens for a file, with an
 * immediate plain-text fallback while the grammar loads or for unknown types.
 */
export function useHighlightedLines(
  filePath: string,
  lines: ReadonlyArray<string>,
): ReadonlyArray<ReadonlyArray<HighlightToken>> {
  const filePaths = useMemo(() => [filePath], [filePath]);
  const batch = useShikiBatchHighlighter(filePaths);
  return useMemo(
    () => batch.tokenizeBlock(filePath, lines),
    [batch, filePath, lines],
  );
}
