//! Local review snapshots share the diff, worktree and ACP pipelines. No remote
//! PR record or branch ref is created for a snapshot.
use crate::{
    diff_parser::parse_unified_diff, error::HttpError, git_read::read_only_git_spec,
    handlers::require_mutation_auth, server::AppState,
};
use axum::{
    extract::{Path, State},
    http::HeaderMap,
    Json,
};
use coranto_cli::{CliRunner, CliSpec};
use coranto_core::{workbench::*, ItemRole, ProtocolKind, TriageState};
use coranto_db::{sha256_hex, ItemRecord, PrDiffRecord};
use std::path::{Path as FsPath, PathBuf};

pub(crate) mod chat;
pub(crate) mod clangd;
pub(crate) mod source;
pub(crate) mod watch;

const LIMIT: usize = 8 * 1024 * 1024;
fn invalid(msg: impl ToString) -> HttpError {
    HttpError::bad_request("local_git", msg.to_string())
}
fn internal(e: impl ToString) -> HttpError {
    HttpError::internal("local_snapshot", e.to_string())
}

struct Git<'a> {
    runner: &'a CliRunner,
    spec: CliSpec,
}

impl Git<'_> {
    async fn run(&self, args: &[&str]) -> Result<String, HttpError> {
        self.exec(self.spec.clone().args(args)).await
    }

    async fn exec(&self, spec: CliSpec) -> Result<String, HttpError> {
        let out = self
            .runner
            .run(&spec.max_output_bytes(LIMIT + 1))
            .await
            .map_err(internal)?;
        if !out.success() {
            let error = format!("{}{}", out.stderr_lossy(), out.stdout_lossy());
            return Err(invalid(error.chars().take(1024).collect::<String>()));
        }
        let text = String::from_utf8(out.stdout).map_err(|_| invalid("Git output is not UTF-8"))?;
        if text.len() > LIMIT || text.contains("\n...[output truncated]...\n") {
            return Err(invalid("Git output exceeds 8 MiB"));
        }
        Ok(text)
    }

    async fn resolve(&self, name: &str) -> Result<String, HttpError> {
        let name = coranto_core::git_ref::validate_git_ref_strict(name).map_err(invalid)?;
        Ok(self
            .run(&[
                "rev-parse",
                "--verify",
                "--end-of-options",
                &format!("{name}^{{commit}}"),
            ])
            .await?
            .trim()
            .into())
    }

    async fn tree(&self) -> Result<String, HttpError> {
        Ok(self.run(&["write-tree"]).await?.trim().into())
    }

    // Plumbing only: no user identity, hooks, signing, branch or reflog changes.
    // Fixed metadata gives identical inputs the same detached review revision.
    async fn freeze(&self, tree: &str, parent: &str) -> Result<String, HttpError> {
        let mut spec = self.spec.clone();
        for who in ["AUTHOR", "COMMITTER"] {
            spec = spec
                .env(format!("GIT_{who}_NAME"), "Coranto")
                .env(format!("GIT_{who}_EMAIL"), "snapshot@localhost")
                .env(format!("GIT_{who}_DATE"), "2000-01-01T00:00:00Z");
        }
        Ok(self
            .exec(spec.args([
                "commit-tree",
                tree,
                "-p",
                parent,
                "-m",
                "Coranto local review snapshot",
            ]))
            .await?
            .trim()
            .into())
    }

    async fn diff(&self, base: &str, target: Option<&str>) -> Result<String, HttpError> {
        let mut args = vec![
            "diff",
            "--binary",
            "--no-renames",
            "--no-ext-diff",
            "--no-textconv",
            "--no-color",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            base,
        ];
        args.extend(target);
        args.push("--");
        self.run(&args).await
    }

    async fn apply(&self, patch: &str, reverse: bool) -> Result<(), HttpError> {
        let mut spec = self
            .spec
            .clone()
            .args(["apply", "--cached", "--whitespace=nowarn"]);
        if reverse {
            spec = spec.arg("--reverse");
        }
        self.exec(spec.stdin_bytes(patch.as_bytes())).await?;
        Ok(())
    }
}

fn file_sections(raw: &str) -> impl Iterator<Item = &str> {
    let starts = raw.match_indices("\ndiff --git ").map(|(i, _)| i + 1);
    std::iter::once(0)
        .chain(starts.clone())
        .zip(starts.chain([raw.len()]))
        .map(move |(a, b)| &raw[a..b])
        .filter(|s| !s.is_empty())
}

