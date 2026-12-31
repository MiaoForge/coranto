import * as monaco from "monaco-editor/editor/editor.api";
import type { SourceAnalysis } from "../generated";

// Match VS Code Light+ while distinguishing enum constants from variables.
export const semanticRules = Object.entries({
  class: "267F99",
  struct: "267F99",
  type: "267F99",
  interface: "267F99",
  enum: "267F99",
  typeParameter: "267F99",
  namespace: "267F99",
  concept: "267F99",
  function: "795E26",
  method: "795E26",
  macro: "0000FF",
  enumMember: "0070C1",
  variable: "001080",
  property: "001080",
  parameter: "001080",
  comment: "008000",
  modifier: "0000FF",
}).map(([token, foreground]) => ({ token: "clangd_" + token, foreground }));

// Monaco debounces provider registration. Keep one provider per language,
// signal new results immediately and leave attached models colored across tabs.
type Model = monaco.editor.ITextModel;
const signals = new Map<string, monaco.Emitter<void>>();
const entries = new Map<Model, { version: number; data: Uint32Array }>();
const legend = [...semanticRules.map((r) => r.token), "unclassified"];
const maxBytes = 8 * 1024 * 1024;

export function prepareAnalysis(model: Model) {
  const lang = model.getLanguageId();
  if (!signals.has(lang)) {
    const signal = new monaco.Emitter<void>();
    signals.set(lang, signal);
    monaco.languages.registerDocumentSemanticTokensProvider(lang, {
      onDidChange: signal.event,
      getLegend: () => ({ tokenTypes: legend, tokenModifiers: [] }),
      provideDocumentSemanticTokens(target) {
        const entry = entries.get(target);
        return entry && target.getVersionId() === entry.version
          ? { data: entry.data }
          : null;
      },
      releaseDocumentSemanticTokens() {},
    });
  }
  const entry = entries.get(model);
  if (entry) {
    entries.delete(model);
    entries.set(model, entry);
  }
}

export function forgetAnalysis(model: Model) {
  const removed = entries.delete(model);
  if (!model.isDisposed()) {
    monaco.editor.setModelMarkers(model, "clangd", []);
    if (removed) signals.get(model.getLanguageId())?.fire();
  }
}

export function applyTokens(model: Model, analysis: SourceAnalysis) {
  const data = Uint32Array.from(analysis.tokens);
  const ids = analysis.legend.map((t) => legend.indexOf("clangd_" + t));
  for (let i = 3; i < data.length; i += 5) {
    const index = ids[data[i] ?? -1] ?? -1;
    data[i] = index < 0 ? legend.length - 1 : index;
    data[i + 1] = 0;
  }
  entries.delete(model);
  let bytes = data.byteLength;
  for (const item of entries.values()) bytes += item.data.byteLength;
  for (const [old, item] of entries) {
    if (entries.size < 7 && bytes <= maxBytes) break;
    bytes -= item.data.byteLength;
    forgetAnalysis(old);
  }
  entries.set(model, { version: model.getVersionId(), data });
  signals.get(model.getLanguageId())?.fire();
}

export function applyDiagnostics(model: Model, analysis: SourceAnalysis) {
  const severity = monaco.MarkerSeverity;
  monaco.editor.setModelMarkers(
    model,
    "clangd",
    analysis.diagnostics.map((d) => ({
      startLineNumber: d.line + 1,
      startColumn: d.column + 1,
      endLineNumber: d.end_line + 1,
      endColumn: d.end_column + 1,
      message: d.message,
      source: "clangd",
      severity:
        d.severity === 1
          ? severity.Error
          : d.severity === 2
            ? severity.Warning
            : d.severity === 4
              ? severity.Hint
              : severity.Info,
    })),
  );
}
