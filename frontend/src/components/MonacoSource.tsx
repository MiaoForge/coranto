import { sourceSelections } from "../store/sourceBuffers";
import { useEffect, useLayoutEffect, useRef } from "react";
import * as monaco from "monaco-editor/editor/editor.api";
import "monaco-editor/editor/contrib/semanticTokens/browser/documentSemanticTokens.js";
import "monaco-editor/editor/contrib/gotoError/browser/gotoError.js";
import "monaco-editor/editor/contrib/hover/browser/hoverContribution.js";
import "monaco-editor/editor/contrib/suggest/browser/suggestController.js";
import "monaco-editor/editor/contrib/gotoSymbol/browser/goToCommands.js";
import "monaco-editor/editor/contrib/gotoSymbol/browser/link/goToDefinitionAtPosition.js";
import "monaco-editor/editor/standalone/browser/referenceSearch/standaloneReferenceSearch.js";
import { attachSymbols, supportsClangd } from "../utils/clangdSymbols";
import { apiClient } from "../api/client";
import {
  semanticRules,
  prepareAnalysis,
  applyTokens,
  applyDiagnostics,
  forgetAnalysis,
} from "../utils/clangd";
import EditorWorker from "monaco-editor/editor/editor.worker.js?worker";
import "monaco-editor/editor/browser/coreCommands.js";
import "monaco-editor/editor/contrib/find/browser/findController.js";
import "monaco-editor/editor/contrib/multicursor/browser/multicursor.js";
import "monaco-editor/editor/contrib/clipboard/browser/clipboard.js";
import "monaco-editor/editor/contrib/bracketMatching/browser/bracketMatching.js";
import "monaco-editor/editor/contrib/comment/browser/comment.js";
import "monaco-editor/editor/contrib/contextmenu/browser/contextmenu.js";
import "monaco-editor/editor/contrib/wordOperations/browser/wordOperations.js";
import "monaco-editor/editor/contrib/linesOperations/browser/linesOperations.js";
import "monaco-editor/languages/definitions/cpp/register.js";
import "monaco-editor/languages/definitions/rust/register.js";
import "monaco-editor/languages/definitions/typescript/register.js";
import "monaco-editor/languages/definitions/javascript/register.js";
import "monaco-editor/languages/definitions/python/register.js";
import "monaco-editor/languages/definitions/markdown/register.js";
import "monaco-editor/languages/definitions/shell/register.js";
import "monaco-editor/languages/definitions/go/register.js";
import "monaco-editor/languages/definitions/yaml/register.js";
import {
  useBuffers,
  updateBuffer,
  type SourceLocation,
} from "../store/sourceBuffers";
import { tr } from "../i18n";
import {
  detectShikiLanguage,
  ensureLanguageLoaded,
  getHighlighterInstance,
  SHIKI_THEME,
} from "../utils/shiki";
import { sourceHighlight } from "../utils/sourceHighlight";

globalThis.MonacoEnvironment = { getWorker: () => new EditorWorker() };

const registered = new Set<string>();
let themeReady = false;

function sourceLanguage(path: string) {
  const lang = detectShikiLanguage(path);
  if (!lang) return undefined;
  const id = lang === "bash" ? "shell" : lang;
  if (registered.has(id)) return id;
  if (!monaco.languages.getLanguages().some((l) => l.id === id))
    monaco.languages.register({ id });
  // Replace the lazy Monarch factory before model creation. Otherwise its
  // pending import can overwrite TextMate when Diff already warmed the grammar.
  monaco.languages.registerTokensProviderFactory(id, {
    async create() {
      if (!(await ensureLanguageLoaded(lang))) return null;
      const hl = await getHighlighterInstance();
      const { rules, provider } = sourceHighlight(hl, lang);
      if (!themeReady) {
        monaco.editor.defineTheme(SHIKI_THEME, {
          base: "vs",
          inherit: true,
          colors: { "editor.foreground": hl.getTheme(SHIKI_THEME).fg },
          rules: [...rules, ...semanticRules],
        });
        monaco.editor.setTheme(SHIKI_THEME);
        themeReady = true;
      }
      return provider;
    },
  });
  registered.add(id);
  return id;
}

