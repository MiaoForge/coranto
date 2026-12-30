use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coranto_build::{
    compute_worktree_fingerprint, runner::execute_recipe_steps_with_input, validate_recipe_steps,
    ActiveBuildRegistry, BuildError, BuildExecutionEvent, RunRecipeParams,
};
use coranto_cli::CliRunner;
use coranto_core::{
    evaluate_tested_by_eligibility, AuditEventKind, BuildLogStream, BuildRecipeStepDto,
    VerificationRunDto, VerificationRunStatus, VerificationRunStepDto, VerificationSource,
    VerificationStepStatus, WorktreeStatus, WsServerEvent,
};
use coranto_db::build::{
    finalize_verification_run_tx, insert_verification_run_step_tx, insert_verification_run_tx,
    reconcile_interrupted_verification_runs, update_verification_run_step_tx,
    VerificationRunFinalUpdate, VerificationStepUpdate,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{
    Database, DbError, NewAuditLogEntry, VerificationRunRecord, VerificationRunStepRecord,
};
use coranto_guardrail::redact_json_secrets;
use coranto_sandbox::SandboxConfig;
use coranto_worktree::{verify_leaf_worktree_path, WorktreeLease, WorktreeManager};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::broadcast::EventBus;
use crate::session::{generate_random_hex_token, unix_secs_now};

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn redacted_json_string(mut payload: serde_json::Value) -> String {
    redact_json_secrets(&mut payload);
    payload.to_string()
}

/// Typed errors emitted by [`BuildOrchestrator`], independent of HTTP transport.
#[derive(Debug, thiserror::Error)]
pub enum BuildOrchestratorError {
    #[error(transparent)]
    Db(#[from] DbError),
    #[error(transparent)]
    Build(#[from] BuildError),
    #[error("{code}: {message}")]
    NotFound { code: &'static str, message: String },
    #[error("{code}: {message}")]
    BadRequest { code: &'static str, message: String },
    #[error("{code}: {message}")]
    Conflict { code: &'static str, message: String },
    #[error("{code}: {message}")]
    Internal { code: &'static str, message: String },
}

fn new_id(prefix: &str) -> Result<String, BuildOrchestratorError> {
    let token = generate_random_hex_token().map_err(|err| BuildOrchestratorError::Internal {
        code: "id_error",
        message: err.to_string(),
    })?;
    Ok(format!("{prefix}-{}", &token[..16]))
}

pub(crate) fn parse_steps_json(
    raw: &str,
) -> Result<Vec<BuildRecipeStepDto>, BuildOrchestratorError> {
    serde_json::from_str(raw).map_err(|err| BuildOrchestratorError::Internal {
        code: "invalid_recipe_steps",
        message: format!("corrupt recipe steps_json: {err}"),
    })
}

fn step_record_to_dto(row: VerificationRunStepRecord) -> VerificationRunStepDto {
    let args: Vec<String> = serde_json::from_str(&row.args_json).unwrap_or_default();
    VerificationRunStepDto {
        id: row.id,
        run_id: row.run_id,
        step_index: u32::try_from(row.step_index).unwrap_or(0),
        step_id: row.step_id,
        name: row.name,
        program: row.program,
        args,
        status: row.status,
        exit_code: row.exit_code,
        duration_ms: u64::try_from(row.duration_ms).unwrap_or(0),
        stdout: row.stdout_log,
        stderr: row.stderr_log,
        started_at: row.started_at,
        completed_at: row.completed_at,
    }
}

/// RAII guard guaranteeing a build run is unregistered from `ActiveBuildRegistry`
/// even if the background task panics or returns early.
struct BuildUnregisterGuard {
    registry: ActiveBuildRegistry,
    run_id: String,
    armed: bool,
}

impl BuildUnregisterGuard {
    fn new(registry: ActiveBuildRegistry, run_id: String) -> Self {
        Self {
            registry,
            run_id,
            armed: true,
        }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for BuildUnregisterGuard {
    fn drop(&mut self) {
        if self.armed {
            self.registry.unregister(&self.run_id);
        }
    }
}

struct TrackedBuildTask {
    token: u64,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct BuildTaskTrackerState {
    prewarms: HashMap<PathBuf, std::sync::Weak<tokio::sync::Mutex<()>>>,
    next_token: u64,
    tasks: HashMap<String, TrackedBuildTask>,
}

/// Removes a completed or panicked task entry from [`BuildTaskTracker`] only if
/// its generation token still matches the registered entry.
struct BuildTaskCleanupGuard {
    state: Arc<Mutex<BuildTaskTrackerState>>,
    run_id: String,
    token: u64,
}

impl Drop for BuildTaskCleanupGuard {
    fn drop(&mut self) {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let matches = guard
            .tasks
            .get(&self.run_id)
            .is_some_and(|entry| entry.token == self.token);
        if matches {
            guard.tasks.remove(&self.run_id);
        }
    }
}

/// Tracks active background build tasks with atomic spawn-and-register so
/// `wait_all()` never misses a newly spawned build and fast-completing handles
/// never leak in the map.
#[derive(Clone, Default)]
pub struct BuildTaskTracker {
    state: Arc<Mutex<BuildTaskTrackerState>>,
}

impl std::fmt::Debug for BuildTaskTracker {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BuildTaskTracker")
            .field("active_count", &self.active_count())
            .finish()
    }
}

impl BuildTaskTracker {
    /// Concurrent reviews of the same target wait for one publisher. A failed
    /// or cancelled publisher leaves the next waiter free to warm the cache.
    pub(crate) fn prewarm_lock(&self, seed: &Path) -> Arc<tokio::sync::Mutex<()>> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        state.prewarms.retain(|_, lock| lock.strong_count() > 0);
        if let Some(active) = state.prewarms.get(seed).and_then(std::sync::Weak::upgrade) {
            return active;
        }
        let lock = Arc::new(tokio::sync::Mutex::new(()));
        state.prewarms.insert(seed.into(), Arc::downgrade(&lock));
        lock
    }

    pub fn new() -> Self {
        Self::default()
    }

    /// Reaps any already-finished handles, spawns `fut`, and registers its
    /// [`JoinHandle`] atomically under the tracker lock so fast completion or
    /// concurrent `wait_all()` cannot race ahead of registration.
    pub fn spawn_tracked<F>(&self, run_id: String, fut: F)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
        guard.tasks.retain(|_, entry| !entry.handle.is_finished());
        guard.next_token = guard.next_token.wrapping_add(1);
        let token = guard.next_token;
        let cleanup_state = Arc::clone(&self.state);
        let cleanup_run_id = run_id.clone();
        let handle = tokio::spawn(async move {
            let _cleanup = BuildTaskCleanupGuard {
                state: cleanup_state,
                run_id: cleanup_run_id,
                token,
            };
            fut.await;
        });
        guard
            .tasks
            .insert(run_id, TrackedBuildTask { token, handle });
    }

    /// Returns the number of currently tracked build task handles.
    pub fn active_count(&self) -> usize {
        self.state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .tasks
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.active_count() == 0
    }

    /// Awaits all currently tracked background build tasks without holding the
    /// internal lock across `.await`.
    pub async fn wait_all(&self) {
        loop {
            let handles: Vec<JoinHandle<()>> = {
                let mut guard = self.state.lock().unwrap_or_else(|p| p.into_inner());
                if guard.tasks.is_empty() {
                    break;
                }
                guard.tasks.drain().map(|(_, entry)| entry.handle).collect()
            };
            for handle in handles {
                let _ = handle.await;
            }
        }
    }
}

pub fn build_registry() -> ActiveBuildRegistry {
    ActiveBuildRegistry::new()
}

/// Dependencies required to construct a [`BuildOrchestrator`] without HTTP state.
#[derive(Clone)]
pub struct BuildOrchestrator {
    db: Database,
    worktrees: WorktreeManager,
    cli_runner: CliRunner,
    git_bin: PathBuf,
    cli_timeout: Duration,
    sandbox_config: SandboxConfig,
    events: EventBus,
    builds: ActiveBuildRegistry,
    build_tasks: BuildTaskTracker,
    shutdown: CancellationToken,
}

pub(crate) enum RecipeSource<'a> {
    Saved(&'a str),
    Automatic(&'a BuildRecipeStepDto),
    Agent(
        &'a BuildRecipeStepDto,
        &'a str,
        &'a Path,
        coranto_build::runner::ExecutionInputs,
    ),
}

impl BuildOrchestrator {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        db: Database,
        worktrees: WorktreeManager,
        cli_runner: CliRunner,
        git_bin: PathBuf,
        cli_timeout: Duration,
        sandbox_config: SandboxConfig,
        events: EventBus,
        builds: ActiveBuildRegistry,
        build_tasks: BuildTaskTracker,
        shutdown: CancellationToken,
    ) -> Self {
        Self {
            db,
            worktrees,
            cli_runner,
            git_bin,
            cli_timeout,
            sandbox_config,
            events,
            builds,
            build_tasks,
            shutdown,
        }
    }

    pub fn registry(&self) -> &ActiveBuildRegistry {
        &self.builds
    }

    pub fn tasks(&self) -> &BuildTaskTracker {
        &self.build_tasks
    }

    /// Reconciles any verification runs left in `running` state from an earlier crash.
    pub async fn reconcile_interrupted_on_startup(
        db: &Database,
        now_unix_secs: i64,
    ) -> Result<u64, DbError> {
        reconcile_interrupted_verification_runs(db.pool(), now_unix_secs).await
    }

    /// Awaits completion of all tracked background build tasks.
    pub async fn wait_all(&self) {
        self.build_tasks.wait_all().await;
    }

    /// Lists all verification runs for `item_id`, hydrated with steps and live digest eligibility.
    pub async fn list_item_builds(
        &self,
        item_id: &str,
    ) -> Result<Vec<VerificationRunDto>, BuildOrchestratorError> {
        let _item =
            self.db
                .get_item(item_id)
                .await?
                .ok_or_else(|| BuildOrchestratorError::NotFound {
                    code: "item_not_found",
                    message: format!("item `{item_id}` not found"),
                })?;

        let rows = self.db.list_verification_runs_for_item(item_id).await?;
        let mut runs = Vec::with_capacity(rows.len());
        let mut digest_cache = HashMap::new();
        for row in rows {
            runs.push(self.hydrate_run_dto(row, &mut digest_cache).await?);
        }
        Ok(runs)
    }

    /// Fetches and hydrates a single verification run by ID.
    pub async fn get_build_run(
        &self,
        run_id: &str,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        let row = self.db.get_verification_run(run_id).await?.ok_or_else(|| {
            BuildOrchestratorError::NotFound {
                code: "build_not_found",
                message: format!("build run `{run_id}` not found"),
            }
        })?;
        let mut digest_cache = HashMap::new();
        self.hydrate_run_dto(row, &mut digest_cache).await
    }

    /// Hydrates a persisted run record with step logs and current worktree digest eligibility.
    pub async fn hydrate_run_dto(
        &self,
        run: VerificationRunRecord,
        digest_cache: &mut HashMap<String, Option<String>>,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        let steps = self
            .db
            .list_verification_run_steps(&run.id)
            .await?
            .into_iter()
            .map(step_record_to_dto)
            .collect();

        // Compute live worktree digest only when the run is from a trusted source,
        // passed, and was not mutated mid-run. Cache per unique `worktree_path`
        // within a single list request to avoid redundant git subprocesses.
        let current_tree_digest = if run.source.is_trusted_for_tested_by()
            && run.status == VerificationRunStatus::Passed
            && !run.worktree_mutated_during_run
        {
            if let Some(cached) = digest_cache.get(&run.worktree_path) {
                cached.clone()
            } else {
                let computed = match verify_leaf_worktree_path(
                    self.worktrees.root(),
                    Path::new(&run.worktree_path),
                ) {
                    Ok(verified) if verified.is_dir() => compute_worktree_fingerprint(
                        &self.cli_runner,
                        &self.git_bin,
                        &verified,
                        self.cli_timeout,
                        self.shutdown.child_token(),
                    )
                    .await
                    .ok()
                    .map(|fp| fp.tree_digest),
                    _ => None,
                };
                digest_cache.insert(run.worktree_path.clone(), computed.clone());
                computed
            }
        } else {
            None
        };

        let (tested_by_eligible, invalidation_reason) = evaluate_tested_by_eligibility(
            run.source,
            run.status,
            run.worktree_mutated_during_run,
            &run.worktree_tree_digest,
            current_tree_digest.as_deref(),
        );

        Ok(VerificationRunDto {
            id: run.id,
            item_id: run.item_id,
            repo_id: run.repo_id,
            recipe_id: run.recipe_id,
            recipe_name: run.recipe_name,
            worktree_id: run.worktree_id,
            worktree_path: run.worktree_path,
            revision: run.revision,
            git_head_sha: run.git_head_sha,
            worktree_tree_digest: run.worktree_tree_digest,
            post_tree_digest: run.post_tree_digest,
            worktree_mutated_during_run: run.worktree_mutated_during_run,
            current_tree_digest,
            status: run.status,
            source: run.source,
            started_at: run.started_at,
            completed_at: run.completed_at,
            summary_text: run.summary_text,
            failure_attribution: run.failure_attribution,
            tested_by_eligible,
            invalidation_reason,
            steps,
        })
    }

    /// Validates recipe/worktree preconditions, acquires an exclusive worktree lease,
    /// records the initial `running` row and redacted audit event, publishes the
    /// initial WS update, and spawns the background execution task atomically.
    pub async fn start_build(
        &self,
        item_id: &str,
        recipe_id: &str,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        self.launch_build(item_id, RecipeSource::Saved(recipe_id), None)
            .await
    }

    /// Wait for this exact build (including log flush), never unrelated builds.
    pub(crate) async fn verify_for_review(
        &self,
        item_id: &str,
        source: RecipeSource<'_>,
        cancel: &CancellationToken,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        let (tx, mut rx) = tokio::sync::oneshot::channel();
        let started = self.launch_build(item_id, source, Some(tx)).await?;
        tokio::select! {
            _ = &mut rx => {}
            _ = cancel.cancelled() => {
                self.cancel_build(&started.id).await?;
                let _ = rx.await;
            }
        }
        self.get_build_run(&started.id).await
    }

    async fn launch_build(
        &self,
        item_id: &str,
        source: RecipeSource<'_>,
        completion: Option<tokio::sync::oneshot::Sender<()>>,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        let item =
            self.db
                .get_item(item_id)
                .await?
                .ok_or_else(|| BuildOrchestratorError::NotFound {
                    code: "item_not_found",
                    message: format!("item `{item_id}` not found"),
                })?;

        let automatic = !matches!(source, RecipeSource::Saved(_));
        let provenance = if matches!(source, RecipeSource::Agent(..)) {
            VerificationSource::AgentMcpNote
        } else {
            VerificationSource::DaemonRecipeRunner
        };
        let (recipe_id, recipe_name, steps) = match source {
            RecipeSource::Automatic(step) | RecipeSource::Agent(step, ..) => {
                (None, step.name.clone(), vec![step.clone()])
            }
            RecipeSource::Saved(recipe_id) => {
                let recipe = self.db.get_build_recipe(recipe_id).await?.ok_or_else(|| {
                    BuildOrchestratorError::NotFound {
                        code: "recipe_not_found",
                        message: format!("build recipe `{recipe_id}` not found"),
                    }
                })?;
                if recipe.repo_id != item.repo_id {
                    return Err(BuildOrchestratorError::BadRequest {
                        code: "recipe_repo_mismatch",
                        message: format!(
                            "recipe `{}` does not belong to repository `{}`",
                            recipe.id, item.repo_id
                        ),
                    });
                }
                if !recipe.enabled {
                    return Err(BuildOrchestratorError::Conflict {
                        code: "recipe_disabled",
                        message: format!("build recipe `{}` is disabled", recipe.name),
                    });
                }
                let steps = parse_steps_json(&recipe.steps_json)?;
                (Some(recipe.id), recipe.name, steps)
            }
        };
        validate_recipe_steps(&steps)?;

        let worktree = self
            .db
            .get_worktree_by_item(&item.id)
            .await?
            .ok_or_else(|| BuildOrchestratorError::Conflict {
                code: "worktree_not_prepared",
                message: format!("item `{}` has no prepared worktree yet", item.id),
            })?;
        if worktree.status != WorktreeStatus::Ready {
            return Err(BuildOrchestratorError::Conflict {
                code: "worktree_not_prepared",
                message: format!(
                    "worktree `{}` is not ready on disk (status={})",
                    worktree.id, worktree.status
                ),
            });
        }
        let wt_path = verify_leaf_worktree_path(self.worktrees.root(), Path::new(&worktree.path))
            .map_err(|err| BuildOrchestratorError::BadRequest {
            code: "worktree_path_escape",
            message: err.to_string(),
        })?;
        if !wt_path.is_dir() {
            return Err(BuildOrchestratorError::Conflict {
                code: "worktree_not_prepared",
                message: format!(
                    "worktree `{}` is not ready on disk (status={})",
                    worktree.id, worktree.status
                ),
            });
        }

        let run_id = new_id("run")?;
        let cancel_token = self.shutdown.child_token();

        // Enforce single active build per worktree path so concurrent recipes cannot
        // mutate each other's files or corrupt pre/post digests.
        if !self
            .builds
            .try_register(&run_id, &item.repo_id, &wt_path, cancel_token.clone())
        {
            return Err(BuildOrchestratorError::Conflict {
                code: "build_already_running",
                message: format!(
                    "another build is already running in worktree `{}`",
                    worktree.id
                ),
            });
        }
        let mut unregister_guard = BuildUnregisterGuard::new(self.builds.clone(), run_id.clone());

        // Hold an active lease synchronously before returning so a concurrent
        // DELETE /api/v1/worktrees/:id immediately receives 409 Conflict.
        let lease = self
            .worktrees
            .leases()
            .acquire(&worktree.id, &wt_path)
            .map_err(|err| BuildOrchestratorError::Conflict {
                code: "worktree_busy",
                message: err.to_string(),
            })?;

        let fingerprint = compute_worktree_fingerprint(
            &self.cli_runner,
            &self.git_bin,
            &wt_path,
            self.cli_timeout,
            self.shutdown.child_token(),
        )
        .await?;

        let input = if let RecipeSource::Agent(_, revision, path, input) = source {
            if worktree.applied_revision != revision
                || fingerprint.head_sha != revision
                || wt_path != path
            {
                return Err(BuildOrchestratorError::Conflict {
                    code: "stale_review",
                    message: "Review worktree or HEAD changed".into(),
                });
            }
            input
        } else {
            Default::default()
        };
        let started_at = now_i64();
        let run_record = VerificationRunRecord {
            id: run_id.clone(),
            item_id: item.id.clone(),
            repo_id: item.repo_id.clone(),
            recipe_id: recipe_id.clone(),
            recipe_name: recipe_name.clone(),
            worktree_id: Some(worktree.id.clone()),
            worktree_path: worktree.path.clone(),
            revision: worktree.applied_revision.clone(),
            git_head_sha: fingerprint.head_sha.clone(),
            worktree_tree_digest: fingerprint.tree_digest.clone(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            status: VerificationRunStatus::Running,
            // Strictly daemon-authored; NEVER accepted from client or agent input.
            source: provenance,
            started_at,
            completed_at: None,
            summary_text: format!("Running {} step(s)…", steps.len()),
            failure_attribution: None,
        };

        let mut step_records = Vec::with_capacity(steps.len());
        let mut step_id_to_row_id = HashMap::with_capacity(steps.len());
        for (idx, step) in steps.iter().enumerate() {
            let step_row_id = new_id("step")?;
            let args_json = serde_json::to_string(&step.args).map_err(|err| {
                BuildOrchestratorError::Internal {
                    code: "json_error",
                    message: err.to_string(),
                }
            })?;
            step_id_to_row_id.insert(idx, step_row_id.clone());
            step_records.push(VerificationRunStepRecord {
                id: step_row_id,
                run_id: run_id.clone(),
                step_index: i64::try_from(idx).unwrap_or(0),
                step_id: step.id.clone(),
                name: step.name.clone(),
                program: step.program.clone(),
                args_json,
                status: VerificationStepStatus::Pending,
                exit_code: None,
                duration_ms: 0,
                stdout_log: String::new(),
                stderr_log: String::new(),
                started_at: None,
                completed_at: None,
            });
        }

        let start_audit = serde_json::json!({
            "run_id": run_id,
            "recipe_id": recipe_id,
            "recipe_name": recipe_name,
            "worktree_id": worktree.id,
            "worktree_path": worktree.path,
            "git_head_sha": fingerprint.head_sha,
            "worktree_tree_digest": fingerprint.tree_digest,
            "source": provenance.as_str(),
        });

        let mut tx = self.db.begin_immediate().await?;
        insert_verification_run_tx(&mut tx, &run_record).await?;
        for sr in &step_records {
            insert_verification_run_step_tx(&mut tx, sr).await?;
        }
        append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: started_at,
                actor: provenance.as_str().to_owned(),
                event_type: AuditEventKind::BuildRunStarted,
                item_id: Some(item.id.clone()),
                payload_json: redacted_json_string(start_audit),
            },
        )
        .await?;
        tx.commit().await.map_err(DbError::from)?;

        tracing::info!(
            component = "build",
            repo_id = %item.repo_id,
            item_id = %item.id,
            run_id = %run_id,
            recipe_name = %recipe_name,
            "started build run"
        );

        // Transfer unregister ownership to the background task now that DB rows exist.
        unregister_guard.disarm();

        self.events.publish(WsServerEvent::BuildRunUpdated {
            run_id: run_id.clone(),
            item_id: item.id.clone(),
            repo_id: item.repo_id.clone(),
            recipe_name: recipe_name.clone(),
            status: VerificationRunStatus::Running,
            summary_text: run_record.summary_text.clone(),
            tested_by_eligible: false,
            invalidation_reason: Some("run_in_progress".to_owned()),
            updated_at: started_at,
        });

        let initial_dto = VerificationRunDto {
            id: run_record.id.clone(),
            item_id: run_record.item_id.clone(),
            repo_id: run_record.repo_id.clone(),
            recipe_id: run_record.recipe_id.clone(),
            recipe_name: run_record.recipe_name.clone(),
            worktree_id: run_record.worktree_id.clone(),
            worktree_path: run_record.worktree_path.clone(),
            revision: run_record.revision.clone(),
            git_head_sha: run_record.git_head_sha.clone(),
            worktree_tree_digest: run_record.worktree_tree_digest.clone(),
            post_tree_digest: None,
            worktree_mutated_during_run: false,
            current_tree_digest: Some(fingerprint.tree_digest.clone()),
            status: run_record.status,
            source: run_record.source,
            started_at: run_record.started_at,
            completed_at: None,
            summary_text: run_record.summary_text.clone(),
            failure_attribution: None,
            tested_by_eligible: false,
            invalidation_reason: Some("run_in_progress".to_owned()),
            steps: step_records.into_iter().map(step_record_to_dto).collect(),
        };

        let mut task_orch = self.clone();
        if !cfg!(target_os = "macos") && provenance == VerificationSource::AgentMcpNote {
            task_orch.sandbox_config.preference = coranto_sandbox::BackendPreference::BwrapOnly;
        }
        if automatic {
            task_orch.sandbox_config.unshare_net = true;
        }
        let task_run_id = run_id.clone();
        let task_item_id = item.id;
        let task_repo_id = item.repo_id;
        let task_recipe_name = recipe_name;
        let task_wt_id = worktree.id;
        let task_wt_path = wt_path;
        let task_initial_head = fingerprint.head_sha;
        let task_initial_digest = fingerprint.tree_digest;
        self.build_tasks.spawn_tracked(run_id, async move {
            let _guard = BuildUnregisterGuard::new(task_orch.builds.clone(), task_run_id.clone());
            run_build_background(
                task_orch,
                input,
                provenance,
                task_run_id,
                task_item_id,
                task_repo_id,
                task_recipe_name,
                task_wt_id,
                task_wt_path,
                task_initial_head,
                task_initial_digest,
                steps,
                step_id_to_row_id,
                cancel_token,
                lease,
            )
            .await;
            drop(_guard);
            if let Some(tx) = completion {
                let _ = tx.send(());
            }
        });

        Ok(initial_dto)
    }

    /// Cancels an actively executing verification run and returns its hydrated row.
    pub async fn cancel_build(
        &self,
        run_id: &str,
    ) -> Result<VerificationRunDto, BuildOrchestratorError> {
        let row = self.db.get_verification_run(run_id).await?.ok_or_else(|| {
            BuildOrchestratorError::NotFound {
                code: "build_not_found",
                message: format!("build run `{run_id}` not found"),
            }
        })?;

        if !self.builds.cancel(run_id) {
            return Err(BuildOrchestratorError::Conflict {
                code: "build_not_running",
                message: format!("build run `{run_id}` is not currently running"),
            });
        }

        tracing::info!(
            component = "build",
            repo_id = %row.repo_id,
            item_id = %row.item_id,
            run_id = %run_id,
            "cancelled build run"
        );

        let mut digest_cache = HashMap::new();
        self.hydrate_run_dto(row, &mut digest_cache).await
    }
}

enum StepDbCommand {
    Started {
        row_id: String,
        started_at: i64,
    },
    Finished {
        row_id: String,
        status: VerificationStepStatus,
        exit_code: Option<i32>,
        duration_ms: i64,
        stdout: String,
        stderr: String,
        started_at: Option<i64>,
        completed_at: i64,
    },
}

#[allow(clippy::too_many_arguments)]
async fn run_build_background(
    orch: BuildOrchestrator,
    input: coranto_build::runner::ExecutionInputs,
    provenance: VerificationSource,
    run_id: String,
    item_id: String,
    repo_id: String,
    recipe_name: String,
    worktree_id: String,
    worktree_path: PathBuf,
    initial_head_sha: String,
    initial_digest: String,
    steps: Vec<BuildRecipeStepDto>,
    step_row_ids: HashMap<usize, String>,
    cancel_token: CancellationToken,
    lease: WorktreeLease,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<StepDbCommand>();
    let db_for_writer = orch.db.clone();
    let run_id_writer = run_id.clone();
    let writer_task = tokio::spawn(async move {
        while let Some(cmd) = rx.recv().await {
            let mut db_tx = match db_for_writer.begin_immediate().await {
                Ok(t) => t,
                Err(err) => {
                    tracing::error!(run_id = %run_id_writer, error = %err, "failed to open tx for build step update");
                    continue;
                }
            };
            let res = match cmd {
                StepDbCommand::Started { row_id, started_at } => {
                    update_verification_run_step_tx(
                        &mut db_tx,
                        &VerificationStepUpdate {
                            id: &row_id,
                            status: VerificationStepStatus::Running,
                            exit_code: None,
                            duration_ms: 0,
                            stdout_log: "",
                            stderr_log: "",
                            started_at: Some(started_at),
                            completed_at: None,
                        },
                    )
                    .await
                }
                StepDbCommand::Finished {
                    row_id,
                    status,
                    exit_code,
                    duration_ms,
                    stdout,
                    stderr,
                    started_at,
                    completed_at,
                } => {
                    update_verification_run_step_tx(
                        &mut db_tx,
                        &VerificationStepUpdate {
                            id: &row_id,
                            status,
                            exit_code,
                            duration_ms,
                            stdout_log: &stdout,
                            stderr_log: &stderr,
                            started_at,
                            completed_at: Some(completed_at),
                        },
                    )
                    .await
                }
            };
            match res {
                Ok(_) => {
                    if let Err(err) = db_tx.commit().await {
                        tracing::error!(run_id = %run_id_writer, error = %err, "failed to commit build step update");
                    }
                }
                Err(err) => {
                    tracing::error!(run_id = %run_id_writer, error = %err, "failed to persist build step update");
                }
            }
        }
    });

    let events = orch.events.clone();
    let run_id_cb = run_id.clone();
    let item_id_cb = item_id.clone();
    let tx_cb = tx.clone();
    let row_ids_cb = step_row_ids;

    let wt_root = orch.worktrees.root().to_path_buf();
    let sandbox = orch.sandbox_config.clone();

    let exec_result = execute_recipe_steps_with_input(
        &orch.cli_runner,
        orch.worktrees.leases(),
        &RunRecipeParams {
            run_id: run_id.clone(),
            worktree_id,
            wt_root,
            worktree_path: worktree_path.clone(),
            sandbox,
            git_bin: orch.git_bin.clone(),
            git_timeout: orch.cli_timeout,
            initial_head_sha,
            initial_tree_digest: initial_digest.clone(),
            steps,
        },
        cancel_token,
        &input,
        move |event| match event {
            BuildExecutionEvent::StepStarted {
                step_index,
                step_id,
                started_at,
            } => {
                if let Some(row_id) = row_ids_cb.get(&(step_index as usize)) {
                    let _ = tx_cb.send(StepDbCommand::Started {
                        row_id: row_id.clone(),
                        started_at,
                    });
                }
                events.publish(WsServerEvent::BuildStepLog {
                    run_id: run_id_cb.clone(),
                    item_id: item_id_cb.clone(),
                    step_index,
                    step_id,
                    status: VerificationStepStatus::Running,
                    stream: BuildLogStream::Stdout,
                    chunk: String::new(),
                    timestamp: started_at,
                });
            }
            BuildExecutionEvent::StepLog {
                step_index,
                step_id,
                stream,
                chunk,
                timestamp,
            } => {
                events.publish(WsServerEvent::BuildStepLog {
                    run_id: run_id_cb.clone(),
                    item_id: item_id_cb.clone(),
                    step_index,
                    step_id,
                    status: VerificationStepStatus::Running,
                    stream,
                    chunk,
                    timestamp,
                });
            }
            BuildExecutionEvent::StepFinished {
                step_index,
                step_id,
                status,
                exit_code,
                duration_ms,
                stdout,
                stderr,
                started_at,
                completed_at,
            } => {
                if let Some(row_id) = row_ids_cb.get(&(step_index as usize)) {
                    let _ = tx_cb.send(StepDbCommand::Finished {
                        row_id: row_id.clone(),
                        status,
                        exit_code,
                        duration_ms: i64::try_from(duration_ms).unwrap_or(i64::MAX),
                        stdout,
                        stderr,
                        started_at,
                        completed_at,
                    });
                }
                events.publish(WsServerEvent::BuildStepLog {
                    run_id: run_id_cb.clone(),
                    item_id: item_id_cb.clone(),
                    step_index,
                    step_id,
                    status,
                    stream: BuildLogStream::Stdout,
                    chunk: String::new(),
                    timestamp: completed_at,
                });
            }
        },
    )
    .await;

    drop(tx);
    let _ = writer_task.await;

    let (
        status,
        post_tree_digest,
        worktree_mutated_during_run,
        completed_at,
        summary_text,
        failure_attribution,
    ) = match exec_result {
        Ok(outcome) => (
            outcome.status,
            outcome.post_tree_digest,
            outcome.worktree_mutated_during_run,
            outcome.completed_at,
            outcome.summary_text,
            outcome.failure_attribution,
        ),
        Err(err) => {
            let msg = err.to_string();
            (
                VerificationRunStatus::Error,
                None,
                true,
                now_i64(),
                format!("Build execution error: {msg}"),
                Some(msg),
            )
        }
    };

    let audit_kind = if status == VerificationRunStatus::Cancelled {
        AuditEventKind::BuildRunCancelled
    } else {
        AuditEventKind::BuildRunCompleted
    };
    let audit_payload = serde_json::json!({
        "run_id": run_id,
        "recipe_name": recipe_name,
        "status": status.as_str(),
        "source": provenance.as_str(),
        "initial_worktree_tree_digest": initial_digest,
        "post_tree_digest": post_tree_digest,
        "worktree_mutated_during_run": worktree_mutated_during_run,
        "summary_text": summary_text,
        "failure_attribution": failure_attribution,
    });

    let finalized_ok = match orch.db.begin_immediate().await {
        Ok(mut db_tx) => {
            let updated = finalize_verification_run_tx(
                &mut db_tx,
                &VerificationRunFinalUpdate {
                    run_id: &run_id,
                    status,
                    post_tree_digest: post_tree_digest.as_deref(),
                    worktree_mutated_during_run,
                    completed_at,
                    summary_text: &summary_text,
                    failure_attribution: failure_attribution.as_deref(),
                },
            )
            .await;
            let audited = match updated {
                Ok(rows) if rows > 0 => {
                    append_audit_log_tx(
                        &mut db_tx,
                        &NewAuditLogEntry {
                            created_at: completed_at,
                            actor: provenance.as_str().to_owned(),
                            event_type: audit_kind,
                            item_id: Some(item_id.clone()),
                            payload_json: redacted_json_string(audit_payload),
                        },
                    )
                    .await
                }
                Ok(_) => {
                    tracing::error!(run_id = %run_id, "finalize_verification_run_tx affected 0 rows");
                    Err(DbError::InvalidData(format!(
                        "verification run `{run_id}` missing during finalization"
                    )))
                }
                Err(err) => Err(err),
            };
            match audited {
                Ok(_) => match db_tx.commit().await {
                    Ok(()) => true,
                    Err(err) => {
                        tracing::error!(run_id = %run_id, error = %err, "failed to commit build run finalization");
                        false
                    }
                },
                Err(err) => {
                    tracing::error!(run_id = %run_id, error = %err, "failed to finalize build run in sqlite");
                    false
                }
            }
        }
        Err(err) => {
            tracing::error!(run_id = %run_id, error = %err, "failed to open tx for build finalization");
            false
        }
    };

    drop(lease);

    if !finalized_ok {
        orch.events.publish(WsServerEvent::BuildRunUpdated {
            run_id,
            item_id,
            repo_id,
            recipe_name,
            status: VerificationRunStatus::Error,
            summary_text: "Failed to persist verification run finalization".to_owned(),
            tested_by_eligible: false,
            invalidation_reason: Some("persistence_error".to_owned()),
            updated_at: completed_at,
        });
        return;
    }

    let (tested_by_eligible, invalidation_reason) = evaluate_tested_by_eligibility(
        provenance,
        status,
        worktree_mutated_during_run,
        &initial_digest,
        post_tree_digest.as_deref(),
    );

    orch.events.publish(WsServerEvent::BuildRunUpdated {
        run_id,
        item_id,
        repo_id,
        recipe_name,
        status,
        summary_text,
        tested_by_eligible,
        invalidation_reason,
        updated_at: completed_at,
    });
}

#[cfg(test)]
mod tests {
    use super::BuildTaskTracker;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    #[tokio::test]
    async fn build_task_tracker_cleans_up_fast_and_panicking_tasks() {
        let tracker = BuildTaskTracker::new();
        let completed = Arc::new(AtomicUsize::new(0));

        for i in 0..50 {
            let c = Arc::clone(&completed);
            tracker.spawn_tracked(format!("fast-{i}"), async move {
                c.fetch_add(1, Ordering::AcqRel);
            });
        }
        tracker.spawn_tracked("panic-run".to_owned(), async {
            panic!("simulated background panic");
        });

        tracker.wait_all().await;
        assert_eq!(completed.load(Ordering::Acquire), 50);
        assert_eq!(tracker.active_count(), 0);

        // Verify self-removal without calling `wait_all()`.
        let c2 = Arc::clone(&completed);
        tracker.spawn_tracked("self-clean".to_owned(), async move {
            c2.fetch_add(1, Ordering::AcqRel);
        });
        let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(2);
        while !tracker.is_empty() {
            assert!(
                tokio::time::Instant::now() < deadline,
                "fast build handle leaked in BuildTaskTracker"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        assert_eq!(completed.load(Ordering::Acquire), 51);
    }
}
