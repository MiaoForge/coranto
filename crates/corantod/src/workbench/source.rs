//! Source access is tied to an attached development checkout, never the review sandbox.
use super::*;
use crate::git_read::validate_repo_relative_path;
use axum::response::{IntoResponse, Response};
use std::fs::{self, File};
use std::io::{Read, Write};
use std::sync::Mutex;

const MAX_TEXT: u64 = 1024 * 1024;
static SAVE_LOCK: Mutex<()> = Mutex::new(());

pub(super) fn allowed(path: &str) -> bool {
    validate_repo_relative_path(path).is_ok()
        && !path.contains(':')
        && !path.split('/').any(|part| {
            let name = part.to_ascii_lowercase();
            matches!(
                name.as_str(),
                ".git" | ".coranto" | ".ssh" | ".gnupg" | ".env"
            ) || name.starts_with(".env.")
                || name.ends_with(".pem")
                || name.ends_with(".key")
        })
}

pub(super) fn empty() -> SourceResponse {
    SourceResponse {
        symbols: None,
        analysis: None,
        directories: vec![],
        files: vec![],
        content: None,
        version: None,
    }
}

// Walk one component at a time. On Linux pin the parent through its descriptor
// so that a directory rename cannot redirect the subsequent temporary write.
struct Directory {
    path: PathBuf,
    #[cfg(target_os = "linux")]
    _dir: File,
}
fn directory(root: &FsPath, sub: &str) -> Result<Directory, HttpError> {
    if !sub.is_empty() && !allowed(sub) {
        return Err(invalid("Invalid source directory"));
    }
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let open = |path: &FsPath| {
            File::options()
                .read(true)
                .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
                .open(path)
                .map_err(invalid)
        };
        let anchor = |dir: &File| PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        let mut dir = open(root)?;
        for part in FsPath::new(sub).components() {
            dir = open(&anchor(&dir).join(part))?;
            if anchor(&dir).join(".git").exists() {
                return Err(invalid("Nested repository"));
            }
        }
        Ok(Directory {
            path: anchor(&dir),
            _dir: dir,
        })
    }
    #[cfg(not(target_os = "linux"))]
    {
        let mut path = root.to_owned();
        for part in FsPath::new(sub).components() {
            path.push(part);
            if !path.symlink_metadata().map_err(invalid)?.is_dir()
                || !path.canonicalize().map_err(invalid)?.starts_with(root)
                || path.join(".git").exists()
            {
                return Err(invalid("Invalid directory"));
            }
        }
        Ok(Directory { path })
    }
}

pub(super) fn review_text(root: &FsPath, path: &str) -> Option<String> {
    if !allowed(path) {
        return None;
    }
    let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
    let parent = directory(root, dir).ok()?;
    Some(read(&parent.path.join(name)).ok()?.0)
}

fn read(path: &FsPath) -> Result<(String, fs::Permissions), HttpError> {
    let mut opts = File::options();
    opts.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    if !path.symlink_metadata().map_err(invalid)?.is_file() {
        return Err(invalid("Only regular files can be edited"));
    }
    let f = opts.open(path).map_err(invalid)?;
    let meta = f.metadata().map_err(invalid)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 || meta.mode() & 0o6000 != 0 {
            return Err(invalid("Cannot edit linked or privileged files"));
        }
    }
    if !meta.is_file() || meta.len() > MAX_TEXT {
        return Err(invalid("Expected a UTF-8 file up to 1 MiB"));
    }
    let mut text = String::new();
    f.take(MAX_TEXT + 1)
        .read_to_string(&mut text)
        .map_err(invalid)?;
    if text.len() as u64 > MAX_TEXT || text.contains('\0') {
        return Err(invalid("Binary or oversized source"));
    }
    Ok((text, meta.permissions()))
}

fn access(root: PathBuf, req: SourceRequest) -> Result<SourceResponse, HttpError> {
    let mut response = empty();
    if matches!(req.operation, SourceAction::List) {
        let dir = directory(&root, &req.path)?;
        for entry in fs::read_dir(&dir.path).map_err(invalid)?.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let relative = if req.path.is_empty() {
                name
            } else {
                format!("{}/{}", req.path, name)
            };
            if !allowed(&relative) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() && !entry.path().join(".git").exists() {
                response.directories.push(relative)
            } else if kind.is_file() {
                response.files.push(relative)
            }
            if response.files.len() + response.directories.len() > 10000 {
                return Err(invalid("Directory exceeds 10000 entries"));
            }
        }
        response.directories.sort();
        response.files.sort();
        return Ok(response);
    }
    let (sub, name) = req.path.rsplit_once('/').unwrap_or(("", &req.path));
    let parent = directory(&root, sub)?;
    let path = parent.path.join(name);
    let _lock = SAVE_LOCK.lock().map_err(internal)?;
    let (text, mode) = read(&path)?;
    let version = sha256_hex(&text);
    match req.operation {
        SourceAction::Read { known_version } => {
            if known_version.as_ref() != Some(&version) {
                response.content = Some(text)
            }
            response.version = Some(version);
        }
        SourceAction::Write {
            content,
            version: expected,
        } => {
            check(&expected, &version)?;
            if content.len() as u64 > MAX_TEXT || content.contains('\0') {
                return Err(invalid("Binary or oversized source"));
            }
            let mut file = tempfile::NamedTempFile::new_in(&parent.path).map_err(internal)?;
            file.write_all(content.as_bytes()).map_err(internal)?;
            file.as_file().set_permissions(mode).map_err(internal)?;
            file.as_file().sync_all().map_err(internal)?;
            check(&expected, &sha256_hex(&read(&path)?.0))?;
            file.persist(&path).map_err(internal)?;
            response.version = Some(sha256_hex(&content));
        }
        _ => return Err(invalid("Invalid source operation")),
    }
    Ok(response)
}

