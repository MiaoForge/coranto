<h1 align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="design/brand/svg/coranto-logo-dark.svg" />
    <img alt="Coranto" src="design/brand/svg/coranto-logo-light.svg" width="260" />
  </picture>
</h1>

<p align="center"><strong>在自己的机器上评审 GitHub PR 和邮件列表补丁。</strong></p>

<p align="center">
  <a href="README.md">English</a> ·
  <a href="#快速开始">快速开始</a> ·
  <a href="#第一次评审">第一次评审</a> ·
  <a href="docs/README.md">文档</a> ·
  <a href="#参与开发">参与开发</a>
</p>

Coranto 把讨论、代码差异、测试日志和回信草稿放在同一个工作区。想跑一下别人的补丁时，
可以用独立的 Git 工作树检出改动，手头的分支和未提交的修改都能留在原处。
你可以直接用浏览器，或通过 SSH 连接远程构建机，也可以在桌面应用里评审。

**PR 自己的测试通过了，合入目标分支后还能通过吗？** Coranto 可以分别验证 PR 当前版本
和本地试合并的结果。遇到冲突，可以查看涉及的文件。测试失败时，可以对照日志和改动，
把复现步骤写成行内评论。试合并不会向目标分支推送代码。

<p align="center">
  <img alt="Coranto 评审工作台：统一收纳 GitHub PR 与邮件列表补丁、语法高亮 Diff、右侧行内讨论卡片与 Agent 指令栏" src="docs/assets/workbench-preview.png" width="100%" />
</p>

## 快速开始

macOS 请先运行 `xcode-select --install` 安装 Xcode 命令行工具。
在 Linux 或 macOS 上从源码构建，需要 Git、Rust 稳定版（1.88 或更高版本）、Node.js 22 或更高版本
以及 pnpm 10。评审 GitHub PR 时，请在运行 Coranto 的机器上安装 GitHub CLI，
用 `gh auth status` 检查当前账号。尚未登录时运行 `gh auth login`。

```sh
git clone https://github.com/MiaoForge/coranto.git
cd coranto
pnpm --dir frontend install --frozen-lockfile
pnpm --dir frontend build
if [ "$(uname -s)" = Darwin ]; then export CARGO_PROFILE_RELEASE_STRIP=none; fi
cargo build --release --locked --workspace
./target/release/corantod --static-dir frontend/dist
```