// Only reapply bytes from the daemon's freshly computed diff. The browser
// never submits a path, patch or Git option for index writes.
fn selected_patch(raw: &str, file: u32, hunk: Option<u32>) -> Result<String, HttpError> {
    let part = file_sections(raw)
        .nth(file as usize)
        .ok_or_else(|| invalid("Unknown file"))?;
    let Some(n) = hunk else {
        return Ok(part.into());
    };
    let mut starts = part.match_indices("\n@@ ").map(|(i, _)| i + 1);
    let first = starts.next().ok_or_else(|| invalid("No text hunk"))?;
    let header = &part[..first];
    if !header.contains("\n--- a/")
        || !header.contains("\n+++ b/")
        || header.contains("\nold mode ")
    {
        return Err(invalid(
            "Stage the whole file for additions, deletions or mode changes",
        ));
    }
    let mut offsets = std::iter::once(first).chain(starts);
    let start = offsets
        .nth(n as usize)
        .ok_or_else(|| invalid("Unknown hunk"))?;
    Ok(format!(
        "{header}{}",
        &part[start..offsets.next().unwrap_or(part.len())]
    ))
}

fn check(expected: &str, actual: &str) -> Result<(), HttpError> {
    if expected != actual {
        return Err(HttpError::conflict(
            "local_changed",
            "Working tree changed. Refresh and retry.",
        ));
    }
    Ok(())
}

fn git<'a>(state: &'a AppState, path: &FsPath) -> Git<'a> {
    Git {
        runner: &state.cli_runner,
        spec: read_only_git_spec(&state.git_bin, path, state.cli_timeout)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .args([
                "-c",
                "core.quotePath=false",
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "color.ui=false",
            ]),
    }
}

async fn checkouts(state: &AppState, root: &FsPath) -> Result<Vec<LocalCheckout>, HttpError> {
    let output = git(state, root)
        .run(&["worktree", "list", "--porcelain", "-z"])
        .await?;
    let review_root = state
        .worktrees
        .root()
        .canonicalize()
        .unwrap_or_else(|_| state.worktrees.root().to_owned());
    let mut result = Vec::new();
    for entry in output.split("\0\0") {
        let mut fields = entry.split('\0');
        let Some(path) = fields.next().and_then(|s| s.strip_prefix("worktree ")) else {
            continue;
        };
        let Ok(path) = PathBuf::from(path).canonicalize() else {
            continue;
        };
        if path.starts_with(&review_root) || entry.split('\0').any(|s| s == "bare") {
            continue;
        }
        let branch = fields
            .find_map(|f| f.strip_prefix("branch refs/heads/"))
            .unwrap_or("HEAD");
        result.push(LocalCheckout {
            path: path.to_string_lossy().into_owned(),
            branch: branch.into(),
        });
    }
    Ok(result)
}

