import * as monaco from "monaco-editor/editor/editor.api";
import { apiClient } from "../api/client";
import type { SymbolKind } from "../generated";
import {
  bufferKey,
  useBuffers,
  type SourceLocation,
} from "../store/sourceBuffers";

export const supportsClangd = (path: string) =>
  /\.(?:c|cc|cpp|cxx|h|hh|hpp|hxx|inc|m|mm)$/i.test(path);

// LSP completion kinds start at 1 and do not share Monaco's ordering.
const K = monaco.languages.CompletionItemKind;
const kinds = [
  K.Text,
  K.Text,
  K.Method,
  K.Function,
  K.Constructor,
  K.Field,
  K.Variable,
  K.Class,
  K.Interface,
  K.Module,
  K.Property,
  K.Unit,
  K.Value,
  K.Enum,
  K.Keyword,
  K.Snippet,
  K.Color,
  K.File,
  K.Reference,
  K.Folder,
  K.EnumMember,
  K.Constant,
  K.Struct,
  K.Event,
  K.Operator,
  K.TypeParameter,
];

export function attachSymbols(
  model: monaco.editor.ITextModel,
  repo: string,
  root: string,
  path: string,
  open: (where: SourceLocation) => void,
) {
  const lang = model.getLanguageId();
  const pending = new Set<AbortController>();
  const previews = new Map<string, monaco.editor.ITextModel>();
  const targets = new Map<string, string>();
  let closed = false;

  async function query(
    kind: SymbolKind,
    position: monaco.Position,
    token: monaco.CancellationToken,
    include = false,
  ) {
    if (closed || token.isCancellationRequested) return;
    const version = model.getVersionId();
    const abort = new AbortController();
    pending.add(abort);
    const cancel = token.onCancellationRequested(() => abort.abort());
    try {
      const res = await apiClient.source(
        repo,
        {
          checkout: root,
          path,
          operation: {
            action: "analyze",
            content: model.getValue(),
            query: {
              kind,
              line: position.lineNumber - 1,
              column: position.column - 1,
              include_declaration: include,
            },
          },
        },
        abort.signal,
      );
      if (
        !abort.signal.aborted &&
        !model.isDisposed() &&
        model.getVersionId() === version
      )
        return res.symbols;
    } catch (error) {
      if (!abort.signal.aborted) console.warn("clangd", kind, error);
    } finally {
      cancel.dispose();
      pending.delete(abort);
    }
  }

  async function locations(
    kind: "references" | "definition",
    position: monaco.Position,
    token: monaco.CancellationToken,
    include = false,
  ) {
    const version = model.getVersionId();
    const symbols = await query(kind, position, token, include);
    if (!symbols) return [];
    const result = symbols.locations.map((loc) => {
      const uri = model.uri.with({ path: "/" + loc.path });
      if (loc.path !== path) targets.set(uri.toString(), loc.path);
      return {
        uri,
        range: new monaco.Range(
          loc.line + 1,
          loc.column + 1,
          loc.end_line + 1,
          loc.end_column + 1,
        ),
      };
    });
    // Standalone Monaco can only preview models that already exist. Fetch
    // a bounded number via the same checked reader as the Files view.
    const files = new Map(result.map((r) => [r.uri.toString(), r.uri]));
    await Promise.all(
      [...files].slice(0, 6).map(async ([key, uri]) => {
        const file = targets.get(key);
        if (!file || previews.size >= 6 || monaco.editor.getModel(uri)) return;
        try {
          const tab = useBuffers.getState().tabs[bufferKey(root, file)];
          const content =
            tab?.draft ??
            (
              await apiClient.source(repo, {
                checkout: root,
                path: file,
                operation: { action: "read", known_version: null },
              })
            ).content;
          if (
            content !== null &&
            !closed &&
            !token.isCancellationRequested &&
            previews.size < 6 &&
            !monaco.editor.getModel(uri)
          )
            previews.set(
              key,
              monaco.editor.createModel(content, undefined, uri),
            );
        } catch {
          // Preview is optional. Opening a file reports errors in SourcePane.
        }
      }),
    );
    return closed ||
      token.isCancellationRequested ||
      model.getVersionId() !== version
      ? []
      : result;
  }
  const subscriptions = [
    monaco.languages.registerHoverProvider(lang, {
      async provideHover(target, position, token) {
        if (target !== model) return;
        const word = model.getWordAtPosition(position);
        if (!word) return;
        const result = await query("hover", position, token);
        if (!result?.hover || token.isCancellationRequested) return;
        // Documentation originates in repository comments. Keep code fences
        // and emphasis but never turn them into remote images or commands.
        const value = result.hover
          .split(/(```[\s\S]*?```)/)
          .map((part, i) => (i % 2 ? part : part.replace(/\[/g, "&#91;")))
          .join("");
        return {
          range: new monaco.Range(
            position.lineNumber,
            word.startColumn,
            position.lineNumber,
            word.endColumn,
          ),
          contents: [{ value, isTrusted: false, supportHtml: false }],
        };
      },
    }),
    monaco.languages.registerCompletionItemProvider(lang, {
      triggerCharacters: [".", ">", ":", "/", "<", '"'],
      async provideCompletionItems(target, position, _ctx, token) {
        if (target !== model) return;
        const symbols = await query("completion", position, token);
        if (!symbols) return;
        const word = model.getWordUntilPosition(position);
        const suggestions: monaco.languages.CompletionItem[] = [];
        for (const item of symbols.completions) {
          const start = item.start === null ? word.startColumn : item.start + 1;
          const end = item.end === null ? position.column : item.end + 1;
          if (
            start > position.column ||
            end < position.column ||
            end > model.getLineMaxColumn(position.lineNumber)
          )
            continue;
          suggestions.push({
            label: item.label,
            insertText: item.insert,
            insertTextRules: item.snippet
              ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet
              : undefined,
            detail: item.detail,
            sortText: item.rank,
            filterText: item.insert,
            kind: kinds[item.kind] ?? K.Text,
            range: new monaco.Range(
              position.lineNumber,
              start,
              position.lineNumber,
              end,
            ),
          });
        }
        return { suggestions, incomplete: symbols.incomplete };
      },
    }),
    monaco.languages.registerDefinitionProvider(lang, {
      provideDefinition: (target, p, token) =>
        target === model ? locations("definition", p, token) : null,
    }),
    monaco.languages.registerReferenceProvider(lang, {
      provideReferences: (target, p, ctx, token) =>
        target === model
          ? locations("references", p, token, ctx.includeDeclaration)
          : null,
    }),
    monaco.editor.registerEditorOpener({
      openCodeEditor(_editor, uri, selection) {
        const file = targets.get(uri.toString());
        if (!file || closed) return false;
        const pos =
          selection && "startLineNumber" in selection
            ? { line: selection.startLineNumber, column: selection.startColumn }
            : { line: selection?.lineNumber, column: selection?.column };
        open({ path: file, ...pos });
        return true;
      },
    }),
  ];
  return () => {
    closed = true;
    for (const req of pending) req.abort();
    for (const sub of subscriptions) sub.dispose();
    for (const preview of previews.values()) preview.dispose();
  };
}