打开 **[127.0.0.1:3737](http://127.0.0.1:3737)**。守护进程在同一端口提供网页和 API。
上述命令会一并构建 Agent 会话和 Linux 沙箱所需的辅助程序。阅读代码、撰写评审草稿
都不需要配置 AI。

## 第一次评审

### GitHub PR

1. 打开 **设置 → 仓库接入**，搜索 `组织名/仓库名`，选中结果后点击 **添加仓库**。
   默认由 Coranto 自动克隆并同步主线，也可以填写已有的本地 Git 路径。
2. 在收件箱中选中仓库，输入 `#42` 这样的 PR 编号，或按标签、作者筛选。
   **与我相关** 汇集了待你评审、由你提交和你参与过的 PR。
3. 打开 PR，从 **讨论** 中的行内评论跳到 **改动**。可以并排查看修改前后的代码，
   标记已读文件，写下行内评论。
4. 在 **构建** 中准备工作树，运行构建或测试配方。引用测试结果前，先核对实际运行的
   版本和日志。
5. 在 **回信** 中编辑评审总结和行内评论。只想保留本地草稿的话，到这里就可以停下。
   准备发布时，再选择评审结论、预览内容并确认。只想单独留言，可以在讨论页选 **发评论**。

Coranto 按页获取 PR 列表，打开某个 PR 时再加载讨论和代码差异。托管仓库的工作树
共享一份 Git 对象库，准备工作树时才补齐缺少的 PR 提交。对于大型仓库，也可以先取消
自动克隆，只同步 PR 元数据。

### 邮件列表补丁

在运行守护进程的机器上安装 `lei` 和 `b4`，在设置中接入本地 Git 仓库，再到
**订阅规则** 配置邮件列表。打开补丁系列后，可以用 `range-diff` 查看相较上一版的变化。

从代码差异中选择需要回复的邮件。Coranto 会保留收件人、邮件线程头和引用上下文，
生成一封纯文本回信。发送前请先配置 `git send-email`，核对收件人并删减无关引用，
最后确认发送。

## 请 Agent 协助评审

打开 PR 后选择 **问 Agent**，例如：

> 帮我评审一下这个 PR。能在目标分支上复现原来的问题吗？哪个测试覆盖了这次修复？

在会话中查看构建步骤和日志，点击建议跳到对应代码行。你可以继续追问，也可以选择
**采纳到草稿**，再按自己的判断修改评论。采纳后内容仍在本地，发布前需要你确认。

如果想对比多个 Agent 的评审意见，可以在 **改动** 页打开 **聚合评审**，选择多个 Agent。
Coranto 会把相邻代码行上的建议归在一起，标出意见分歧和只返回了部分结果的 Agent。

以 Codex 为例，在守护进程所在机器上安装 Codex CLI 和 Agent Client Protocol（ACP）
适配器。启动 Coranto 前，请确保守护进程能通过 `PATH` 找到两个可执行文件。

```sh
npm install -g @openai/codex @agentclientprotocol/codex-acp
codex login
codex login status
codex-acp --version
```

也可以使用 `omp`、`agy`，或通过 `--generic-acp-bin` 指定其他 ACP 适配器。
macOS 上的 Agent 会话和隔离构建使用系统的 Seatbelt 沙箱。
桌面应用打包和构建依赖见 [macOS 指南](docs/deployment.md#macos)。Linux 上使用
Bubblewrap（`bwrap`）或 Landlock，托管仓库的 CMake 验证需要 Bubblewrap。
即使 Agent 在本机运行，它仍可能将代码发送给模型服务商。

## 运行方式与数据位置

| 方式 | 如何启动 |
| --- | --- |
| 本地浏览器 | 按照[快速开始](#快速开始)运行。用 `./target/release/corantod --help` 查看配置项。 |
| 远程构建机 | 在远端运行 Coranto，本机执行 `ssh -N -L 13737:127.0.0.1:3737 user@host`，然后打开 [localhost:13737](http://localhost:13737)。 |
| 桌面应用 | 安装 [Tauri 系统依赖](https://v2.tauri.app/start/prerequisites/) 和 Tauri CLI v2，然后运行 `(cd src-tauri && cargo tauri dev)`（本地打包见[部署与访问方式](docs/deployment.md)）。 |

数据库、工作树和日志默认分别位于 `~/.coranto/coranto.db`、`~/.coranto/wt/` 和
`~/.coranto/logs/`。Linux 上的托管仓库存放在 `$XDG_DATA_HOME/coranto/repositories/`，
通常是 `~/.local/share/coranto/repositories/`。通过 SSH 转发访问时，这些文件都留在远端。

## 文档

- [文档总览（英文）](docs/README.md) · [快速入门](docs/getting-started.md) · [评审工作流](docs/workflows.md)
- [AI 评审与聚合评审](docs/ai-agents.md) · [部署与访问方式](docs/deployment.md)
- [配置与数据](docs/configuration.md) · [安全与护栏](docs/security.md) · [常见问题排查](docs/troubleshooting.md)

## 参与开发

可以先阅读[协作规范](AGENTS.md)和[开放问题](https://github.com/MiaoForge/coranto/issues)。
[Rust 守护进程](crates/corantod/) 负责 Git 操作、构建和评审会话。
浏览器和 [Tauri 桌面端](src-tauri/) 共用同一套 [React 前端](frontend/)。

开发前端时，保持守护进程运行，另开终端执行 `pnpm --dir frontend dev`，
然后访问 [localhost:5173](http://localhost:5173)。

<details>
<summary>运行工作区检查</summary>

```sh
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo fmt --all -- --check
pnpm --dir frontend typecheck
pnpm --dir frontend lint
pnpm --dir frontend test
pnpm --dir frontend build
```

</details>

## 许可证

[GNU 通用公共许可证第 3 版](LICENSE)（`GPL-3.0-only`）