pub(crate) async fn handle(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_id): Path<String>,
    Json(mut req): Json<WorkbenchRequest>,
) -> Result<Json<WorkbenchResponse>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let (repo, mut available, mut path) =
        checkout_root(&state, &repo_id, req.checkout.as_ref()).await?;
    if let LocalAction::Create { name } | LocalAction::OpenBranch { name } = &req.operation {
        let g = git(&state, &path);
        let name = coranto_core::git_ref::validate_git_ref_strict(name).map_err(invalid)?;
        g.run(&["check-ref-format", &format!("refs/heads/{name}")])
            .await?;

        let parent = state
            .worktrees
            .root()
            .parent()
            .ok_or_else(|| invalid("No workspace root"))?
            .join("workspaces")
            .join(&sha256_hex(&repo_id)[..16]);
        tokio::fs::create_dir_all(&parent).await.map_err(internal)?;
        let new_path = parent.join(&sha256_hex(&name)[..16]);
        let add = g.spec.clone().args(["worktree", "add"]);
        if matches!(req.operation, LocalAction::OpenBranch { .. }) {
            // Never let Git guess a remote branch or bypass its in-use check.
            g.run(&[
                "show-ref",
                "--verify",
                "--quiet",
                &format!("refs/heads/{name}"),
            ])
            .await
            .map_err(|_| invalid("Local branch not found"))?;
            g.exec(add.arg("--no-guess-remote").arg(&new_path).arg(&name))
                .await?;
        } else {
            let start = g.resolve(req.target.as_deref().unwrap_or("HEAD")).await?;
            g.exec(add.args(["-b", &name]).arg(&new_path).arg(start))
                .await?;
        }
        path = new_path.canonicalize().map_err(internal)?;
        available = checkouts(&state, &path).await?;
        req.scope = LocalScope::Working;
        req.operation = LocalAction::Inspect;
    }
    let g = git(&state, &path);
    let head = g.resolve("HEAD").await?;
    let refs = g
        .run(&[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(refname:short)%09%(refname)%09%(HEAD)%09%(upstream:short)",
            "refs/heads",
            "refs/remotes",
        ])
        .await?;
    // Only count already-fetched commits. Missing upstream refs must not block the diff.
    let mut upstream = None;
    let mut local_branches = Vec::new();
    let mut branches = Vec::new();
    for line in refs.lines() {
        if let [name, full, current, tracking] = line.split('\t').collect::<Vec<_>>()[..] {
            branches.push(name.to_owned());
            if let Some(local) = full.strip_prefix("refs/heads/") {
                local_branches.push(local.to_owned());
            }
            if current == "*" && !tracking.is_empty() {
                upstream = Some(tracking.to_owned());
            }
        }
    }
    let mut ahead = None;
    let mut behind = None;
    if let Some(name) = &upstream {
        if let Ok(counts) = g
            .run(&[
                "rev-list",
                "--count",
                "--left-right",
                "--end-of-options",
                &format!("HEAD...{name}"),
                "--",
            ])
            .await
        {
            let mut fields = counts.split_whitespace();
            ahead = fields.next().and_then(|v| v.parse().ok());
            behind = fields.next().and_then(|v| v.parse().ok());
        }
    }
    let commits = g
        .run(&["log", "-50", "--format=%H %s", "HEAD", "--"])
        .await?
        .lines()
        .map(str::to_owned)
        .collect();
    let mut target = head.clone();
    let mut base = head.clone();
    let mut baseline = head.clone();
    let temp = tempfile::tempdir().map_err(internal)?;
    let index = temp.path().join("index");
    let isolated = Git {
        runner: g.runner,
        spec: g.spec.clone().env("GIT_INDEX_FILE", &index),
    };
    let raw = match req.scope {
        LocalScope::Staged | LocalScope::Unstaged | LocalScope::Working => {
            let real = g
                .run(&["rev-parse", "--path-format=absolute", "--git-path", "index"])
                .await?;
            // Git compares entry timestamps against the index mtime to detect
            // same-size edits within one clock tick. Keep both from one inode.
            tokio::task::spawn_blocking(move || {
                let mut source = std::fs::File::open(real.trim_end_matches('\n'))?;
                let modified = source.metadata()?.modified()?;
                let mut copy = std::fs::File::create_new(index)?;
                std::io::copy(&mut source, &mut copy)?;
                copy.set_modified(modified)
            })
            .await
            .map_err(internal)?
            .map_err(invalid)?;
            if !isolated.run(&["ls-files", "-u"]).await?.is_empty() {
                return Err(invalid("Resolve index conflicts first"));
            }
            let staged = isolated.tree().await?;
            if req.scope == LocalScope::Staged {
                target = staged;
                g.diff(&head, Some(&target)).await?
            } else {
                if req.scope == LocalScope::Unstaged {
                    baseline = staged;
                }
                isolated
                    .run(&["add", "--intent-to-add", "--ignore-removal", "--", "."])
                    .await?;
                isolated.diff(&baseline, None).await?
            }
        }
        LocalScope::Commit => {
            target = g.resolve(req.target.as_deref().unwrap_or("HEAD")).await?;
            base = g
                .run(&["rev-parse", "--verify", &format!("{target}^1")])
                .await?
                .trim()
                .into();
            g.diff(&base, Some(&target)).await?
        }
        LocalScope::Merge | LocalScope::Branch => {
            target = g.resolve(req.target.as_deref().unwrap_or("HEAD")).await?;
            let default = ["upstream/main", "origin/main", "main", "master"]
                .into_iter()
                .find(|s| branches.iter().any(|b| b == s))
                .unwrap_or("HEAD");
            base = g.resolve(req.base.as_deref().unwrap_or(default)).await?;
            let from = if req.scope == LocalScope::Merge {
                target = g
                    .run(&["merge-tree", "--write-tree", &base, &target])
                    .await?
                    .trim()
                    .into();
                base.clone()
            } else {
                g.run(&["merge-base", &base, &target]).await?.trim().into()
            };
            g.diff(&from, Some(&target)).await?
        }
    };
    let fingerprint = sha256_hex(&format!(
        "{}\0{:?}\0{head}\0{base}\0{baseline}\0{target}\0{raw}",
        path.display(),
        req.scope
    ));
    let files = parse_unified_diff(&raw);
    if files.len() != file_sections(&raw).count() {
        return Err(invalid("Unsupported Git diff"));
    }
    let mut item_id = None;
    let mut revision = None;
    match req.operation {
        LocalAction::Stage {
            file,
            hunk,
            fingerprint: ref expected,
        }
        | LocalAction::Unstage {
            file,
            hunk,
            fingerprint: ref expected,
        } => {
            let reverse = matches!(req.operation, LocalAction::Unstage { .. });
            if req.scope
                != if reverse {
                    LocalScope::Staged
                } else {
                    LocalScope::Unstaged
                }
            {
                return Err(invalid("Invalid staging scope"));
            }
            check(expected, &fingerprint)?;
            g.apply(&selected_patch(&raw, file, hunk)?, reverse).await?;
        }
        LocalAction::Snapshot {
            fingerprint: ref expected,
        } => {
            check(expected, &fingerprint)?;
            if raw.is_empty() {
                return Err(invalid("Nothing to review"));
            }
            let sha = match req.scope {
                LocalScope::Staged | LocalScope::Merge => g.freeze(&target, &base).await?,
                LocalScope::Working | LocalScope::Unstaged => {
                    if req.scope == LocalScope::Unstaged
                        && g.run(&["rev-parse", &format!("{head}^{{tree}}")])
                            .await?
                            .trim()
                            != baseline
                    {
                        base = g.freeze(&baseline, &head).await?;
                    }
                    isolated.run(&["read-tree", &baseline]).await?;
                    isolated.apply(&raw, false).await?;
                    g.freeze(&isolated.tree().await?, &base).await?
                }
                _ => target.clone(),
            };
            let id = format!(
                "local-{}",
                &sha256_hex(&format!("{repo_id}:{fingerprint}"))[..32]
            );
            let now = crate::session::unix_secs_now() as i64;
            let mut tx = state.db.begin_immediate().await.map_err(internal)?;
            coranto_db::store::upsert_item_tx(
                &mut tx,
                &ItemRecord {
                    id: id.clone(),
                    repo_id,
                    protocol: ProtocolKind::GithubPr,
                    external_id: id.clone(),
                    role: ItemRole::Authored,
                    title: format!("Self Review · {} · {:?}", repo.display_name, req.scope),
                    author_name: "Local".into(),
                    author_email: None,
                    latest_revision: sha.clone(),
                    status: "local_snapshot".into(),
                    triage_state: TriageState::Inbox,
                    snooze_until: None,
                    created_at: now,
                    updated_at: now,
                },
            )
            .await
            .map_err(internal)?;
            coranto_db::store::upsert_pr_diff_tx(
                &mut tx,
                &PrDiffRecord {
                    item_id: id.clone(),
                    head_sha: sha.clone(),
                    base_sha: base.clone(),
                    base_ref: "local".into(),
                    raw_diff: raw,
                    updated_at: now,
                },
            )
            .await
            .map_err(internal)?;
            tx.commit().await.map_err(internal)?;
            item_id = Some(id);
            revision = Some(sha);
        }
        _ => {}
    }
    Ok(Json(WorkbenchResponse {
        checkout: path.to_string_lossy().into_owned(),
        checkouts: available,
        upstream,
        ahead,
        behind,
        local_branches,
        branches,
        commits,
        head,
        base,
        target,
        fingerprint,
        files,
        item_id,
        revision,
    }))
}

