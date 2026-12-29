# Coranto 产品需求与技术架构文档（PRD v1.0）

**版本**：v1.0

**日期**：2026-12-27

**产品形态**：本地优先（Local-First）多协议开源评审与开发工作台（Rust 本地守护进程 + React/TS 前端 + Tauri v2 薄壳 / 浏览器直连双模式）

## 1. 产品背景与核心定位

系统级开源开发者（同时参与 Linux Kernel、LLVM/Clang、QEMU、Zephyr 等项目）长期面临三类割裂：

1. **协议割裂**：Mailing List（`lore.kernel.org` / `lei` / `b4` / `git send-email`）与 GitHub PR 的阅读、讨论、回复与版本迭代模型完全不同，工具链碎片化严重。

2. **验证割裂**：拉取补丁、建隔离 `git worktree`、跑增量编译、启动 QEMU 实机/Lockdep/Lit 回归测试与回填 `Tested-by:` 之间来回切终端，打断评审上下文。

3. **AI 接入割裂与合规风险**：通用聊天窗无法把 Coding Agent（`Codex`、`OMP`、`AGY` 等）的评审与验证结果精准落位到 Diff 行和构建节点，且极易触碰社区 AI 规范红线（如 Linux 内核禁止 AI 代签 `Signed-off-by` 或自动发信）。

**Coranto 的定位**：一套面向开源贡献者的本地控制平面，统一收纳 **Mailing List 补丁系列** 与 **GitHub PR**，以 **隔离 Worktree** 为执行沙箱、以 **ACP / CLI Provider** 驱动本机已登录的 Coding Agent，严格遵循社区协议与人工拍板红线完成「收件 → 评审 → 编译实测 → 合规回信/发包」全闭环。

## 2. 设计原则与界面骨架

### 2.1 视觉与交互北极星

* **原生桌面克制质感**：参考 Apple / macOS Sequoia / Raycast / Craft，暖白与浅灰底色、清晰留白、低噪点排版；轻量毛玻璃（`backdrop-filter`）仅用于瞬态浮层（`⌘K` 命令面板、发包/设置弹窗与底部 Coding Agent 悬浮栏），正文与代码区保持纯白高对比度。

* **拒绝无效壳层**：不设总览 Dashboard 首页、不做嵌套卡片盒、不用花哨彩虹徽章、右下角保持完全留空。

### 2.2 信息架构（Arc + GitButler 混合双层侧边栏）

* **最左 46px 常驻极窄图标轨（GitButler 风格）**：承载视图切换（全部信箱 / 待我评审 / 我提交的）、`⌘K` 命令面板、发包与 Cover Letter 编排；底部承载 Worktree 管理（带构建状态灯）、仓库/守护设置与 `?` 快捷键速查。

* **紧邻 248px 可折叠队列抽屉（Arc 风格）**：

  * 顶部 **2×2 半透明固定仓库瓷砖**（如 `Linux / LLVM / QEMU / Zephyr`），带协议图标、待处理计数与状态灯，点击即过滤。

  * 下方为干净补丁队列（抬起纯白选中卡片），悬停浮出 **稍后（Snooze）/ 静音（Mute）/ 归档（Archive）** 快捷操作，底部提供「已归档条目」切换与一键恢复。

* **主工作区悬浮纯白画布**：

  * 顶部主分段切换顺序固定为：**`讨论 · 改动 · 回信 · 构建`**。

  * 底部居中常驻毛玻璃 **Coding Agent 悬浮输入栏**（左侧 `+` 挂载上下文：`当前 Diff / Worktree 日志 / v2→v3 变更 / 仓库符号索引`；右侧切换 `Codex / OMP / AGY / 聚合 Agent`；运行中显示实时进度条并支持随时「停止」中断）。

## 3. 核心功能需求（FR-1 \~ FR-7）

### FR-1 统一收件箱、订阅过滤与全键盘流

* 支持同时接入 Mailing List（通过 `lei` 关键词/子系统查询规则订阅）与 GitHub 仓库 PR。

* 支持桌面端全键盘导航：`j/k` 切换条目、`[`/`]` 切换补丁/文件、`1–4` 切换标签页、`r` 直达回信、`⌘K` 或 `/` 唤起命令面板、`?` 查看快捷键、`Esc` 关闭浮层。

* 未发草稿、已阅状态与构建配方本地自动持久化，支持 JSON 导出备份。

### FR-2 「讨论」页与作者迭代闭环

* **邮件与评论线程**：支持「对话树 / 时间序」切换、单条消息折叠/展开、针对任意楼层定点回复；正文中的 `file:line` 引用自动识别为可点击链接，点击直接跳到「改动」页并闪光定位对应代码行。

