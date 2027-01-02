//! Read-only upstream access for daemon-owned Git object stores.
use crate::secret_file::ensure_private_dir;
use coranto_cli::{CliError, CliRunner, CliSpec};
use coranto_core::{is_valid_commit_sha_40, ProtocolKind};
use coranto_db::RepositoryRecord;
use coranto_github::GithubRepoSlug;
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
use tokio_util::sync::CancellationToken;

pub(crate) fn path_for(id: &str) -> Option<PathBuf> {
    let suffix = id.strip_prefix("repo-")?;
    if suffix.len() != 16 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let data = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|p| p.join(".local/share"))
        })?;
    Some(
        data.join("coranto/repositories")
            .join(id)
            .join("repository.git"),
    )
}

// Only the exact slot reserved for this record is managed. User checkouts,
// other repositories and old metadata-only records never receive Git writes.
pub(crate) fn managed_path(repo: &RepositoryRecord) -> Option<PathBuf> {
    let path = path_for(&repo.id)?;
    (repo.protocol == ProtocolKind::GithubPr
        && repo.local_git_path.as_deref().map(Path::new) == Some(path.as_path()))
    .then_some(path)
}

// Cache ownership never grants permission to modify an attached Git checkout.
pub(crate) fn cache_root(repo: &RepositoryRecord) -> Option<PathBuf> {
    if managed_path(repo).is_none()
        && !(repo.protocol == ProtocolKind::GithubPr
            && repo.slug.eq_ignore_ascii_case("llvm/llvm-project")
            && repo
                .local_git_path
                .as_deref()
                .is_some_and(|p| !p.is_empty()))
    {
        return None;
    }
    path_for(&repo.id)?.parent().map(Path::to_owned)
}

pub(crate) fn mainline(path: &Path) -> Option<String> {
    let head = path.join("HEAD");
    if !fs::symlink_metadata(path).ok()?.is_dir() || !fs::symlink_metadata(&head).ok()?.is_file() {
        return None;
    }
    Some(
        fs::read_to_string(head)
            .ok()?
            .trim()
            .strip_prefix("ref: refs/heads/")?
            .to_owned(),
    )
}

#[derive(Debug, thiserror::Error)]
pub(crate) enum ManagedError {
    #[error("托管仓库目录不可用，请检查磁盘空间与目录权限")]
    Storage,
    #[error("托管仓库与 GitHub 来源不匹配，请检查接入配置")]
    Invalid,
    #[error("{0}失败：{1}")]
    Git(&'static str, String),
    #[error("{0}超时，请重试")]
    Timeout(&'static str),
    #[error("操作已取消")]
    Cancelled,
    #[error("PR 版本已变化，请同步仓库后重新评审")]
    Stale,
    #[error("托管仓库尚未就绪，请先同步仓库")]
    Pending,
}

pub(crate) struct ManagedGit<'a> {
    runner: &'a CliRunner,
    spec: CliSpec,
    url: String,
    path: PathBuf,
    cancel: CancellationToken,
}

impl<'a> ManagedGit<'a> {
    pub(crate) fn for_repo(
        repo: &RepositoryRecord,
        runner: &'a CliRunner,
        git: &Path,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Option<Self>, ManagedError> {
        let Some(path) = managed_path(repo) else {
            return Ok(None);
        };
        Self::at(repo, path, runner, git, timeout, cancel).map(Some)
    }

    fn at(
        repo: &RepositoryRecord,
        path: PathBuf,
        runner: &'a CliRunner,
        git: &Path,
        timeout: Duration,
        cancel: CancellationToken,
    ) -> Result<Self, ManagedError> {
        let slug = GithubRepoSlug::parse(&repo.slug).map_err(|_| ManagedError::Invalid)?;
        let spec = CliSpec::new(git)
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "protocol.allow=never",
                "-c",
                "protocol.https.allow=always",
                "-c",
                "credential.https://github.com.helper=!gh auth git-credential",
            ])
            .env("GIT_TERMINAL_PROMPT", "0")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_COMMON_DIR")
            .env_remove("GIT_OBJECT_DIRECTORY")
            .env_remove("GIT_ALTERNATE_OBJECT_DIRECTORIES")
            .timeout(timeout.max(Duration::from_secs(300)));
        Ok(Self {
            runner,
            spec,
            url: format!("https://github.com/{slug}.git"),
            path,
            cancel,
        })
    }

