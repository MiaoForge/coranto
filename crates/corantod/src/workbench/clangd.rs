//! Narrow LSP client. Browsers can submit an open document, never arbitrary
//! JSON-RPC, server arguments, compiler paths or filesystem URIs.
use super::*;
use coranto_acp::{find_executable_in_path, resolve_provider_executable};
use coranto_sandbox::{
    probe_sandbox_cached, PreparedSandbox, SandboxConfig, SandboxProbe, SandboxSpec, SanitizedEnv,
};
use serde_json::{json, Value};
use std::{ffi::OsStr, io, num::NonZeroUsize, process::Stdio, sync::Arc, time::Duration};
use tempfile::TempDir;
use tokio::{
    io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    process::{Child, ChildStdin, Command},
    sync::Mutex,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;

pub(crate) mod index;
pub(crate) mod review;
mod symbols;
mod transport;
use transport::{Monitor, Transport};

#[derive(PartialEq, Default, Clone)]
enum Mode {
    #[default]
    Dynamic,
    Publish(PathBuf),
    Shared(PathBuf),
}

#[derive(Clone, Default)]
pub(crate) struct Service {
    active: Arc<Mutex<Option<Client>>>,
    jobs: index::Jobs,
}

#[derive(PartialEq, Clone)]
pub(super) struct Project {
    root: PathBuf,
    mount: PathBuf,
    database: &'static str,
    directory: PathBuf,
    mode: Mode,
}

const CLANGD_BIN_ENV: &str = "CORANTO_CLANGD_BIN";

#[cfg(target_os = "macos")]
const CLANGD_FALLBACK_PATHS: &[&str] = &[
    "/opt/homebrew/opt/llvm/bin/clangd",
    "/opt/homebrew/bin/clangd",
    "/usr/local/opt/llvm/bin/clangd",
    "/usr/local/bin/clangd",
    "/usr/bin/clangd",
];

#[cfg(not(target_os = "macos"))]
const CLANGD_FALLBACK_PATHS: &[&str] = &["/usr/local/bin/clangd", "/usr/bin/clangd"];

pub(super) fn resolve_clangd_bin() -> io::Result<PathBuf> {
    let explicit = std::env::var_os(CLANGD_BIN_ENV);
    let path_env = std::env::var_os("PATH").unwrap_or_default();
    resolve_clangd_bin_with(explicit.as_deref(), &path_env, CLANGD_FALLBACK_PATHS)
}

fn resolve_clangd_bin_with(
    explicit_override: Option<&OsStr>,
    path_env: &OsStr,
    fallback_paths: &[&str],
) -> io::Result<PathBuf> {
    if let Some(raw) = explicit_override.filter(|v| !v.is_empty()) {
        let Some(text) = raw.to_str() else {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{CLANGD_BIN_ENV} must be valid UTF-8"),
            ));
        };
        if text.trim().is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{CLANGD_BIN_ENV} must not be blank"),
            ));
        }
        return resolve_provider_executable(text, path_env).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                format!("{CLANGD_BIN_ENV} does not point to an executable clangd binary"),
            )
        });
    }
    if let Some(found) = find_executable_in_path("clangd", path_env) {
        return Ok(found);
    }
    for candidate in fallback_paths {
        if let Some(found) = resolve_provider_executable(candidate, OsStr::new("")) {
            return Ok(found);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "clangd executable not found; install clangd or set CORANTO_CLANGD_BIN",
    ))
}

fn publish_jobs_for(cpus: Option<usize>) -> usize {
    // Cap at 8 threads to bound per-thread C++/LLVM AST memory usage.
    cpus.unwrap_or(2).clamp(1, 8)
}

fn interactive_jobs_for(cpus: Option<usize>) -> usize {
    cpus.unwrap_or(2).clamp(1, 2)
}

fn concurrency_for(mode: &Mode, cpus: Option<usize>) -> usize {
    if matches!(mode, Mode::Publish(_)) {
        publish_jobs_for(cpus)
    } else {
        interactive_jobs_for(cpus)
    }
}

