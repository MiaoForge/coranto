import { type Ref, useEffect, useLayoutEffect, useRef, useState } from "react";
import { CONTEXT_OPTIONS, PROVIDER_OPTIONS, providerDisplayName, providerStatusBadge } from "../utils/agentProviders";
import { Command } from "cmdk";
import { Check, ChevronRight, ChevronUp, Loader2, Search, Terminal } from "lucide-react";
import type { ProviderIconComponent } from "./AgentProviderIcons";
import type { AgentContextAttachment, AgentModelDto, AgentModelSelection, AgentProviderChoice, ProviderStatusDto } from "../generated";
import { tr } from "../i18n";

interface Props {
  triggerRef: Ref<HTMLButtonElement>;
  focusPrompt: () => void;
  provider: AgentProviderChoice;
  models: readonly AgentModelDto[];
  modelsLoading?: boolean;
  selection: AgentModelSelection | undefined;
  onModel: (choice: AgentModelSelection | null) => void;
  disabled?: readonly AgentProviderChoice[];
  statuses: ReadonlyMap<AgentProviderChoice, ProviderStatusDto>;
  live?: boolean;
  contexts: readonly AgentContextAttachment[];
  onToggleContext: (id: AgentContextAttachment) => void;
  onOpen: () => void;
  onSelect: (provider: AgentProviderChoice) => void;
}

function effortName(value: string) {
  return value === "xhigh" ? "Extra High" : value.charAt(0).toUpperCase() + value.slice(1);
}