pub(crate) async fn handle(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_id): Path<String>,
    Json(req): Json<SourceRequest>,
) -> Result<Response, HttpError> {
    let (_, available, root) = checkout_root(&state, &repo_id, req.checkout.as_ref()).await?;
    let g = git(&state, &root);
    match &req.operation {
        SourceAction::Find => {
            let term = req.path.trim();
            if term.chars().count() < 2
                || term.len() > 160
                || term.contains(['*', '?', '[', '\\', '\0'])
            {
                return Err(invalid("Enter at least two literal characters"));
            }
            let list = g
                .run(&[
                    "ls-files",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    &format!(":(top,icase)*{term}*"),
                ])
                .await?;
            let mut files: Vec<_> = list
                .split_terminator('\0')
                .filter(|s| allowed(s))
                .map(str::to_owned)
                .collect();
            files.sort_by_key(|f| f.len());
            files.truncate(100);
            return Ok(Json(SourceResponse { files, ..empty() }).into_response());
        }
        SourceAction::List => {}
        _ => {
            if !allowed(&req.path) {
                return Err(invalid("Invalid source path"));
            }
            let listed = g
                .run(&[
                    "--literal-pathspecs",
                    "ls-files",
                    "--cached",
                    "--others",
                    "--exclude-standard",
                    "-z",
                    "--",
                    &req.path,
                ])
                .await?;
            if !listed.split_terminator('\0').any(|s| s == req.path) {
                return Err(invalid("Not a tracked or non-ignored source file"));
            }
        }
    }
    if let SourceAction::Analyze { content, query } = req.operation {
        if content.len() as u64 > MAX_TEXT || content.contains('\0') {
            return Err(invalid("Binary or oversized source"));
        }
        let path = req.path;
        let checked = root.clone();
        let file = path.clone();
        tokio::task::spawn_blocking(move || {
            let (sub, name) = file.rsplit_once('/').unwrap_or(("", &file));
            let parent = directory(&checked, sub)?;
            read(&parent.path.join(name)).map(|_| ())
        })
        .await
        .map_err(internal)??;
        // The attached checkout may itself be a linked worktree. Only share
        // a registered main checkout matching the validated Git common dir.
        let common = g
            .run(&["rev-parse", "--path-format=absolute", "--git-common-dir"])
            .await?;
        let primary = available
            .iter()
            .map(|w| PathBuf::from(&w.path))
            .find(|p| p.join(".git") == FsPath::new(common.trim_end()))
            .unwrap_or_else(|| root.clone());
        let project = clangd::Project::new(root, primary);
        let stream = query.is_none()
            && headers
                .get("accept")
                .is_some_and(|h| h == "application/x-ndjson");
        let document = clangd::Document {
            path,
            content,
            query,
        };
        if stream {
            let (tx, rx) = tokio::sync::mpsc::channel(2);
            let service = state.workbench.clangd.clone();
            let shutdown = state.shutdown.clone();
            let sandbox_config = state.runtime.sandbox_config.clone();
            let permit = state.runtime.updates.admit()?;
            tokio::spawn(async move {
                let _permit = permit;
                let result = service
                    .analyze(
                        &shutdown,
                        &sandbox_config,
                        project,
                        &repo_id,
                        document,
                        Some(&tx),
                    )
                    .await;
                let frame = match result {
                    Ok(value) => serde_json::to_vec(&value).map_err(std::io::Error::other),
                    Err(_) => Err(std::io::Error::other("clangd analysis failed")),
                };
                let _ = tx.send(frame).await;
            });
            let frames = futures_util::stream::unfold(rx, |mut rx| async move {
                rx.recv().await.map(|frame| (frame, rx))
            });
            return Ok((
                [(axum::http::header::CONTENT_TYPE, "application/x-ndjson")],
                axum::body::Body::from_stream(frames),
            )
                .into_response());
        }
        let result = state
            .workbench
            .clangd
            .analyze(
                &state.shutdown,
                &state.runtime.sandbox_config,
                project,
                &repo_id,
                document,
                None,
            )
            .await?;
        return Ok(Json(result).into_response());
    }
    // Capture audit metadata before moving `root`/`req` into blocking I/O, and
    // record it in a short `BEGIN IMMEDIATE` transaction only after the atomic
    // replace succeeds so we never hold the SQLite write lock across filesystem
    // I/O or log failed writes. No source text or absolute checkout path is logged.
    let audit_payload = if let SourceAction::Write { version, content } = &req.operation {
        Some(
            serde_json::json!({
                "operation": "source_save",
                "repo_id": repo_id,
                "checkout_hash": sha256_hex(&root.to_string_lossy()),
                "path": req.path,
                "old_version": version,
                "new_version": sha256_hex(content),
            })
            .to_string(),
        )
    } else {
        None
    };
    let result = tokio::task::spawn_blocking(move || access(root, req))
        .await
        .map_err(internal)??;
    if let Some(payload_json) = audit_payload {
        let audit_err = || {
            HttpError::internal(
                "audit_commit",
                "File was saved but audit logging failed. Reload before editing.",
            )
        };
        let mut tx = state.db.begin_immediate().await.map_err(|_| audit_err())?;
        coranto_db::store::append_audit_log_tx(
            &mut tx,
            &coranto_db::NewAuditLogEntry {
                created_at: crate::session::unix_secs_now() as i64,
                actor: "human".into(),
                event_type: coranto_core::AuditEventKind::HumanEdit,
                item_id: None,
                payload_json,
            },
        )
        .await
        .map_err(|_| audit_err())?;
        tx.commit().await.map_err(|_| audit_err())?;
    }
    Ok(Json(result).into_response())
}