fn build_tokio_command(spec: &CliSpec) -> Command {
    let mut cmd = Command::new(&spec.program);
    if spec.env_clear {
        cmd.env_clear();
    }
    for key in &spec.env_remove {
        cmd.env_remove(key);
    }
    for (key, value) in &spec.env_set {
        cmd.env(key, value);
    }
    if let Some(cwd) = &spec.cwd {
        cmd.current_dir(cwd);
    }
    cmd.args(&spec.args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    cmd
}

fn is_under_tmp(path: &FsPath) -> bool {
    ["/tmp", "/private/tmp"].iter().any(|root| {
        let root = FsPath::new(root);
        let canon_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        path.starts_with(root) || path.starts_with(&canon_root)
    })
}

fn clangd_toolchain_ro_dir(canon_bin: &FsPath) -> Option<PathBuf> {
    if is_under_tmp(canon_bin) {
        return canon_bin.parent().map(PathBuf::from);
    }
    if coranto_sandbox::MINIMAL_SYSTEM_RO_PATHS
        .iter()
        .any(|sys| canon_bin.starts_with(sys))
    {
        return None;
    }
    let parent = canon_bin.parent()?;
    if parent.file_name().is_some_and(|n| n == "bin") {
        if let Some(prefix) = parent.parent() {
            let broad_roots = ["/", "/opt", "/home", "/Users", "/var", "/private/var"];
            if !broad_roots.iter().any(|r| prefix == FsPath::new(r)) {
                return Some(prefix.to_path_buf());
            }
        }
    }
    Some(parent.to_path_buf())
}

fn build_clangd_env(clangd_bin: &FsPath, scratch_dir: &FsPath) -> SanitizedEnv {
    let mut env = SanitizedEnv::from_current_env();
    let mut path_entries = Vec::new();
    if let Some(parent) = clangd_bin.parent() {
        if !parent.as_os_str().is_empty() {
            path_entries.push(parent.to_path_buf());
        }
    }
    for sys_dir in ["/usr/bin", "/bin"] {
        let p = PathBuf::from(sys_dir);
        if !path_entries.contains(&p) {
            path_entries.push(p);
        }
    }
    if let Ok(joined) = std::env::join_paths(path_entries) {
        env.insert("PATH", joined);
    }
    env.insert("HOME", scratch_dir.as_os_str());
    env
}

impl Project {
    pub(super) fn new(root: PathBuf, primary: PathBuf) -> Self {
        fn database(root: &FsPath) -> Option<PathBuf> {
            [root.to_owned(), root.join("build")]
                .into_iter()
                .find_map(|dir| {
                    let file = dir.join("compile_commands.json").canonicalize().ok()?;
                    if file.file_name()? != "compile_commands.json" || !file.is_file() {
                        return None;
                    }
                    let parent = file.parent()?;
                    parent.starts_with(root).then(|| parent.to_owned())
                })
        }
        let (mount, database, directory) = if let Some(dir) = database(&root) {
            (root.clone(), "local", dir)
        } else if let Some(dir) = database(&primary).filter(|_| !root.join("build").is_symlink()) {
            (primary, "shared", dir)
        } else {
            (root.clone(), "fallback", root.clone())
        };
        Self {
            root,
            mount,
            database,
            directory,
            mode: Mode::Dynamic,
        }
    }

    fn prepare_sandbox(
        &self,
        sandbox_config: &SandboxConfig,
        probe: SandboxProbe,
        clangd_bin: &FsPath,
        scratch_dir: &FsPath,
    ) -> io::Result<(PreparedSandbox, Command)> {
        let wt_root = self.root.parent().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "checkout root has no parent directory",
            )
        })?;
        let indexed = self.mode != Mode::Dynamic;
        let stage_cdb = indexed || self.database == "shared";
        let cdb_dir = if stage_cdb {
            let dir = scratch_dir.join("cdb");
            std::fs::create_dir_all(&dir)?;
            let src_cdb = self.directory.join("compile_commands.json");
            if std::fs::symlink_metadata(&src_cdb)?.file_type().is_file() {
                std::fs::copy(&src_cdb, dir.join("compile_commands.json"))?;
            } else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "compile_commands.json must be a regular file",
                ));
            }
            if indexed {
                let cache_index = dir.join(".cache").join("clangd").join("index");
                std::fs::create_dir_all(&cache_index)?;
                match &self.mode {
                    Mode::Publish(stage) => {
                        index::copy_idx_shards(&stage.join("index"), &cache_index, false)?;
                    }
                    Mode::Shared(seed) => {
                        index::copy_idx_shards(&seed.join("index"), &cache_index, false)?;
                    }
                    Mode::Dynamic => {}
                }
            }
            dir
        } else {
            self.directory.clone()
        };

        let mut wt_excluded = vec![".cache".to_owned()];
        if let Ok(entries) = std::fs::read_dir(&self.root) {
            for entry in entries.flatten() {
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                if !source::allowed(&name) && !wt_excluded.contains(&name) {
                    wt_excluded.push(name);
                }
            }
        }
        let mut cfg = sandbox_config.clone();
        cfg.unshare_net = true;
        let env = build_clangd_env(clangd_bin, scratch_dir);
        let mut spec = SandboxSpec::new(cfg, wt_root, &self.root)
            .with_probe(probe)
            .read_only_worktree(true)
            .minimal_ro_root(true)
            .worktree_excluded_names(wt_excluded.clone())
            .temp_dir(scratch_dir)
            .cwd(&self.root)
            .env(env);
        if self.database == "shared" && self.mount != self.root {
            if self.directory == self.mount {
                // `compile_commands.json` sits at the primary root: map only
                // the selected checkout without exposing the primary tree.
                spec = spec.ro_bind_as(&self.root, &self.mount);
            } else {
                // Preserve the primary build directory (generated headers and
                // build artifacts) read-only alongside the remapped sources,
                // even when `self.root` has no `build/` mountpoint (e.g. clean
                // linked checkouts and `index::publish` trees). Omit private
                // entries and `compile_commands.json` (staged in `scratch_dir`).
                let mut overlay_excluded = wt_excluded;
                overlay_excluded.push("compile_commands.json".to_owned());
                spec = spec.ro_bind_overlay(
                    &self.root,
                    &self.mount,
                    [self.directory.clone()],
                    overlay_excluded,
                );
            }
        }
        // Expose custom `clangd` toolchains (under `/tmp`, `/opt/llvm`, etc.)
        // read-only since `minimal_ro_root` only mounts standard system roots.
        if let Ok(canon_bin) = clangd_bin.canonicalize() {
            if let Some(ro_dir) = clangd_toolchain_ro_dir(&canon_bin) {
                spec = spec.read_only_dir(ro_dir);
            }
        }

        let jobs = concurrency_for(
            &self.mode,
            std::thread::available_parallelism()
                .ok()
                .map(NonZeroUsize::get),
        );
        let args = [
            if indexed {
                "--background-index=true"
            } else {
                "--background-index=false"
            }
            .to_owned(),
            "--background-index-priority=low".to_owned(),
            "--enable-config=false".to_owned(),
            "--clang-tidy=false".to_owned(),
            "--header-insertion=never".to_owned(),
            "--pch-storage=memory".to_owned(),
            if indexed { "--log=info" } else { "--log=error" }.to_owned(),
            format!("-j={jobs}"),
            format!("--compile-commands-dir={}", cdb_dir.display()),
        ];

        // Fail closed through `coranto-sandbox`. Compile flags and source files
        // belong to the checkout and must never inherit the daemon's authority.
        let prepared = spec
            .prepare(clangd_bin, args)
            .map_err(|err| io::Error::new(io::ErrorKind::PermissionDenied, err))?;
        let cmd = build_tokio_command(&prepared.cli_spec);
        Ok((prepared, cmd))
    }
}

pub(super) type Frames = tokio::sync::mpsc::Sender<io::Result<Vec<u8>>>;

pub(super) struct Document {
    pub path: String,
    pub content: String,
    pub query: Option<SourceQuery>,
}

