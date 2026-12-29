# T3 Code 如何列出和筛选 GitHub PR

以下结论针对 T3 Code 的 PR 列表页，源码链接固定到本次查看的版本。
文中的选项不能直接当成 Coranto 已支持的功能。

## 从仓库到首屏

1. [列表页][page]每页显示 99 条，用第 100 条判断能否继续加载。
   部分加载路径会把请求上限扩到 500 条，这不是仓库的 PR 总数限制。
   [可见行][visible]进入视口后再批量补充变更行数。
2. [GitHub 适配器][search]把仓库、状态、参与关系、文本和筛选条件组成
   GraphQL 搜索，默认按最近更新返回。[单仓库翻页][paging]使用更新时间上界，
   记录同一时间戳已经看到的 PR，避免在页边界重复展示。
   搜索服务出错或索引缺失时，无文本、无游标的首屏可回退到仓库 PR 连接，
   按创建时间倒序扫描，最多检查 1,000 条。回退结果不保证覆盖整个仓库。
3. [客户端缓存][cache]按环境和查询范围恢复列表，保留最近 8 个范围，
   每个环境最多持久化 99 条记录。逐行判断 5 分钟新鲜期，CI 和元数据分别计时。

## 标签从哪里来

- [列表查询][listing]非简略模式每条取前 20 个标签，包括名称、颜色、描述。
  [详情][detail]最多取 100 个。只汇总当前页会漏掉尚未出现的标签。
- [仓库标签查询][labels]单独读取 repository.labels，按名称升序返回至多 100 个
  名称和颜色，允许传入搜索词。输入后[等待 250 毫秒][menu]再查。
  [合并候选][combine]时忽略大小写，保留本地已见和已选的颜色。
  因此即使首屏没有 clang:frontend，仍能按名称查找它。

## 七种排序

[排序逻辑][sort]作用于已加载的各组。新增和删除行数相加才是变更规模。
[优先级][tiers]与 GitHub 上的合并权限是两件事。

| 排序 | 规则 |
| --- | --- |
| 合并就绪度（默认） | CI 通过且已批准、CI 通过、其他开放项含草稿、非开放项、冲突。同档优先有统计的、小的、最近更新的 |
| 等我处理 | 我提交的优先冲突、要求改动、CI 失败、草稿。待我评审的优先开放项。普通其他组保持原序 |
| 最近更新 | 保留服务端返回顺序 |
| 最新创建 / 最早创建 | 按创建时间降序 / 升序 |
| 最大 / 最小 | 按变更规模降序 / 升序，未知靠后 |

搜索文本非空时，前两种优先级排序让位于搜索结果顺序。

## 筛选与输入

[范围][scope]包括全部、请求我评审、我提交的，状态包括开放（默认）、已关闭未合并、
已合并、全部。另可按项目、作者、标签、草稿、评审结论与检查结果筛选。
[查询解析器][parser]只支持一部分 GitHub 语法。

| 输入示例 | 含义 |
| --- | --- |
| `label:clang:frontend label:clang:modules` | 同时具有两个标签，菜单多选也采用交集，最多 10 个 |
| `label:clang:frontend,clang:modules -label:wip` | 任一标签，排除 wip |
| `label:"good first issue" author:@me` | 带空格的标签和当前作者 |
| `is:draft`、`-is:draft`、`draft:true`、`draft:false` | 仅草稿或排除草稿，默认不限 |
| `review:approved`、`review:changes_requested`、`review:required`、`review:none` | 批准、要求改动、需评审、无结论 |
| `status:success`、`status:failure` | 对应 `checks:passing`、`checks:failing`，默认不限 |

输入的单值条件覆盖菜单值，标签与菜单合并。不要依赖 `status:pending`、
`assignee:`、`base:`、`repo:` 或 `sort:`。用状态控件选择开放或已关闭。

## 对 Coranto 的建议

保留 SQLite 全量后台同步，同时允许用户对尚未同步的范围直接远端搜索。
标签候选用仓库查询补全。行数未知时不要按零行处理。像 LLVM 这种大仓库，
先按标签缩小范围再批量补行数，并标明现有统计覆盖多少条，避免把局部排序误当全局。

[page]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/PullRequestsPage.tsx#L168
[visible]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/PullRequestsPage.tsx#L934
[menu]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/PullRequestListFilters.tsx#L311
[combine]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/PullRequestListFilters.tsx#L444
[sort]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/pullRequestList.logic.ts#L736
[scope]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/components/pullRequest/pullRequestListOptions.ts#L20
[search]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/source-control-github/src/server/GitHubPullRequestApi.ts#L1230
[paging]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/source-control-github/src/server/GitHubPullRequestApi.ts#L2774
[listing]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/source-control-github/src/server/pullRequestListings.graphql#L81
[detail]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/source-control-github/src/server/pullRequestReads.graphql#L181
[labels]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/source-control-github/src/server/pullRequestReads.graphql#L937
[cache]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/apps/web/src/state/pullRequests.ts#L216
[tiers]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/client-runtime/src/threadPullRequests.ts#L92
[parser]: https://github.com/pingdotgg/t3code/blob/0c0e2b4e0c8f38a6cc44332e3be937a91452e5f2/packages/client-runtime/src/pullRequestQuery.ts#L1
