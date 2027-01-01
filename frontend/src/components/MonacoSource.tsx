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
import type { DiffFileDto } from "../generated";
import {
  computeEditorGutterChanges,
  type GutterLineChange,
} from "../utils/workbenchGit";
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
  gitUnstaged,
  gitStaged,
}: {
  open: (location: SourceLocation) => void;
  repo: string;
  onAnalysis: (status: string) => void;
  cycle: number;
  id: string;
  location: SourceLocation;
  onSave: () => void;
  onPosition: (line: number, column: number) => void;
  gitUnstaged?: DiffFileDto;
  gitStaged?: DiffFileDto;
}) {
  const element = useRef<HTMLDivElement>(null);
  const editor = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const gitDecorations = useRef<monaco.editor.IEditorDecorationsCollection | null>(null);
  const gitChangesRef = useRef<GutterLineChange[]>([]);
  const peekZoneRef = useRef<{
    zoneId: string;
    changeIndex: number;
    modelVersion: number;
  } | null>(null);
  const showPeekRef = useRef<(index: number | null) => void>(() => {});
  const navigate = useRef(open);
  const save = useRef(onSave);
  const position = useRef(onPosition);
  useLayoutEffect(() => {
    navigate.current = open;
    save.current = onSave;
    position.current = onPosition;
  });
  const saved = useBuffers((s) => s.tabs[id]?.content);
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
    gitDecorations.current = ed.createDecorationsCollection();

    const closePeek = () => {
      const active = peekZoneRef.current;
      if (!active) return;
      ed.changeViewZones((accessor) => {
        accessor.removeZone(active.zoneId);
      });
      peekZoneRef.current = null;
    };

    const revertChange = (changeIndex: number, expectedVersion: number) => {
      const model = ed.getModel();
      if (!model || model.isDisposed()) return;
      if (model.getVersionId() !== expectedVersion) {
        closePeek();
        return;
      }
      const change = gitChangesRef.current[changeIndex];
      if (!change) {
        closePeek();
        return;
      }
      const lineCount = model.getLineCount();
      let range: monaco.IRange;
      let text: string;
      if (change.kind === "added") {
        const start = Math.min(Math.max(1, change.startLine), lineCount);
        const end = Math.min(Math.max(start, change.endLine), lineCount);
        if (end < lineCount) {
          range = new monaco.Range(start, 1, end + 1, 1);
        } else if (start > 1) {
          range = new monaco.Range(
            start - 1,
            model.getLineMaxColumn(start - 1),
            end,
            model.getLineMaxColumn(end),
          );
        } else {
          range = model.getFullModelRange();
        }
        text = "";
      } else if (change.kind === "modified") {
        const start = Math.min(Math.max(1, change.startLine), lineCount);
        const end = Math.min(Math.max(start, change.endLine), lineCount);
        range = new monaco.Range(start, 1, end, model.getLineMaxColumn(end));
        text = change.removedLines.join("\n");
      } else {
        if (change.deletedAtTop) {
          range = new monaco.Range(1, 1, 1, 1);
          text = `${change.removedLines.join("\n")}\n`;
        } else {
          const anchor = Math.min(Math.max(1, change.startLine), lineCount);
          const col = model.getLineMaxColumn(anchor);
          range = new monaco.Range(anchor, col, anchor, col);
          text = `\n${change.removedLines.join("\n")}`;
        }
      }
      ed.pushUndoStop();
      ed.executeEdits("coranto-git-revert", [{ range, text }]);
      ed.pushUndoStop();
      closePeek();
    };

    const showPeek = (index: number | null) => {
      closePeek();
      if (index === null) return;
      const changes = gitChangesRef.current;
      if (changes.length === 0) return;
      const safeIndex = ((index % changes.length) + changes.length) % changes.length;
      const change = changes[safeIndex]!;
      const model = ed.getModel();
      if (!model || model.isDisposed()) return;

      const domNode = document.createElement("div");
      domNode.className = "coranto-git-peek";
      domNode.dataset.kind = change.kind;
      // Prevent Monaco from swallowing clicks inside the view zone.
      domNode.addEventListener("mousedown", (ev) => ev.stopPropagation());

      const makeIconSvg = (pathD: string) => {
        const svg = document.createElementNS("http://www.w3.org/2000/svg", "svg");
        svg.setAttribute("width", "13");
        svg.setAttribute("height", "13");
        svg.setAttribute("viewBox", "0 0 24 24");
        svg.setAttribute("fill", "none");
        svg.setAttribute("stroke", "currentColor");
        svg.setAttribute("stroke-width", "2");
        svg.setAttribute("stroke-linecap", "round");
        svg.setAttribute("stroke-linejoin", "round");
        const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
        p.setAttribute("d", pathD);
        svg.appendChild(p);
        return svg;
      };

      const header = document.createElement("div");
      header.className = "coranto-git-peek-header";

      const kindLabel =
        change.kind === "added"
          ? tr("新增")
          : change.kind === "modified"
            ? tr("修改")
            : tr("删除");
      const pill = document.createElement("span");
      pill.className = "coranto-git-peek-pill";
      pill.textContent = kindLabel;
      header.appendChild(pill);

      const counter = document.createElement("span");
      counter.className = "coranto-git-peek-counter";
      counter.textContent = `${safeIndex + 1} / ${changes.length}`;
      header.appendChild(counter);

      const stats = document.createElement("span");
      stats.className = "coranto-git-peek-stats";
      if (change.addedLines.length > 0) {
        const addChip = document.createElement("span");
        addChip.className = "coranto-git-peek-stat-add";
        addChip.textContent = `+${change.addedLines.length}`;
        stats.appendChild(addChip);
      }
      if (change.removedLines.length > 0) {
        const delChip = document.createElement("span");
        delChip.className = "coranto-git-peek-stat-del";
        delChip.textContent = `-${change.removedLines.length}`;
        stats.appendChild(delChip);
      }
      header.appendChild(stats);

      const actions = document.createElement("div");
      actions.className = "coranto-git-peek-actions";

      if (changes.length > 1) {
        const prevBtn = document.createElement("button");
        prevBtn.type = "button";
        prevBtn.className = "coranto-git-peek-btn";
        prevBtn.title = tr("上一处改动");
        prevBtn.setAttribute("aria-label", tr("上一处改动"));
        prevBtn.appendChild(makeIconSvg("m18 15-6-6-6 6"));
        prevBtn.onclick = () => showPeek(safeIndex - 1);
        actions.appendChild(prevBtn);

        const nextBtn = document.createElement("button");
        nextBtn.type = "button";
        nextBtn.className = "coranto-git-peek-btn";
        nextBtn.title = tr("下一处改动");
        nextBtn.setAttribute("aria-label", tr("下一处改动"));
        nextBtn.appendChild(makeIconSvg("m6 9 6 6 6-6"));
        nextBtn.onclick = () => showPeek(safeIndex + 1);
        actions.appendChild(nextBtn);

        const divider = document.createElement("span");
        divider.className = "coranto-git-peek-divider";
        actions.appendChild(divider);
      }

      const modelVersion = model.getVersionId();
      const revertBtn = document.createElement("button");
      revertBtn.type = "button";
      revertBtn.className = "coranto-git-peek-btn coranto-git-peek-btn-revert";
      revertBtn.appendChild(makeIconSvg("M9 14 4 9l5-5M4 9h10.5a5.5 5.5 0 0 1 0 11H11"));
      const revertLabel = document.createElement("span");
      revertLabel.textContent = tr("撤销改动");
      revertBtn.appendChild(revertLabel);
      revertBtn.onclick = () => revertChange(safeIndex, modelVersion);
      actions.appendChild(revertBtn);

      const closeBtn = document.createElement("button");
      closeBtn.type = "button";
      closeBtn.className = "coranto-git-peek-btn";
      closeBtn.title = tr("关闭");
      closeBtn.setAttribute("aria-label", tr("关闭"));
      closeBtn.appendChild(makeIconSvg("M18 6 6 18M6 6l12 12"));
      closeBtn.onclick = () => closePeek();
      actions.appendChild(closeBtn);

      header.appendChild(actions);
      domNode.appendChild(header);

      const body = document.createElement("div");
      body.className = "coranto-git-peek-body";
      const appendDiffRow = (
        signChar: "-" | "+",
        cls: string,
        content: string,
      ) => {
        const row = document.createElement("div");
        row.className = `coranto-git-peek-line ${cls}`;
        const sign = document.createElement("span");
        sign.className = "coranto-git-peek-sign";
        sign.textContent = signChar;
        const code = document.createElement("span");
        code.className = "coranto-git-peek-code";
        code.textContent = content.length > 0 ? content : " ";
        row.appendChild(sign);
        row.appendChild(code);
        body.appendChild(row);
      };
      for (const line of change.removedLines) {
        appendDiffRow("-", "coranto-git-peek-line-del", line);
      }
      for (const line of change.addedLines) {
        appendDiffRow("+", "coranto-git-peek-line-add", line);
      }
      domNode.appendChild(body);

      const totalDiffLines = Math.max(
        1,
        change.removedLines.length + change.addedLines.length,
      );
      const heightInPx = Math.min(264, 42 + totalDiffLines * 21 + 14);
      const afterLineNumber = Math.min(
        Math.max(1, change.endLine),
        model.getLineCount(),
      );

      ed.changeViewZones((accessor) => {
        const zoneId = accessor.addZone({
          afterLineNumber,
          heightInPx,
          domNode,
        });
        peekZoneRef.current = { zoneId, changeIndex: safeIndex, modelVersion };
      });
      ed.revealLineInCenterIfOutsideViewport(afterLineNumber);
    };

    showPeekRef.current = showPeek;

    const mouseSub = ed.onMouseDown((e) => {
      const targetType = e.target.type;
      if (
        targetType !== monaco.editor.MouseTargetType.GUTTER_LINE_DECORATIONS &&
        targetType !== monaco.editor.MouseTargetType.GUTTER_GLYPH_MARGIN
      ) {
        return;
      }
      const lineNumber = e.target.position?.lineNumber;
      if (!lineNumber) return;
      const idx = gitChangesRef.current.findIndex(
        (c) => lineNumber >= c.startLine && lineNumber <= c.endLine,
      );
      if (idx < 0) return;
      if (peekZoneRef.current?.changeIndex === idx) {
        showPeek(null);
      } else {
        showPeek(idx);
      }
    });

    const keySub = ed.onKeyDown((e) => {
      if (e.keyCode === monaco.KeyCode.Escape && peekZoneRef.current) {
        closePeek();
      }
    });

    ed.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () =>
      save.current(),
    );
    ed.onDidChangeCursorPosition((e) =>
      position.current(e.position.lineNumber, e.position.column),
    );
    return () => {
      mouseSub.dispose();
      keySub.dispose();
      closePeek();
      showPeekRef.current = () => {};
      gitDecorations.current?.clear();
      gitDecorations.current = null;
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
      showPeekRef.current(null);
      ed.setModel(null);
      return;
    }
    showPeekRef.current(null);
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
      showPeekRef.current(null);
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
  useEffect(() => {
    const collection = gitDecorations.current;
    const model = editor.current?.getModel();
    if (!collection || !model || saved === undefined || draft === undefined) {
      collection?.clear();
      return;
    }
    const apply = () => {
      if (model.isDisposed()) return;
      const lineCount = model.getLineCount();
      const changes = computeEditorGutterChanges({
        saved,
        draft,
        unstaged: gitUnstaged,
        staged: gitStaged,
      });
      gitChangesRef.current = changes;
      if (
        peekZoneRef.current &&
        (peekZoneRef.current.changeIndex >= changes.length ||
          peekZoneRef.current.modelVersion !== model.getVersionId())
      ) {
        showPeekRef.current(null);
      }
      const decorations: monaco.editor.IModelDeltaDecoration[] = changes.map(
        (change) => {
          const startLine = Math.min(Math.max(1, change.startLine), lineCount);
          const endLine = Math.min(Math.max(startLine, change.endLine), lineCount);
          const className =
            change.kind === "added"
              ? "coranto-git-gutter-added"
              : change.kind === "modified"
                ? "coranto-git-gutter-modified"
                : "coranto-git-gutter-deleted";
          const color =
            change.kind === "added"
              ? "#1a7f37"
              : change.kind === "modified"
                ? "#0969da"
                : "#cf222e";
          return {
            range: new monaco.Range(startLine, 1, endLine, 1),
            options: {
              isWholeLine: true,
              linesDecorationsClassName: className,
              overviewRuler: {
                color,
                position: monaco.editor.OverviewRulerLane.Left,
              },
            },
          };
        },
      );
      collection.set(decorations);
    };
    if (draft === saved) {
      apply();
      return;
    }
    const timer = window.setTimeout(apply, 120);
    return () => window.clearTimeout(timer);
  }, [id, available, saved, draft, gitUnstaged, gitStaged]);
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