impl Service {
    pub(super) async fn analyze(
        &self,
        shutdown: &CancellationToken,
        sandbox_config: &SandboxConfig,
        mut project: Project,
        repo_id: &str,
        document: Document,
        frames: Option<&Frames>,
    ) -> Result<SourceResponse, HttpError> {
        let Document {
            path,
            content,
            query,
        } = document;
        if let Some(q) = &query {
            symbols::check_position(&content, q)?;
        }
        let extension = FsPath::new(&path)
            .extension()
            .and_then(|x| x.to_str())
            .unwrap_or_default();
        let lang = match extension.to_ascii_lowercase().as_str() {
            "c" if extension == "C" => "cpp",
            "c" => "c",
            "cc" | "cpp" | "cxx" | "h" | "hh" | "hpp" | "hxx" | "inc" => "cpp",
            "m" => "objective-c",
            "mm" => "objective-cpp",
            _ => return Err(invalid("Expected C or C++ source")),
        };
        let snapshot = index::select(&mut project, repo_id, None);
        // Immediately after didOpen the AST may be ready seconds before
        // clangd finishes merging the background shards. Returning that first
        // set of references would silently omit other translation units.
        let needs_index = snapshot.is_some()
            && query
                .as_ref()
                .is_some_and(|q| matches!(q.kind, SymbolKind::References));
        let uri = Url::from_file_path(project.mount.join(&path))
            .map_err(|_| invalid("Invalid file URI"))?
            .to_string();
        // Serialize LSP traffic. Skip obsolete requests before touching the client.
        let run = async {
            let mut slot = self.active.lock().await;
            if frames.is_some_and(Frames::is_closed) {
                return Err(invalid("Analysis cancelled"));
            }
            let mut client = match slot.take().filter(|c| c.project == project) {
                Some(client) => client,
                None => {
                    let monitor = self.jobs.attach(repo_id, snapshot.clone());
                    match Client::start(
                        project.clone(),
                        sandbox_config.clone(),
                        None,
                        uri.clone(),
                        monitor,
                    )
                    .await
                    {
                        Ok(client) => client,
                        Err(_) if snapshot.is_some() => {
                            project.mode = Mode::Dynamic;
                            let monitor = self.jobs.attach(repo_id, None);
                            monitor.send_modify(|p| {
                                transport::log(
                                    p,
                                    "Could not mount index. Using dynamic index.".into(),
                                )
                            });
                            Client::start(
                                project,
                                sandbox_config.clone(),
                                None,
                                uri.clone(),
                                monitor,
                            )
                            .await
                            .map_err(internal)?
                        }
                        Err(e) => return Err(internal(e)),
                    }
                }
            };
            let mut result = source::empty();
            client
                .sync(uri, lang, content, query.is_none())
                .await
                .map_err(internal)?;
            if needs_index && matches!(client.project.mode, Mode::Shared(_)) {
                // The editor may request diagnostics while references wait for
                // the first full merge. Let those requests use this client.
                let mut progress = client.progress.clone();
                let hash = client.hash.clone();
                let document = client.uri.clone();
                self.park(shutdown, &mut slot, client);
                drop(slot);
                timeout(Duration::from_secs(45), wait_for_index(&mut progress))
                    .await
                    .map_err(|_| internal("clangd index is not ready"))?
                    .map_err(internal)?;
                slot = self.active.lock().await;
                if !slot.as_ref().is_some_and(|c| {
                    c.progress.same_channel(&progress) && c.hash == hash && c.uri == document
                }) {
                    return Err(invalid("Active document changed"));
                }
                client = slot.take().ok_or_else(|| internal("clangd stopped"))?;
            }
            if let Some(q) = query {
                result.symbols = Some(client.symbols(q).await.map_err(internal)?);
            } else {
                result.analysis = Some(client.analysis(frames).await.map_err(internal)?);
            }
            self.park(shutdown, &mut slot, client);
            Ok(result)
        };
        tokio::select! {
            _ = shutdown.cancelled() => Err(internal("Daemon stopped")),
            result = timeout(Duration::from_secs(if needs_index{65}else{25}),run) => result.map_err(|_|internal("clangd timed out"))?,
        }
    }
    fn park(&self, shutdown: &CancellationToken, slot: &mut Option<Client>, mut client: Client) {
        let idle_secs = if matches!(client.project.mode, Mode::Shared(_)) {
            600
        } else {
            90
        };
        let weak = Arc::downgrade(&self.active);
        let stop = shutdown.child_token();
        client.idle = Some(stop.clone().drop_guard());
        *slot = Some(client);
        // Replacing or dropping the client cancels the previous timer.
        tokio::spawn(async move {
            tokio::select! {
                _ = stop.cancelled() => return,
                _ = tokio::time::sleep(Duration::from_secs(idle_secs)) => {}
            }
            if let Some(shared) = weak.upgrade() {
                let mut guard = shared.lock().await;
                if !stop.is_cancelled() {
                    guard.take();
                }
            }
        });
    }
}

async fn wait_for_index(
    progress: &mut tokio::sync::watch::Receiver<IndexProgress>,
) -> io::Result<()> {
    let status = progress
        .wait_for(|p| matches!(p.phase.as_str(), "ready" | "failed"))
        .await
        .map_err(|_| malformed())?;
    if status.phase == "ready" {
        Ok(())
    } else {
        Err(malformed())
    }
}

struct Client {
    project: Project,
    uri: String,
    _child: Child,
    _sandbox: PreparedSandbox,
    _scratch: TempDir,
    _lease: Option<index::ReadLease>,
    progress: tokio::sync::watch::Receiver<IndexProgress>,
    transport: Transport,
    version: u32,
    hash: Option<String>,
    documents: Vec<OpenDocument>,
    legend: Vec<String>,
    idle: Option<tokio_util::sync::DropGuard>,
}

fn malformed() -> io::Error {
    io::Error::other("Invalid clangd response")
}

async fn frame(reader: &mut (impl AsyncBufRead + Unpin)) -> io::Result<Value> {
    let mut header = String::new();
    let mut length = None;
    while header.len() < 4096 {
        let start = header.len();
        if (&mut *reader).take(4096).read_line(&mut header).await? == 0 {
            return Err(malformed());
        }
        let line = header[start..].trim();
        if line.is_empty() {
            let size = length
                .filter(|s| *s <= 16 * 1024 * 1024)
                .ok_or_else(malformed)?;
            let mut body = vec![0; size];
            reader.read_exact(&mut body).await?;
            return Ok(serde_json::from_slice(&body)?);
        }
        if let Some(n) = line.strip_prefix("Content-Length:") {
            length = n.trim().parse::<usize>().ok();
        }
    }
    Err(malformed())
}

impl Client {
    async fn send(&self, msg: Value) -> io::Result<()> {
        self.transport.send(msg).await
    }

    async fn start(
        project: Project,
        sandbox_config: SandboxConfig,
        clangd_bin: Option<PathBuf>,
        uri: String,
        monitor: Monitor,
    ) -> io::Result<Self> {
        let scratch = tempfile::Builder::new()
            .prefix("coranto-clangd-")
            .tempdir()?;
        Self::start_with_scratch(project, sandbox_config, clangd_bin, scratch, uri, monitor).await
    }

