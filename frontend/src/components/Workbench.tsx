import { RepoIcon } from "./RepoIcon";
import { useState } from "react";
import { useMutation, useQueryClient } from "@tanstack/react-query";
import {
  Check,
  ChevronDown,
  FolderGit2,
  Loader2,
  Plus,
  X,
} from "lucide-react";
import { apiClient } from "../api/client";
import { queryKeys } from "../api/ws";
import { tr } from "../i18n";
import type {
  RepositoryDto,
} from "../generated";
import { Menu } from "./WorkbenchControls";
import { useWorkbenchLayout } from "../store/workbenchLayout";
import { LocalPanel } from "./workbench/LocalPanel";
import { button, control, primary } from "./workbench/workbenchShared";

export function Workbench({ repos }: { repos: readonly RepositoryDto[] }) {
  const client = useQueryClient();
  const local = repos.filter((r) => r.local_git_path && !r.managed);
  const id = useWorkbenchLayout((s) => s.repoId);
  const setId = (repoId: string) => useWorkbenchLayout.setState({ repoId });
  const repo = local.find((r) => r.id === id) ?? local[0];
  const [adding, setAdding] = useState(false);
  const [path, setPath] = useState("");
  const [slug, setSlug] = useState("");
  const connect = useMutation({
    mutationFn: async () => {
      const info = await apiClient.inspectLocalRepo({ local_git_path: path });
      const name = slug.trim() || info.upstream_slug || info.detected_slug;
      if (!name) throw Error(tr("请填写仓库标识"));
      const existing = repos.find((r) => r.slug === name);
      if (
        existing?.local_git_path &&
        existing.local_git_path !== info.local_path
      )
        throw Error(tr("仓库已绑定其他路径，请在设置中修改"));
      const result = existing
        ? await apiClient.updateRepo(existing.id, {
            local_git_path: info.local_path,
            clear_local_git_path: false,
            clear_pinned_slot: false,
          })
        : await apiClient.createRepo({
            slug: name,
            display_name: name.split("/").at(-1) || name,
            protocol: info.suggested_protocol,
            local_git_path: info.local_path,
          });
      await client.invalidateQueries({ queryKey: queryKeys.repos });
      setId(result.id);
      setAdding(false);
      setPath("");
      setSlug("");
    },
  });
  const form = (
    <form
      className="space-y-2"
      onSubmit={(e) => {
        e.preventDefault();
        connect.mutate();
      }}
    >
      <input
        required
        className={control + " w-full"}
        placeholder="~/workspace/owner/repo"
        aria-label={tr("本地 Git 路径")}
        value={path}
        onChange={(e) => setPath(e.target.value)}
      />
      <input
        className={control + " w-full"}
        placeholder={tr("仓库标识（自动检测）")}
        value={slug}
        onChange={(e) => setSlug(e.target.value)}
      />
      <button className={primary + " w-full"} disabled={connect.isPending}>
        {connect.isPending ? (
          <Loader2 className="animate-spin" size={15} />
        ) : (
          <FolderGit2 size={15} />
        )}
        {tr("接入本地仓库")}
      </button>
      {connect.error && (
        <p role="alert" className="text-red-700 break-words">
          {connect.error.message}
        </p>
      )}
    </form>
  );
  if (!repo)
    return (
      <main className="canvas-sheet flex-1 grid place-content-center gap-3 text-ui-sm [&>form]:w-[min(22rem,55vw)]">
        <FolderGit2 size={32} className="text-blue-500" />
        <h1 className="font-semibold text-lg">{tr("工作台")}</h1>
        {form}
      </main>
    );
  return (
    <LocalPanel key={repo.id} repo={repo}>
      <Menu
        label={tr("本地仓库")}
        className="flex-1"
        trigger={
          <>
            <RepoIcon key={repo.id} id={repo.id} protocol={repo.protocol} size={20} />
            <span className="font-semibold truncate text-ui" title={repo.slug}>
              {repo.display_name}
            </span>
            <ChevronDown size={14} />
          </>
        }
      >
        {(close) => (
          <>
            {local.map((r) => (
              <button
                className={button + " w-full !justify-start"}
                key={r.id}
                onClick={() => {
                  setId(r.id);
                  close();
                }}
              >
                <RepoIcon id={r.id} protocol={r.protocol} />
                <span className="truncate">{r.slug}</span>
                {repo === r && <Check size={14} />}
              </button>
            ))}
            <button
              className={
                button + " w-full !justify-start border-t border-black/5"
              }
              onClick={() => setAdding(!adding)}
            >
              {adding ? <X size={14} /> : <Plus size={14} />}
              {tr("接入本地仓库")}
            </button>
            {adding && form}
          </>
        )}
      </Menu>
    </LocalPanel>
  );
}
