import { invoke, isTauri } from "@tauri-apps/api/core";
import { Check, ChevronDown, Monitor, Search } from "lucide-react";
import { useEffect, useId, useMemo, useRef, useState } from "react";
import { tr } from "../../i18n";
import { localFont, type LocalFont } from "../../utils/typography";

declare global {
  interface Window {
    queryLocalFonts?: () => Promise<{ family: string }[]>;
  }
}

interface Family {
  name: string;
  mono: boolean;
}

function webFamilies(faces: { family: string }[]): Family[] {
  const names = new Set(faces.map(face => face.family.trim()));
  // The browser exposes no fixed-pitch flag. Compare two runs of equal length.
  const ctx = typeof CanvasRenderingContext2D === "undefined" ? null : document.createElement("canvas").getContext("2d");
  return Array.from(names, name => {
    let mono = /mono|typewriter|fixed|等宽/i.test(name);
    if (ctx && !mono) {
      ctx.font = `24px ${JSON.stringify(name)}, sans-serif`;
      mono = ctx.measureText("iiii").width === ctx.measureText("WWWW").width;
    }
    return { name, mono };
  });
}

export function useDeviceFonts() {
  const [families, setFamilies] = useState<Family[]>([]);
  const [state, setState] = useState<"idle" | "loading" | "ready" | "manual">("idle");
  const desktop = isTauri();
  // Some embedded browsers expose the API but never settle the permission
  // request. Keep manual entry available and accept a later grant.
  useEffect(() => {
    if (state !== "loading") return;
    const timer = window.setTimeout(() => setState("manual"), 10000);
    return () => window.clearTimeout(timer);
  }, [state]);

  async function load() {
    setState("loading");
    try {
      const fonts = desktop
        ? Object.entries(await invoke<Record<string, boolean>>("device_fonts")).map(([name, mono]) => ({ name, mono }))
        : webFamilies(await window.queryLocalFonts?.() ?? []);
      const valid = fonts.filter(f => localFont(f.name));
      setFamilies(valid.sort((a, b) => a.name.localeCompare(b.name)));
      setState(valid.length ? "ready" : "manual");
    } catch {
      setState("manual");
    }
  }
  return { families, state, load, desktop };
}

interface Option<K extends string> {
  value: K | LocalFont;
  label: string;
  mono?: boolean;
}

function matches(label: string, query: string) {
  let at = 0;
  for (const ch of query) {
    at = label.indexOf(ch, at) + 1;
    if (!at) return false;
  }
  return true;
}