type Entry = {
  model: monaco.editor.ITextModel;
  view: monaco.editor.ICodeEditorViewState | null;
};
// Models live only as long as their tabs, retaining undo stacks across Diff toggles.
const models = new Map<string, Entry>();
let nextModel = 0;
useBuffers.subscribe(({ tabs }) => {
  for (const [id, entry] of models) {
    if (!tabs[id]) {
      forgetAnalysis(entry.model);
      entry.model.dispose();
      models.delete(id);
    }
  }
});
export default function MonacoSource({
  open,
  repo,
  onAnalysis,
  cycle,
  id,
  location,
  onSave,
  onPosition,
}: {
  open: (location: SourceLocation) => void;
  repo: string;
  onAnalysis: (status: string) => void;
  cycle: number;
  id: string;
  location: SourceLocation;
  onSave: () => void;
  onPosition: (line: number, column: number) => void;
}) {
  const element = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const navigate = useRef(open);
  const save = useRef(onSave);
  const position = useRef(onPosition);
  useLayoutEffect(() => {
    navigate.current = open;
    save.current = onSave;
    position.current = onPosition;
  });
  const draft = useBuffers((s) => s.tabs[id]?.draft);
  const available = draft !== undefined;
  useLayoutEffect(() => {
    const container = element.current;
    if (!container) return;
    const style = getComputedStyle(container);
    const ed = monaco.editor.create(container, {
      model: null,
      theme: themeReady ? SHIKI_THEME : "vs",
      "semanticHighlighting.enabled": true,
      automaticLayout: true,
      hover: { enabled: "on", delay: 250 },
      minimap: { enabled: false },
      fontSize: parseFloat(style.fontSize),
      fontFamily: style.fontFamily,
      scrollBeyondLastLine: false,
      renderWhitespace: "selection",
      padding: { top: 12 },
      ariaLabel: tr("源码编辑器"),
      fixedOverflowWidgets: true,
    });
    editor.current = ed;
    ed.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () =>
      save.current(),
    );
    ed.onDidChangeCursorPosition((e) =>
      position.current(e.position.lineNumber, e.position.column),
    );
    return () => {
      const attached = ed.getModel();
      if (attached) {
        for (const item of models.values()) {
          if (item.model === attached) item.view = ed.saveViewState();
        }
      }
      ed.dispose();
      editor.current = null;
    };
  }, []);
  useLayoutEffect(() => {
    const ed = editor.current;
    const buffer = useBuffers.getState().tabs[id];
    if (!ed) return;
    if (!available || !buffer) {
      ed.setModel(null);
      return;
    }
    let entry = models.get(id);
    if (!entry) {
      const uri = monaco.Uri.from({
        scheme: "coranto",
        path: "/" + buffer.path,
        query: String(++nextModel),
      });
      const model = monaco.editor.createModel(
        buffer.draft,
        sourceLanguage(buffer.path),
        uri,
      );
      entry = { model, view: null };
      models.set(id, entry);
    }
    if (supportsClangd(buffer.path)) prepareAnalysis(entry.model);
    ed.setModel(entry.model);
    sourceSelections.set(id, () => {
      const range = ed.getSelection();
      if (!range || range.isEmpty()) return;
      return ed.getModel()?.getValueInRange(range);
    });
    const detach = supportsClangd(buffer.path)
      ? attachSymbols(entry.model, repo, buffer.root, buffer.path, (where) =>
          navigate.current(where),
        )
      : undefined;
    const changed = ed.onDidChangeModelContent(() => {
      if (entry) forgetAnalysis(entry.model);
      const value = ed
        .getModel()
        ?.getValue(monaco.editor.EndOfLinePreference.TextDefined, true);
      if (value !== undefined)
        updateBuffer(id, (b) => b && { ...b, draft: value });
    });
    if (entry.view) ed.restoreViewState(entry.view);
    ed.focus();
    return () => {
      if (entry && !entry.model.isDisposed() && ed.getModel() === entry.model)
        entry.view = ed.saveViewState();
      sourceSelections.delete(id);
      changed.dispose();
      detach?.();
    };
  }, [id, repo, available]);
  useLayoutEffect(() => {
    const ed = editor.current;
    const model = ed?.getModel();
    if (
      !ed ||
      !model ||
      draft === undefined ||
      model.getValue(monaco.editor.EndOfLinePreference.TextDefined, true) ===
        draft
    )
      return;
    ed.pushUndoStop();
    ed.executeEdits("coranto", [
      { range: model.getFullModelRange(), text: draft.replace(/^\uFEFF/, "") },
    ]);
    ed.pushUndoStop();
  }, [draft, id]);
  useLayoutEffect(() => {
    const ed = editor.current;
    if (!ed || !available) return;
    if (location.line) {
      ed.setPosition({
        lineNumber: location.line,
        column: location.column ?? 1,
      });
      ed.revealLineInCenter(location.line);
    }
    const pos = ed.getPosition();
    if (pos) position.current(pos.lineNumber, pos.column);
    ed.focus();
  }, [location, id, available]);
  const last = useRef<{ id: string; cycle: number; version: number } | null>(
    null,
  );
  useEffect(() => {
    const model = editor.current?.getModel();
    const buffer = useBuffers.getState().tabs[id];
    if (!model || !buffer || !supportsClangd(buffer.path)) {
      last.current = null;
      onAnalysis("");
      return;
    }
    const version = model.getVersionId();
    const abort = new AbortController();
    const editing =
      last.current?.id === id &&
      last.current.cycle === cycle &&
      last.current.version !== version;
    last.current = { id, cycle, version };
    const current = () =>
      !abort.signal.aborted &&
      editor.current?.getModel() === model &&
      !model.isDisposed() &&
      model.getVersionId() === version;
    onAnalysis("clangd …");
    async function analyze() {
      if (!buffer || !model || !current()) return;
      try {
        const { analysis } = await apiClient.source(
          repo,
          {
            checkout: buffer.root,
            path: buffer.path,
            operation: { action: "analyze", content: model.getValue() },
          },
          abort.signal,
          ({ analysis: part }) => {
            if (!current() || !part) return;
            if (part.legend.length) applyTokens(model, part);
            else applyDiagnostics(model, part);
          },
        );
        if (!current()) return;
        if (!analysis) throw new Error("clangd unavailable");
        applyTokens(model, analysis);
        applyDiagnostics(model, analysis);
        const source =
          analysis.database === "shared"
            ? tr("共享编译数据库")
            : analysis.database === "local"
              ? "compile_commands.json"
              : tr("默认编译参数");
        onAnalysis(
          [
            "clangd",
            source,
            analysis.diagnostics.length
              ? tr("诊断") + " " + analysis.diagnostics.length + " (F8)"
              : "",
          ]
            .filter(Boolean)
            .join(" · "),
        );
      } catch {
        if (current()) {
          forgetAnalysis(model);
          onAnalysis("clangd · " + tr("仅语法高亮"));
        }
      }
    }
    const timer = window.setTimeout(analyze, editing ? 300 : 0);
    return () => {
      window.clearTimeout(timer);
      abort.abort();
    };
  }, [repo, id, draft, onAnalysis, cycle]);
  return (
    <div ref={element} className="absolute inset-0 text-code font-mono-code" />
  );
}
