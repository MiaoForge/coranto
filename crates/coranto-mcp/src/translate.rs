use std::path::Path;
use std::time::Duration;

use coranto_acp::{AcpClient, SessionNewParams, SessionPromptParams, WorktreeIsolation};
use coranto_core::{
    AcpSessionEvent, AgentProviderChoice, TranslateDraftRequest, TranslateDraftResponse,
    TranslateTargetKind,
};
use tokio_util::sync::CancellationToken;

use crate::coordinator::AgentTransportFactory;
use crate::error::McpError;
use crate::validation::{
    sanitize_and_wrap_72_columns, strip_forbidden_trailers, validate_non_empty,
};

/// Default timeout for a single translation request before falling back gracefully.
pub const DEFAULT_TRANSLATION_TIMEOUT: Duration = Duration::from_secs(30);

/// Runs a controlled single-provider ACP prompt to translate a Mailing List reply
/// into 72-column plain-text English.
pub async fn translate_reply_to_english_72col(
    client: &mut AcpClient,
    cwd: &str,
    source_text: &str,
    context_hint: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(String, bool), McpError> {
    let prompt = format!(
        "Translate the following code review reply into clear, polite, technical English suitable for a Linux/open-source mailing list.\n\
         Rules:\n\
         - Output ONLY the translated plain-text reply.\n\
         - Wrap lines at 72 columns.\n\
         - Never include Signed-off-by: or Tested-by: trailers.\n\
         - Preserve any inline `>` quote markers.\n\
         {hint}\n\n\
         Source text:\n{source_text}",
        hint = context_hint
            .map(|h| format!("Context: {h}"))
            .unwrap_or_default(),
    );
    let raw = run_translation_prompt(client, cwd, &prompt, cancel).await?;
    Ok(sanitize_and_wrap_72_columns(&raw))
}

/// Runs a controlled single-provider ACP prompt to translate a GitHub PR review
/// summary into clear English markdown.
pub async fn translate_pr_summary(
    client: &mut AcpClient,
    cwd: &str,
    source_text: &str,
    context_hint: Option<&str>,
    cancel: &CancellationToken,
) -> Result<(String, bool), McpError> {
    let prompt = format!(
        "Translate the following GitHub PR review summary into concise, constructive English markdown.\n\
         Rules:\n\
         - Output ONLY the translated summary.\n\
         - Never include Signed-off-by: or Tested-by: trailers.\n\
         {hint}\n\n\
         Source text:\n{source_text}",
        hint = context_hint
            .map(|h| format!("Context: {h}"))
            .unwrap_or_default(),
    );
    let raw = run_translation_prompt(client, cwd, &prompt, cancel).await?;
    let (cleaned, stripped) = strip_forbidden_trailers(&raw);
    Ok((cleaned.trim().to_owned(), stripped))
}

async fn run_translation_prompt(
    client: &mut AcpClient,
    cwd: &str,
    prompt: &str,
    cancel: &CancellationToken,
) -> Result<String, McpError> {
    let mut event_rx = client.take_event_receiver();
    let collect_task = tokio::spawn(async move {
        let mut collected = String::new();
        if let Some(mut rx) = event_rx.take() {
            while let Some(ev) = rx.recv().await {
                if let AcpSessionEvent::TextChunk {
                    text,
                    is_thought: false,
                    ..
                } = ev
                {
                    collected.push_str(&text);
                }
            }
        }
        collected
    });

    let rpc_res = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            Err(McpError::Acp(coranto_acp::AcpError::Cancelled {
                operation: "translate".to_owned(),
            }))
        }
        res = async {
            client.initialize("coranto", env!("CARGO_PKG_VERSION")).await?;
            let session = client
                .session_new(SessionNewParams {
                    cwd: cwd.to_owned(),
                    mcp_servers: Vec::new(),
                    model: None,
                })
                .await?;
            client
                .session_prompt(SessionPromptParams::text(session.session_id, prompt.to_owned()))
                .await?;
            Ok::<(), McpError>(())
        } => res,
    };

    client.shutdown().await;
    let collected = collect_task.await.unwrap_or_default();
    rpc_res?;
    Ok(collected)
}

fn create_isolated_temp_dir_in(
    wt_root: &Path,
) -> Result<(tempfile::TempDir, WorktreeIsolation), std::io::Error> {
    std::fs::create_dir_all(wt_root)?;
    let dir = tempfile::Builder::new()
        .prefix(".coranto-translate-")
        .tempdir_in(wt_root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))?;
    }
    let meta = std::fs::symlink_metadata(dir.path())?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "ephemeral translation workspace must be a non-symlink directory",
        ));
    }
    let isolation = WorktreeIsolation::new(wt_root, dir.path()).map_err(|err| {
        std::io::Error::new(std::io::ErrorKind::PermissionDenied, err.to_string())
    })?;
    Ok((dir, isolation))
}

