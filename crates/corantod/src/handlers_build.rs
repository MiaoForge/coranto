use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_build::{
    compute_worktree_fingerprint, execute_recipe_steps, validate_recipe_name,
    validate_recipe_steps, ActiveBuildRegistry, BuildError, BuildExecutionEvent, RunRecipeParams,
};
use coranto_core::{
    evaluate_tested_by_eligibility, AuditEventKind, BuildLogStream, BuildRecipeDto,
    BuildRecipeStepDto, BuildRunListResponse, CreateBuildRecipeRequest, StartBuildRequest,
    UpdateBuildRecipeRequest, VerificationRunDto, VerificationRunStatus, VerificationRunStepDto,
    VerificationSource, VerificationStepStatus, WorktreeStatus, WsServerEvent,
};
use coranto_db::build::{
    delete_build_recipe_tx, finalize_verification_run_tx, insert_build_recipe_tx,
    insert_verification_run_step_tx, insert_verification_run_tx, update_build_recipe_tx,
    update_verification_run_step_tx, VerificationRunFinalUpdate, VerificationStepUpdate,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{
    BuildRecipeRecord, DbError, NewAuditLogEntry, VerificationRunRecord, VerificationRunStepRecord,
};
use coranto_guardrail::redact_json_secrets;
use coranto_worktree::verify_leaf_worktree_path;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::error::HttpError;
use crate::handlers::{require_mutation_auth, require_session};
use crate::server::AppState;
use crate::session::{generate_random_hex_token, unix_secs_now};

fn now_i64() -> i64 {
    i64::try_from(unix_secs_now()).unwrap_or(i64::MAX)
}

fn redacted_json_string(mut payload: serde_json::Value) -> String {
    redact_json_secrets(&mut payload);
    payload.to_string()
}

fn map_db_err(err: DbError) -> HttpError {
    if err.is_unique_violation() {
        return HttpError::conflict("conflict", err.to_string());
    }
    if err.is_foreign_key_violation() {
        return HttpError::bad_request("foreign_key_violation", err.to_string());
    }
    HttpError::internal("db_error", err.to_string())
}

fn map_build_err(err: BuildError) -> HttpError {
    match err {
        BuildError::InvalidRecipe(msg) => HttpError::bad_request("invalid_build_recipe", msg),
        BuildError::Worktree(wt_err) => HttpError::conflict("worktree_busy", wt_err.to_string()),
        BuildError::Sandbox(sbx_err) => {
            HttpError::service_unavailable("sandbox_unavailable", sbx_err.to_string())
        }
        BuildError::DigestFailed(msg) => HttpError::conflict("worktree_digest_failed", msg),
        BuildError::Io(io_err) => HttpError::internal("io_error", io_err.to_string()),
    }
}

fn new_id(prefix: &str) -> Result<String, HttpError> {
    let token = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    Ok(format!("{prefix}-{}", &token[..16]))
}

fn parse_steps_json(raw: &str) -> Result<Vec<BuildRecipeStepDto>, HttpError> {
    serde_json::from_str(raw).map_err(|err| {
        HttpError::internal(
            "invalid_recipe_steps",
            format!("corrupt recipe steps_json: {err}"),
        )
    })
}

fn recipe_record_to_dto(row: BuildRecipeRecord) -> Result<BuildRecipeDto, HttpError> {
    let steps = parse_steps_json(&row.steps_json)?;
    Ok(BuildRecipeDto {
        id: row.id,
        repo_id: row.repo_id,
        name: row.name,
        kind: row.kind,
        steps,
        enabled: row.enabled,
        created_at: row.created_at,
        updated_at: row.updated_at,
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

/// Tracks active background build tasks so daemon shutdown awaits completion
/// before closing SQLite.
#[derive(Debug, Clone, Default)]
pub struct BuildTaskTracker {
    tasks: Arc<Mutex<HashMap<String, JoinHandle<()>>>>,
}

impl BuildTaskTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&self, run_id: String, handle: JoinHandle<()>) {
        let mut guard = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
        guard.insert(run_id, handle);
    }

    pub fn remove(&self, run_id: &str) {
        let mut guard = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
        guard.remove(run_id);
    }

    pub async fn wait_all(&self) {
        let handles: Vec<JoinHandle<()>> = {
            let mut guard = self.tasks.lock().unwrap_or_else(|p| p.into_inner());
            guard.drain().map(|(_, handle)| handle).collect()
        };
        for handle in handles {
            let _ = handle.await;
        }
    }
}

async fn hydrate_run_dto(
    state: &AppState,
    run: VerificationRunRecord,
    digest_cache: &mut HashMap<String, Option<String>>,
) -> Result<VerificationRunDto, HttpError> {
    let steps = state
        .db
        .list_verification_run_steps(&run.id)
        .await
        .map_err(map_db_err)?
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
                state.worktrees.root(),
                Path::new(&run.worktree_path),
            ) {
                Ok(verified) if verified.is_dir() => compute_worktree_fingerprint(
                    &state.cli_runner,
                    &state.git_bin,
                    &verified,
                    state.cli_timeout,
                    state.shutdown.child_token(),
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

/// `GET /api/v1/repos/:repo_id/recipes`
pub async fn list_recipes_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
) -> Result<Json<Vec<BuildRecipeDto>>, HttpError> {
    require_session(&state, &headers)?;
    let _repo = state
        .db
        .get_repository(&repo_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })?;
    let rows = state
        .db
        .list_build_recipes_for_repo(&repo_id)
        .await
        .map_err(map_db_err)?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        out.push(recipe_record_to_dto(row)?);
    }
    Ok(Json(out))
}

/// `POST /api/v1/repos/:repo_id/recipes`
pub async fn create_recipe_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(repo_id): AxumPath<String>,
    Json(req): Json<CreateBuildRecipeRequest>,
) -> Result<(StatusCode, Json<BuildRecipeDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;
    let name = validate_recipe_name(&req.name).map_err(map_build_err)?;
    validate_recipe_steps(&req.steps).map_err(map_build_err)?;

    let _repo = state
        .db
        .get_repository(&repo_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "repo_not_found",
                format!("repository `{repo_id}` not found"),
            )
        })?;

    let id = new_id("rec")?;
    let now = now_i64();
    let steps_json = serde_json::to_string(&req.steps)
        .map_err(|err| HttpError::internal("json_error", err.to_string()))?;
    let record = BuildRecipeRecord {
        id: id.clone(),
        repo_id: repo_id.clone(),
        name: name.clone(),
        kind: req.kind,
        steps_json,
        enabled: req.enabled,
        created_at: now,
        updated_at: now,
    };

    let audit_payload = serde_json::json!({
        "action": "created",
        "recipe_id": id,
        "repo_id": repo_id,
        "name": name,
        "kind": req.kind.as_str(),
        "step_count": req.steps.len(),
    });

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    insert_build_recipe_tx(&mut tx, &record)
        .await
        .map_err(map_db_err)?;
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "human".to_owned(),
            event_type: AuditEventKind::BuildRecipeChanged,
            item_id: None,
            payload_json: redacted_json_string(audit_payload),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    let dto = recipe_record_to_dto(record)?;
    Ok((StatusCode::CREATED, Json(dto)))
}

