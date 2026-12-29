use axum::extract::{Path as AxumPath, State};
use axum::http::{HeaderMap, StatusCode};
use axum::Json;
use coranto_build::{validate_recipe_name, validate_recipe_steps, BuildError};
use coranto_core::{
    AuditEventKind, BuildRecipeDto, BuildRunListResponse, CreateBuildRecipeRequest,
    StartBuildRequest, UpdateBuildRecipeRequest, VerificationRunDto,
};
use coranto_db::build::{delete_build_recipe_tx, insert_build_recipe_tx, update_build_recipe_tx};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{BuildRecipeRecord, DbError, NewAuditLogEntry};
use coranto_guardrail::redact_json_secrets;

pub use crate::build_orchestrator::{build_registry, BuildTaskTracker};
use crate::build_orchestrator::{parse_steps_json, BuildOrchestratorError};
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

fn map_orchestrator_err(err: BuildOrchestratorError) -> HttpError {
    match err {
        BuildOrchestratorError::Db(db_err) => map_db_err(db_err),
        BuildOrchestratorError::Build(build_err) => map_build_err(build_err),
        BuildOrchestratorError::NotFound { code, message } => HttpError::not_found(code, message),
        BuildOrchestratorError::BadRequest { code, message } => {
            HttpError::bad_request(code, message)
        }
        BuildOrchestratorError::Conflict { code, message } => HttpError::conflict(code, message),
        BuildOrchestratorError::Internal { code, message } => HttpError::internal(code, message),
    }
}

fn new_id(prefix: &str) -> Result<String, HttpError> {
    let token = generate_random_hex_token()
        .map_err(|err| HttpError::internal("id_error", err.to_string()))?;
    Ok(format!("{prefix}-{}", &token[..16]))
}

fn recipe_record_to_dto(row: BuildRecipeRecord) -> Result<BuildRecipeDto, HttpError> {
    let steps = parse_steps_json(&row.steps_json).map_err(map_orchestrator_err)?;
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
    let runs = state
        .build_orchestrator()
        .list_item_builds(&item_id)
        .await
        .map_err(map_orchestrator_err)?;
    Ok(Json(BuildRunListResponse { runs }))
}

/// `GET /api/v1/builds/:run_id`
pub async fn get_build_run_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<VerificationRunDto>, HttpError> {
    require_session(&state, &headers)?;
    let dto = state
        .build_orchestrator()
        .get_build_run(&run_id)
        .await
        .map_err(map_orchestrator_err)?;
    Ok(Json(dto))
}

/// `POST /api/v1/items/:item_id/builds`
pub async fn start_build_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(item_id): AxumPath<String>,
    Json(req): Json<StartBuildRequest>,
) -> Result<(StatusCode, Json<VerificationRunDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;
    let initial_dto = state
        .build_orchestrator()
        .start_build(&item_id, &req.recipe_id)
        .await
        .map_err(map_orchestrator_err)?;
    Ok((StatusCode::ACCEPTED, Json(initial_dto)))
}

/// `POST /api/v1/builds/:run_id/cancel`
pub async fn cancel_build_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    AxumPath(run_id): AxumPath<String>,
) -> Result<Json<VerificationRunDto>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let dto = state
        .build_orchestrator()
        .cancel_build(&run_id)
        .await
        .map_err(map_orchestrator_err)?;
    Ok(Json(dto))
}