    async fn start_with_scratch(
        project: Project,
        sandbox_config: SandboxConfig,
        clangd_bin: Option<PathBuf>,
        scratch: TempDir,
        uri: String,
        monitor: Monitor,
    ) -> io::Result<Self> {
        let lease = match &project.mode {
            Mode::Shared(path) => Some(index::ReadLease::new(path)?),
            _ => None,
        };
        let clangd_bin = match clangd_bin {
            Some(bin) => bin,
            None => resolve_clangd_bin()?,
        };
        let mut probe_cfg = sandbox_config.clone();
        probe_cfg.unshare_net = true;
        let probe = tokio::task::spawn_blocking(move || probe_sandbox_cached(&probe_cfg))
            .await
            .map_err(io::Error::other)?;
        let (sandbox, mut cmd) =
            project.prepare_sandbox(&sandbox_config, probe, &clangd_bin, scratch.path())?;
        let mut child = cmd.spawn()?;
        let mut c = Self {
            progress: monitor.subscribe(),
            transport: Transport::new(&mut child, monitor)?,
            _child: child,
            _sandbox: sandbox,
            _scratch: scratch,
            _lease: lease,
            project,
            uri,
            version: 0,
            hash: None,
            documents: vec![],
            legend: vec![],
            idle: None,
        };
        let root = Url::from_directory_path(&c.project.mount).map_err(|_| malformed())?;
        c.send(json!({"id":0,"method":"initialize","params":{
            "processId":null,"rootUri":root.as_str(),"initializationOptions":{"clangdFileStatus":true},
            "capabilities":{"window":{"workDoneProgress":true},"textDocument":{
                "hover":{"contentFormat":["markdown","plaintext"]},
                "completion":{"completionItem":{"snippetSupport":true}},
                "publishDiagnostics":{"versionSupport":true},
                "semanticTokens":{"requests":{"full":true},"formats":["relative"],
                 "tokenTypes":["variable","parameter","function","method","property","class","interface","enum","enumMember","type","typeParameter","namespace","macro","concept","modifier","operator","bracket","label","comment"],
                 "tokenModifiers":[]}
            }}
        }})).await?;
        loop {
            let mut msg = c.transport.next().await?;
            if msg["id"] == 0 {
                c.legend = serde_json::from_value(
                    msg["result"]["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"]
                        .take(),
                )?;
                break;
            }
        }
        c.send(json!({"method":"initialized","params":{}})).await?;
        Ok(c)
    }

    async fn sync(
        &mut self,
        uri: String,
        lang: &str,
        content: String,
        diagnostics: bool,
    ) -> io::Result<()> {
        self.version = self.version.checked_add(1).ok_or_else(malformed)?;
        let hash = sha256_hex(&content);
        let mut docs = std::mem::take(&mut self.documents);
        let previous = docs
            .iter()
            .position(|d| d.uri == uri)
            .map(|i| docs.remove(i));
        let root = self.project.root.clone();
        let mount = self.project.mount.clone();
        let pid = self._child.id();
        let bytes = content.len();
        // A retained overlay must never mask disk changes or leak a draft
        // into another translation unit. Recheck through the scoped reader.
        if !docs.is_empty() {
            let (keep, close) = tokio::task::spawn_blocking(move || {
                prune(docs, bytes, resident_bytes(pid), |doc| {
                    let file = Url::parse(&doc.uri).ok()?.to_file_path().ok()?;
                    let relative = file.strip_prefix(&mount).ok()?.to_str()?;
                    source::review_text(&root, relative).map(|text| sha256_hex(&text))
                })
            })
            .await
            .map_err(io::Error::other)?;
            for old in close {
                self.close(&old).await?;
            }
            self.documents = keep;
        }
        self.uri = uri;
        self.hash = Some(hash.clone());
        if let Some(doc) = previous {
            let same = doc.hash == hash;
            // clangd may suppress diagnostics for an identical didChange.
            // Bound reuse across external changes to transitive includes.
            if same
                && (!diagnostics
                    || (doc.diagnostics.is_some()
                        && doc.opened.elapsed() < Duration::from_secs(60)))
            {
                self.documents.push(doc);
                return Ok(());
            }
            if same {
                self.close(&self.uri).await?;
                self.open(lang, content).await?;
            } else {
                self.send(json!({"method":"textDocument/didChange","params":{"textDocument":{"uri":self.uri,"version":self.version},"wantDiagnostics":diagnostics,"contentChanges":[{"text":content}]}})).await?;
            }
        } else {
            self.open(lang, content).await?;
        }
        self.documents.push(OpenDocument {
            uri: self.uri.clone(),
            hash,
            bytes,
            version: self.version,
            diagnostics: None,
            opened: tokio::time::Instant::now(),
        });
        Ok(())
    }

    async fn open(&self, lang: &str, content: String) -> io::Result<()> {
        self.send(json!({"method":"textDocument/didOpen","params":{"textDocument":{"uri":self.uri,"languageId":lang,"version":self.version,"text":content}}})).await
    }
    async fn close(&self, uri: &str) -> io::Result<()> {
        self.send(json!({"method":"textDocument/didClose","params":{"textDocument":{"uri":uri}}}))
            .await
    }

    async fn next_response(&mut self) -> io::Result<Value> {
        let msg = self.transport.next().await?;
        if msg["method"] == "textDocument/publishDiagnostics" {
            record_diagnostics(&mut self.documents, &msg["params"])?;
        }
        Ok(msg)
    }

    async fn analysis(&mut self, frames: Option<&Frames>) -> io::Result<SourceAnalysis> {
        let id = self.version;
        self.send(json!({"id":id,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":self.uri}}})).await?;
        let mut tokens = None;
        let mut preview = false;
        loop {
            let mut msg = self.next_response().await?;
            if msg["id"] == id {
                tokens = Some(visible_tokens(serde_json::from_value(
                    msg["result"]["data"].take(),
                )?)?);
            }
            let doc = self.documents.last().ok_or_else(malformed)?;
            if let (Some(data), Some(diagnostics)) = (&mut tokens, &doc.diagnostics) {
                return Ok(SourceAnalysis {
                    database: self.project.database.into(),
                    legend: self.legend.clone(),
                    tokens: std::mem::take(data),
                    diagnostics: diagnostics.clone(),
                });
            }
            if let Some(tx) =
                frames.filter(|_| !preview && (tokens.is_some() || doc.diagnostics.is_some()))
            {
                // The first newline-delimited frame carries whichever arrived
                // first. Only the final, complete snapshot may be cached.
                let mut partial = source::empty();
                partial.analysis = Some(SourceAnalysis {
                    database: self.project.database.into(),
                    legend: if tokens.is_some() {
                        self.legend.clone()
                    } else {
                        vec![]
                    },
                    tokens: tokens.clone().unwrap_or_default(),
                    diagnostics: doc.diagnostics.clone().unwrap_or_default(),
                });
                let mut frame = serde_json::to_vec(&partial)?;
                frame.push(b'\n');
                let _ = tx.send(Ok(frame)).await;
                preview = true;
            }
        }
    }
}

struct OpenDocument {
    uri: String,
    hash: String,
    bytes: usize,
    version: u32,
    diagnostics: Option<Vec<SourceDiagnostic>>,
    opened: tokio::time::Instant,
}

fn record_diagnostics(docs: &mut [OpenDocument], params: &Value) -> io::Result<()> {
    if let Some(doc) = docs.iter_mut().find(|doc| {
        params["uri"] == doc.uri
            && (params["version"].is_null() || params["version"] == doc.version)
    }) {
        doc.diagnostics = Some(parse_diagnostics(&params["diagnostics"])?);
    }
    Ok(())
}

// Child::id is the sandbox supervisor (bwrap or landlock helper). Include its
// child helper and clangd itself, with bounded traversal even on unusual hosts.
fn resident_bytes(pid: Option<u32>) -> Option<usize> {
    let mut pending = vec![pid?];
    let mut bytes = 0usize;
    for _ in 0..8 {
        let Some(pid) = pending.pop() else { break };
        let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
        let kb = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))?
            .split_whitespace()
            .next()?
            .parse::<usize>()
            .ok()?;
        bytes = bytes.saturating_add(kb.saturating_mul(1024));
        let children = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).ok()?;
        pending.extend(
            children
                .split_whitespace()
                .take(8)
                .filter_map(|p| p.parse::<u32>().ok()),
        );
    }
    Some(bytes)
}