* **「我提交的」作者迭代闭环**：

  * 自动汇总审稿人意见与 CI 失败项为可勾选的 **待办 Checklist**。

  * 支持点击 **「让 Agent 按意见改代码并升版」**：在隔离 Worktree 中按意见修改代码、复测验证、推进版本（如 `v3 → v4` 或 `Commit #3 → #4`）并自动生成 Changelog，一键带入回信或 Cover Letter。

* **Mailing List Trailers 收集**：提供 **`b4 收集 Trailers`**（对应 `b4 trailers -u`），扫描社区讨论自动收集 `Reviewed-by / Acked-by / Tested-by` 并回填到本地 commit。

### FR-3 「改动」页（高阶 Diff 与同线多人树状悬浮讨论窗）

* **Diff 基础规范**：单列简洁行号（删除行以淡红显示旧行号，新增/上下文显示新行号）、严格先删后增 Unified Diff 顺序。

* **视图与导航**：

  * 支持 **统一（Unified）/ 并排（Split）/ `git range-diff`** 三种视图切换。

  * 支持点击展开 hunk 上下被折叠的文件上下文。

  * 支持可折叠 **多文件树导航**（按目录展示文件名与 `+add/-del`）及逐文件 **「已阅（Viewed）」** 勾选进度。

* **人工行内评论**：悬停任意代码行左侧槽位出现 `+` 按钮，支持单行评论与 `Shift+Click` /「+ 扩展 1 行」多行范围评论，内置「中文转 72 列英文」辅助。

* **同线多人树状悬浮讨论窗 + AI Shadow Review**：

  * 同一行及相近上下文的多人社区讨论与未决 AI Shadow Review **统一收口到代码右侧空白区的同一个悬浮窗中**，通过按行号排序、不交叉的 SVG 贝塞尔弧线连到目标代码行。

  * 悬浮窗内采用**树状缩进 + 左侧纵线 + `↩ 回复 某人` 标签**清晰呈现回复关系；悬停或点击 `↩ 回复 …` 自动高亮原楼层；每条发言支持直接点「回复」定点插入该分支。

  * 点击 AI 建议的 **「采纳到草稿」** 后，该建议立即从右侧悬浮窗移出，落位到对应代码行下方成为可编辑行内草稿（支持随时退回悬浮窗）。

### FR-4 严格按协议分流的「回信」与发包编排

* **阅读展示层与协议发送层彻底分离**：

  * **Mailing List 模式（如 `linux-kernel`、`qemu`）**：

    * 卡片宽度收紧至 `max-w-[1040px]`（左侧约 `700px` 贴合 72 列等宽字符 + 淡标尺线，右侧 `340px` 原生检查器）。

    * 生成单封带 `Subject: Re:`、`In-Reply-To`、`To`、`Cc` 的 72 列纯文本原位引述邮件。

    * 从右侧悬浮讨论窗回复某人（如 Palmer Dabbelt）时，**不加 `@Author:` 前缀、不往左侧 Diff 塞多余行内框**，而是自动将 `In-Reply-To` 指向对方 `Message-ID`、`To` 切至对方，正文按标准 `>` 引述其原话并紧跟纯文本回复。

    * 支持勾选「裁剪无关上下文（`[...]`）」、可选底部整体附言、Trailers 勾选（受社区规范锁定保护）与发信前 Dry-run 校验。

  * **GitHub PR 模式（如 `llvm-project`、`zephyr`）**：

    * 切换为批量 PR Review 预览视图：`Comment / Approve / Request changes`、顶部总体总结（中文实时转英文）与按 `file:line` 挂载的独立 Review Threads（保留 `@mention`）。

* **发包与 Cover Letter 编排**：支持撰写 Cover Letter、由 Agent 整理跨版本 Changelog、**补丁系列 Commit `↑/↓` 调序（`b4 prep`）**、`get_maintainer.pl` 自动解析 To/Cc 收件人列表，以及 `checkpatch.pl --strict` 发包前预检。

### FR-5 双重构建验证展示与 Worktree 调试接管

* **双入口展示**：

  * **当前页内联摘要条**：在「讨论 / 改动 / 回信」标题下方常驻一行可点击的精简验证结果条（如 `编译通过 · QEMU 4-hart 通过 · Lockdep 需确认`），点击任意项直达「构建」页并展开对应节点日志。

  * **独立「构建」页**：顶部展示结构化多维验证结果与 AI 归因，下方以纵向节点流水线呈现 Agent 执行的每一步（默认收起通过节点日志、自动展开异常节点），支持一键附带验证结论或失败归因到回信。

* **Worktree 管理与内嵌终端**：

  * Worktree 管理弹窗支持查看各隔离目录磁盘占用、一键清理旧目录、编辑各仓库编译与 QEMU/Lit/Twister 配方。

  * 「构建」页支持一键展开 **内嵌 Worktree 调试终端**（预设常用诊断命令芯片 + 交互式命令输入），用于验证失败时手动接管排障。

