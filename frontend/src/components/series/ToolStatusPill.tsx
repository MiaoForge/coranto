import { tr } from "../../i18n";
import type {
  SeriesToolStatusDto,
} from "../../generated";

export function ToolStatusPill({
  name,
  status,
}: {
  name: string;
  status: SeriesToolStatusDto;
}) {
  return (
    <span
      title={status.reason ?? (status.available ? tr("{0} 可用", name) : tr("{0} 不可用", name))}
      className={`inline-flex items-center gap-1.5 px-2 py-0.5 rounded-full text-[11px] border ${
        status.available
          ? "bg-[#F2FBF4] text-[#1A7F37] border-[#34C759]/25"
          : "bg-[#F5F5F7] text-[#6E6E73] border-black/[0.08]"
      }`}
    >
      <span
        className={`w-[6px] h-[6px] rounded-full ${
          status.available ? "bg-[#34C759]" : "bg-[#AEAEB2]"
        }`}
      />
      <span className="font-mono-code">{name}</span>
      <span>{status.available ? tr("就绪") : tr("不可用")}</span>
    </span>
  );
}

