import { tr } from "../i18n";
import { useState, type FormEvent } from "react";
import { Lock } from "lucide-react";
import { BrandAppIcon } from "./BrandMark";

interface AuthGateProps {
  onSignIn: (bootstrapSecret: string) => Promise<void>;
}

export function AuthGate({ onSignIn }: AuthGateProps) {
  const [secret, setSecret] = useState("");
  const [submitting, setSubmitting] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const handleSubmit = async (e: FormEvent<HTMLFormElement>) => {
    e.preventDefault();
    const trimmed = secret.trim();
    if (!trimmed) {
      setError(tr("请输入启动令牌（bootstrap secret）"));
      return;
    }
    setSubmitting(true);
    setError(null);
    try {
      await onSignIn(trimmed);
      setSecret("");
    } catch (err) {
      setError(err instanceof Error ? err.message : tr("会话验证失败"));
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <div className="fixed inset-0 z-50 bg-black/[0.16] backdrop-blur-sm flex items-center justify-center p-4">
      <form
        onSubmit={(e) => void handleSubmit(e)}
        className="raycast-glass animate-pop w-full max-w-[400px] rounded-[14px] p-6"
      >
        <div className="flex items-center gap-2.5 mb-3">
          <BrandAppIcon
            className="w-[34px] h-[34px] rounded-[9px] shadow-[0_2px_6px_rgba(0,0,0,0.16)] shrink-0"
            aria-label="Coranto"
          />
          <div>
            <h2 className="text-[15px] font-semibold text-[#1D1D1F]">
              {tr("连接本地 corantod")}
            </h2>
            <p className="text-[11.5px] text-[#6E6E73]">
              {tr("会话凭证仅存放在 HttpOnly Cookie 与内存中")}
            </p>
          </div>
        </div>

        <label
          htmlFor="bootstrap-secret-input"
          className="block mt-4 mb-1.5 text-[12px] font-medium text-[#1D1D1F]"
        >
          Bootstrap Secret
        </label>
        <div className="relative">
          <Lock className="w-3.5 h-3.5 text-[#86868B] absolute left-3 top-1/2 -translate-y-1/2" />
          <input
            id="bootstrap-secret-input"
            type="password"
            autoComplete="off"
            value={secret}
            onChange={(e) => setSecret(e.target.value)}
            placeholder={tr("粘贴 corantod 启动时生成的令牌")}
            className="w-full h-[36px] pl-9 pr-3 rounded-[8px] bg-white border border-black/[0.10] text-[13px] font-mono-code text-[#1D1D1F] outline-none focus:border-[#0071E3]"
          />
        </div>

        {error && (
          <p role="alert" className="mt-2.5 text-[12px] text-[#CF222E]">
            {error}
          </p>
        )}

        <button
          type="submit"
          disabled={submitting}
          className="mt-5 w-full h-[36px] rounded-[8px] bg-[#1D1D1F] hover:bg-[#323236] text-white text-[13px] font-medium transition-colors cursor-pointer disabled:opacity-60"
        >
          {submitting ? tr("正在建立会话…") : tr("登录工作台")}
        </button>
      </form>
    </div>
  );
}
