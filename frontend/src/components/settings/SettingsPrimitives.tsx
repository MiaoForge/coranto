import type { ReactNode, SelectHTMLAttributes } from "react";
import { ChevronDown } from "lucide-react";

export const SETTING_BTN_PRIMARY =
  "inline-flex items-center justify-center gap-1.5 h-[32px] px-3.5 rounded-[8px] bg-[#0071E3] hover:bg-[#0062C4] active:bg-[#0056AE] text-white text-[12.5px] font-medium shadow-[0_1px_2px_rgba(0,113,227,0.22)] transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed";

export const SETTING_BTN_SECONDARY =
  "inline-flex items-center justify-center gap-1.5 h-[32px] px-3 rounded-[8px] bg-white hover:bg-[#F3F4F6] active:bg-[#EBEDF0] border border-black/[0.09] text-[12.5px] font-medium text-[#1D1D1F] shadow-[0_1px_1.5px_rgba(15,23,42,0.03)] transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed";

export const SETTING_BTN_GHOST =
  "inline-flex items-center justify-center gap-1.5 h-[30px] px-2.5 rounded-[7px] text-[12.5px] font-medium text-[#6E6E73] hover:text-[#1D1D1F] hover:bg-black/[0.045] transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed";

export const SETTING_BTN_DANGER =
  "inline-flex items-center justify-center gap-1.5 h-[30px] px-2.5 rounded-[7px] bg-white hover:bg-[#FFF2F2] border border-[#CF222E]/25 text-[12.5px] font-medium text-[#CF222E] transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed";

export const SETTING_INPUT_CLASS =
  "h-[34px] px-3 rounded-[8px] bg-[#F8F9FB] focus:bg-white border border-black/[0.09] text-[13px] text-[#1D1D1F] placeholder:text-[#86868B] outline-none focus:border-[#0071E3] focus:ring-2 focus:ring-[#0071E3]/15 transition-all disabled:opacity-50";

export function SettingPageHeader({
  title,
  description,
  actions,
}: {
  title: string;
  description: string;
  actions?: ReactNode;
}) {
  return (
    <div className="flex flex-wrap items-start justify-between gap-4 pb-5 border-b border-black/[0.06]">
      <div className="min-w-0 space-y-1">
        <h1 className="text-[20px] font-semibold tracking-[-0.02em] text-[#111827]">
          {title}
        </h1>
        <p className="text-[13px] text-[#6B7280] leading-[1.5]">
          {description}
        </p>
      </div>
      {actions && (
        <div className="flex items-center gap-2 shrink-0">{actions}</div>
      )}
    </div>
  );
}

export function SettingSection({
  title,
  description,
  action,
  children,
}: {
  title?: string;
  description?: string;
  action?: ReactNode;
  children: ReactNode;
}) {
  return (
    <div className="space-y-2.5">
      {(title || description || action) && (
        <div className="flex items-end justify-between gap-3 px-0.5">
          <div className="min-w-0 space-y-0.5">
            {title && (
              <h2 className="text-[12.5px] font-semibold text-[#4B5563]">
                {title}
              </h2>
            )}
            {description && (
              <p className="text-[12px] text-[#6B7280] leading-[1.45]">
                {description}
              </p>
            )}
          </div>
          {action && <div className="shrink-0">{action}</div>}
        </div>
      )}
      {children}
    </div>
  );
}

export function SettingCard({
  children,
  className = "",
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <div
      className={`rounded-[12px] bg-white border border-black/[0.065] shadow-[0_1px_2px_rgba(15,23,42,0.03)] overflow-hidden divide-y divide-black/[0.055] ${className}`}
    >
      {children}
    </div>
  );
}

export function SettingRow({
  title,
  description,
  control,
  align = "center",
}: {
  title: ReactNode;
  description?: ReactNode;
  control: ReactNode;
  align?: "center" | "start";
}) {
  return (
    <div
      className={`px-4 py-3.5 flex flex-wrap sm:flex-nowrap justify-between gap-4 ${
        align === "start" ? "items-start" : "items-center"
      }`}
    >
      <div className="min-w-0 space-y-0.5">
        <div className="text-ui font-medium text-[#111827]">{title}</div>
        {description && (
          <p className="text-ui-sm text-[#6B7280] leading-[1.45]">
            {description}
          </p>
        )}
      </div>
      <div className="shrink-0 flex items-center gap-2">{control}</div>
    </div>
  );
}

export function SettingSwitch({
  checked,
  onChange,
  label,
  disabled = false,
}: {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label: string;
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      aria-label={label}
      aria-checked={checked}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={`relative inline-flex h-[22px] w-[38px] shrink-0 items-center rounded-full transition-colors cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed ${
        checked ? "bg-[#0071E3]" : "bg-black/[0.14]"
      }`}
    >
      <span
        className={`inline-block h-[18px] w-[18px] transform rounded-full bg-white shadow-[0_1px_2px_rgba(0,0,0,0.2)] transition-transform ${
          checked ? "translate-x-[18px]" : "translate-x-[2px]"
        }`}
      />
    </button>
  );
}

export function SettingSegmented<T extends string>({
  value,
  options,
  onChange,
  ariaLabel,
  fullWidth = false,
}: {
  value: T;
  options: ReadonlyArray<{ value: T; label: string }>;
  onChange: (value: T) => void;
  ariaLabel: string;
  fullWidth?: boolean;
}) {
  return (
    <div
      role="group"
      aria-label={ariaLabel}
      className={`inline-flex items-center p-[2.5px] rounded-[8px] bg-[#F1F3F6] border border-black/[0.045] gap-0.5 ${
        fullWidth ? "w-full" : ""
      }`}
    >
      {options.map((opt) => {
        const active = value === opt.value;
        return (
          <button
            key={opt.value}
            type="button"
            aria-pressed={active}
            onClick={() => onChange(opt.value)}
            className={`${
              fullWidth ? "flex-1" : ""
            } px-2.5 py-1 rounded-[6px] text-[12px] font-medium transition-all cursor-pointer whitespace-nowrap ${
              active
                ? "bg-white text-[#111827] shadow-[0_1px_2px_rgba(15,23,42,0.08),0_0_0_0.5px_rgba(15,23,42,0.04)]"
                : "text-[#6B7280] hover:text-[#111827]"
            }`}
          >
            {opt.label}
          </button>
        );
      })}
    </div>
  );
}

export function SettingSelect({
  className = "",
  children,
  ...props
}: SelectHTMLAttributes<HTMLSelectElement>) {
  return (
    <div className="relative inline-flex items-center">
      <select
        {...props}
        className={`appearance-none h-[32px] pl-3 pr-8 rounded-[8px] bg-[#F8F9FB] hover:bg-[#F3F4F6] focus:bg-white border border-black/[0.09] text-[12.5px] text-[#111827] outline-none focus:border-[#0071E3] focus:ring-2 focus:ring-[#0071E3]/15 transition-all cursor-pointer disabled:opacity-45 disabled:cursor-not-allowed ${className}`}
      >
        {children}
      </select>
      <ChevronDown className="w-3.5 h-3.5 text-[#6B7280] pointer-events-none absolute right-2.5" />
    </div>
  );
}