pub(crate) async fn checkout_root(
    state: &AppState,
    repo_id: &str,
    checkout: Option<&String>,
) -> Result<(coranto_db::RepositoryRecord, Vec<LocalCheckout>, PathBuf), HttpError> {
    let repo = state
        .db
        .get_repository(repo_id)
        .await
        .map_err(internal)?
        .ok_or_else(|| invalid("Unknown repository"))?;
    if crate::managed_git::managed_path(&repo).is_some() {
        return Err(invalid("Attach a local checkout first"));
    }
    let root = PathBuf::from(
        repo.local_git_path
            .as_deref()
            .ok_or_else(|| invalid("Attach a local checkout first"))?,
    )
    .canonicalize()
    .map_err(invalid)?;
    let available = checkouts(state, &root).await?;
    let path = checkout.map(PathBuf::from).unwrap_or_else(|| root.clone());
    if !available.iter().any(|w| FsPath::new(&w.path) == path) {
        return Err(invalid("Select a registered local checkout"));
    }
    // A stale worktree registration can point at a replacement directory.
    // Re-check its ownership before allowing any writes to the selected index.
    let common = ["rev-parse", "--path-format=absolute", "--git-common-dir"];
    let selected = git(state, &path);
    if selected.run(&common).await? != git(state, &root).run(&common).await?
        || !selected
            .run(&["rev-parse", "--show-prefix"])
            .await?
            .trim()
            .is_empty()
    {
        return Err(invalid("Checkout no longer belongs to this repository"));
    }
    Ok((repo, available, path))
}
