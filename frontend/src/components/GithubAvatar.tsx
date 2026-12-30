import { useEffect, useState } from "react";
import { loadGithubAvatar } from "../utils/githubAvatar";

interface Props {
  name: string;
  account?: { host: string; active: boolean };
}

export function GithubAvatar({ name, account }: Props) {
  const allowed = !account || account.host.toLowerCase() === "github.com";
  const style = !account
    ? "h-6 w-6 bg-[#E0ECFF] text-[#175DA6]"
    : account.active
      ? "h-8 w-8 text-[12.5px] bg-[#EFF6FF] text-[#0071E3] ring-1 ring-[#0071E3]/20"
      : "h-8 w-8 text-[12.5px] bg-[#F1F3F6] text-[#4B5563]";
  return (
    <span aria-hidden className={`relative grid shrink-0 place-items-center rounded-full font-semibold ${style}`}>
      {name.slice(0, 1).toUpperCase()}
      {allowed && <GithubAvatarImage name={name} persist={!!account} />}
    </span>
  );
}

export function GithubAvatarImage({ name, persist }: { name: string; persist: boolean }) {
  const login = name.replace(/\[bot\]$/, "").toLowerCase();
  return /^[a-z\d-]+$/.test(login)
    ? <AvatarImage key={login} login={login} persist={persist} />
    : null;
}

function AvatarImage({ login, persist }: { login: string; persist: boolean }) {
  const [src, setSrc] = useState("");
  useEffect(() => {
    let disposed = false;
    let objectUrl = "";
    const url = `https://avatars.githubusercontent.com/${login}?s=64`;
    void loadGithubAvatar(url, persist, image => {
      if (disposed) return;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
      objectUrl = typeof image === "string" ? "" : URL.createObjectURL(image);
      setSrc(objectUrl || url);
    });
    return () => {
      disposed = true;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [login, persist]);

  return src ? (
    <img
      alt=""
      referrerPolicy="no-referrer"
      loading="lazy"
      className="absolute inset-0 h-full w-full rounded-[inherit] bg-white"
      src={src}
      onError={() => setSrc("")}
    />
  ) : null;
}
