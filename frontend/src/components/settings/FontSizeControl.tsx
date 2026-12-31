import { useRef, useState } from "react";
import { fontSizes, validFontSize } from "../../utils/typography";
import { SettingSegmented } from "./SettingsPrimitives";

export function FontSizeControl({ kind, label, value, onChange }: {
  kind: keyof typeof fontSizes;
  label: string;
  value: number;
  onChange: (size: number) => void;
}) {
  const { min, max, presets } = fontSizes[kind];
  const original = useRef(value);
  // Keep partial input local so clearing a field never persists a zero size.
  const [draft, setDraft] = useState<string | null>(null);
  return (
    <div className="flex flex-wrap items-center justify-end gap-2">
      <SettingSegmented
        ariaLabel={label}
        value={String(value)}
        options={presets.map(size => ({ value: String(size), label: String(size) }))}
        onChange={size => onChange(Number(size))}
      />
      <label className="flex h-[32px] items-center gap-1 rounded-lg border border-black/10 bg-white px-2 text-[13px] tabular-nums focus-within:border-blue-500 focus-within:ring-2 focus-within:ring-blue-500/15 has-invalid:border-red-500">
        <input
          type="number"
          aria-label={label}
          title={`${min}–${max} px`}
          min={min}
          max={max}
          step={1}
          required
          className="w-[44px] outline-none"
          value={draft ?? value}
          onFocus={event => {
            original.current = value;
            event.currentTarget.select();
          }}
          onChange={event => {
            const { value: text, valueAsNumber } = event.currentTarget;
            setDraft(text);
            if (validFontSize(kind, valueAsNumber)) onChange(valueAsNumber);
          }}
          onBlur={event => {
            if (!validFontSize(kind, event.currentTarget.valueAsNumber)) onChange(original.current);
            setDraft(null);
          }}
          onKeyDown={event => {
            if (event.key !== "Enter" && event.key !== "Escape") return;
            event.stopPropagation();
            event.preventDefault();
            if (event.key === "Escape") onChange(original.current);
            event.currentTarget.blur();
          }}
        />
        <span aria-hidden="true" className="text-xs text-slate-500">px</span>
      </label>
    </div>
  );
}