// Oldest first. RSS is a soft limit, including the shared index. Never
// evict the requested file, even under memory pressure.
fn prune(
    docs: Vec<OpenDocument>,
    incoming: usize,
    rss: Option<usize>,
    disk: impl Fn(&OpenDocument) -> Option<String>,
) -> (Vec<OpenDocument>, Vec<String>) {
    const MIB: usize = 1024 * 1024;
    let slots = match rss {
        Some(n) if n as u64 >= 4096u64 * MIB as u64 => 1,
        Some(n) if n as u64 >= 3072u64 * MIB as u64 => 2,
        _ => 4,
    };
    let mut used = incoming;
    let mut keep = Vec::new();
    let mut close = Vec::new();
    for doc in docs.into_iter().rev() {
        if keep.len() + 1 < slots
            && used + doc.bytes <= 2 * MIB
            && disk(&doc).as_ref() == Some(&doc.hash)
        {
            used += doc.bytes;
            keep.push(doc);
        } else {
            close.push(doc.uri);
        }
    }
    keep.reverse();
    (keep, close)
}

// clangd emits zero-width inactive-code tokens for blank lines. Monaco
// rejects these, but their relative position still advances the LSP cursor.
fn visible_tokens(mut data: Vec<u32>) -> io::Result<Vec<u32>> {
    let mut rows = 0u32;
    let mut columns = 0u32;
    let mut out = 0;
    if !data.len().is_multiple_of(5) {
        return Err(malformed());
    }
    for i in (0..data.len()).step_by(5) {
        rows = rows.checked_add(data[i]).ok_or_else(malformed)?;
        if data[i] > 0 {
            columns = 0;
        }
        columns = columns.checked_add(data[i + 1]).ok_or_else(malformed)?;
        if data[i + 2] == 0 {
            continue;
        }
        data[out] = rows;
        data[out + 1] = columns;
        data.copy_within(i + 2..i + 5, out + 2);
        out += 5;
        rows = 0;
        columns = 0;
    }
    data.truncate(out);
    Ok(data)
}