### FR-6 多 Coding Agent 适配（参考 T3 Code + ACP）与聚合共识归并

* **Provider 架构（共享 ACP + 薄 Driver）**：参考开源项目 **T3 Code** 的本地控制平面模式，复用本机已安装与登录的 CLI（`Codex`、`OMP`、`AGY` 等），不转售 token、不重写 Agent Loop：

  * 默认通过一套共享 **ACP（Agent Client Protocol）Client**（JSON-RPC over stdio）驱动支持 ACP 的 CLI 与 Adapter（如 Antigravity ACP、`@agentclientprotocol/codex-acp`、Kiro、Gemini CLI）。

  * 保留极薄的 Driver 边界处理原生协议差异、权限模式映射与桌面端 login-shell `PATH`/鉴权状态探测。

  * 由守护进程暴露轻量 **本地 Coranto MCP Server**（提供 `emit_review_comment` / `report_build_result`），确保不同 Agent 稳定回传结构化行内批注与构建节点。

* **聚合 Agent（Ensemble）共识归并**：

  * `并发扇出（带独立超时与部分降级） → 按 (file, hunk, ±3行) 锚点空间聚类 → 规则+轻量结构化裁判归并 → 噪音降权`。

  * 清晰区分 **三方高置信共识**（支持一键采纳到草稿）与 **有效分歧**（保留各方立场交由人工拍板），自动过滤无源码证据的纯风格噪音。

### FR-6a 托管仓库与本地评审生命周期

用户可通过 GitHub URL、仓库标识或搜索结果接入项目。默认由 Coranto 管理代码，
也可选择仅同步元数据或指定已有本地路径。已有接入方式保持不变。
详细设计见[仓库与评审环境](managed-repositories-zh.md)。

1. **共享仓库**。首次同步自动克隆默认分支，后续增量更新。准备 PR 工作树时按需
   获取对应提交，验证版本后再检出。同步和准备仅从上游读取数据。
2. **浏览与筛选**。默认只取最近更新的开放 PR 首页，含草稿，按需加载更多。
   「与我相关」位于「全部信箱」上方。完整同步请求当前用户评审、当前用户提交和参与的
   开放 PR，合并去重，用行内标记区分关系。单仓库支持远端标签、作者、草稿、评审、
   CI、标题检索和时间排序。路径、冲突、改动规模排序与本地状态基于已缓存数据。
   右下角显示当前任务和阶段，允许停止，已保存的页面和草稿不受影响。
   列表只取摘要和文件名。选中 PR 时按需获取讨论与 Diff，复用本地 SQLite 缓存。
   评审或手动准备工作树时才获取 PR 的 Git 对象。
3. **工作树生命周期**。每个活跃条目有独立的工作树、会话和草稿。切换时复用，
   更新和回收前保护未提交修改及运行中任务。
4. **集成验证**。分别报告 PR HEAD 验证与应用到当前目标分支的结果，保留共同祖先、
   目标提交和冲突证据。邮件补丁依照原协议在选定基线上应用。
5. **自主评审**。识别用户评审意图，检查项目规范和构建配置，优先使用用户确认的
   配方。完整 PR 评审中，Agent 可按改动自主规划构建、测试和复现，调用
   `run_verification` 提交单步命令，通过 `wait_verification` 收取长任务结果。
   守护进程核对版本并在无网络沙箱内执行，记录命令、日志和退出状态，停止会话时
   取消任务。区分系统工具对照、PR HEAD 实测与合并验证。Agent 自拟命令不授予
   `Tested-by` 资格。静态评审和 Ensemble 不暴露执行工具。
   托管 CMake 项目可由 Agent 通过 `verify_cmake` 指定目标与测试。首次使用时先预编译
   锁定的目标分支提交，PR 与合并树只读复用项目级缓存，分开记录命中数与测试结果。
6. **缓存与回收**。按工具链、架构、配置和信任边界复用依赖与编译缓存，隔离可写
   构建目录。支持容量上限、磁盘预检和闲置回收。
7. **并发调度**。按可用 CPU、内存与磁盘调度多条评审，支持排队、取消和恢复。

所有阶段均保留 FR-7 对外发送、权限和审计约束。创建仓库副本、拉取代码、运行测试
或采纳建议均不授权向上游写入。

### FR-6b 项目存储与版本更新

详见[项目存储与版本更新设计](storage-updates-zh.md)。

* 队列底部固定显示轻量悬浮短条。当前仓库或全部仓库的 Git 数据、工作树源码、
  构建产物、共享缓存和元数据按分类估算，点击展开明细。统计与同步解耦，不对外部仓库递归扫描。
  从明细进入存储管理，允许固定与手动移除工作树。按仓库分别设置共享缓存和构建产物上限，
  默认关闭自动回收。保护租约、固定项和未经确认的目录。允许在隔离沙箱验证
  LLVM 编译缓存复用，分开显示试编和完整评审历史。