export function AgentProviderPicker({ triggerRef, focusPrompt, provider, models, modelsLoading = false, selection, onModel, statuses, disabled, live, contexts, onToggleContext, onOpen, onSelect }: Props) {
  const root = useRef<HTMLDivElement>(null);
  const panel = useRef<HTMLDivElement>(null);
  const [open, setOpen] = useState(false);
  const [highlight, setHighlight] = useState<string>(provider);
  const [modelView, setModelView] = useState(false);
  const selected = models.find(m => m.id === selection?.model);
  const hasModels = models.length > 0 || !!selection;
  function canPickModels(id: AgentProviderChoice): boolean {
    if (id === "ensemble") return false;
    if (id === provider && hasModels) return true;
    return Boolean(statuses.get(id)?.acp_capable);
  }
  const supportsModels = hasModels || modelsLoading || canPickModels(provider);
  const showModels = supportsModels && modelView;
  const active = PROVIDER_OPTIONS.find(option => option.id === highlight);
  const status = active && statuses.get(active.id);
  const badge = providerStatusBadge(status, true);
  const Icon = PROVIDER_OPTIONS.find(option => option.id === provider)?.icon ?? Terminal;

  // The composer can be dragged to the top of the workspace.
  useLayoutEffect(() => {
    const menu = panel.current;
    const anchor = menu?.offsetParent;
    if (!menu || !anchor) return;
    function place() {
      if (!menu || !anchor) return;
      const rect = anchor.getBoundingClientRect();
      const below = window.innerHeight - rect.bottom;
      const down = rect.top < 440 && below > rect.top;
      menu.style.top = down ? "calc(100% + 8px)" : "auto";
      menu.style.bottom = down ? "auto" : "calc(100% + 8px)";
      menu.style.maxHeight = Math.max(0, (down ? below : rect.top) - 20) + "px";
    }
    place();
    window.addEventListener("resize", place);
    return () => window.removeEventListener("resize", place);
  }, [open]);

  useEffect(() => {
    if (!open) return;
    function dismiss(event: Event) {
      if (root.current && !event.composedPath().includes(root.current)) setOpen(false);
    }
    document.addEventListener("pointerdown", dismiss, true);
    document.addEventListener("focusin", dismiss, true);
    return () => {
      document.removeEventListener("pointerdown", dismiss, true);
      document.removeEventListener("focusin", dismiss, true);
    };
  }, [open]);

  function close() {
    setOpen(false);
    focusPrompt();
  }

  return (
    <div ref={root} className="ml-auto shrink-0" onKeyDown={event => {
      if (open && event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        close();
      }
    }}>
      <button type="button" ref={triggerRef} aria-label={tr("选择 Coding Agent Provider")}
        aria-expanded={open} aria-haspopup="dialog"
        className="flex items-center gap-1.5 rounded-full bg-black/[0.045] px-2.5 py-1.5 text-[12.5px] font-medium text-[#424245] hover:bg-black/[0.08] aria-expanded:bg-blue-50 aria-expanded:text-[#0058B3] cursor-pointer"
        onClick={() => {
          if (!open) {
            setHighlight(provider);
            setModelView(hasModels);
            onOpen();
          }
          setOpen(!open);
        }}>
        <Icon size={15} />
        <span className="max-w-[32vw] truncate">{selection
          ? `${selected?.name ?? selection.model}${selection.reasoning_effort ? " · " + effortName(selection.reasoning_effort) : ""}`
          : providerDisplayName(provider)}</span>
        <ChevronUp size={13} className={open ? "rotate-180" : ""} />
      </button>
      {open && (
        <div ref={panel} role="dialog" aria-label={tr("选择 Coding Agent Provider")}
          className="absolute right-2 z-10 w-[468px] max-w-[calc(100%-16px)] overflow-y-auto max-h-[55vh] rounded-xl border border-black/10 bg-white text-ui-sm text-[#27364D] shadow-[0_10px_38px_#23345428,0_1px_4px_#23345414]">
          {supportsModels && <div className="flex items-center gap-1 border-b border-black/[0.07] p-1.5">
            {[false, true].map(view => (
              <button key={String(view)} type="button" aria-pressed={view === modelView}
                className="cursor-pointer rounded-md px-3 py-1 text-slate-500 hover:bg-black/5 aria-pressed:bg-blue-50 aria-pressed:text-[#0058B3]"
                onClick={() => { setHighlight(provider); setModelView(view); }}>
                {view ? tr("模型") : "Agent"}
              </button>
            ))}
            <span className="ml-auto mr-2 text-xs text-slate-500">{providerDisplayName(provider)}</span>
          </div>}
          {showModels ? (
            <ModelOptions
              key={provider}
              icon={Icon}
              models={models}
              modelsLoading={modelsLoading}
              selection={selection}
              onModel={onModel}
              close={close}
            />
          ) :
          <div className={live ? "" : "grid grid-cols-[minmax(0,1.45fr)_minmax(0,1fr)]"}>
            <Command label={tr("选择 Coding Agent Provider")} value={highlight} onValueChange={setHighlight} loop
              className="min-w-0 px-1.5 pb-1.5">
              <div className="mx-1.5 mb-1 flex h-10 items-center gap-1.5 border-b border-black/10 text-slate-500 focus-within:border-[#0071E3]">
                <Search size={15} />
                <Command.Input autoFocus aria-label={tr("搜索 Agent…")} placeholder={tr("搜索 Agent…")}
                  className="min-w-0 flex-1 bg-transparent text-[#1D1D1F] outline-none" />
              </div>
              <Command.List>
                <Command.Empty className="py-5 text-center text-slate-500">{tr("没有匹配的 Agent")}</Command.Empty>
                {PROVIDER_OPTIONS.filter(p => (!live || p.id !== "ensemble") && !disabled?.includes(p.id)).map(({id, label, icon: Glyph}) => {
                  const info = providerStatusBadge(statuses.get(id), true);
                  const nextHasModels = canPickModels(id);
                  return (
                    <Command.Item key={id} value={id} keywords={[label]} title={info?.title}
                      onSelect={() => {
                        onSelect(id);
                        setHighlight(id);
                        if (nextHasModels) {
                          setModelView(true);
                        } else {
                          close();
                        }
                      }}>
                      <Glyph size={16} className="shrink-0" />
                      <span className="truncate">{label}</span>
                      {provider === id && <Check size={14} className="shrink-0 text-[#0071E3]" />}
                      <span className="ml-auto flex items-center gap-1 truncate text-xs text-slate-500">
                        <span className="truncate">{info?.label}</span>
                        {nextHasModels && <ChevronRight size={13} className="shrink-0 text-slate-400" />}
                      </span>
                    </Command.Item>
                  );
                })}
              </Command.List>
            </Command>
            {!live && <div className="border-l border-black/[0.07] bg-slate-50/70 px-1.5 pb-1.5">
              <div className="mx-1.5 mb-1 flex h-10 items-center justify-between border-b border-black/10 text-slate-500">
                {tr("附加上下文")}<span className="text-xs">{contexts.length}</span>
              </div>
              {CONTEXT_OPTIONS.map(({id, label}) => (
                <button key={id} type="button" aria-pressed={contexts.includes(id)} onClick={() => onToggleContext(id)}
                  className="flex w-full cursor-pointer items-center gap-1 rounded-lg px-2 py-2 text-left hover:bg-black/5 aria-pressed:text-[#0058B3]">
                  <span className="truncate">{label}</span>
                  {contexts.includes(id) && <Check size={14} className="ml-auto shrink-0" />}
                </button>
              ))}
            </div>}
          </div>}
          <div className="flex h-9 items-center gap-2 border-t border-black/[0.07] px-3 text-xs text-slate-500">
            {showModels && <button type="button" aria-pressed={!selection} onClick={() => { onModel(null); close(); }}
              className="cursor-pointer rounded-md px-2 py-1 hover:bg-black/5 aria-pressed:bg-blue-50 aria-pressed:text-[#0058B3]">
              {tr("跟随 CLI 默认设置")}
            </button>}
            {badge && <span className={`size-1.5 rounded-full ${badge.dotClass}`} />}
            <span className="truncate">{status?.version ?? active?.label}</span>
            <span className="ml-auto truncate">{active?.id === "ensemble" ? tr("多 Agent 聚合评审") : badge?.label}</span>
          </div>
        </div>
      )}
    </div>
  );
}