/// `PATCH /api/v1/recipes/:recipe_id`
pub async fn update_recipe_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(recipe_id): AxumPath<String>,
    Json(req): Json<UpdateBuildRecipeRequest>,
) -> Result<Json<BuildRecipeDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let mut record = state
        .db
        .get_build_recipe(&recipe_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "recipe_not_found",
                format!("build recipe `{recipe_id}` not found"),
            )
        })?;

    if let Some(raw_name) = req.name {
        record.name = validate_recipe_name(&raw_name).map_err(map_build_err)?;
    }
    if let Some(kind) = req.kind {
        record.kind = kind;
    }
    if let Some(steps) = req.steps {
        validate_recipe_steps(&steps).map_err(map_build_err)?;
        record.steps_json = serde_json::to_string(&steps)
            .map_err(|err| HttpError::internal("json_error", err.to_string()))?;
    }
    if let Some(enabled) = req.enabled {
        record.enabled = enabled;
    }
    let now = now_i64();
    record.updated_at = now;

    let audit_payload = serde_json::json!({
        "action": "updated",
        "recipe_id": record.id,
        "repo_id": record.repo_id,
        "name": record.name,
        "kind": record.kind.as_str(),
        "enabled": record.enabled,
    });

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let updated = update_build_recipe_tx(&mut tx, &record)
        .await
        .map_err(map_db_err)?;
    if updated == 0 {
        return Err(HttpError::not_found(
            "recipe_not_found",
            format!("build recipe `{recipe_id}` not found"),
        ));
    }
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "human".to_owned(),
            event_type: AuditEventKind::BuildRecipeChanged,
            item_id: None,
            payload_json: redacted_json_string(audit_payload),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    Ok(Json(recipe_record_to_dto(record)?))
}