fn parse_diagnostics(data: &Value) -> io::Result<Vec<SourceDiagnostic>> {
    let pos = |v: &Value| {
        v.as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(malformed)
    };
    data.as_array()
        .ok_or_else(malformed)?
        .iter()
        .take(200)
        .map(|d| {
            let range = &d["range"];
            Ok(SourceDiagnostic {
                line: pos(&range["start"]["line"])?,
                column: pos(&range["start"]["character"])?,
                end_line: pos(&range["end"]["line"])?,
                end_column: pos(&range["end"]["character"])?,
                severity: pos(&d["severity"]).unwrap_or(3),
                message: d["message"]
                    .as_str()
                    .ok_or_else(malformed)?
                    .chars()
                    .take(2048)
                    .collect(),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    fn doc(uri: &str) -> OpenDocument {
        OpenDocument {
            uri: uri.into(),
            hash: "saved".into(),
            bytes: 16,
            version: 3,
            diagnostics: None,
            opened: tokio::time::Instant::now(),
        }
    }

    #[test]
    fn retains_only_recent_clean_documents_within_budget() {
        let docs = || {
            ["old", "dirty", "a", "b", "c"]
                .map(doc)
                .into_iter()
                .collect()
        };
        let disk = |d: &OpenDocument| (d.uri != "dirty").then(|| "saved".to_string());
        let (keep, close) = prune(docs(), 100, None, disk);
        assert_eq!(
            keep.iter().map(|d| d.uri.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(close, ["dirty", "old"]);
        let (keep, _) = prune(vec![doc("dirty"), doc("clean")], 16, None, disk);
        assert_eq!(keep.len(), 1);
        assert_eq!(keep[0].uri, "clean");
        assert_eq!(prune(docs(), 2 * 1024 * 1024 - 16, None, disk).0.len(), 1);
        assert_eq!(prune(docs(), 16, Some(3072 * 1024 * 1024), disk).0.len(), 1);
        assert_eq!(prune(docs(), 16, Some(usize::MAX), disk).0.len(), 0);
    }

    #[test]
    fn diagnostics_are_bound_to_document_version_not_rpc_id() {
        let mut docs = [doc("a"), doc("b")];
        for version in [2, 3] {
            record_diagnostics(
                &mut docs,
                &json!({"uri":"a","version":version,"diagnostics":[]}),
            )
            .unwrap();
            assert_eq!(docs[0].diagnostics.is_some(), version == 3);
            assert!(docs[1].diagnostics.is_none());
        }
    }

    #[tokio::test]
    async fn references_wait_for_the_background_index_not_file_idle() {
        let monitor = Monitor::new(IndexProgress {
            phase: "loading".into(),
            file_status: "idle".into(),
            ..Default::default()
        });
        let mut reader = monitor.subscribe();
        let wait = wait_for_index(&mut reader);
        tokio::pin!(wait);
        tokio::select! {biased; _=&mut wait=>panic!("premature references"),_=std::future::ready(())=>{}}
        monitor.send_modify(|p| p.phase = "ready".into());
        wait.await.unwrap();
    }

    #[test]
    fn empty_inactive_lines_preserve_relative_offsets() {
        assert_eq!(
            visible_tokens(vec![1, 0, 0, 0, 0, 2, 3, 0, 0, 0, 0, 1, 2, 4, 0]).unwrap(),
            [3, 4, 2, 4, 0]
        );
        assert!(visible_tokens(vec![1, 0]).is_err());
    }

    #[tokio::test]
    async fn frames_are_byte_counted_bounded_and_separate() {
        let body = json!({"message":"类型"}).to_string();
        let wire = format!(
            "Content-Length: {}\r\n\r\n{body}Content-Length: 99999999\r\n\r\n",
            body.len()
        );
        let mut input = wire.as_bytes();
        assert_eq!(frame(&mut input).await.unwrap()["message"], "类型");
        assert!(frame(&mut input).await.is_err());
        assert!(frame(&mut "Content-Length: 3\r\n\r\n{}".as_bytes())
            .await
            .is_err());
    }

    #[cfg(unix)]
    #[test]
    fn resolves_local_database_symlink_inside_checkout_only() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("work");
        let build = root.join("out");
        std::fs::create_dir_all(&build).unwrap();
        let db = root.join("compile_commands.json");
        std::fs::write(build.join("compile_commands.json"), "[]").unwrap();
        std::os::unix::fs::symlink("out/compile_commands.json", &db).unwrap();
        assert_eq!(Project::new(root.clone(), root.clone()).directory, build);
        std::fs::remove_file(&db).unwrap();
        std::fs::write(tmp.path().join("compile_commands.json"), "[]").unwrap();
        std::os::unix::fs::symlink("../compile_commands.json", &db).unwrap();
        assert_eq!(Project::new(root.clone(), root).database, "fallback");
    }

    #[test]
    fn prefers_worktree_commands_over_shared_build() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("work");
        let primary = tmp.path().join("main");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(primary.join("build")).unwrap();
        let project = || Project::new(root.clone(), primary.clone());
        assert_eq!(project().database, "fallback");
        std::fs::write(primary.join("build/compile_commands.json"), "[]").unwrap();
        assert_eq!(project().database, "shared");
        assert_eq!(project().mount, primary);
        std::fs::write(root.join("compile_commands.json"), "[]").unwrap();
        assert_eq!(project().database, "local");
        assert_eq!(project().mount, root);
    }

    #[test]
    fn computes_bounded_concurrency_from_cpu_count() {
        assert_eq!(publish_jobs_for(None), 2);
        assert_eq!(publish_jobs_for(Some(0)), 1);
        assert_eq!(publish_jobs_for(Some(1)), 1);
        assert_eq!(publish_jobs_for(Some(4)), 4);
        assert_eq!(publish_jobs_for(Some(8)), 8);
        assert_eq!(publish_jobs_for(Some(64)), 8);
        assert_eq!(interactive_jobs_for(None), 2);
        assert_eq!(interactive_jobs_for(Some(1)), 1);
        assert_eq!(interactive_jobs_for(Some(16)), 2);
        assert_eq!(
            concurrency_for(&Mode::Publish(PathBuf::from("/tmp/stage")), Some(4)),
            4
        );
        assert_eq!(concurrency_for(&Mode::Dynamic, Some(4)), 2);
    }

    #[cfg(unix)]
    #[test]
    fn resolves_clangd_portably_from_override_path_and_fallbacks() {
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let make_exec = |rel: &str| {
            let p = tmp.path().join(rel);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            p
        };

        let path_dir = tmp.path().join("custom-path");
        let path_clangd = make_exec("custom-path/clangd");
        let non_exec_dir = tmp.path().join("non-exec");
        std::fs::create_dir_all(&non_exec_dir).unwrap();
        std::fs::write(non_exec_dir.join("clangd"), "not executable").unwrap();
        let override_clangd = make_exec("override/my-clangd");
        let fallback_clangd = make_exec("fallback/clangd");

        let path_env =
            std::env::join_paths([FsPath::new("relative/bin"), &non_exec_dir, &path_dir]).unwrap();
        let fallbacks = [fallback_clangd.to_str().unwrap()];

        // Explicit override wins over PATH and fallbacks.
        assert_eq!(
            resolve_clangd_bin_with(Some(override_clangd.as_os_str()), &path_env, &fallbacks)
                .unwrap(),
            override_clangd
        );
        // Invalid explicit override fails closed rather than silently falling back.
        assert!(resolve_clangd_bin_with(
            Some(OsStr::new("/nonexistent/clangd")),
            &path_env,
            &fallbacks
        )
        .is_err());
        assert!(
            resolve_clangd_bin_with(Some(OsStr::new("../clangd")), &path_env, &fallbacks).is_err()
        );
        // PATH lookup skips relative entries and non-executable files.
        assert_eq!(
            resolve_clangd_bin_with(None, &path_env, &fallbacks).unwrap(),
            path_clangd
        );
        // Falls back to known locations when PATH lacks clangd.
        assert_eq!(
            resolve_clangd_bin_with(None, OsStr::new(""), &fallbacks).unwrap(),
            fallback_clangd
        );
        // Fails clearly when nothing is found.
        let err = resolve_clangd_bin_with(None, OsStr::new(""), &[]).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::NotFound);
    }

    #[cfg(unix)]
    #[test]
    fn prepare_sandbox_uses_coranto_sandbox_and_strips_secrets() {
        use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
        use coranto_sandbox::{BackendPreference, SandboxBackend};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let coranto_home = home.join(".coranto");
        let root = base.join("worktree");
        let primary = base.join("primary");
        let stage = coranto_home.join("managed/repo/clangd-v1/pending");
        let scratch = base.join("scratch");
        let toolchain = base.join("toolchain/bin");
        let fake_clangd = toolchain.join("clangd");
        for dir in [
            &home,
            &coranto_home,
            &root,
            &primary.join("build"),
            &stage.join("index"),
            &scratch,
            &toolchain,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("main.c"), "int main() {}\n").unwrap();
        std::fs::write(root.join(".env"), "SECRET=1\n").unwrap();
        std::fs::write(primary.join("build/compile_commands.json"), "[]").unwrap();
        std::fs::write(stage.join("index/a.idx"), b"shard").unwrap();
        std::fs::write(&fake_clangd, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_clangd, std::fs::Permissions::from_mode(0o755)).unwrap();

        let custom_bwrap = PathBuf::from("/opt/custom/bin/bwrap");
        let sbx_cfg = SandboxConfig {
            preference: BackendPreference::BwrapOnly,
            bwrap_bin: custom_bwrap.clone(),
            home_dir: Some(home),
            coranto_home: Some(coranto_home.clone()),
            ..SandboxConfig::default()
        };
        let fake_probe = SandboxProbe {
            backend: Some(SandboxBackend::Bwrap {
                bwrap_bin: custom_bwrap.clone(),
                version: Some("0.9.0".to_owned()),
            }),
            diagnostics: SandboxDiagnosticsDto {
                backend: SandboxBackendKind::Bwrap,
                enforced: true,
                credential_dir_masking: true,
                env_stripping: true,
                bwrap_path: Some(custom_bwrap.display().to_string()),
                bwrap_version: Some("0.9.0".to_owned()),
                bwrap_error: None,
                landlock_abi: None,
                landlock_error: None,
                unavailable_reason: None,
                notes: Vec::new(),
                remediation: Vec::new(),
            },
        };

        let mut project = Project::new(root.clone(), primary.clone());
        project.mode = Mode::Publish(stage.clone());
        let (prepared, _cmd) = project
            .prepare_sandbox(&sbx_cfg, fake_probe.clone(), &fake_clangd, &scratch)
            .expect("prepare sandbox");

        assert_eq!(prepared.cli_spec.program, custom_bwrap.as_os_str());
        assert!(prepared.cli_spec.env_clear);
        assert_eq!(
            prepared.cli_spec.env_set.get(OsStr::new("HOME")),
            Some(&scratch.as_os_str().to_os_string())
        );
        assert_eq!(
            prepared
                .cli_spec
                .env_set
                .get(OsStr::new("GIT_CONFIG_NOSYSTEM")),
            Some(&std::ffi::OsString::from("1"))
        );
        for secret in ["GH_TOKEN", "SSH_AUTH_SOCK", "GPG_AGENT_INFO"] {
            assert!(!prepared.cli_spec.env_set.contains_key(OsStr::new(secret)));
        }
        let path_val = prepared
            .cli_spec
            .env_set
            .get(OsStr::new("PATH"))
            .expect("PATH set");
        assert!(
            std::env::split_paths(path_val).any(|p| p == toolchain),
            "expected toolchain dir in PATH={path_val:?}"
        );

        let args: Vec<&str> = prepared
            .cli_spec
            .args
            .iter()
            .filter_map(|a| a.to_str())
            .collect();
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
            "clangd must use minimal_ro_root instead of --ro-bind / /"
        );
        assert!(args.contains(&"--unshare-net"), "missing --unshare-net");
        assert!(
            args.contains(&fake_clangd.to_str().unwrap()),
            "expected resolved clangd in {args:?}"
        );
        assert!(
            !args.contains(&"/usr/bin/clangd"),
            "must not hardcode /usr/bin/clangd"
        );
        let expected_cdb = scratch.join("cdb");
        assert!(expected_cdb.join("compile_commands.json").is_file());
        assert_eq!(
            std::fs::read(expected_cdb.join(".cache/clangd/index/a.idx")).unwrap(),
            b"shard"
        );
        let tmpfs_pos = args
            .windows(2)
            .position(|w| w[0] == "--tmpfs" && w[1] == primary.to_str().unwrap())
            .expect("expected --tmpfs for shared primary overlay");
        let main_bind_pos = args
            .windows(3)
            .position(|w| {
                w[0] == "--ro-bind"
                    && w[1] == root.join("main.c").to_str().unwrap()
                    && w[2] == primary.join("main.c").to_str().unwrap()
            })
            .expect("expected remapped main.c ro-bind");
        let build_dir = primary.join("build");
        let build_bind_pos = args
            .windows(3)
            .position(|w| {
                w[0] == "--ro-bind"
                    && w[1] == build_dir.to_str().unwrap()
                    && w[2] == build_dir.to_str().unwrap()
            })
            .expect("expected preserved primary/build ro-bind");
        let remount_pos = args
            .windows(2)
            .position(|w| w[0] == "--remount-ro" && w[1] == primary.to_str().unwrap())
            .expect("expected --remount-ro for shared primary overlay");
        assert!(tmpfs_pos < main_bind_pos);
        assert!(main_bind_pos < build_bind_pos);
        assert!(build_bind_pos < remount_pos);
        assert!(
            !args
                .iter()
                .any(|a| *a == primary.join(".env").to_str().unwrap()),
            "private .env entry must be excluded from shared overlay"
        );
        assert!(
            !args.iter().any(|a| *a == stage.to_str().unwrap()),
            "coranto_home stage dir must not be mounted directly into clangd"
        );

        // Disabled sandbox fails closed.
        let mut disabled_cfg = sbx_cfg;
        disabled_cfg.preference = BackendPreference::Disabled;
        let disabled_probe = SandboxProbe {
            backend: None,
            diagnostics: SandboxDiagnosticsDto {
                backend: SandboxBackendKind::Unavailable,
                enforced: false,
                credential_dir_masking: false,
                env_stripping: true,
                bwrap_path: None,
                bwrap_version: None,
                bwrap_error: None,
                landlock_abi: None,
                landlock_error: None,
                unavailable_reason: Some("disabled".to_owned()),
                notes: Vec::new(),
                remediation: Vec::new(),
            },
        };
        let err = project
            .prepare_sandbox(&disabled_cfg, disabled_probe, &fake_clangd, &scratch)
            .expect_err("disabled sandbox must fail closed");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
    }

    #[cfg(unix)]
    #[test]
    fn prepare_sandbox_root_cdb_uses_direct_ro_bind_without_primary_overlay() {
        use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
        use coranto_sandbox::{BackendPreference, SandboxBackend};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let coranto_home = home.join(".coranto");
        let root = base.join("worktree");
        let primary = base.join("primary-root-cdb");
        let scratch = base.join("scratch");
        let toolchain = base.join("toolchain/bin");
        let fake_clangd = toolchain.join("clangd");
        for dir in [&home, &coranto_home, &root, &primary, &scratch, &toolchain] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("main.c"), "int main() {}\n").unwrap();
        std::fs::write(primary.join("compile_commands.json"), "[]").unwrap();
        std::fs::write(&fake_clangd, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_clangd, std::fs::Permissions::from_mode(0o755)).unwrap();

        let custom_bwrap = PathBuf::from("/opt/custom/bin/bwrap");
        let sbx_cfg = SandboxConfig {
            preference: BackendPreference::BwrapOnly,
            bwrap_bin: custom_bwrap.clone(),
            home_dir: Some(home),
            coranto_home: Some(coranto_home),
            ..SandboxConfig::default()
        };
        let fake_probe = SandboxProbe {
            backend: Some(SandboxBackend::Bwrap {
                bwrap_bin: custom_bwrap.clone(),
                version: Some("0.9.0".to_owned()),
            }),
            diagnostics: SandboxDiagnosticsDto {
                backend: SandboxBackendKind::Bwrap,
                enforced: true,
                credential_dir_masking: true,
                env_stripping: true,
                bwrap_path: Some(custom_bwrap.display().to_string()),
                bwrap_version: Some("0.9.0".to_owned()),
                bwrap_error: None,
                landlock_abi: None,
                landlock_error: None,
                unavailable_reason: None,
                notes: Vec::new(),
                remediation: Vec::new(),
            },
        };

        let project = Project::new(root.clone(), primary.clone());
        assert_eq!(project.database, "shared");
        assert_eq!(project.directory, primary);
        let (prepared, _) = project
            .prepare_sandbox(&sbx_cfg, fake_probe, &fake_clangd, &scratch)
            .expect("prepare sandbox with primary root cdb");
        let args: Vec<&str> = prepared
            .cli_spec
            .args
            .iter()
            .filter_map(|a| a.to_str())
            .collect();
        assert!(args.windows(3).any(|w| {
            w[0] == "--ro-bind"
                && w[1] == root.to_str().unwrap()
                && w[2] == primary.to_str().unwrap()
        }));
        assert!(
            !args
                .windows(2)
                .any(|w| w[0] == "--tmpfs" && w[1] == primary.to_str().unwrap()),
            "primary root cdb should not mount an overlay tmpfs over primary"
        );
        assert!(
            !args.windows(3).any(|w| {
                w[0] == "--ro-bind"
                    && w[1] == primary.to_str().unwrap()
                    && w[2] == primary.to_str().unwrap()
            }),
            "must not shadow remapped worktree with primary root when directory == mount"
        );
    }

    #[cfg(unix)]
    #[test]
    fn prepare_sandbox_local_filters_dotenv_and_uses_minimal_root() {
        use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
        use coranto_sandbox::{BackendPreference, SandboxBackend};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let coranto_home = home.join(".coranto");
        let root = base.join("local-repo");
        let build = root.join("build");
        let scratch = base.join("scratch");
        let toolchain = base.join("toolchain/bin");
        let fake_clangd = toolchain.join("clangd");
        for dir in [&home, &coranto_home, &build, &scratch, &toolchain] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("main.c"), "int main() {}\n").unwrap();
        std::fs::write(root.join(".env"), "SMTP_PASSWORD=top-secret\n").unwrap();
        std::fs::write(root.join(".env.local"), "API_KEY=also-secret\n").unwrap();
        std::fs::write(build.join("compile_commands.json"), "[]").unwrap();
        std::fs::write(&fake_clangd, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&fake_clangd, std::fs::Permissions::from_mode(0o755)).unwrap();

        let custom_bwrap = PathBuf::from("/opt/custom/bin/bwrap");
        let sbx_cfg = SandboxConfig {
            preference: BackendPreference::BwrapOnly,
            bwrap_bin: custom_bwrap.clone(),
            home_dir: Some(home),
            coranto_home: Some(coranto_home),
            ..SandboxConfig::default()
        };
        let bwrap_probe = SandboxProbe {
            backend: Some(SandboxBackend::Bwrap {
                bwrap_bin: custom_bwrap.clone(),
                version: Some("0.9.0".to_owned()),
            }),
            diagnostics: SandboxDiagnosticsDto {
                backend: SandboxBackendKind::Bwrap,
                enforced: true,
                credential_dir_masking: true,
                env_stripping: true,
                bwrap_path: Some(custom_bwrap.display().to_string()),
                bwrap_version: Some("0.9.0".to_owned()),
                bwrap_error: None,
                landlock_abi: None,
                landlock_error: None,
                unavailable_reason: None,
                notes: Vec::new(),
                remediation: Vec::new(),
            },
        };

        let project = Project::new(root.clone(), root.clone());
        assert_eq!(project.database, "local");
        let (prepared, _) = project
            .prepare_sandbox(&sbx_cfg, bwrap_probe, &fake_clangd, &scratch)
            .expect("prepare local sandbox");
        let args: Vec<&str> = prepared
            .cli_spec
            .args
            .iter()
            .filter_map(|a| a.to_str())
            .collect();
        assert!(
            !args
                .windows(3)
                .any(|w| w[0] == "--ro-bind" && w[1] == "/" && w[2] == "/"),
            "local clangd must not expose host root via --ro-bind / /"
        );
        assert!(args.windows(3).any(|w| {
            w[0] == "--ro-bind"
                && w[1] == root.join("main.c").to_str().unwrap()
                && w[2] == root.join("main.c").to_str().unwrap()
        }));
        assert!(args.windows(3).any(|w| {
            w[0] == "--ro-bind"
                && w[1] == build.to_str().unwrap()
                && w[2] == build.to_str().unwrap()
        }));
        for secret in [".env", ".env.local"] {
            assert!(
                !args
                    .iter()
                    .any(|a| *a == root.join(secret).to_str().unwrap()),
                "{secret} must not be exposed inside local clangd sandbox"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn prepare_sandbox_rejects_shared_remapping_on_non_bwrap_but_allows_local() {
        use coranto_core::{SandboxBackendKind, SandboxDiagnosticsDto};
        use coranto_sandbox::{BackendPreference, SandboxBackend};
        use std::os::unix::fs::PermissionsExt;

        let tmp = tempfile::tempdir().unwrap();
        let base = tmp.path().canonicalize().unwrap();
        let home = base.join("home");
        let coranto_home = home.join(".coranto");
        let root = base.join("worktree");
        let primary = base.join("primary");
        let scratch = base.join("scratch");
        let toolchain = base.join("toolchain/bin");
        let fake_clangd = toolchain.join("clangd");
        let fake_helper = toolchain.join("coranto-landlock-exec");
        for dir in [
            &home,
            &coranto_home,
            &root,
            &primary.join("build"),
            &scratch,
            &toolchain,
        ] {
            std::fs::create_dir_all(dir).unwrap();
        }
        std::fs::write(root.join("main.c"), "int main() {}\n").unwrap();
        std::fs::write(root.join(".env"), "SMTP_PASSWORD=secret\n").unwrap();
        std::fs::write(primary.join("build/compile_commands.json"), "[]").unwrap();
        for bin in [&fake_clangd, &fake_helper] {
            std::fs::write(bin, "#!/bin/sh\n").unwrap();
            std::fs::set_permissions(bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let sbx_cfg = SandboxConfig {
            preference: BackendPreference::LandlockOnly,
            home_dir: Some(home),
            coranto_home: Some(coranto_home),
            ..SandboxConfig::default()
        };
        let landlock_probe = SandboxProbe {
            backend: Some(SandboxBackend::Landlock {
                abi_version: 3,
                helper_bin: fake_helper,
            }),
            diagnostics: SandboxDiagnosticsDto {
                backend: SandboxBackendKind::Landlock,
                enforced: true,
                credential_dir_masking: false,
                env_stripping: true,
                bwrap_path: None,
                bwrap_version: None,
                bwrap_error: None,
                landlock_abi: Some(3),
                landlock_error: None,
                unavailable_reason: None,
                notes: Vec::new(),
                remediation: Vec::new(),
            },
        };

        // Shared mode (mount != root) must fail closed on Landlock.
        let shared = Project::new(root.clone(), primary.clone());
        assert_eq!(shared.database, "shared");
        let err = shared
            .prepare_sandbox(&sbx_cfg, landlock_probe.clone(), &fake_clangd, &scratch)
            .expect_err("shared remapping must fail closed on Landlock");
        assert_eq!(err.kind(), io::ErrorKind::PermissionDenied);
        assert!(
            err.to_string().contains("remapping"),
            "unexpected error message: {err}"
        );

        // Local mode (mount == root) works on Landlock and passes --minimal-ro-root + --wt-exclude.
        std::fs::create_dir_all(root.join("build")).unwrap();
        std::fs::write(root.join("build/compile_commands.json"), "[]").unwrap();
        let local = Project::new(root.clone(), root);
        assert_eq!(local.database, "local");
        let (prepared, _) = local
            .prepare_sandbox(&sbx_cfg, landlock_probe, &fake_clangd, &scratch)
            .expect("local mode should succeed on Landlock");
        let args: Vec<&str> = prepared
            .cli_spec
            .args
            .iter()
            .filter_map(|a| a.to_str())
            .collect();
        assert!(args.contains(&"--minimal-ro-root"));
        assert!(args.windows(2).any(|w| w == ["--wt-exclude", ".env"]));
    }
}