* 有适用更新时，左下角设置上方显示更新按钮。点击下载，原位显示环形进度，
  校验成功后切换为重启按钮。再次点击才重启并安装，保护运行中任务和本地数据。
  设置页提供手动检查、自动检查与下载偏好。桌面端使用签名包，浏览器与 SSH
  展示服务端升级信息，源码部署仅提醒。

### FR-7 隔离 Worktree 与社区护栏硬拦截（Defense in Depth）

* **OS 级沙箱与凭据隔离**：每个条目在 `~/.coranto/wt/<repo>/<item-id>/` 下通过 `git worktree add --detach` 隔离检出；Linux 下通过 `bwrap`（Bubblewrap）或 Landlock 将 Agent 可写范围硬限制在当前 Worktree 与临时目录，并物理剥离 `GH_TOKEN`、`SSH_AUTH_SOCK`、`GPG_AGENT_INFO` 及 SMTP 配置。

* **ACP Permission 拦截 + Rust 四道硬闸门**：

  1. **ACP 权限回调拦截**：Worktree 内读代码/编译/QEMU 自动放行；任何越出 Worktree 路径、`git send-email`、`git push`、`git commit -S` 调用直接硬拒绝。

  2. **署名与 Trailer 校验**：硬拦截 Agent 擅自写入 `Signed-off-by:` 或无本地实测记录的 `Tested-by:`。

  3. **协议预检与人工拍板令牌**：所有对外发送必须携带前端人工点击确认签发的一次性 `approval_token`（绑定正文 SHA-256 哈希）。

  4. **全链路审计日志**：SQLite `audit_log` 记录所有 AI 建议、聚合投票、人工改写与发信 Dry-run 快照。

## 4. 长期技术栈与系统架构（已敲定）

| 层级 | 选型方案 | 选型理由 | 
| ----- | ----- | ----- | 
| **本地守护进程 (`corantod`)** | **Rust**（`tokio` + `axum` + `portable-pty` + `mail-parser` + `ts-rs`） | 低常驻内存（\~15–30MB）、单二进制无运行时依赖漂移；子进程组清理、PTY 与 Linux `bwrap` 沙箱控制极稳；`ts-rs` 自动导出 `.d.ts` 保持前后端强类型一致。 | 
| **服务与访问模式** | **`corantod` 自带静态前端托管 + WebSocket API** | 同时支持 **Tauri v2 薄壳桌面端** 与 **浏览器直连（含 SSH 转发远程编译机）**，规避 Linux WebKitGTK 边缘问题并天然支持远程开发机。 | 
| **前端工程** | **React 19 + TypeScript + Vite + Tailwind CSS v4** | 与当前原型无缝衔接；状态用 `Zustand` + `@tanstack/react-query`，命令面板用 `cmdk`，终端用 `xterm.js`。 | 
| **Diff 与悬浮线程引擎** | **自研轻组件**（`@tanstack/react-virtual` + `Shiki` + SVG Overlay） | 避免 Monaco DiffEditor 过重封装，完整支撑单列行号、行内草稿与右侧非交叉贝塞尔悬浮讨论窗。 | 
| **本地存储** | **SQLite（WAL 模式 + FTS5 全文检索，`sqlx`）** | 存邮件线程树、PR 缓存、Worktree 状态、草稿、已阅进度与审计日志。 | 
| **外部工具编排** | 系统 **`git` / `lei` / `b4` / `git send-email` / `gh`** | 复用成熟开源基础设施，不重复造协议轮子，避免 `libgit2` 与 `b4`/worktree 锁冲突。 | 

## 5. 分阶段落地路线（Roadmap）

* **M0（前端原型定稿，已完成）**：交互原型 `design/prototype/index.html` 完整覆盖 FR-1 \~ FR-6 的 UI 与交互闭环。

* **M1（`corantod` 底座 + 只读双协议收件箱）**：搭建 Rust `corantod`（`axum` + `sqlx` SQLite + `ts-rs`）、接入 `lei` / `b4` / `gh` 拉取真实数据、React 前端迁移与自研 Diff + 树状悬浮讨论窗落地。

* **M2（隔离 Worktree + 共享 ACP Provider + 护栏闸门）**：实现 `git worktree` 生命周期、`portable-pty` + `xterm.js` 真终端、Rust 共享 `AcpClient` + Coranto MCP Server、`bwrap` 沙箱与四道硬拦截闸门。

* **M3（聚合 Agent + 作者迭代与真实发包）**：落地多 Agent 并发共识/分歧归并、Author 自动改代码升版流、`b4 trailers -u` / `b4 send` / GitHub 批量 Review 提交与 Tauri v2 桌面打包。