use super::*;
use crate::managed_git::ManagedGit;
use coranto_cli::{CliOutput, CliSpec};
use coranto_core::{is_valid_commit_sha_40, BuildRecipeStepDto};

fn diagnostic(out: &CliOutput) -> String {
    coranto_core::git_ref::git_failure_reason(&out.stderr_lossy(), out.exit_code.map(i64::from))
}

impl Review {
    fn git_spec(&self) -> CliSpec {
        CliSpec::new(&self.state.runtime.git_bin)
            .cwd(&self.path)
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .env_remove("GIT_INDEX_FILE")
            .env("GIT_NO_LAZY_FETCH", "1")
            .env("GIT_TERMINAL_PROMPT", "0")
            .args([
                "-c",
                "core.hooksPath=/dev/null",
                "-c",
                "protocol.allow=never",
            ])
            .timeout(self.state.runtime.cli_timeout)
    }
    pub(super) async fn checkout(
        &self,
        tree: &str,
        cancel: &CancellationToken,
    ) -> Result<tempfile::TempDir, String> {
        let state = &self.state;
        let spec = self.git_spec();
        // A disposable index and checkout leave HEAD, refs and the user's dirty files alone.
        let tmp = tempfile::Builder::new()
            .prefix("integration-")
            .tempdir_in(state.review.worktrees.root())
            .map_err(|e| e.to_string())?;
        let path = tmp.path().join("source");
        std::fs::create_dir(&path).map_err(|e| e.to_string())?;
        let isolated = spec
            .env("GIT_INDEX_FILE", tmp.path().join("index"))
            .env("GIT_WORK_TREE", &path);
        self.git(&isolated, &["read-tree", tree], cancel).await?;
        self.git(
            &isolated,
            &[
                "checkout-index",
                "--all",
                &format!("--prefix={}/", path.display()),
            ],
            cancel,
        )
        .await?;
        Ok(tmp)
    }
    async fn git(
        &self,
        spec: &CliSpec,
        args: &[&str],
        cancel: &CancellationToken,
    ) -> Result<CliOutput, String> {
        let out = self
            .state
            .runtime
            .cli_runner
            .run_with_cancel(
                &spec.clone().args(args.iter().copied()),
                cancel.child_token(),
            )
            .await
            .map_err(|e| format!("git {}：{e}", args[0]))?;
        if out.success() || (args[0] == "merge-tree" && out.exit_code == Some(1)) {
            Ok(out)
        } else {
            Err(format!("git {}：{}", args[0], diagnostic(&out)))
        }
    }