/// `DELETE /api/v1/recipes/:recipe_id`
pub async fn delete_recipe_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(recipe_id): AxumPath<String>,
) -> Result<StatusCode, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let existing = state
        .db
        .get_build_recipe(&recipe_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "recipe_not_found",
                format!("build recipe `{recipe_id}` not found"),
            )
        })?;
    let now = now_i64();
    let audit_payload = serde_json::json!({
        "action": "deleted",
        "recipe_id": existing.id,
        "repo_id": existing.repo_id,
        "name": existing.name,
    });

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    let deleted = delete_build_recipe_tx(&mut tx, &recipe_id)
        .await
        .map_err(map_db_err)?;
    if deleted == 0 {
        return Err(HttpError::not_found(
            "recipe_not_found",
            format!("build recipe `{recipe_id}` not found"),
        ));
    }
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: now,
            actor: "human".to_owned(),
            event_type: AuditEventKind::BuildRecipeChanged,
            item_id: None,
            payload_json: redacted_json_string(audit_payload),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    Ok(StatusCode::NO_CONTENT)
}

/// `GET /api/v1/items/:item_id/builds`
pub async fn list_item_builds_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
) -> Result<Json<BuildRunListResponse>, HttpError> {
    require_session(&state, &headers)?;
    let _item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let rows = state
        .db
        .list_verification_runs_for_item(&item_id)
        .await
        .map_err(map_db_err)?;
    let mut runs = Vec::with_capacity(rows.len());
    let mut digest_cache = HashMap::new();
    for row in rows {
        runs.push(hydrate_run_dto(&state, row, &mut digest_cache).await?);
    }
    Ok(Json(BuildRunListResponse { runs }))
}

/// `GET /api/v1/builds/:run_id`
pub async fn get_build_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<VerificationRunDto>, HttpError> {
    require_session(&state, &headers)?;
    let row = state
        .db
        .get_verification_run(&run_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("build_not_found", format!("build run `{run_id}` not found"))
        })?;
    let mut digest_cache = HashMap::new();
    Ok(Json(hydrate_run_dto(&state, row, &mut digest_cache).await?))
}

