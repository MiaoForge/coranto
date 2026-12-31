function labelColor(color?: string) {
  return color && /^[0-9a-f]{6}$/i.test(color) ? "#" + color : "#94a3b8";
}

export function LabelDot({ color, small = false }: { color?: string; small?: boolean }) {
  return (
    <span
      aria-hidden="true"
      className={`inline-block shrink-0 rounded-full ring-1 ring-black/10 ${small ? "size-[7px]" : "size-[10px]"}`}
      style={{ backgroundColor: labelColor(color) }}
    />
  );
}

export function PrLabel({ name, color }: { name: string; color?: string }) {
  // Keep the original swatch even when the color is too light for text.
  return (
    <span
      title={name}
      className="inline-flex min-w-0 max-w-[116px] items-center gap-1 rounded-full px-1.5 py-px text-ui-meta font-medium text-slate-800"
      style={{ backgroundColor: labelColor(color) + "1a" }}
    >
      <LabelDot color={color} small />
      <span className="truncate">{name}</span>
    </span>
  );
}
