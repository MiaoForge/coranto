# Coranto — Frontend Prototype

Self-contained interactive desktop workbench prototype for unified **Mailing List (`lore.kernel.org` / `b4` / `lei`)** and **GitHub PR** review, isolated **Git Worktree** build/QEMU verification, and **Coding Agent (`Codex / OMP / AGY / 聚合 Agent`)** orchestration.

## Quick Start
Open `index.html` directly in any modern browser (Chrome, Firefox, Safari, Edge). No build step or local server required.

## Included Modules
- **Arc + GitButler Hybrid Sidebar**: 46px permanent icon rail + collapsible queue drawer with 2×2 pinned repo tiles, hover Snooze / Mute / Archive actions, and archived inbox view.
- **Threaded Margin Discussions**: Same-line multi-person community threads and AI Shadow Reviews unified in one right-margin floating card with non-crossing SVG Bézier connectors, tree indentation, `↩ 回复 某人` parent-highlight links, and targeted replies.
- **Protocol-Accurate Reply (`回信`)**:
  - *Mailing List*: 72-column plain-text inline-quoted (`>`) email with dynamic `In-Reply-To` / `To` / `Cc`, `裁剪无关上下文`, Trailers, and pre-send dry-run checks.
  - *GitHub PR*: Batched PR review preview (`Comment / Approve / Request changes`) + `file:line` threads.
- **Multi-File Diff & Cross-Review**: Collapsible file tree with per-file `已阅 (Viewed)` tracking, Unified / Split / `git range-diff` switcher, top/bottom context expansion, hover `+` single/multi-line manual comments, and Multi-Agent Consensus vs. Divergence comparison.
- **Author Iteration Loop & Publish Preflight**: Reviewer feedback checklist with Agent auto-fix & version bump (`v3 → v4`), `b4 trailers -u` collector, Cover Letter & Series commit reorder (`↑/↓`), `get_maintainer.pl`, and `checkpatch.pl --strict`.
- **Dual Build Verification & Embedded Worktree Terminal**: Clickable inline verification strip under the Patch header + full AI execution node pipeline + interactive embedded Worktree terminal.
- **Keyboard Flow & Persistence**: `j/k` (switch items), `[/]` (switch patches), `1–4` (switch tabs), `r` (reply), `⌘K` / `/` (command palette), `?` (shortcuts), plus `localStorage` draft persistence and JSON export.