    async fn run(
        &self,
        cwd: &Path,
        args: &[&str],
        operation: &'static str,
    ) -> Result<String, ManagedError> {
        let spec = self.spec.clone().cwd(cwd).args(args.iter().copied());
        self.run_spec(spec, operation).await
    }

    async fn run_spec(
        &self,
        spec: CliSpec,
        operation: &'static str,
    ) -> Result<String, ManagedError> {
        // Do not forward credential helper diagnostics or remote output to the UI.
        self.runner
            .run_checked_with_cancel(&spec, self.cancel.child_token())
            .await
            .map(|out| out.stdout_lossy().trim().to_owned())
            .map_err(|err| match err {
                CliError::Cancelled { .. } => ManagedError::Cancelled,
                CliError::Timeout { .. } => ManagedError::Timeout(operation),
                CliError::NonZeroExit {
                    stderr, exit_code, ..
                } => ManagedError::Git(
                    operation,
                    coranto_core::git_ref::git_failure_reason(
                        &String::from_utf8_lossy(&stderr),
                        exit_code.map(i64::from),
                    ),
                ),
                _ => ManagedError::Git(operation, "无法执行 Git，请检查本地环境".into()),
            })
    }

    // Fetch only the pinned objects requested by a synced PR, never a ref or
    // remote supplied by the browser. An attached checkout owns its refs and
    // FETCH_HEAD, so do not apply remote tracking mappings or run maintenance.
    pub(crate) async fn ensure_attached(
        state: &'a crate::server::AppState,
        repo: &RepositoryRecord,
        pr: &coranto_db::PrRecord,
        cancel: CancellationToken,
    ) -> Result<(), ManagedError> {
        if !is_valid_commit_sha_40(&pr.head_sha) || pr.pr_number <= 0 {
            return Ok(());
        }
        let path = repo
            .local_git_path
            .as_deref()
            .ok_or(ManagedError::Invalid)?;
        let store = Self::at(
            repo,
            PathBuf::from(path.trim()),
            &state.runtime.cli_runner,
            &state.runtime.git_bin,
            state.runtime.cli_timeout,
            cancel,
        )?;
        let mut pins = vec![pr.head_sha.as_str()];
        if is_valid_commit_sha_40(&pr.base_sha) && pr.base_sha != pr.head_sha {
            pins.push(&pr.base_sha);
        }
        let missing = store.missing_commits(&pins).await?;
        if missing.is_empty() {
            return Ok(());
        }
        let mut args = vec![
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--no-recurse-submodules",
            "--no-prune",
            "--no-auto-maintenance",
            "--no-write-commit-graph",
            "--refmap=",
            &store.url,
        ];
        args.extend(missing);
        store
            .run(&store.path, &args, "获取 PR 提交和目标快照")
            .await?;
        if !store.missing_commits(&pins).await?.is_empty() {
            return Err(ManagedError::Stale);
        }
        Ok(())
    }

