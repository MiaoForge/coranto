import { type ReactNode, useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  AlertCircle,
  Languages,
  LoaderCircle,
  RefreshCw,
  Settings,
  X,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import type {
  TranslateMode,
  TranslateTextResponse,
  TranslationSettingsDto,
} from "../generated";
import { currentLocale, tr } from "../i18n";
import { useUiStore } from "../store/uiStore";
import {
  type ImmersiveBlock,
  packImmersiveSegments,
  parseImmersiveBlocks,
  unpackImmersiveSegments,
} from "../utils/immersiveBlocks";
import { ReviewText } from "./ReviewText";

const readingCache = new Map<string, TranslateTextResponse>();
const MAX_CACHE_ENTRIES = 200;

function cacheKey(targetLanguage: string, sourceText: string): string {
  return `${targetLanguage}\0${sourceText}`;
}

function storeInCache(key: string, value: TranslateTextResponse): void {
  if (readingCache.size >= MAX_CACHE_ENTRIES) {
    const firstKey = readingCache.keys().next().value;
    if (firstKey !== undefined) {
      readingCache.delete(firstKey);
    }
  }
  readingCache.set(key, value);
}

export function clearInlineTranslationCache(): void {
  readingCache.clear();
}

export interface InlineTranslationState {
  open: boolean;
  pending: boolean;
  result: TranslateTextResponse | null;
  error: string | null;
  blocks: ImmersiveBlock[];
  segments: Map<number, string>;
  toggle: () => void;
  retranslate: () => void;
  close: () => void;
}

export function useInlineTranslation(
  sourceText: string,
  markdown = true,
): InlineTranslationState {
  const queryClient = useQueryClient();
  const [open, setOpen] = useState(false);
  const [pending, setPending] = useState(false);
  const [result, setResult] = useState<TranslateTextResponse | null>(null);
  const [error, setError] = useState<string | null>(null);

  const blocks = useMemo(
    () => parseImmersiveBlocks(sourceText, markdown),
    [sourceText, markdown],
  );
  const packedSource = useMemo(() => packImmersiveSegments(blocks), [blocks]);
  const segments = useMemo(
    () =>
      result ? unpackImmersiveSegments(result.translated_text, blocks) : new Map<number, string>(),
    [result, blocks],
  );

  function resolveTargetLanguage(): string {
    const saved = queryClient.getQueryData<TranslationSettingsDto>(
      queryKeys.translationSettings,
    );
    const configured = saved?.reading_target_language?.trim();
    return configured || currentLocale();
  }

  async function runTranslate(force: boolean): Promise<void> {
    const trimmed = packedSource.trim() || sourceText.trim();
    if (!trimmed) return;
    const targetLanguage = resolveTargetLanguage();
    const key = cacheKey(targetLanguage, trimmed);
    if (!force) {
      const cached = readingCache.get(key);
      if (cached) {
        setResult(cached);
        setError(null);
        setOpen(true);
        return;
      }
    }
    setOpen(true);
    setPending(true);
    setError(null);
    try {
      const resp = await apiClient.translateText({
        mode: "reading",
        source_text: trimmed,
        target_language: targetLanguage,
      });
      storeInCache(key, resp);
      setResult(resp);
    } catch (err) {
      setError(err instanceof Error ? err.message : tr("翻译失败"));
    } finally {
      setPending(false);
    }
  }

  return {
    open,
    pending,
    result,
    error,
    blocks,
    segments,
    toggle: () => {
      if (open && !pending) {
        setOpen(false);
        return;
      }
      if (!pending) {
        void runTranslate(false);
      }
    },
    retranslate: () => {
      if (!pending) {
        void runTranslate(true);
      }
    },
    close: () => {
      setOpen(false);
      setError(null);
    },
  };
}

export function TranslateActionButton({
  state,
  disabled = false,
  className = "",
}: {
  state: InlineTranslationState;
  disabled?: boolean;
  className?: string;
}) {
  return (
    <span className={`inline-flex items-center gap-0.5 ${className}`}>
      <button
        type="button"
        disabled={disabled || state.pending}
        aria-pressed={state.open}
        title={
          state.open
            ? state.result
              ? `${tr("隐藏译文")} · ${state.result.provider_label}`
              : tr("隐藏译文")
            : tr("翻译正文")
        }
        onClick={state.toggle}
        className={`inline-flex items-center gap-1 px-2 py-0.5 rounded-[6px] text-[11.5px] font-medium transition-colors cursor-pointer disabled:opacity-50 ${
          state.open
            ? "bg-[#0071E3]/10 text-[#0058B3]"
            : "text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05]"
        }`}
      >
        {state.pending ? (
          <LoaderCircle className="w-3 h-3 animate-spin" />
        ) : (
          <Languages className="w-3 h-3" />
        )}
        <span>
          {state.pending
            ? tr("翻译中…")
            : state.open
              ? tr("隐藏译文")
              : tr("翻译")}
        </span>
      </button>
      {state.open && state.result && !state.pending && (
        <button
          type="button"
          aria-label={tr("重新翻译")}
          title={tr("重新翻译")}
          onClick={state.retranslate}
          className="p-1 rounded-[6px] text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.05] transition-colors cursor-pointer"
        >
          <RefreshCw className="w-3 h-3" />
        </button>
      )}
    </span>
  );
}

export function ImmersiveTranslatedBody({
  state,
  markdown = true,
  children,
}: {
  state: InlineTranslationState;
  markdown?: boolean;
  children: ReactNode;
}) {
  const openTranslationSettings = () => {
    const store = useUiStore.getState();
    store.setSettingsSection("translation");
    store.setSettingsOpen(true);
  };

  // When not actively showing a completed translation, render original body + optional error strip.
  if (!state.open || !state.result || state.segments.size === 0) {
    return (
      <>
        {children}
        {state.error && (
          <div
            role="alert"
            className="mt-2 rounded-[8px] border border-[#CF222E]/20 bg-[#FFF3F2] px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-[12px] text-[#7C1D24]"
          >
            <span className="inline-flex items-center gap-1.5 min-w-0">
              <AlertCircle className="w-3.5 h-3.5 shrink-0" />
              <span className="break-words">{state.error}</span>
            </span>
            <div className="flex items-center gap-2 shrink-0">
              <button
                type="button"
                onClick={openTranslationSettings}
                className="inline-flex items-center gap-1 text-[#0058B3] hover:underline font-medium cursor-pointer"
              >
                <Settings className="w-3 h-3" />
                <span>{tr("翻译设置")}</span>
              </button>
              <button
                type="button"
                aria-label={tr("关闭译文")}
                onClick={state.close}
                className="text-[#7C1D24]/70 hover:text-[#7C1D24] cursor-pointer"
              >
                <X className="w-3.5 h-3.5" />
              </button>
            </div>
          </div>
        )}
      </>
    );
  }

  return (
    <div aria-label={tr("译文")} className="space-y-2.5">
      {state.blocks.map((block, idx) => {
          if (block.kind === "code" || block.kind === "passthrough") {
            return (
              <div key={idx}>
                {markdown ? (
                  <ReviewText text={block.raw} />
                ) : (
                  <div className="whitespace-pre-wrap">{block.raw}</div>
                )}
              </div>
            );
          }

          const translated = state.segments.get(block.segmentId);

          if (block.kind === "heading") {
            return (
              <div key={idx} className="space-y-0.5">
                <ReviewText text={block.raw} />
                {translated && (
                  <p className="text-[0.9em] font-medium text-[#4B5563] border-l-2 border-[#0071E3]/30 pl-2.5">
                    {translated}
                  </p>
                )}
              </div>
            );
          }

          if (block.kind === "list_item") {
            return (
              <div
                key={idx}
                style={{
                  marginLeft: block.indent ? `${Math.min(block.indent, 8) * 6}px` : undefined,
                }}
                className="space-y-0.5"
              >
                <ReviewText text={block.raw} />
                {translated && (
                  <div className="ml-4 border-l-2 border-[#0071E3]/25 pl-2.5 text-[0.94em] text-[#4B5563] leading-[1.6]">
                    <ReviewText text={translated} />
                  </div>
                )}
              </div>
            );
          }

          if (block.kind === "quote") {
            return (
              <div key={idx} className="space-y-1">
                {markdown ? (
                  <ReviewText text={block.raw} />
                ) : (
                  <div className="whitespace-pre-wrap text-[#62626B]">
                    {block.raw}
                  </div>
                )}
                {translated && (
                  <div className="border-l-2 border-[#0071E3]/25 pl-2.5 text-[0.94em] text-[#4B5563] leading-[1.6] whitespace-pre-wrap">
                    {markdown ? <ReviewText text={translated} /> : translated}
                  </div>
                )}
              </div>
            );
          }

          return (
            <div key={idx} className="space-y-1">
              {markdown ? (
                <ReviewText text={block.raw} />
              ) : (
                <div className="whitespace-pre-wrap">{block.raw}</div>
              )}
              {translated && (
                <div className="border-l-2 border-[#0071E3]/30 pl-2.5 text-[0.95em] text-[#4B5563] leading-[1.65]">
                  {markdown ? (
                    <ReviewText text={translated} />
                  ) : (
                    <div className="whitespace-pre-wrap">{translated}</div>
                  )}
                </div>
              )}
            </div>
          );
        })}
    </div>
  );
}

export function InlineTranslationPanel({
  state,
  markdown = true,
}: {
  state: InlineTranslationState;
  markdown?: boolean;
}) {
  const openTranslationSettings = () => {
    const store = useUiStore.getState();
    store.setSettingsSection("translation");
    store.setSettingsOpen(true);
  };

  if (!state.open && !state.pending && !state.error) {
    return null;
  }

  if (state.pending) {
    return (
      <div
        role="status"
        className="mt-2 rounded-[8px] border border-[#0071E3]/15 bg-[#F4F8FF] px-3 py-2 flex items-center gap-2 text-[12px] text-[#0058B3]"
      >
        <LoaderCircle className="w-3.5 h-3.5 animate-spin shrink-0" />
        <span>{tr("正在翻译…")}</span>
      </div>
    );
  }

  if (state.error) {
    return (
      <div
        role="alert"
        className="mt-2 rounded-[8px] border border-[#CF222E]/20 bg-[#FFF3F2] px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-[12px] text-[#7C1D24]"
      >
        <span className="inline-flex items-center gap-1.5 min-w-0">
          <AlertCircle className="w-3.5 h-3.5 shrink-0" />
          <span className="break-words">{state.error}</span>
        </span>
        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={openTranslationSettings}
            className="inline-flex items-center gap-1 text-[#0058B3] hover:underline font-medium cursor-pointer"
          >
            <Settings className="w-3 h-3" />
            <span>{tr("翻译设置")}</span>
          </button>
          <button
            type="button"
            aria-label={tr("关闭译文")}
            onClick={state.close}
            className="text-[#7C1D24]/70 hover:text-[#7C1D24] cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    );
  }

  if (!state.result) {
    return null;
  }

  return (
    <div
      aria-label={tr("译文")}
      className="mt-2 rounded-[8px] border border-[#0071E3]/15 bg-[#F4F8FF]/90 px-3.5 py-2.5 space-y-1.5"
    >
      <div className="flex items-center justify-between gap-2 text-[11px] text-[#4B5563]">
        <span className="inline-flex items-center gap-1.5 font-medium text-[#0058B3]">
          <Languages className="w-3 h-3 shrink-0" />
          <span>{tr("译文")}</span>
          <span className="text-[#6B7280] font-normal">
            · {state.result.provider_label}
          </span>
        </span>
        <div className="flex items-center gap-2">
          <button
            type="button"
            title={tr("重新翻译")}
            onClick={state.retranslate}
            className="inline-flex items-center gap-1 text-[#6B7280] hover:text-[#111827] cursor-pointer"
          >
            <RefreshCw className="w-3 h-3" />
            <span>{tr("重译")}</span>
          </button>
          <button
            type="button"
            aria-label={tr("收起译文")}
            onClick={state.close}
            className="text-[#6B7280] hover:text-[#111827] cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
      <div
        className={`text-ui text-[#1D1D1F] leading-[1.7] [overflow-wrap:anywhere] ${
          markdown ? "" : "whitespace-pre-wrap"
        }`}
      >
        {markdown ? (
          <ReviewText text={state.result.translated_text} />
        ) : (
          state.result.translated_text
        )}
      </div>
    </div>
  );
}

export type DraftTranslateMode = Exclude<TranslateMode, "reading">;

export interface DraftTranslationState {
  pending: boolean;
  result: TranslateTextResponse | null;
  error: string | null;
  previousText: string | null;
  translate: () => void;
  apply: () => void;
  undo: () => void;
  dismiss: () => void;
}

export function useDraftTranslation(
  mode: DraftTranslateMode | undefined,
  value: string,
  onChange: (next: string) => void,
): DraftTranslationState {
  const [pending, setPending] = useState(false);
  const [result, setResult] = useState<TranslateTextResponse | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [previousText, setPreviousText] = useState<string | null>(null);

  async function run(): Promise<void> {
    if (!mode || pending || !value.trim()) return;
    setPending(true);
    setError(null);
    try {
      const resp = await apiClient.translateText({
        mode,
        source_text: value,
        target_language: "en",
      });
      setResult(resp);
    } catch (err) {
      setError(err instanceof Error ? err.message : tr("翻译失败"));
    } finally {
      setPending(false);
    }
  }

  return {
    pending,
    result,
    error,
    previousText,
    translate: () => {
      void run();
    },
    apply: () => {
      if (!result) return;
      setPreviousText(value);
      onChange(result.translated_text);
      setResult(null);
      setError(null);
    },
    undo: () => {
      if (previousText === null) return;
      onChange(previousText);
      setPreviousText(null);
    },
    dismiss: () => {
      setResult(null);
      setError(null);
    },
  };
}

export function DraftTranslationPanel({
  state,
  monospace = false,
}: {
  state: DraftTranslationState;
  monospace?: boolean;
}) {
  const openTranslationSettings = () => {
    const store = useUiStore.getState();
    store.setSettingsSection("translation");
    store.setSettingsOpen(true);
  };

  if (!state.result && !state.error && state.previousText === null) {
    return null;
  }

  if (state.error) {
    return (
      <div
        role="alert"
        className="border-t border-[#CF222E]/20 bg-[#FFF3F2] px-3 py-2 flex flex-wrap items-center justify-between gap-2 text-[12px] text-[#7C1D24]"
      >
        <span className="inline-flex items-center gap-1.5 min-w-0">
          <AlertCircle className="w-3.5 h-3.5 shrink-0" />
          <span className="break-words">{state.error}</span>
        </span>
        <div className="flex items-center gap-2 shrink-0">
          <button
            type="button"
            onClick={openTranslationSettings}
            className="inline-flex items-center gap-1 text-[#0058B3] hover:underline font-medium cursor-pointer"
          >
            <Settings className="w-3 h-3" />
            <span>{tr("翻译设置")}</span>
          </button>
          <button
            type="button"
            aria-label={tr("关闭译文")}
            onClick={state.dismiss}
            className="text-[#7C1D24]/70 hover:text-[#7C1D24] cursor-pointer"
          >
            <X className="w-3.5 h-3.5" />
          </button>
        </div>
      </div>
    );
  }

  if (!state.result && state.previousText !== null) {
    return (
      <div className="border-t border-black/[0.06] bg-[#F7F9FC] px-3 py-1.5 flex items-center justify-between gap-2 text-[11.5px] text-[#4B5563]">
        <span>{tr("已应用英文译文")}</span>
        <button
          type="button"
          onClick={state.undo}
          className="text-[#0071E3] hover:underline font-medium cursor-pointer"
        >
          {tr("撤销替换")}
        </button>
      </div>
    );
  }

  if (!state.result) {
    return null;
  }

  return (
    <div
      aria-label={tr("英文译文建议")}
      className="border-t border-[#0071E3]/15 bg-[#F4F8FF]/90 px-3 py-2.5 space-y-2 text-[12px]"
    >
      <div className="flex flex-wrap items-center justify-between gap-2 text-[11.5px]">
        <span className="inline-flex items-center gap-1.5 font-medium text-[#0058B3]">
          <Languages className="w-3.5 h-3.5 shrink-0" />
          <span>{tr("英文译文建议")}</span>
          <span className="text-[#6B7280] font-normal">
            · {state.result.provider_label}
          </span>
        </span>
        <div className="flex items-center gap-2.5">
          <button
            type="button"
            onClick={state.apply}
            className="text-[#0071E3] font-medium hover:underline cursor-pointer"
          >
            {tr("替换草稿")}
          </button>
          <button
            type="button"
            onClick={state.dismiss}
            className="text-[#6B7280] hover:text-[#111827] cursor-pointer"
          >
            {tr("丢弃")}
          </button>
        </div>
      </div>
      <pre
        className={`${monospace ? "font-mono-code text-[12px]" : "font-sans text-[12.5px]"} text-[#1D1D1F] whitespace-pre-wrap break-words leading-[1.6]`}
      >
        {state.result.translated_text}
      </pre>
      {state.result.warnings && state.result.warnings.length > 0 && (
        <p className="text-[11px] text-[#8A4B00]">
          {state.result.warnings.join(" ")}
        </p>
      )}
    </div>
  );
}