export function FontPicker<K extends string>({ label, value, presets, css, code, fonts, onChange }: {
  label: string;
  value: K | LocalFont;
  presets: Option<K>[];
  css: (value: K | LocalFont) => string;
  code?: boolean;
  fonts: ReturnType<typeof useDeviceFonts>;
  onChange: (value: K | LocalFont) => void;
}) {
  const [open, setOpen] = useState(false);
  const [search, setSearch] = useState("");
  const [cursor, setCursor] = useState<number | null>(null);
  const id = useId();
  const root = useRef<HTMLDivElement>(null);
  const trigger = useRef<HTMLButtonElement>(null);
  const list = useRef<HTMLDivElement>(null);
  const query = search.trim().toLowerCase();
  const families = useMemo(() => code
    ? [...fonts.families].sort((a, b) => Number(b.mono) - Number(a.mono))
    : fonts.families, [code, fonts.families]);
  const selected = presets.find(p => p.value === value)?.label ?? value.slice(6);
  const options: Option<K>[] = [...presets];
  if (open) {
    if (value.startsWith("local:") && !families.some(f => f.name === selected)) {
      options.push({ value, label: selected });
    }
    for (const f of families) {
      options.push({ label: f.name, value: `local:${f.name}`, mono: f.mono });
    }
  }
  const results = query ? options.filter(o => matches(o.label.toLowerCase(), query))
    .sort((a, b) => Number(b.label.toLowerCase().startsWith(query)) - Number(a.label.toLowerCase().startsWith(query))) : options;
  const custom = localFont(search);
  if (custom && !results.some(o => o.label.toLowerCase() === query)) {
    results.push({ value: custom, label: tr("使用「{0}」", search.trim()) });
  }
  const index = cursor === null ? Math.max(0, results.findIndex(o => o.value === value))
    : Math.min(cursor, results.length - 1);
  const active = results[index];

  useEffect(() => {
    if (open && cursor === null) list.current?.children[index]?.scrollIntoView?.({ block: "nearest" });
  }, [open, cursor, index]);

  function close() {
    setOpen(false);
    trigger.current?.focus();
  }
  function choose(option: Option<K>) {
    onChange(option.value);
    close();
  }

  useEffect(() => {
    if (!open) return;
    function outside(event: PointerEvent) {
      if (event.target instanceof Node && !root.current?.contains(event.target)) setOpen(false);
    }
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  return (
    <div ref={root} className="relative" onBlur={event => {
      if (event.relatedTarget instanceof Node && !event.currentTarget.contains(event.relatedTarget)) setOpen(false);
    }} onKeyDown={event => {
      if (open && event.key === "Escape" && !event.nativeEvent.isComposing) {
        event.stopPropagation();
        event.preventDefault();
        close();
      }
    }}>
      <button type="button" ref={trigger} aria-label={label} value={value}
        aria-expanded={open} aria-haspopup="dialog" onClick={() => {
          if (open) return close();
          setSearch("");
          setCursor(null);
          setOpen(true);
          if (fonts.desktop && fonts.state === "idle") void fonts.load();
        }}
        className="flex h-8 w-64 max-w-[55vw] items-center justify-between gap-2 rounded-lg border border-black/10 bg-[#F8F9FB] px-3 text-[12.5px] hover:bg-[#F3F4F6] aria-expanded:border-[#0071E3]">
        <span className="truncate" title={selected}>{selected}</span><ChevronDown size={14} className="shrink-0 text-slate-500" />
      </button>
      {open && <div role="dialog" aria-label={label} className="absolute right-0 top-full z-30 mt-1 w-[330px] max-w-[80vw] rounded-xl border border-black/10 bg-white p-1.5 text-ui-sm shadow-xl">
        <div className="flex items-center gap-2 border-b border-black/10 px-2 py-2">
          <Search size={15} className="text-slate-500" />
          <input autoFocus role="combobox" aria-expanded="true" aria-controls={id} aria-autocomplete="list"
            aria-activedescendant={active ? id + "-" + index : undefined}
            placeholder={tr("搜索或输入字体名称")} aria-label={tr("搜索或输入字体名称")}
            className="min-w-0 flex-1 outline-none" maxLength={120} value={search}
            onChange={event => { setSearch(event.target.value); setCursor(0); if (list.current) list.current.scrollTop = 0; }}
            onKeyDown={event => {
              if (event.nativeEvent.isComposing || !active) return;
              if (event.key === "Enter") { event.preventDefault(); choose(active); }
              if (event.key === "ArrowDown" || event.key === "ArrowUp") {
                event.preventDefault();
                const next = (index + (event.key === "ArrowDown" ? 1 : -1) + results.length) % results.length;
                setCursor(next);
                list.current?.children[next]?.scrollIntoView?.({ block: "nearest" });
              }
            }} />
        </div>
        <div className="my-1 truncate rounded-md bg-slate-50 px-3 py-2 text-[16px]" style={{fontFamily: css(active?.value ?? value)}}>
          {code ? "fn main() { 0O Il1 != 42 }" : tr("实时排版预览") + " · Aa Bb 0123"}
        </div>
        <div id={id} ref={list} role="listbox" aria-label={label} className="max-h-[min(32vh,256px)] overflow-y-auto overscroll-contain">
          {results.map((option, i) => (
            <div role="option" key={option.value} id={id + "-" + i} aria-selected={value === option.value}
              onMouseMove={() => { if (i !== index) setCursor(i); }} onMouseDown={event => event.preventDefault()} onClick={() => choose(option)}
              className={`flex h-9 cursor-pointer items-center gap-2 rounded-md px-2 ${active === option ? "bg-[#EAF3FF] text-[#0058B3]" : ""}`}>
              <Check size={14} className={value === option.value ? "shrink-0" : "invisible shrink-0"} />
              <span className="flex-1 truncate" style={{fontFamily: css(option.value)}}>{option.label}</span>
              {option.mono && <span className="text-[11px] text-slate-500">{tr("等宽")}</span>}
            </div>
          ))}
        </div>
        {fonts.state !== "ready" && <div className="mt-1 border-t border-black/5 px-2 py-1.5 text-xs text-slate-500">
          {fonts.state === "manual" || (!fonts.desktop && !window.queryLocalFonts) ? (
            <div role="status" className="flex items-center justify-between gap-2">
              {tr("无法列出字体，可直接输入本机字体名称。")}
              {fonts.state === "manual" && <button type="button" className="shrink-0 text-[#0058B3]" onClick={() => void fonts.load()}>{tr("重试")}</button>}
            </div>
          ) : <button type="button" className="flex w-full items-center gap-2 text-[#0058B3]" disabled={fonts.state === "loading"}
                onClick={() => { void fonts.load(); root.current?.querySelector("input")?.focus(); }}>
                <Monitor size={14} />{fonts.state === "loading" ? tr("读取中…") : tr("读取本机字体")}
              </button>}
        </div>}
      </div>}
    </div>
  );
}
