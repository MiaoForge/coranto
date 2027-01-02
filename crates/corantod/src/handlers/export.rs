use std::str::FromStr;

use axum::{extract::State, Json};
use coranto_core::{
    format_recipe_command_summary, is_sensitive_cli_flag, redact_cli_arg_secrets,
    redact_recipe_env, BuildRecipeStepDto, ExportBuildRecipeDto, ExportDraftDto,
    ExportRepositoryDto, ExportRoleOverrideDto, ExportSubscriptionDto, ExportTriageOverrideDto,
    ExportViewedFileDto, StateExportDto, SubscriptionKind, REDACTED_VALUE,
};
use coranto_db::build::list_all_build_recipes_tx;
use coranto_db::inbox::{
    list_all_drafts_tx, list_all_subscriptions_tx, list_all_viewed_files_tx, list_repositories_tx,
    list_role_overrides_tx, list_triage_overrides_tx,
};
use coranto_db::DbError;

use crate::error::HttpError;
use crate::server::AppState;

use super::url::redact_sensitive_url_parts;
use super::{map_db_error, EXPORT_SCHEMA_VERSION};

/// `GET /api/v1/export`
///
/// Produces a deterministic, single-snapshot JSON backup of local configuration
/// and user state. Strictly excludes bootstrap secrets, session cookies, CSRF
/// tokens, `GH_TOKEN`, and redacts any credential userinfo inside legacy URLs.
pub async fn export_state_handler(
    State(state): State<AppState>,
) -> Result<Json<StateExportDto>, HttpError> {
    let mut tx = state.db.begin().await.map_err(map_db_error)?;
    let repositories = list_repositories_tx(&mut tx)
        .await
        .map_err(map_db_error)?
        .into_iter()
        .map(|r| ExportRepositoryDto {
            id: r.id,
            slug: r.slug,
            display_name: r.display_name,
            protocol: r.protocol,
            local_git_path: r.local_git_path.map(|p| redact_sensitive_url_parts(&p)),
            pinned_slot: r.pinned_slot,
        })
        .collect();

    let subs = list_all_subscriptions_tx(&mut tx)
        .await
        .map_err(map_db_error)?;
    let mut subscriptions = Vec::with_capacity(subs.len());
    for s in subs {
        let kind = SubscriptionKind::from_str(&s.kind)
            .map_err(|err| HttpError::internal("invalid_subscription_kind", err))?;
        subscriptions.push(ExportSubscriptionDto {
            id: s.id,
            repo_id: s.repo_id,
            kind,
            query: redact_sensitive_url_parts(&s.query),
            enabled: s.enabled,
            last_synced_at: s.last_synced_at,
        });
    }

    let drafts = list_all_drafts_tx(&mut tx)
        .await
        .map_err(map_db_error)?
        .into_iter()
        .map(|d| {
            let (quote_block, manual_body, closing_note, dismissed_inline_ids) = if d.draft_kind
                == coranto_db::DraftKind::Reply
            {
                crate::handlers_reply::extract_reply_draft_export_extras(&d.inline_comments_json)
            } else {
                (String::new(), String::new(), String::new(), Vec::new())
            };
            ExportDraftDto {
                id: d.id,
                item_id: d.item_id,
                protocol: d.protocol,
                target_revision: d.target_revision,
                target_message_id: d.target_message_id,
                reply_to_addr: d.reply_to_addr,
                subject: d.subject,
                to_json: d.to_json,
                cc_json: d.cc_json,
                review_decision: d.review_decision,
                body_text: d.body_text,
                quote_block,
                manual_body,
                closing_note,
                inline_comments_json: d.inline_comments_json,
                dismissed_inline_ids,
                trim_context: d.trim_context,
                trailers_json: d.trailers_json,
                updated_at: d.updated_at,
            }
        })
        .collect();

    let viewed_files = list_all_viewed_files_tx(&mut tx)
        .await
        .map_err(map_db_error)?
        .into_iter()
        .map(|v| ExportViewedFileDto {
            item_id: v.item_id,
            revision: v.revision,
            file_path: v.file_path,
            viewed: v.viewed,
            updated_at: v.updated_at,
        })
        .collect();

    let triage_overrides = list_triage_overrides_tx(&mut tx)
        .await
        .map_err(map_db_error)?
        .into_iter()
        .map(|item| ExportTriageOverrideDto {
            item_id: item.id,
            repo_id: item.repo_id,
            external_id: item.external_id,
            triage_state: item.triage_state,
            snooze_until: item.snooze_until,
            updated_at: item.updated_at,
        })
        .collect();

    let role_overrides = list_role_overrides_tx(&mut tx)
        .await
        .map_err(map_db_error)?
        .into_iter()
        .map(|item| ExportRoleOverrideDto {
            item_id: item.id,
            repo_id: item.repo_id,
            external_id: item.external_id,
            role: item.role,
            updated_at: item.updated_at,
        })
        .collect();

    let raw_recipes = list_all_build_recipes_tx(&mut tx)
        .await
        .map_err(map_db_error)?;
    let mut build_recipes = Vec::with_capacity(raw_recipes.len());
    for recipe in raw_recipes {
        let parsed_steps: Vec<BuildRecipeStepDto> = serde_json::from_str(&recipe.steps_json)
            .map_err(|err| {
                HttpError::internal(
                    "invalid_recipe_steps",
                    format!("corrupt recipe steps_json: {err}"),
                )
            })?;
        let redacted_steps: Vec<BuildRecipeStepDto> = parsed_steps
            .into_iter()
            .map(|step| {
                let mut redacted_args = Vec::with_capacity(step.args.len());
                let mut redact_next = false;
                for arg in step.args {
                    if redact_next {
                        redacted_args.push(REDACTED_VALUE.to_owned());
                        redact_next = false;
                        continue;
                    }
                    let cleaned = redact_cli_arg_secrets(&redact_sensitive_url_parts(&arg));
                    if arg.starts_with('-') && !arg.contains('=') && is_sensitive_cli_flag(&arg) {
                        redact_next = true;
                    }
                    redacted_args.push(cleaned);
                }
                BuildRecipeStepDto {
                    id: step.id,
                    name: step.name,
                    program: redact_sensitive_url_parts(&step.program),
                    args: redacted_args,
                    env: redact_recipe_env(&step.env),
                    timeout_secs: step.timeout_secs,
                    continue_on_error: step.continue_on_error,
                }
            })
            .collect();
        let command = format_recipe_command_summary(&redacted_steps);
        build_recipes.push(ExportBuildRecipeDto {
            id: recipe.id,
            repo_id: recipe.repo_id,
            name: recipe.name,
            kind: recipe.kind,
            command,
            steps: redacted_steps,
            enabled: recipe.enabled,
        });
    }

    tx.commit()
        .await
        .map_err(|e| map_db_error(DbError::from(e)))?;

    Ok(Json(StateExportDto {
        schema_version: EXPORT_SCHEMA_VERSION,
        repositories,
        subscriptions,
        drafts,
        viewed_files,
        triage_overrides,
        role_overrides,
        build_recipes,
    }))
}