/// `POST /api/v1/items/:item_id/builds`
pub async fn start_build_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartBuildRequest>,
) -> Result<(StatusCode, Json<VerificationRunDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;
    let item = state
        .db
        .get_item(&item_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("item_not_found", format!("item `{item_id}` not found"))
        })?;

    let recipe = state
        .db
        .get_build_recipe(&req.recipe_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found(
                "recipe_not_found",
                format!("build recipe `{}` not found", req.recipe_id),
            )
        })?;
    if recipe.repo_id != item.repo_id {
        return Err(HttpError::bad_request(
            "recipe_repo_mismatch",
            format!(
                "recipe `{}` does not belong to repository `{}`",
                recipe.id, item.repo_id
            ),
        ));
    }
    if !recipe.enabled {
        return Err(HttpError::conflict(
            "recipe_disabled",
            format!("build recipe `{}` is disabled", recipe.name),
        ));
    }
    let steps = parse_steps_json(&recipe.steps_json)?;
    validate_recipe_steps(&steps).map_err(map_build_err)?;

    let worktree = state
        .db
        .get_worktree_by_item(&item.id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::conflict(
                "worktree_not_prepared",
                format!("item `{}` has no prepared worktree yet", item.id),
            )
        })?;
    if worktree.status != WorktreeStatus::Ready {
        return Err(HttpError::conflict(
            "worktree_not_prepared",
            format!(
                "worktree `{}` is not ready on disk (status={})",
                worktree.id, worktree.status
            ),
        ));
    }
    let wt_path = verify_leaf_worktree_path(state.worktrees.root(), Path::new(&worktree.path))
        .map_err(|err| HttpError::bad_request("worktree_path_escape", err.to_string()))?;
    if !wt_path.is_dir() {
        return Err(HttpError::conflict(
            "worktree_not_prepared",
            format!(
                "worktree `{}` is not ready on disk (status={})",
                worktree.id, worktree.status
            ),
        ));
    }
    let run_id = new_id("run")?;
    let cancel_token = state.shutdown.child_token();

    // Enforce single active build per worktree path so concurrent recipes cannot
    // mutate each other's files or corrupt pre/post digests.
    if !state
        .builds
        .try_register(&run_id, &item.repo_id, &wt_path, cancel_token.clone())
    {
        return Err(HttpError::conflict(
            "build_already_running",
            format!(
                "another build is already running in worktree `{}`",
                worktree.id
            ),
        ));
    }
    let mut unregister_guard = BuildUnregisterGuard::new(state.builds.clone(), run_id.clone());

    // Hold an active lease synchronously before returning 202 so a concurrent
    // DELETE /api/v1/worktrees/:id immediately receives 409 Conflict.
    let lease = state
        .worktrees
        .leases()
        .acquire(&worktree.id, &wt_path)
        .map_err(|err| HttpError::conflict("worktree_busy", err.to_string()))?;

    let fingerprint = compute_worktree_fingerprint(
        &state.cli_runner,
        &state.git_bin,
        &wt_path,
        state.cli_timeout,
        state.shutdown.child_token(),
    )
    .await
    .map_err(map_build_err)?;

    let started_at = now_i64();
    let run_record = VerificationRunRecord {
        id: run_id.clone(),
        item_id: item.id.clone(),
        repo_id: item.repo_id.clone(),
        recipe_id: Some(recipe.id.clone()),
        recipe_name: recipe.name.clone(),
        worktree_id: Some(worktree.id.clone()),
        worktree_path: worktree.path.clone(),
        revision: worktree.applied_revision.clone(),
        git_head_sha: fingerprint.head_sha.clone(),
        worktree_tree_digest: fingerprint.tree_digest.clone(),
        post_tree_digest: None,
        worktree_mutated_during_run: false,
        status: VerificationRunStatus::Running,
        // Strictly daemon-authored; NEVER accepted from client or agent input.
        source: VerificationSource::DaemonRecipeRunner,
        started_at,
        completed_at: None,
        summary_text: format!("Running {} step(s)…", steps.len()),
        failure_attribution: None,
    };

    let mut step_records = Vec::with_capacity(steps.len());
    let mut step_id_to_row_id = HashMap::with_capacity(steps.len());
    for (idx, step) in steps.iter().enumerate() {
        let step_row_id = new_id("step")?;
        let args_json = serde_json::to_string(&step.args)
            .map_err(|err| HttpError::internal("json_error", err.to_string()))?;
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
        "recipe_id": recipe.id,
        "recipe_name": recipe.name,
        "worktree_id": worktree.id,
        "worktree_path": worktree.path,
        "git_head_sha": fingerprint.head_sha,
        "worktree_tree_digest": fingerprint.tree_digest,
        "source": VerificationSource::DaemonRecipeRunner.as_str(),
    });

    let mut tx = state.db.begin_immediate().await.map_err(map_db_err)?;
    insert_verification_run_tx(&mut tx, &run_record)
        .await
        .map_err(map_db_err)?;
    for sr in &step_records {
        insert_verification_run_step_tx(&mut tx, sr)
            .await
            .map_err(map_db_err)?;
    }
    append_audit_log_tx(
        &mut tx,
        &NewAuditLogEntry {
            created_at: started_at,
            actor: VerificationSource::DaemonRecipeRunner.as_str().to_owned(),
            event_type: AuditEventKind::BuildRunStarted,
            item_id: Some(item.id.clone()),
            payload_json: redacted_json_string(start_audit),
        },
    )
    .await
    .map_err(map_db_err)?;
    tx.commit()
        .await
        .map_err(|err| map_db_err(DbError::from(err)))?;

    // Transfer unregister ownership to the background task now that DB rows exist.
    unregister_guard.disarm();

    state.events.publish(WsServerEvent::BuildRunUpdated {
        run_id: run_id.clone(),
        item_id: item.id.clone(),
        repo_id: item.repo_id.clone(),
        recipe_name: recipe.name.clone(),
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

    let task_state = state.clone();
    let task_run_id = run_id.clone();
    let task_item_id = item.id.clone();
    let task_repo_id = item.repo_id.clone();
    let task_recipe_name = recipe.name.clone();
    let task_wt_id = worktree.id.clone();
    let task_wt_path = wt_path.clone();
    let task_initial_head = fingerprint.head_sha.clone();
    let task_initial_digest = fingerprint.tree_digest.clone();
    let task_tracker = state.build_tasks.clone();
    let handle = tokio::spawn(async move {
        let _guard = BuildUnregisterGuard::new(task_state.builds.clone(), task_run_id.clone());
        run_build_background(
            task_state,
            task_run_id.clone(),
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
        task_tracker.remove(&task_run_id);
    });
    state.build_tasks.insert(run_id, handle);

    Ok((StatusCode::ACCEPTED, Json(initial_dto)))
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
    state: AppState,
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
    lease: coranto_worktree::WorktreeLease,
) {
    let (tx, mut rx) = mpsc::unbounded_channel::<StepDbCommand>();
    let db_for_writer = state.db.clone();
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

    let events = state.events.clone();
    let run_id_cb = run_id.clone();
    let item_id_cb = item_id.clone();
    let tx_cb = tx.clone();
    let row_ids_cb = step_row_ids;

    let wt_root = state.worktrees.root().to_path_buf();
    let sandbox = state.sandbox_config.clone();

    let exec_result = execute_recipe_steps(
        &state.cli_runner,
        state.worktrees.leases(),
        &RunRecipeParams {
            run_id: run_id.clone(),
            worktree_id,
            wt_root,
            worktree_path: worktree_path.clone(),
            sandbox,
            git_bin: state.git_bin.clone(),
            git_timeout: state.cli_timeout,
            initial_head_sha,
            initial_tree_digest: initial_digest.clone(),
            steps,
        },
        cancel_token,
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
        "source": VerificationSource::DaemonRecipeRunner.as_str(),
        "initial_worktree_tree_digest": initial_digest,
        "post_tree_digest": post_tree_digest,
        "worktree_mutated_during_run": worktree_mutated_during_run,
        "summary_text": summary_text,
        "failure_attribution": failure_attribution,
    });

    let finalized_ok = match state.db.begin_immediate().await {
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
                            actor: VerificationSource::DaemonRecipeRunner.as_str().to_owned(),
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
        state.events.publish(WsServerEvent::BuildRunUpdated {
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
        VerificationSource::DaemonRecipeRunner,
        status,
        worktree_mutated_during_run,
        &initial_digest,
        post_tree_digest.as_deref(),
    );

    state.events.publish(WsServerEvent::BuildRunUpdated {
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

/// `POST /api/v1/builds/:run_id/cancel`
pub async fn cancel_build_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<VerificationRunDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let row = state
        .db
        .get_verification_run(&run_id)
        .await
        .map_err(map_db_err)?
        .ok_or_else(|| {
            HttpError::not_found("build_not_found", format!("build run `{run_id}` not found"))
        })?;

    if !state.builds.cancel(&run_id) {
        return Err(HttpError::conflict(
            "build_not_running",
            format!("build run `{run_id}` is not currently running"),
        ));
    }

    let mut digest_cache = HashMap::new();
    Ok(Json(hydrate_run_dto(&state, row, &mut digest_cache).await?))
}

pub fn build_registry() -> ActiveBuildRegistry {
    ActiveBuildRegistry::new()
}
