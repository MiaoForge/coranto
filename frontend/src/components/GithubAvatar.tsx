import { useState } from "react";

export function GithubAvatar({ name }: { name: string }) {
  const [failed, setFailed] = useState("");
  const login = name.replace(/\[bot\]$/, "");
  return (
    <span
      aria-hidden
      className="relative grid h-6 w-6 shrink-0 place-items-center rounded-full bg-[#E0ECFF] font-semibold text-[#175DA6]"
    >
      {name.slice(0, 1).toUpperCase()}
      {failed !== login && /^[a-z\d-]+$/i.test(login) && (
        <img
          key={login}
          alt=""
          referrerPolicy="no-referrer"
          loading="lazy"
          className="absolute inset-0 h-full w-full rounded-full bg-white"
          src={`https://avatars.githubusercontent.com/${login}?s=64`}
          onError={() => setFailed(login)}
        />
      )}
    </span>
  );
}
