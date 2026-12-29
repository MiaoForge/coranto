<p align="left">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="design/brand/svg/coranto-logo-light.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" height="56" />
  </picture>
</p>

# Coranto

[English](README.md) | [产品需求与架构文档（PRD）](docs/PRD-zh.md) | [访问模式对齐矩阵](docs/parity-matrix.md) | [开发与协作规范（AGENTS.md）](AGENTS.md)

**Coranto** 是一款**本地优先（Local-First）多协议开源评审与开发工作台**（Rust 本地守护进程 `corantod` + React 19 / TypeScript 前端 + Tauri v2 薄壳桌面端 / 浏览器直连双模式），面向同时参与 Linux Kernel、LLVM/Clang、QEMU、Zephyr 等项目的系统级开源开发者，统一收纳 **Mailing List 补丁系列**（`lore.kernel.org` / `lei` / `b4` / `git send-email`）与 **GitHub PR**，以隔离 `git worktree` 为执行沙箱、以共享 ACP / CLI Provider 驱动本机已登录 Coding Agent，在严格社区护栏与人工拍板下完成「收件 → 评审 → 编译实测 → 合规回信/发包」闭环。

> **当前状态**：核心工作台已实现并可投入使用，覆盖**浏览器直连**、**SSH 端口转发**和 **Tauri v2 桌面薄壳（`coranto-desktop`）**三种访问模式。外部同步、发信、本地 AI Agent 与沙箱隔离依赖本机环境（系统 CLI、本机 ACP 工具及 Linux `bwrap`/Landlock 写入隔离）。详见[环境依赖](#环境依赖)与[当前限制](#当前限制)。

## 已可用工作流

### 1. 统一双协议收件箱与仓库接入

- **自动 GitHub PR 队列**：基于 `--github-login` 本机身份识别，从已接入的 GitHub 仓库自动归类 `Authored`（我提交的）与 `To review`（待我评审）队列，并支持单条目角色覆盖。
- **收件箱检索与分诊**：支持限定词搜索、排序（`updated`、`created`、`diff_size`、`title`）、结构化筛选（`draft`、`conflict`、`checks`、评审状态、标签）、内置与自定义已保存视图及行内状态展示；数据持久化在 SQLite WAL + FTS5（含 13 个前向迁移）。
- **仓库与邮件列表接入**：支持 GitHub 仓库搜索、本地 Git 检出路径的 upstream/fork 自动识别、邮件列表按需发现订阅以及 `lei`/`b4` 拉取。

### 2. 评审工作区（四标签：讨论 · 改动 · 回信 · 构建）

- **讨论（Discussion）**：线程化评审与社区讨论，支持 `file:line` 跳转至改动视图，以及跨版本追踪评审意见的 **Author Feedback Checklist**（作者反馈清单）。
- **改动（Changes）**：基于 `@tanstack/react-virtual` 的虚拟化 Diff 查看器，支持 Unified、Split 与 `git range-diff` 视图、分批 Shiki 语法高亮、自定义文件排序、逐文件 `Viewed` 状态、右侧非交叉 SVG 贝塞尔连线讨论卡片及可撤回的 AI 建议采纳。
- **回信（Reply）**：按协议彻底分离的编排器：
  - **Mailing List**：生成单封 72 列纯文本邮件，支持可编辑原位 `>` 引述、`[...]` 上下文裁剪、`Re:` / `In-Reply-To` / `To` / `Cc` 对齐、本地 Git 身份 trailer、由守护进程实测验证的 `Tested-by:`，以及 `SeriesPrepModal`（`scripts/checkpatch.pl --strict`、`scripts/get_maintainer.pl`、cover letter 编辑与 commit 调序）。
  - **GitHub PR**：批量 PR Review（`Comment` / `Approve` / `Request changes`），支持过期 HEAD 检测与行内评论迁移。
  - **非破坏式草稿翻译**：仅生成翻译建议供人工采纳，不覆盖原有草稿，并自动剔除违规 trailer。
- **构建（Build）**：按条目创建隔离的分离式工作树（`~/.coranto/wt/<repo>/<item-id>/`），支持多步骤构建/验证配方与实时日志流、内嵌交互式 PTY 终端（`portable-pty` + `xterm.js`），以及工作树磁盘占用汇总与逐项清理。

### 3. 外发护栏与投递

- **发送前预检与闸门 3 确认**：每封邮件、补丁系列或 GitHub PR Review 发送前均执行 Dry-run 校验，并弹出人工确认窗口（`OutboundConfirmModal`），签发绑定精确载荷 SHA-256 的一次性 `approval_token`。
- **邮件与 PR 投递**：通过 `git send-email` 或 `b4 send` 发送单封回信与有序补丁系列（`git send-email` 支持重启后部分失败断点续发），通过 `gh` 提交批量 GitHub PR Review。
- **持久化历史记录**：投递与 PR Review 提交记录保存在 SQLite 中，守护进程重启后仍可在 `OutboundHistorySection` 查阅。

### 4. 本地沙箱 AI Agent 与聚合评审

- **并发 ACP Provider 发现**：通过 stdio JSON-RPC 2.0 并发探测本机 `codex`、`omp`、`agy` 及可选配置的 `generic_acp`（`--generic-acp-bin`）。
- **沙箱化 Agent 会话**：在隔离工作树中运行独立 Coding Agent 会话，采用受限上下文挂载，并剥离凭据环境变量（`GH_TOKEN`、`SSH_AUTH_SOCK`、`GPG_AGENT_INFO`、SMTP 配置）。
- **多 Agent 聚合评审（Ensemble）**：并发扇出至多个本地 Provider，经由 Coranto MCP（`coranto-mcp-stdio`）回收结构化发现，按 `(file, hunk, ±3 行)` 空间聚类区分共识与分歧，并显式披露部分/截断 Diff。
- **作者迭代闭环与闸门 1–4**：围绕勾选反馈条目自动迭代修改；OS 沙箱不可用时**失败关闭（fail-closed）**，同时强制执行 ACP 权限拦截（闸门 1）、禁止 AI 写入 `Signed-off-by:` 及无实测记录 `Tested-by:`（闸门 2）、人工 `approval_token` 确认（闸门 3）及脱敏 SQLite `audit_log` 留痕（闸门 4）。

### 5. 访问模式、桌面端、设置与可观测性

- **统一访问模式**：`corantod` 同时托管静态前端、`/api/v1/*` HTTP API 与 `/api/v1/ws` 事件流，本机浏览器直连、SSH 端口转发浏览器与 Tauri v2 桌面端完全对齐（详见[访问模式对齐矩阵](docs/parity-matrix.md)）。
- **回环安全模型**：默认 loopback 绑定启用同源自动会话，并保持严格的 `Host`/`Origin` 校验、`HttpOnly; SameSite=Strict` Cookie、`X-Coranto-Csrf` 头与 WebSocket 过期关闭（`1008`）；显式启用 `--bootstrap-secret`、`--require-bootstrap-secret` 或 `--allow-non-loopback` 时通过 `AuthGate` 校验启动令牌。
- **Tauri v2 薄壳桌面端（`coranto-desktop`）**：管理 `corantod` 子进程生命周期（`--ready-file` 就绪发现、登录 Shell `PATH` 探测、进程组回收），并打包 `corantod`、`coranto-mcp-stdio` 及 Linux 下的 `coranto-landlock-exec`。
- **设置与可观测性**：设置页包含 6 个分类（仓库接入、订阅规则、数据与备份脱敏 JSON 导出 `GET /api/v1/export`、运行日志与诊断实时查看及脱敏诊断包导出 `GET /api/v1/logs` / `GET /api/v1/logs/export`、只读守护进程与环境状态、快捷键）。`corantod`、辅助二进制、`coranto-desktop` 与前端均采用统一结构化日志，对凭据、请求头与正文严格脱敏，并在 `~/.coranto/logs/` 下写入私有滚动 JSONL 日志（支持 `--log-level`、`--log-format`、`--log-dir` 与 `RUST_LOG` 配置）。

## 当前限制

- **操作系统沙箱**：Agent 会话、作者迭代闭环及受限构建依赖 Linux `bwrap` 或 Landlock（`coranto-landlock-exec`）；沙箱不可用时将拒绝执行（fail-closed）。
- **桌面安装包**：仓库未预置 `.deb` / `.AppImage` / `.dmg` / `.msi` 安装包；打包需在目标平台安装 `cargo-tauri`，Linux 需安装 GTK / WebKit2GTK 开发库。
- **设置页只读预留**：CLI/Provider 路径、身份与 Trailer 策略及沙箱开关暂未接入设置页表单，请通过 `corantod` 启动参数或环境变量配置。

## 环境依赖

| 依赖项 | 用途 | 说明 |
| --- | --- | --- |
| Rust >= 1.88（`cargo`、`rustfmt`、`clippy`） | 构建 `corantod` 工作区与运行测试 | `Cargo.toml` MSRV |
| Node.js 22+ 与 `pnpm` 10 | 前端开发、测试与静态构建 | `frontend/package.json` |
| `git` | 上下文展开、`range-diff`、分离式工作树 | 大多数工作流必需 |
| `gh`（已登录） | GitHub PR 同步、仓库搜索、批量 Review 提交 | 仅用邮件列表时可选 |
| `lei`、`b4`、`git send-email` | 邮件列表同步、`b4 trailers`、`b4 send`、邮件/系列发送 | 仅用 GitHub PR 时可选 |
| Linux `bwrap` 或 Landlock | 沙箱化 AI Agent、作者迭代、受限构建 | 不可用时 fail-closed |
| 本机 ACP CLI（`codex`、`omp`、`agy` 或 `--generic-acp-bin`） | 单 Agent 会话、草稿翻译、Ensemble 聚合评审 | 需在本地安装并登录 |
| GTK 3 / WebKit2GTK 4.1 + `cargo-tauri` | 在 Linux 上构建/运行 `src-tauri/` 桌面端 | 详见[访问模式对齐矩阵](docs/parity-matrix.md) |

## 技术栈与系统架构

- **本地守护进程（`corantod`）**：Rust（`tokio`、`axum`、`sqlx` SQLite WAL + FTS5、`portable-pty`、`mail-parser`、`clap`、`tracing`、`ts-rs`）
- **桌面薄壳（`coranto-desktop`）**：位于 `src-tauri/` 的独立 Tauri v2 工作区（`capabilities/default.json` 仅授予 `core:default`）
- **前端工程**：React 19、TypeScript、Vite 6、Tailwind CSS v4、Zustand、`@tanstack/react-query`、`@tanstack/react-virtual`、Shiki 4、`cmdk`、`@xterm/xterm`
- **外部工具编排**：系统 `git`、`lei`、`b4`、`git send-email`、`gh`

## 快速开始

### 1. 浏览器直连模式

```bash
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
cargo run -p corantod -- --static-dir frontend/dist
```

打开 `http://127.0.0.1:3737` 即可使用。常用 `corantod` 启动参数（均支持对应 `CORANTO_*` 环境变量）：

- `--bind <addr>`（`CORANTO_BIND`，默认 `127.0.0.1:3737`）
- `--db-path <path>`（`CORANTO_DB_PATH`，默认 `~/.coranto/coranto.db`）
- `--worktree-root <path>`（`CORANTO_WORKTREE_ROOT`，默认 `~/.coranto/wt`）
- `--github-login <login>`（`CORANTO_GITHUB_LOGINS`，逗号分隔）
- `--mail-address <addr>`（`CORANTO_MAIL_ADDRESSES`，逗号分隔）
- `--generic-acp-bin <path>`（`CORANTO_GENERIC_ACP_BIN`）
- `--lei-bin` / `--b4-bin` / `--gh-bin` / `--git-bin`
- `--allow-non-loopback`、`--require-bootstrap-secret`、`--bootstrap-secret`、`--bootstrap-secret-file`、`--trusted-origin`、`--ready-file`
- `--wt-root`（`CORANTO_WT_ROOT`）、`--pty-shell`（`CORANTO_PTY_SHELL`）
- `--log-level <level>`（`CORANTO_LOG_LEVEL` / `RUST_LOG`）、`--log-format <text|json>`（`CORANTO_LOG_FORMAT`）、`--log-dir <path>`（`CORANTO_LOG_DIR`，默认 `~/.coranto/logs`）

### 2. 前端开发模式（HMR）

在一个终端启动守护进程，在另一个终端启动 Vite 开发服务器（自动将 `/api` 与 WebSocket 代理至 `CORANTO_API_TARGET`，默认 `http://127.0.0.1:3737`）：

```bash
cargo run -p corantod
pnpm --dir frontend dev
```

访问 `http://127.0.0.1:5173`。

### 3. SSH 端口转发（远程编译机）

在远程机器上以 loopback 启动 `corantod`，从本机建立 SSH 隧道后直接访问转发地址：

```bash
# 远程机器
corantod --static-dir frontend/dist --bind 127.0.0.1:3737

# 本机
ssh -L 13737:127.0.0.1:3737 <user>@<remote-host>
# 浏览器打开 http://127.0.0.1:13737 或 http://localhost:13737
```

### 4. Tauri v2 桌面端

在 Linux 上安装[访问模式对齐矩阵](docs/parity-matrix.md)中列出的 WebKit2GTK / GTK3 系统依赖及 `cargo-tauri` 后：

```bash
# 开发模式（自动启动 Vite HMR 与 corantod）
cd src-tauri && cargo tauri dev

# 打包桌面端（先将 sidecar 拷贝至 src-tauri/binaries/）
src-tauri/scripts/prepare-sidecars.sh
cd src-tauri && cargo tauri build
```

### 5. 验证与测试命令

```bash
# Rust 工作区（与 CI 一致）
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# 前端（与 CI 一致）
pnpm --dir frontend typecheck
pnpm --dir frontend lint
pnpm --dir frontend test
pnpm --dir frontend build

# Tauri 桌面薄壳（独立工作区）
(cd src-tauri && cargo fmt --all -- --check && cargo clippy --all-targets -- -D warnings && cargo test)
```

### 预览 M0 交互原型

冻结的 M0 独立 HTML 原型仍保留在 [design/prototype/index.html](design/prototype/index.html)（详见[原型说明](design/prototype/README.md)）。可直接用浏览器打开，或在仓库根目录执行 `python3 -m http.server 8080` 后访问 `http://localhost:8080/design/prototype/`。

## 仓库目录结构

```text
coranto/
├── AGENTS.md                        # 工程规范与 AI/贡献者协作指南
├── Cargo.toml                       # Rust 工作区（19 个 crate）
├── README.md                        # 项目说明（英文）
├── README-zh.md                     # 项目说明（简体中文）
├── crates/
│   ├── coranto-core/                # 共享领域模型、API DTO 与 ts-rs 导出
│   ├── coranto-cli/                 # 带超时与进程组清理的子进程执行器
│   ├── coranto-db/                  # SQLite WAL + FTS5 存储与前向迁移
│   ├── coranto-mail/                # 邮件列表 CLI 封装、解析与拉取
│   ├── coranto-github/              # GitHub CLI 封装、模型与 PR 拉取
│   ├── coranto-worktree/            # 分离式工作树、租约与 mbox 应用
│   ├── coranto-pty/                 # 内嵌交互式 PTY 会话管理
│   ├── coranto-sandbox/             # Linux bwrap / Landlock 与 coranto-landlock-exec
│   ├── coranto-build/               # 构建配方执行与工作树摘要校验
│   ├── coranto-acp/                 # 共享 ACP 客户端、并发发现与 Provider 驱动
│   ├── coranto-mcp/                 # Coranto MCP 桥接与 coranto-mcp-stdio 二进制
│   ├── coranto-ensemble/            # 多 Agent 扇出、空间聚类与共识归并
│   ├── coranto-author/              # 作者反馈迭代闭环、护栏与 b4 trailers
│   ├── coranto-guardrail/           # 路径/命令/权限校验与审计脱敏
│   ├── coranto-approval/            # 绑定 SHA-256 的一次性审批令牌
│   ├── coranto-series/              # Cover letter、调序、checkpatch 与 maintainers
│   ├── coranto-outbound-github/     # GitHub PR Review 校验与提交
│   ├── coranto-outbound-mail/       # RFC 2822 排版、b4 校验、发信与断点续发
│   └── corantod/                    # HTTP/WebSocket 守护进程与编排层
├── frontend/                        # React 19 + TypeScript + Vite 前端工程
│   ├── package.json                 # pnpm 脚本（dev/typecheck/lint/test/build）
│   ├── vite.config.ts               # Vite 代理与 Vitest 配置
│   └── src/
│       ├── api/                     # 同源 API 客户端、解码器与 WS 事件流
│       ├── components/              # 四标签工作区、弹窗、设置页与终端组件
│       ├── generated/               # ts-rs 生成的 TypeScript 契约
│       ├── hooks/                   # 快捷键 Hook
│       ├── store/                   # Zustand UI 与悬浮讨论状态
│       ├── utils/                   # Diff/连线布局、Shiki、筛选与回信编排逻辑
│       └── __tests__/               # Vitest 组件与集成测试
├── src-tauri/                       # 独立 Tauri v2 薄壳桌面端
│   ├── Cargo.toml                   # coranto-desktop crate
│   ├── tauri.conf.json              # 打包配置与 sidecar 声明
│   ├── tauri.linux.conf.json        # Linux 额外打包 coranto-landlock-exec
│   ├── capabilities/default.json    # 最小权限声明（仅 core:default）
│   ├── scripts/prepare-sidecars.sh  # 构建带 target triple 的 sidecar 二进制
│   ├── src/                         # 守护进程启停与登录 Shell PATH 探测
│   └── tests/daemon_lifecycle.rs    # 离线守护进程生命周期与对齐测试
├── design/
│   ├── brand/                       # Logo、徽标与图标资源
│   └── prototype/                   # 冻结的 M0 交互式 HTML 原型
└── docs/
    ├── PRD-zh.md                    # 产品需求与技术架构文档（v1.0）
    └── parity-matrix.md             # 桌面端 / 浏览器 / SSH 对齐矩阵
```

## 开源协议

本项目基于 [GNU General Public License v3.0](LICENSE)（`GPL-3.0-only`）开源发布。