    pub(super) async fn integrate(
        &self,
        steps: &[BuildRecipeStepDto],
        auto: bool,
        cancel: &CancellationToken,
        progress: &ReviewProgress,
    ) -> Result<String, String> {
        let state = &self.state;
        let repo = state
            .db
            .get_repository(&self.item.repo_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or("找不到仓库")?;
        let (base, label, reference) = if self.item.status == "local_snapshot" {
            (self.local_base().await?, "本地快照", "HEAD".to_owned())
        } else {
            let pr = state
                .db
                .get_pr_record(&self.item.id)
                .await
                .map_err(|e| e.to_string())?
                .ok_or("找不到 PR")?;
            if self.revision != pr.head_sha || !is_valid_commit_sha_40(&self.revision) {
                return Err("评审版本变化，请刷新".into());
            }
            let managed = ManagedGit::for_repo(
                &repo,
                &state.runtime.cli_runner,
                &state.runtime.git_bin,
                state.runtime.cli_timeout,
                cancel.child_token(),
            )
            .map_err(|e| e.to_string())?;
            let (base, label) = if let Some(git) = managed {
                (
                    git.target_tip(&pr.base_ref)
                        .await
                        .map_err(|e| e.to_string())?,
                    "目标分支",
                )
            } else {
                // A reused worktree may predate a newer synchronized base.
                if !self.create {
                    ManagedGit::ensure_attached(state, &repo, &pr, cancel.child_token())
                        .await
                        .map_err(|e| e.to_string())?;
                }
                (pr.base_sha, "同步快照")
            };
            (base, label, pr.base_ref)
        };
        if !is_valid_commit_sha_40(&base) {
            return Err("目标提交无效".into());
        }
        let spec = self.git_spec();
        let ancestor = self
            .git(&spec, &["merge-base", &base, &self.revision], cancel)
            .await?
            .stdout_lossy()
            .trim()
            .to_owned();
        if !is_valid_commit_sha_40(&ancestor) {
            return Err("无法确定共同祖先".into());
        }
        let evidence = format!("{label} {reference} @ {base} · 共同祖先 {ancestor}");
        progress("review_base", evidence.clone());
        let merge = self
            .git(
                &spec,
                &[
                    "merge-tree",
                    "--write-tree",
                    "--name-only",
                    "--no-messages",
                    &base,
                    &self.revision,
                ],
                cancel,
            )
            .await?;
        let stdout = merge.stdout_lossy();
        let mut lines = stdout.lines();
        let tree = lines
            .next()
            .filter(|s| is_valid_commit_sha_40(s))
            .ok_or("无效的合并树")?;
        if !merge.success() {
            let files = lines
                .take_while(|l| !l.is_empty())
                .take(6)
                .collect::<Vec<_>>()
                .join("、");
            let paths =
                coranto_guardrail::redact_string_secrets(&truncate_utf8_bounded(&files, 400).0);
            return Ok(format!("{evidence}\n合并冲突 · {paths} · 未运行合并后测试"));
        }
        let _ = self.snapshot.set((base, tree.to_string()));
        if steps.is_empty() {
            return Ok(format!(
                "{evidence}\n可合并 · 尚未运行合并后测试，等待 Agent 规划验证"
            ));
        }
        let tmp = self.checkout(tree, cancel).await?;
        let path = tmp.path().join("source");
        progress(
            "review_merged",
            "合并无冲突 · 在临时目录验证合并结果".into(),
        );
        let mut steps = steps.to_vec();
        let _view = if auto && steps[0].program == "python3" && steps[0].id == "auto-test" {
            self.python_cache(&path, &mut steps[0], cancel, progress)
                .await
        } else {
            None
        };
        coranto_build::validate_recipe_steps(&steps).map_err(|e| e.to_string())?;
        let mut cfg = state.runtime.sandbox_config.clone();
        cfg.unshare_net = true;
        let mut failures = Vec::new();
        for step in &steps {
            let spec = coranto_build::build_step_spec(&path, step);
            let sb = coranto_sandbox::SandboxSpec::new(
                cfg.clone(),
                state.review.worktrees.root(),
                &path,
            )
            .wrap_cli_spec(&spec)
            .map_err(|e| e.to_string())?;
            let out = state
                .runtime
                .cli_runner
                .run_with_cancel(&sb.cli_spec, cancel.child_token())
                .await
                .map_err(|e| e.to_string())?;
            if !out.success() {
                let logs = format!("{}\n{}", out.stderr_lossy(), out.stdout_lossy());
                let exit = out
                    .exit_code
                    .map(|code| format!("退出码 {code}"))
                    .unwrap_or_else(|| "进程中断".into());
                let cause = logs
                    .lines()
                    .find(|line| {
                        line.starts_with("FAIL: ")
                            || line.starts_with("FAILED ")
                            || line.starts_with("error: ")
                            || line.contains("Error: ")
                    })
                    .unwrap_or("");
                let summary = if cause.is_empty() {
                    String::new()
                } else {
                    format!(
                        " · {}",
                        coranto_guardrail::redact_string_secrets(
                            &truncate_utf8_bounded(cause, 256).0
                        )
                    )
                };
                failures.push(format!(
                    "{} · {exit}{summary}\n{}",
                    step.name,
                    coranto_guardrail::redact_string_secrets(&truncate_utf8_bounded(&logs, 2048).0)
                ));
                if !step.continue_on_error {
                    break;
                }
            }
        }
        let summary = if failures.is_empty() {
            format!("合并后验证通过 · {} 步", steps.len())
        } else {
            format!("合并后验证失败 · {}", failures.join("\n"))
        };
        Ok(format!("{evidence}\n{summary}"))
    }
}
