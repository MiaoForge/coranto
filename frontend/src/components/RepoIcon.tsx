import { useEffect, useRef, useState } from "react";
import { useMutation, useQuery, useQueryClient } from "@tanstack/react-query";
import { FolderGit2, Mail, ImagePlus, RotateCcw } from "lucide-react";
import { apiClient } from "../api/client";
import type { RepositoryDto } from "../generated";
import { tr } from "../i18n";
import { Menu } from "./WorkbenchControls";

const key = (id: string) => ["repo-icon", id] as const;

function useIcon(id: string) {
  return useQuery({
    queryKey: key(id),
    queryFn: ({ signal }) => apiClient.repoIcon(id, signal),
    staleTime: 60_000,
    retry: false,
    // A stale image is already visible. Re-read after the daemon's refresh.
    refetchInterval: (query) =>
      query.state.data?.source === "stale" ? 3000 : false,
  });
}

export function RepoIcon({
  id,
  protocol,
  size = 18,
}: {
  id: string;
  protocol: RepositoryDto["protocol"];
  size?: number;
}) {
  const { data } = useIcon(id);
  const [url, setUrl] = useState("");
  useEffect(() => {
    if (!data) return;
    const src = URL.createObjectURL(data.blob);
    setUrl(src);
    return () => URL.revokeObjectURL(src);
  }, [data]);
  const Fallback = protocol === "github_pr" ? FolderGit2 : Mail;
  return (
    <span
      aria-hidden
      className="relative inline-grid shrink-0 place-items-center overflow-hidden rounded-[24%]"
      style={{ width: size, height: size }}
    >
      <Fallback size={Math.min(18, size)} />
      {data && url && (
        <img
          alt=""
          src={url}
          className="absolute inset-0 size-full bg-white object-contain"
          onError={() => setUrl("")}
        />
      )}
    </span>
  );
}

export function RepoIconPicker({ repo }: { repo: RepositoryDto }) {
  const client = useQueryClient();
  const { data } = useIcon(repo.id);
  const input = useRef<HTMLInputElement>(null);
  const save = useMutation({
    mutationFn: (file: File | undefined) =>
      apiClient.setRepoIcon(repo.id, file),
    onSuccess: () => client.invalidateQueries({ queryKey: key(repo.id) }),
  });
  return (
    <div className="shrink-0">
      <input
        type="file"
        hidden
        ref={input}
        accept="image/png,image/jpeg"
        aria-label={tr("上传仓库图标")}
        onChange={(e) => {
          const file = e.currentTarget.files?.[0];
          e.currentTarget.value = "";
          if (file) save.mutate(file);
        }}
      />
      <Menu
        label={tr("仓库图标 · {0}", repo.display_name)}
        disabled={save.isPending}
        className="rounded-lg bg-slate-100 [&>button]:p-0"
        trigger={<RepoIcon id={repo.id} protocol={repo.protocol} size={36} />}
      >
        {(close) => (
          <>
            <button
              type="button"
              className="flex items-center gap-2 rounded-md hover:bg-slate-100 w-full p-2"
              onClick={() => {
                close();
                input.current?.click();
              }}
            >
              <ImagePlus size={15} />
              {tr("上传仓库图标")}
              <span className="ml-auto text-xs text-slate-500">
                PNG / JPEG · ≤ 2 MB
              </span>
            </button>
            {data?.source === "custom" && (
              <button
                type="button"
                className="flex items-center gap-2 rounded-md hover:bg-slate-100 w-full p-2"
                onClick={() => {
                  close();
                  save.mutate(undefined);
                }}
              >
                <RotateCcw size={15} />
                {tr("恢复默认图标")}
              </button>
            )}
          </>
        )}
      </Menu>
      {save.isError && (
        <p role="alert" className="text-xs text-red-600 max-w-44">
          {tr("图标更新失败，请使用不超过 2 MB、2048 × 2048 的 PNG 或 JPEG。")}
        </p>
      )}
    </div>
  );
}
