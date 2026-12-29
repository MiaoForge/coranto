<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="design/brand/svg/coranto-logo-light.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" height="56" />
  </picture>
</p>

# Coranto

[English](README.md) | [产品需求与架构文档（PRD）](docs/PRD-zh.md) | [开发与协作规范（AGENTS.md）](AGENTS.md)

**Coranto** 是一款**本地优先（Local-First）多协议开源评审与开发工作台**（Rust 本地守护进程 `corantod` + React/TypeScript 前端 + Tauri v2 薄壳 / 浏览器直连双模式），面向同时参与 Linux Kernel、LLVM/Clang、QEMU、Zephyr 等项目的系统级开源开发者，统一收纳 **Mailing List 补丁系列**（`lore.kernel.org` / `lei` / `b4` / `git send-email`）与 **GitHub PR**，以隔离 `git worktree` 为执行沙箱、以共享 ACP / CLI Provider 驱动本机已登录 Coding Agent，在严格社区护栏与人工拍板下完成「收件 → 评审 → 编译实测 → 合规回信/发包」闭环。

> **当前阶段**：M0 交互原型与 PRD v1.0 已定稿；下一步进入 M1（Rust `corantod` 底座、SQLite WAL/FTS5、`lei`/`b4`/`gh` 只读同步与 React Diff/树状悬浮讨论窗落地）。

## 核心特性

- **统一多协议收件箱与全键盘流**：采用 Arc + GitButler 混合双层侧边栏与固定主标签序（`讨论 · 改动 · 回信 · 构建`），支持 `j/k`、`[/]`、`1–4`、`r`、`⌘K`/`/`、`?`、`Esc` 全键盘导航。
- **阅读展示层与协议发送层彻底分离**：
  - **Mailing List 模式**：生成 72 列纯文本原位引述（`>`）邮件，自动对齐 `Subject: Re:`、`In-Reply-To`、`To`、`Cc`，支持 `[...]` 裁剪、`b4 trailers -u`、`b4 prep` 调序、`get_maintainer.pl`、`checkpatch.pl --strict` 与发信前 Dry-run 校验。
  - **GitHub PR 模式**：生成批量 PR Review（`Comment` / `Approve` / `Request changes`）、总体总结与按 `file:line` 挂载的独立 Review Threads。
- **自研轻 Diff 与同线多人树状悬浮讨论窗**：基于 `@tanstack/react-virtual` + `Shiki` + SVG Overlay，支持 Unified / Split / `git range-diff`、多文件树与 `Viewed` 进度，以及将社区多线程讨论与 AI Shadow Review 统一收口至右侧非交叉贝塞尔悬浮窗。
- **隔离 Worktree 验证与内嵌调试终端**：每个条目通过 `git worktree add --detach` 隔离检出，提供内联验证摘要条 + 独立「构建」节点流水线双入口，并支持 `portable-pty` + `xterm.js` 真终端接管排障。
- **共享 ACP Provider 与聚合 Agent 共识归并**：复用本机已登录 CLI（`Codex`、`OMP`、`AGY` 等）与本地 Coranto MCP Server；聚合 Agent 并发扇出后按 `(file, hunk, ±3 行)` 空间聚类，清晰区分高置信共识与真实分歧。
- **纵深防御与社区护栏四道硬闸门**：Linux `bwrap`/Landlock 写入隔离与凭据环境变量物理剥离（`GH_TOKEN`/`SSH_AUTH_SOCK`/`GPG_AGENT_INFO`/SMTP）、ACP 权限越界硬拦截、严禁 AI 伪造 `Signed-off-by:` 或无实测记录的 `Tested-by:`、绑定正文 SHA-256 的一次性人工 `approval_token` 确认，以及全链路 SQLite `audit_log`。

## 技术栈与系统架构

- **本地守护进程（`corantod`）**：Rust（`tokio`、`axum`、`sqlx` SQLite WAL + FTS5、`portable-pty`、`mail-parser`、`ts-rs`）
- **双访问模式**：`corantod` 同时托管静态前端与 HTTP/WebSocket API，支持 **Tauri v2 薄壳桌面端** 与 **浏览器直连**（含 SSH 转发远程编译机）
- **前端工程**：React 19、TypeScript、Vite、Tailwind CSS v4、Zustand、`@tanstack/react-query`、`cmdk`、`xterm.js`、`@tanstack/react-virtual`、Shiki
- **外部工具编排**：系统 `git`、`lei`、`b4`、`git send-email`、`gh`

## 仓库目录结构

```text
coranto/
├── AGENTS.md                  # 工程规范与 AI/贡献者协作指南
├── README.md                  # 项目说明（英文）
├── README-zh.md               # 项目说明（简体中文）
├── docs/
│   └── PRD-zh.md              # 产品需求与技术架构文档（v1.0）
└── design/
    └── prototype/
        ├── index.html         # M0 独立可运行交互式 HTML 原型
        └── README.md          # 原型功能说明
```

## 预览 M0 交互原型

可直接在现代浏览器打开 `design/prototype/index.html`，或在仓库根目录启动本地静态服务：

```bash
python3 -m http.server 8080
```

访问 `http://localhost:8080/design/prototype/` 即可体验双协议收件箱、Diff 与右侧树状悬浮讨论窗、分协议回信编排、作者迭代闭环、构建流水线与内嵌 Worktree 终端。

## 开源协议

本项目基于 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）开源发布。
