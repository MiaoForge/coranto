# Coranto v0.1.5

Read and write across languages with built-in API and local agent translation,
navigate Coranto with shareable browser URLs, and work in a live-updating
workbench featuring VS Code style Git decorations and inline peek diffs.

## Native reading and writing translation

Coranto now includes native translation configurable under **Settings →
Translation**, supporting direct API providers — OpenAI (via `/v1/responses`),
Google Gemini, DeepSeek, OpenRouter, Ollama, and custom OpenAI-compatible
endpoints — alongside local ACP agents. API keys are stored locally in a
mode-`0600` file and are never returned to the browser or exposed to sandboxed
agents.

Providers automatically discover available models and per-model thinking effort
levels with a 7-day local cache, and **Settings → Translation** includes an
inline preview box to try your configuration in place. In pull request
discussions, review threads, and mailing-list messages, you can toggle
paragraph-by-paragraph bilingual reading translation while keeping fenced code
blocks untouched. Comment and reply composers also support writing translation,
and all translation token usage is recorded in **Settings → AI Usage**.
[#287](https://github.com/MiaoForge/coranto/pull/287)

## Live workbench Git decorations, inline peek diff, and OS file watching

The local workbench now highlights Git status across the file explorer, open
source tabs, and editor gutter: modified (`M`), added (`A`), untracked (`U`),
deleted (`D`), and renamed (`R`) files are color-coded with status badges, and
ancestor folders display rolled-up change indicators even when collapsed. Inside
the Monaco source editor, live gutter bars and overview-ruler markers track
additions, modifications, and deletions against `HEAD` as you edit, and clicking
any gutter bar opens an inline peek diff card with change navigation and
undoable per-hunk revert.
[#289](https://github.com/MiaoForge/coranto/pull/289)

`corantod` now attaches a reference-counted OS filesystem watcher (`notify`) to
the active workbench checkout over WebSocket, filtering out high-churn build
directories (`target`, `node_modules`, `dist`, `.git/objects`) while watching
working-tree changes and `.git` metadata (`HEAD`, `index`, `refs`). External
file edits, file creations or deletions, and terminal Git commands refresh the
file tree, Git status, and open buffers automatically with zero idle polling.
[#290](https://github.com/MiaoForge/coranto/pull/290)

## Browser URL routing and updater settings

Browser navigation now stays synchronized with Coranto's History API across `/`,
`/items/<id>` (with `/diff`, `/reply`, and `/build` tab paths and queue filter
query parameters), `/settings/<section>`, and `/workbench`, updating
`document.title` to match the active view. Reloading the page preserves your
location, browser back and forward buttons work naturally, and `corantod`
serves the SPA entrypoint for application routes even when item identifiers
contain dots.
[#288](https://github.com/MiaoForge/coranto/pull/288)

Release self-updates have been fixed for desktop builds and moved into a
dedicated **Settings → Software Update** section so update status, release
notes, and install controls are easier to find.
[#286](https://github.com/MiaoForge/coranto/pull/286)

## Upgrade and installation

Supported Linux desktops running v0.1.4 can upgrade automatically via **Settings
→ Software Update → Check for updates** and **Install and restart**. Coranto
verifies the checksum signature and backs up your database before installing.

For manual installation, download the Linux x86_64 package and `SHA256SUMS` from
this release and run `sha256sum --check --ignore-missing SHA256SUMS`:

- **Desktop** — Install the DEB or RPM with your package manager, or run
  `chmod +x coranto-v0.1.5-linux-x86_64.AppImage` and open the AppImage.
- **Server** — Extract `coranto-server-v0.1.5-linux-x86_64.tar.gz`, enter the
  extracted directory and run `PATH="$PWD:$PATH" ./corantod --static-dir dist`.
  Open http://127.0.0.1:3737 locally or through SSH port forwarding.
