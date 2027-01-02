//! A live chat shares agent persistence, but never PR review preparation or tools.
use super::*;
use axum::http::StatusCode;
use coranto_core::AgentRunDto;

pub(crate) struct LiveCheckout {
    pub path: PathBuf,
}

// Derive the binding on both requests. Never grant access from a thread id,
// a saved run's path, or a client-supplied directory alone.
async fn resolve(
    state: &AppState,
    repo_id: &str,
    chat: &WorkspaceChat,
) -> Result<(WorkspaceSession, LiveCheckout), HttpError> {
    let (_, available, path) = checkout_root(state, repo_id, Some(&chat.checkout)).await?;
    let current = available
        .iter()
        .find(|entry| entry.path == chat.checkout)
        .ok_or_else(|| invalid("Checkout is no longer available"))?;
    let branch = if current.branch == "HEAD" {
        git(state, &path).resolve("HEAD").await?
    } else {
        current.branch.clone()
    };
    // Never resume a restricted conversation with elevated permissions.
    let full_access = coranto_acp::client::developer_access_enabled();
    let revision = sha256_hex(&format!(
        "{repo_id}\0{}\0{branch}\0{full_access}\0Agent",
        chat.checkout
    ));
    let item_id = format!("workspace-{revision}");
    Ok((
        WorkspaceSession {
            item_id,
            revision,
            full_access,
        },
        LiveCheckout { path },
    ))
}

pub(crate) async fn open(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_id): Path<String>,
    Json(chat): Json<WorkspaceChat>,
) -> Result<Json<WorkspaceSession>, HttpError> {
    require_mutation_auth(&state, &headers)?;
    let (session, _) = resolve(&state, &repo_id, &chat).await?;
    // Agent history has an item FK. Use the existing local-only namespace
    // (excluded from inbox/sync), without storing a patch or creating a worktree.
    if state
        .db
        .get_item(&session.item_id)
        .await
        .map_err(internal)?
        .is_none()
    {
        let now = crate::session::unix_secs_now() as i64;
        let mut tx = state.db.begin_immediate().await.map_err(internal)?;
        coranto_db::store::upsert_item_tx(
            &mut tx,
            &ItemRecord {
                id: session.item_id.clone(),
                repo_id,
                protocol: ProtocolKind::GithubPr,
                external_id: session.item_id.clone(),
                role: ItemRole::Authored,
                title: "Workspace · Agent".into(),
                author_name: "Local".into(),
                author_email: None,
                latest_revision: session.revision.clone(),
                status: "local_snapshot".into(),
                triage_state: TriageState::Inbox,
                snooze_until: None,
                created_at: now,
                updated_at: now,
            },
        )
        .await
        .map_err(internal)?;
        tx.commit().await.map_err(internal)?;
    }
    Ok(Json(session))
}

pub(crate) async fn run(
    State(state): State<AppState>,
    headers: HeaderMap,
    Path(repo_id): Path<String>,
    Json(turn): Json<WorkspaceTurn>,
) -> Result<(StatusCode, Json<AgentRunDto>), HttpError> {
    require_mutation_auth(&state, &headers)?;
    let (session, checkout) = resolve(&state, &repo_id, &turn.workspace).await?;
    if turn.run.revision.as_ref() != Some(&session.revision) {
        return Err(HttpError::conflict(
            "workspace_changed",
            "Checkout or access changed. Reopen workspace chat.",
        ));
    }
    crate::handlers_agent::start_run(state, session.item_id, turn.run, Some(checkout)).await
}