    async fn missing_commits<'b>(&self, pins: &[&'b str]) -> Result<Vec<&'b str>, ManagedError> {
        let spec = self
            .spec
            .clone()
            .cwd(&self.path)
            .env("GIT_NO_LAZY_FETCH", "1")
            .args(["cat-file", "--batch-check=%(objecttype)"])
            .stdin_bytes(format!("{}\n", pins.join("\n")).into_bytes());
        let output = self.run_spec(spec, "检查本地 PR 提交").await?;
        let mut lines = output.lines();
        let mut missing = Vec::new();
        for &sha in pins {
            match lines.next() {
                Some("commit") => (),
                Some(line) if line.strip_suffix(" missing") == Some(sha) => missing.push(sha),
                _ => return Err(ManagedError::Stale),
            }
        }
        Ok(missing)
    }

    async fn check_store(&self) -> Result<(), ManagedError> {
        let dir = self.path.parent().ok_or(ManagedError::Storage)?;
        if !fs::symlink_metadata(dir).is_ok_and(|m| m.is_dir())
            || !fs::symlink_metadata(&self.path).is_ok_and(|m| m.is_dir())
        {
            return Err(ManagedError::Pending);
        }
        if self
            .run(
                &self.path,
                &["rev-parse", "--is-bare-repository"],
                "检查托管仓库",
            )
            .await?
            != "true"
            || self
                .run(
                    &self.path,
                    &["config", "--local", "--get", "remote.origin.url"],
                    "检查仓库来源",
                )
                .await?
                != self.url
        {
            return Err(ManagedError::Invalid);
        }
        Ok(())
    }

    pub(crate) async fn sync(&self) -> Result<(), ManagedError> {
        let dir = self.path.parent().ok_or(ManagedError::Storage)?;
        ensure_private_dir(dir.parent().ok_or(ManagedError::Storage)?)
            .map_err(|_| ManagedError::Storage)?;
        ensure_private_dir(dir).map_err(|_| ManagedError::Storage)?;
        if !self.path.try_exists().map_err(|_| ManagedError::Storage)? {
            let stage = tempfile::tempdir_in(dir).map_err(|_| ManagedError::Storage)?;
            let mut args = vec!["clone", "--bare", "--single-branch", "--no-tags", "--quiet"];
            // A local reference is just a transport accelerator. Borrow only
            // from the configured upstream, and keep no alternates dependency.
            let seed = std::env::var_os("CORANTO_GIT_REFERENCE").map(PathBuf::from);
            if let Some(reference) = seed.as_deref().filter(|p| p.is_absolute() && p.is_dir()) {
                let matches = self
                    .run(
                        reference,
                        &["config", "--local", "--get-regexp", r"^remote\..*\.url$"],
                        "检查本地对象来源",
                    )
                    .await
                    .is_ok_and(|urls| {
                        urls.lines()
                            .any(|row| row.split_once(' ').is_some_and(|(_, url)| url == self.url))
                    });
                if let Some(path) = reference.to_str().filter(|_| matches) {
                    args.extend(["--reference-if-able", path, "--dissociate"]);
                }
            }
            args.extend(["--", &self.url, "."]);
            self.run(stage.path(), &args, "克隆默认分支").await?;
            self.run(
                stage.path(),
                &[
                    "config",
                    "--local",
                    "remote.origin.pushurl",
                    "disabled://local-only",
                ],
                "关闭托管仓库推送",
            )
            .await?;
            if mainline(stage.path()).is_none() {
                return Err(ManagedError::Invalid);
            }
            self.run(
                stage.path(),
                &["rev-parse", "--verify", "HEAD^{commit}"],
                "读取默认分支提交",
            )
            .await?;
            fs::rename(stage.path(), &self.path).map_err(|_| ManagedError::Storage)?;
            return Ok(());
        }
        self.check_store().await?;
        let info = self
            .run(
                &self.path,
                &["ls-remote", "--symref", &self.url, "HEAD"],
                "读取默认分支",
            )
            .await?;
        let branch = info
            .lines()
            .find_map(|line| {
                line.strip_prefix("ref: refs/heads/")?
                    .strip_suffix("\tHEAD")
            })
            .ok_or(ManagedError::Invalid)?;
        let reference = format!("refs/heads/{branch}");
        self.run(
            &self.path,
            &["check-ref-format", &reference],
            "校验默认分支名",
        )
        .await?;
        self.fetch(&reference, &reference, "同步默认分支").await?;
        self.run(
            &self.path,
            &["symbolic-ref", "HEAD", &reference],
            "更新本地主线",
        )
        .await?;
        Ok(())
    }

    async fn fetch(
        &self,
        remote: &str,
        local: &str,
        operation: &'static str,
    ) -> Result<(), ManagedError> {
        self.run(
            &self.path,
            &[
                "fetch",
                "--quiet",
                "--no-tags",
                "--no-write-fetch-head",
                "--no-recurse-submodules",
                &self.url,
                &format!("+{remote}:{local}"),
            ],
            operation,
        )
        .await?;
        Ok(())
    }

    pub(crate) async fn target_tip(&self, branch: &str) -> Result<String, ManagedError> {
        self.check_store().await?;
        let remote = format!("refs/heads/{branch}");
        if coranto_core::validate_git_ref_strict(&remote).is_err()
            || remote.contains(':')
            || remote.contains('*')
        {
            return Err(ManagedError::Invalid);
        }
        let local = format!("refs/coranto/targets/{branch}");
        self.fetch(&remote, &local, "同步评审目标分支").await?;
        self.run(
            &self.path,
            &["rev-parse", "--verify", &local],
            "读取目标版本",
        )
        .await
    }

    pub(crate) async fn prepare_pr(&self, number: i64, sha: &str) -> Result<(), ManagedError> {
        if number <= 0 || !is_valid_commit_sha_40(sha) {
            return Err(ManagedError::Invalid);
        }
        self.check_store().await?;
        let local = format!("refs/coranto/pull/{number}");
        let args = ["rev-parse", "--verify", "--quiet", &local];
        match self.run(&self.path, &args, "检查本地 PR").await {
            Ok(value) if value == sha => return Ok(()),
            Ok(_) | Err(ManagedError::Git(..)) => (),
            Err(e) => return Err(e),
        }
        self.fetch(&format!("refs/pull/{number}/head"), &local, "获取 PR 提交")
            .await?;
        if self.run(&self.path, &args, "校验 PR 提交").await? != sha {
            return Err(ManagedError::Stale);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn git(dir: &Path, args: &[&str]) -> String {
        let spec = CliSpec::new("git")
            .cwd(dir)
            .args([
                "-c",
                "user.name=Fixture",
                "-c",
                "user.email=fixture@example.org",
                "-c",
                "commit.gpgsign=false",
                "-c",
                "core.hooksPath=/dev/null",
            ])
            .args(args.iter().copied())
            .timeout(Duration::from_secs(10));
        CliRunner::new()
            .run_checked(&spec)
            .await
            .expect("fixture git")
            .stdout_lossy()
            .trim()
            .to_owned()
    }

    #[tokio::test]
    async fn managed_git_clone_refresh_and_pin_pr_offline() {
        let tmp = tempfile::tempdir().unwrap();
        let remote = tmp.path().join("remote");
        let runner = CliRunner::new();
        let store = ManagedGit {
            runner: &runner,
            spec: CliSpec::new("git")
                .args([
                    "-c",
                    "protocol.allow=never",
                    "-c",
                    "protocol.file.allow=always",
                ])
                .timeout(Duration::from_secs(10)),
            path: tmp.path().join("stores/one/repository.git"),
            url: format!("file://{}", remote.display()),
            cancel: CancellationToken::new(),
        };
        assert!(store.sync().await.is_err());
        assert!(!store.path.exists());
        fs::create_dir(&remote).unwrap();
        git(&remote, &["init", "-b", "trunk"]).await;
        git(&remote, &["commit", "--allow-empty", "-m", "base"]).await;
        let base = git(&remote, &["rev-parse", "HEAD"]).await;
        git(&remote, &["switch", "-c", "topic"]).await;
        git(&remote, &["commit", "--allow-empty", "-m", "topic"]).await;
        let head = git(&remote, &["rev-parse", "HEAD"]).await;
        git(&remote, &["update-ref", "refs/pull/7/head", &head]).await;
        git(&remote, &["switch", "trunk"]).await;
        store.sync().await.unwrap();
        assert_eq!(mainline(&store.path).as_deref(), Some("trunk"));
        assert_eq!(git(&store.path, &["rev-parse", "HEAD"]).await, base);
        assert_eq!(
            git(&store.path, &["remote", "get-url", "--push", "origin"]).await,
            "disabled://local-only"
        );
        assert!(git(
            &store.path,
            &["for-each-ref", "refs/coranto", "refs/heads/topic"]
        )
        .await
        .is_empty());
        assert!(matches!(
            store.prepare_pr(7, &base).await,
            Err(ManagedError::Stale)
        ));
        store.prepare_pr(7, &head).await.unwrap();
        assert_eq!(
            git(&store.path, &["rev-parse", "refs/coranto/pull/7"]).await,
            head
        );
        assert_eq!(git(&store.path, &["rev-parse", "HEAD"]).await, base);
        git(&remote, &["branch", "-m", "release/stable"]).await;
        git(&remote, &["commit", "--allow-empty", "-m", "next"]).await;
        assert_eq!(
            store.target_tip("release/stable").await.unwrap(),
            git(&remote, &["rev-parse", "HEAD"]).await
        );
        assert!(store.target_tip("trunk:refs/heads/evil").await.is_err());
        assert_eq!(git(&store.path, &["rev-parse", "HEAD"]).await, base);
        store.sync().await.unwrap();
        assert_eq!(mainline(&store.path).as_deref(), Some("release/stable"));
        assert_eq!(
            git(&store.path, &["rev-parse", "HEAD"]).await,
            git(&remote, &["rev-parse", "HEAD"]).await
        );
        fs::rename(&remote, tmp.path().join("offline")).unwrap();
        store.prepare_pr(7, &head).await.unwrap();
        assert!(store.prepare_pr(9, &head).await.is_err());
        assert!(store.sync().await.is_err());
        assert_eq!(mainline(&store.path).as_deref(), Some("release/stable"));
    }
}
