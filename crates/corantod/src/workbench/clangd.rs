//! Narrow LSP client. Browsers can submit an open document, never arbitrary
//! JSON-RPC, server arguments, compiler paths or filesystem URIs.
use super::*;
use serde_json::{json, Value};
use std::{io, process::Stdio, sync::Arc, time::Duration};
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

    fn spawn(&self) -> io::Result<Child> {
        // Fail closed on hosts without bubblewrap. Compile flags and source
        // files belong to the checkout and must not get the daemon's authority.
        let mut cmd = Command::new("bwrap");
        cmd.env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("HOME", "/tmp")
            .args([
                "--die-with-parent",
                "--new-session",
                "--unshare-all",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--tmpfs",
                "/tmp",
            ]);
        for path in ["/usr", "/lib", "/lib64", "/bin"] {
            if FsPath::new(path).exists() {
                cmd.args(["--ro-bind", path, path]);
            }
        }
        // Mount siblings separately: a read-only checkout cannot acquire a
        // missing build/ mount point. Omit private entries and symlinks.
        cmd.arg("--dir").arg(&self.mount);
        for entry in std::fs::read_dir(&self.root)? {
            let entry = entry?;
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let kind = entry.file_type()?;
            if name == ".cache"
                || !source::allowed(&name)
                || !(kind.is_dir() || kind.is_file())
                || ((self.mount.join(&name) == self.directory || name == "compile_commands.json")
                    && self.database == "shared")
            {
                continue;
            }
            cmd.arg("--ro-bind")
                .arg(entry.path())
                .arg(self.mount.join(name));
        }
        if self.database == "shared" && self.directory.parent() != Some(&self.mount) {
            // Never mount the whole primary tree over the selected checkout.
            let db = self.directory.join("compile_commands.json");
            cmd.arg("--ro-bind")
                .arg(&db)
                .arg(self.mount.join("compile_commands.json"));
        } else if self.database == "shared" {
            cmd.arg("--ro-bind")
                .arg(&self.directory)
                .arg(&self.directory);
        }
        let indexed = self.mode != Mode::Dynamic;
        if indexed {
            cmd.arg("--ro-bind")
                .arg(self.directory.join("compile_commands.json"))
                .arg("/tmp/cdb/compile_commands.json");
            match &self.mode {
                Mode::Publish(stage) => {
                    cmd.arg("--bind").arg(stage).arg("/tmp/cdb/.cache/clangd");
                }
                Mode::Shared(seed) => {
                    // Only this namespace sees new/updated shards. No worktree
                    // or untrusted agent can write into the published snapshot.
                    cmd.arg("--overlay-src")
                        .arg(seed)
                        .args(["--tmp-overlay", "/tmp/cdb/.cache/clangd"]);
                }
                Mode::Dynamic => {}
            }
        }
        cmd.arg("--chdir")
            .arg(&self.mount)
            .arg("--")
            .arg("/usr/bin/clangd")
            .args([
                if indexed {
                    "--background-index=true"
                } else {
                    "--background-index=false"
                },
                "--background-index-priority=low",
                "--enable-config=false",
                "--clang-tidy=false",
                "--header-insertion=never",
                "--pch-storage=memory",
                if indexed { "--log=info" } else { "--log=error" },
                if matches!(self.mode, Mode::Publish(_)) {
                    "-j=8"
                } else {
                    "-j=2"
                },
            ])
            .arg(format!(
                "--compile-commands-dir={}",
                if indexed {
                    FsPath::new("/tmp/cdb")
                } else {
                    if self.database == "shared" && self.directory.parent() != Some(&self.mount) {
                        &self.mount
                    } else {
                        &self.directory
                    }
                }
                .display()
            ))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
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
                    match Client::start(project.clone(), uri.clone(), monitor).await {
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
                            Client::start(project, uri.clone(), monitor)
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

    async fn start(project: Project, uri: String, monitor: Monitor) -> io::Result<Self> {
        let lease = match &project.mode {
            Mode::Shared(path) => Some(index::ReadLease::new(path)?),
            _ => None,
        };
        let mut child = project.spawn()?;
        let mut c = Self {
            progress: monitor.subscribe(),
            transport: Transport::new(&mut child, monitor)?,
            _child: child,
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

// Child::id is the bubblewrap supervisor. Include its PID-namespace
// helper and clangd itself, with bounded traversal even on unusual hosts.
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
}