/// High-level controlled translation entry point using [`DEFAULT_TRANSLATION_TIMEOUT`].
///
/// When `worktree_path` is `None`, allocates an ephemeral non-symlink working
/// directory strictly inside `wt_root` (validated via [`WorktreeIsolation`])
/// and deletes it deterministically via RAII drop guard on completion, error,
/// timeout, or cancellation.
pub async fn translate_draft(
    transport_factory: Option<&dyn AgentTransportFactory>,
    item_id: &str,
    wt_root: &Path,
    worktree_path: Option<&Path>,
    req: &TranslateDraftRequest,
    cancel: &CancellationToken,
) -> Result<TranslateDraftResponse, McpError> {
    translate_draft_with_timeout(
        transport_factory,
        item_id,
        wt_root,
        worktree_path,
        req,
        cancel,
        DEFAULT_TRANSLATION_TIMEOUT,
    )
    .await
}

/// Controlled translation entry point with an explicit wall-clock timeout.
///
/// Always returns a non-destructive suggestion that gracefully falls back to the
/// caller's sanitized original text when no provider is available, the provider
/// fails, or the timeout expires. Never passes unscoped `"."` or `/tmp` outside
/// `wt_root` as `cwd`.
pub async fn translate_draft_with_timeout(
    transport_factory: Option<&dyn AgentTransportFactory>,
    item_id: &str,
    wt_root: &Path,
    worktree_path: Option<&Path>,
    req: &TranslateDraftRequest,
    cancel: &CancellationToken,
    timeout: Duration,
) -> Result<TranslateDraftResponse, McpError> {
    let source = validate_non_empty("source_text", &req.source_text)?;
    let chosen_provider = match req.provider {
        Some(AgentProviderChoice::Ensemble) | None => AgentProviderChoice::Codex,
        Some(other) => other,
    };

    let fallback = |reason: String| -> TranslateDraftResponse {
        let (formatted, stripped) = match req.target {
            TranslateTargetKind::MailingList72Col => sanitize_and_wrap_72_columns(&source),
            TranslateTargetKind::GithubPrSummary => {
                let (cleaned, s) = strip_forbidden_trailers(&source);
                (cleaned.trim().to_owned(), s)
            }
        };
        let mut warnings = vec![reason];
        if stripped {
            warnings.push(
                "Removed agent-restricted Signed-off-by:/Tested-by: trailer line(s).".to_owned(),
            );
        }
        TranslateDraftResponse {
            item_id: item_id.to_owned(),
            target: req.target,
            provider: chosen_provider.as_str().to_owned(),
            suggested_text: formatted,
            used_fallback: true,
            stripped_forbidden_trailers: stripped,
            warnings,
        }
    };

    let Some(factory) = transport_factory else {
        return Ok(fallback(
            "No coding agent transport configured; returned formatted original draft for manual editing.".to_owned(),
        ));
    };

    let (isolated_temp, ephemeral_isolation) = if worktree_path.is_none() {
        match create_isolated_temp_dir_in(wt_root) {
            Ok((dir, iso)) => (Some(dir), Some(iso)),
            Err(err) => {
                return Ok(fallback(format!(
                    "Failed to allocate isolated translation workspace ({err}); kept original draft."
                )));
            }
        }
    } else {
        (None, None)
    };

    let effective_cwd_path = worktree_path.or_else(|| {
        ephemeral_isolation
            .as_ref()
            .map(WorktreeIsolation::worktree_path)
    });
    let Some(cwd_path) = effective_cwd_path else {
        return Ok(fallback(
            "No isolated workspace available for translation; kept original draft.".to_owned(),
        ));
    };
    let cwd = cwd_path.display().to_string();

    let inner_cancel = cancel.child_token();
    let timed_outcome = tokio::time::timeout(timeout, async {
        let mut connected = factory
            .connect_scoped(
                chosen_provider,
                Some(cwd_path),
                Some(item_id),
                true,
                &inner_cancel,
            )
            .await?;

        let translate_res = match req.target {
            TranslateTargetKind::MailingList72Col => {
                translate_reply_to_english_72col(
                    &mut connected.client,
                    &cwd,
                    &source,
                    req.context_hint.as_deref(),
                    &inner_cancel,
                )
                .await
            }
            TranslateTargetKind::GithubPrSummary => {
                translate_pr_summary(
                    &mut connected.client,
                    &cwd,
                    &source,
                    req.context_hint.as_deref(),
                    &inner_cancel,
                )
                .await
            }
        };
        translate_res
    })
    .await;

    if timed_outcome.is_err() {
        inner_cancel.cancel();
    }
    drop(isolated_temp);

    match timed_outcome {
        Ok(Ok((suggested_text, stripped))) if !suggested_text.trim().is_empty() => {
            let mut warnings = Vec::new();
            if stripped {
                warnings.push(
                    "Removed agent-generated Signed-off-by:/Tested-by: trailer line(s).".to_owned(),
                );
            }
            Ok(TranslateDraftResponse {
                item_id: item_id.to_owned(),
                target: req.target,
                provider: chosen_provider.as_str().to_owned(),
                suggested_text,
                used_fallback: false,
                stripped_forbidden_trailers: stripped,
                warnings,
            })
        }
        Ok(Ok((_, _))) => Ok(fallback(
            "Translation provider returned empty output; kept original draft for manual editing."
                .to_owned(),
        )),
        Ok(Err(err)) => Ok(fallback(format!(
            "Translation failed ({err}); kept original draft for manual editing."
        ))),
        Err(_) => Ok(fallback(format!(
            "Translation timed out after {timeout:?}; kept original draft for manual editing."
        ))),
    }
}