function ModelOptions({ icon: ModelIcon, models, modelsLoading, selection, onModel, close }: Pick<Props, "models" | "selection" | "onModel"> & { icon: ProviderIconComponent; modelsLoading: boolean; close: () => void }) {
  const [id, setId] = useState(selection?.model ?? models[0]?.id ?? "");
  const activeId = models.some(m => m.id === id) ? id : (selection?.model ?? models[0]?.id ?? "");
  const model = models.find(m => m.id === activeId);
  const effort = selection?.model === activeId ? selection.reasoning_effort : model?.default_effort;
  if (modelsLoading && models.length === 0) {
    return (
      <div className="flex items-center justify-center gap-2 py-10 text-slate-500">
        <Loader2 size={15} className="animate-spin text-[#0071E3]" />
        <span>{tr("正在加载模型…")}</span>
      </div>
    );
  }
  if (models.length === 0) {
    return (
      <div className="flex flex-col items-center justify-center gap-2 px-4 py-8 text-center text-slate-500">
        <span>{tr("该 Agent 暂无可选模型")}</span>
        <button type="button" onClick={() => { onModel(null); close(); }}
          className="cursor-pointer rounded-md bg-black/[0.04] px-3 py-1.5 text-xs text-[#27364D] hover:bg-black/[0.08]">
          {tr("使用默认模型继续")}
        </button>
      </div>
    );
  }
  return (
    <div className="grid grid-cols-[minmax(0,1.45fr)_minmax(0,1fr)]">
      <Command disablePointerSelection value={activeId} onValueChange={setId} label={tr("模型")} loop className="min-w-0 px-1.5 pb-1.5">
        <div className="mx-1.5 mb-1 flex h-10 items-center gap-1.5 border-b border-black/10 text-slate-500 focus-within:border-[#0071E3]">
          <Search size={15} />
          <Command.Input autoFocus aria-label={tr("搜索模型…")} placeholder={tr("搜索模型…")}
            className="min-w-0 flex-1 bg-transparent text-[#1D1D1F] outline-none" />
        </div>
        <Command.List className="max-h-[min(280px,35vh)] overflow-y-auto overscroll-contain">
          <Command.Empty className="py-5 text-center text-slate-500">{tr("没有匹配的模型")}</Command.Empty>
          {models.map(m => (
            <Command.Item key={m.id} value={m.id} keywords={[m.name]}
              onSelect={() => {
                setId(m.id);
                const nextEffort = selection?.model === m.id ? selection.reasoning_effort : m.default_effort;
                onModel({model: m.id, reasoning_effort: nextEffort});
                if (m.efforts.length === 0) close();
              }}>
              <ModelIcon size={15} className="shrink-0 text-slate-500" />
              <span className="mr-auto truncate">{m.name}</span>
              {selection?.model === m.id && <Check size={14} className="text-[#0071E3]" />}
            </Command.Item>
          ))}
        </Command.List>
      </Command>
      <div className="min-w-0 border-l border-black/[0.07] bg-slate-50/70 px-1.5 pb-1.5">
        <div className="mx-1.5 mb-1 flex h-10 items-center gap-2 border-b border-black/10 text-slate-500">
          <span className="shrink-0">{tr("推理强度")}</span>
          <span className="ml-auto truncate text-xs">{model?.name}</span>
        </div>
        {model && !model.efforts.length && <span className="p-2 text-slate-500">{tr("跟随 CLI 默认设置")}</span>}
        {model?.efforts.map(level => (
          <button type="button" key={level} aria-pressed={effort === level}
            onClick={() => { onModel({model: model.id, reasoning_effort: level}); close(); }}
            className="flex w-full cursor-pointer items-center justify-between rounded-lg px-2 py-2 hover:bg-black/5 aria-pressed:text-[#0058B3]">
            {effortName(level)}{effort === level && <Check size={14} />}
          </button>
        ))}
      </div>
    </div>
  );
}
