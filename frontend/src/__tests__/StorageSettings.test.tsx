import {QueryClient, QueryClientProvider} from "@tanstack/react-query";
import {render, screen, waitFor} from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import {afterEach, expect, it, vi} from "vitest";
import {StorageSettings} from "../components/StorageSettings";
import {apiClient} from "../api/client";

afterEach(() => { vi.restoreAllMocks(); });

it("pins without rescanning and previews whole entries before enabling cleanup", async () => {
  const user = userEvent.setup();
  const details = vi.spyOn(apiClient,"storageDetails").mockResolvedValue({
    artifact_limit_mb:0,compilations:[],limit_mb:0, managed:true, busy:false,
    trees:[{active:false,artifact_bytes:0,artifact_snapshot:"",approved:false,id:"t", title:"#5",revision:"abcdef", pinned:false, protection:"含本地修改", bytes:999, last_used_at:100}],
    caches:[{key:"cmake/abc",bytes:390000000,modified_at:100}],
  });
  const change = vi.spyOn(apiClient,"changeStorage").mockResolvedValue([]);
  render(<QueryClientProvider client={new QueryClient()}>
    <StorageSettings repos={[{id:"r",slug:"a/b",display_name:"b",protocol:"github_pr",created_at:10,updated_at:10}]}/>
  </QueryClientProvider>);
  expect(await screen.findByRole("button",{name:"移除"})).toBeDisabled();
  await user.click(screen.getByRole("button",{name:"固定"}));
  expect(await screen.findByRole("button",{name:"取消固定"})).toBeEnabled();
  expect(details).toHaveBeenCalledTimes(1);
  const input = screen.getByRole("spinbutton",{name:/缓存上限/});
  await user.clear(input);
  await user.type(input,"256");
  expect(screen.getByText(/预计回收最早的 1 项，共 390 MB/)).toBeInTheDocument();
  await user.click(screen.getByRole("button",{name:"保存"}));
  expect(change).toHaveBeenCalledTimes(1);
  await user.click(screen.getByRole("button",{name:"确认保存"}));
  await waitFor(() => expect(change).toHaveBeenCalledWith("r",{action:"limit",limit_mb:256}));
});

it("limits only approved outputs and keeps cache reads separate from compile hits", async () => {
  const user = userEvent.setup();
  const tree={active:false,artifact_bytes:6_700_000_000,artifact_snapshot:"current",approved:false,
    id:"w",title:"#5",revision:"abc",pinned:false,protection:"含忽略文件",bytes:123,last_used_at:1};
  vi.spyOn(apiClient,"storageDetails").mockResolvedValue({
    limit_mb:0,artifact_limit_mb:0,managed:true,busy:false,caches:[],
    compilations:[{label:"PR HEAD",hits:2,misses:2,reads:8,measured_at:100}],
    trees:[tree,{...tree,id:"p",title:"#6",pinned:true,artifact_snapshot:"pinned"}],
  });
  const change = vi.spyOn(apiClient,"changeStorage").mockResolvedValue([]);
  render(<QueryClientProvider client={new QueryClient()}>
    <StorageSettings repos={[{id:"r",slug:"a/b",display_name:"b",protocol:"github_pr",created_at:10,updated_at:10}]}/>
  </QueryClientProvider>);
  expect(await screen.findByText("50.0%")).toBeInTheDocument();
  expect(screen.getByText("共享读取 8 次")).toBeInTheDocument();
  expect(screen.getAllByRole("button",{name:"清理产物"})[1]).toBeDisabled();
  const input=screen.getByRole("spinbutton",{name:/产物上限/});
  await user.clear(input);
  await user.type(input,"4096");
  expect(screen.getByText(/预计清理 1 个目录，共 6.7 GB/)).toBeInTheDocument();
  await user.click(screen.getByRole("button",{name:"应用上限"}));
  expect(change).not.toHaveBeenCalled();
  await user.click(screen.getByRole("button",{name:"确认应用上限"}));
  await waitFor(()=>expect(change).toHaveBeenCalledWith("r",{action:"artifacts",limit_mb:4096,snapshots:["current"]}));
});

it("allows an attached LLVM repository to manage shared caches without granting checkout cleanup", async () => {
  vi.spyOn(apiClient, "storageDetails").mockResolvedValue({
    artifact_limit_mb: 0, compilations: [], limit_mb: 0, managed: false, busy: false,
    trees: [], caches: [{ key: "cmake/abc", bytes: 1000, modified_at: 100 }],
  });
  render(<QueryClientProvider client={new QueryClient()}>
    <StorageSettings repos={[{
      id: "r", slug: "llvm/llvm-project", display_name: "LLVM", protocol: "github_pr",
      local_git_path: "/src/llvm", created_at: 10, updated_at: 10,
    }]}/>
  </QueryClientProvider>);
  const user = userEvent.setup();
  const help = await screen.findByRole("button", {name: "共享缓存说明"});
  expect(screen.queryByRole("tooltip")).toBeNull();
  await user.hover(help);
  expect(screen.getByRole("tooltip")).toHaveTextContent(/每 24 小时检查上游 main.*每周保留最新一份，历史缓存保留 30 天/);
  await user.unhover(help);
  expect(screen.queryByRole("tooltip")).toBeNull();
  await user.click(help);
  expect(help).toHaveAccessibleDescription(/每 24 小时检查上游 main/);
  await user.keyboard("{Escape}");
  expect(screen.queryByRole("tooltip")).toBeNull();
  expect(screen.getByRole("spinbutton", {name: /缓存上限/})).toBeEnabled();
  expect(screen.queryByRole("spinbutton", {name: /产物上限/})).toBeNull();
});
