use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coranto_approval::{
    canonical_payload_sha256, pre_send_dry_run, ApprovalError, ApprovalTokenStore,
    VerifiedBuildEvidence,
};
use coranto_cli::{CliError, CliRunner};
use coranto_core::{
    AuditEventKind, OutboundActionKind, OutboundMailDeliveryStatus, OutboundMailMessageStatus,
    OutboundMailTransport, OutboundPayloadDto, PreSendValidationOptionsDto, ProtocolKind,
};
use coranto_db::outbound_mail::{
    finalize_delivery, find_blocking_delivery_by_payload_tx, get_delivery_with_messages,
    insert_delivery_message_tx, insert_delivery_tx, list_delivery_messages_tx,
    mark_all_pending_messages_skipped, mark_remaining_messages_skipped,
    update_delivery_message_outcome,
};
use coranto_db::store::append_audit_log_tx;
use coranto_db::{
    Database, DbError, NewAuditLogEntry, OutboundMailDeliveryMessageRecord,
    OutboundMailDeliveryRecord,
};
use sha2::{Digest, Sha256};
use tokio_util::sync::CancellationToken;

use crate::b4_verify::verify_b4_generated_series;
use crate::error::OutboundMailError;
use crate::format::{
    derive_cover_letter_subject_and_body, ensure_mailing_list_action, format_mailing_list_messages,
    normalize_message_id, PrivateMessageDir,
};
use crate::transport::{
    build_b4_send_spec, build_git_identity_query_spec, build_git_send_email_spec,
    parse_git_identity, sanitize_transport_output,
};

static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

/// Daemon-side configuration for outbound mailing list CLI transports.
///
/// Binary paths are configured exclusively by the daemon operator (or offline
/// test harnesses) and must never be supplied over HTTP.
#[derive(Debug, Clone)]
pub struct OutboundMailConfig {
    pub git_bin: PathBuf,
    pub b4_bin: PathBuf,
    pub timeout: Duration,
}

impl Default for OutboundMailConfig {
    fn default() -> Self {
        Self {
            git_bin: PathBuf::from("git"),
            b4_bin: PathBuf::from("b4"),
            timeout: Duration::from_secs(60),
        }
    }
}

/// Inputs for executing a gated mailing list outbound delivery.
pub struct SendOutboundMailInput<'a> {
    pub raw_token: &'a str,
    pub transport: OutboundMailTransport,
    pub payload: &'a OutboundPayloadDto,
    pub options: PreSendValidationOptionsDto,
    /// Daemon-owned verified build/test evidence (`None` unless verified locally).
    pub verified_build_evidence: Option<&'a VerifiedBuildEvidence>,
    /// Daemon-resolved prepared `b4 prep` worktree directory (required for `B4Send`).
    /// Must never be accepted directly from HTTP request payloads.
    pub b4_worktree_dir: Option<&'a Path>,
    pub actor: &'a str,
    pub now_unix_secs: i64,
    pub cancel: CancellationToken,
}

/// Inputs for resuming only the unsent subset of a `partial_failure` mailing list delivery.
pub struct ResumeOutboundMailInput<'a> {
    pub delivery_id: &'a str,
    pub raw_token: &'a str,
    pub transport: OutboundMailTransport,
    pub original_payload: &'a OutboundPayloadDto,
    pub options: PreSendValidationOptionsDto,
    /// Daemon-owned verified build/test evidence (`None` unless verified locally).
    pub verified_build_evidence: Option<&'a VerifiedBuildEvidence>,
    /// Daemon-resolved prepared `b4 prep` worktree directory (required for `B4Send`).
    pub b4_worktree_dir: Option<&'a Path>,
    pub actor: &'a str,
    pub now_unix_secs: i64,
    pub cancel: CancellationToken,
}

/// Final persisted outcome of an outbound mailing list delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendOutboundMailOutcome {
    pub delivery: OutboundMailDeliveryRecord,
    pub messages: Vec<OutboundMailDeliveryMessageRecord>,
    pub approval_audit_id: i64,
    pub outcome_audit_id: i64,
}

/// Daemon-only outbound mailing list delivery engine gated by single-use
/// SHA-256-bound `approval_token`s and SQLite partial-failure tracking.
#[derive(Clone)]
pub struct OutboundMailSender {
    db: Database,
    cli_runner: CliRunner,
    config: OutboundMailConfig,
}

impl OutboundMailSender {
    pub fn new(db: Database, cli_runner: CliRunner, config: OutboundMailConfig) -> Self {
        Self {
            db,
            cli_runner,
            config,
        }
    }

    pub fn config(&self) -> &OutboundMailConfig {
        &self.config
    }

    /// Executes the full gated outbound delivery pipeline:
    /// 1. Restricts action kind to `mailing_list_reply` or `mailing_list_series`
    ///    and enforces transport compatibility (`b4_send` requires a series and
    ///    a daemon-resolved prepared worktree directory).
    /// 2. Verifies the target item exists and uses `mailing_list` protocol.
    /// 3. Re-runs `pre_send_dry_run` with daemon-owned `VerifiedBuildEvidence`.
    /// 4. Validates RFC 2822 formatting and strict flag/header injection checks.
    /// 5. Inside one `BEGIN IMMEDIATE` transaction: rejects duplicate or
    ///    partial-failure retries, atomically consumes the single-use
    ///    `approval_token` bound to exact `item_id`, `action_kind`, and
    ///    `payload_sha256`, and inserts `in_progress` delivery + `pending`
    ///    message ledger rows.
    /// 6. Delivers via `git send-email` (per-message `0600` `.eml` files in a
    ///    `0700` RAII temp dir with strict config isolation) or `b4 send` (in
    ///    the prepared worktree directory).
    /// 7. Always attempts to finalize the delivery row (even on mid-loop DB
    ///    errors) and appends a credential-safe audit record.
    pub async fn send_with_approval(
        &self,
        input: SendOutboundMailInput<'_>,
    ) -> Result<SendOutboundMailOutcome, OutboundMailError> {
        let action_kind = ensure_mailing_list_action(input.payload)?;
        let item_id = input.payload.item_id();
        let payload_sha256 = canonical_payload_sha256(input.payload);
        let now = input.now_unix_secs;

        // 1. Enforce transport compatibility before touching tokens or CLIs.
        if input.transport == OutboundMailTransport::B4Send {
            if action_kind == OutboundActionKind::MailingListReply {
                self.record_blocked(
                    now,
                    input.actor,
                    Some(item_id),
                    serde_json::json!({
                        "reason": "unsupported_transport_for_action",
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                    }),
                )
                .await;
                return Err(OutboundMailError::UnsupportedTransportForAction);
            }
            match input.b4_worktree_dir {
                Some(wt_dir) if wt_dir.is_dir() => {}
                _ => {
                    let detail = "no ready prepared b4 worktree directory available for this item"
                        .to_owned();
                    self.record_blocked(
                        now,
                        input.actor,
                        Some(item_id),
                        serde_json::json!({
                            "reason": "unsupported_transport_for_raw_eml",
                            "action_kind": action_kind,
                            "transport": input.transport,
                            "payload_sha256": payload_sha256,
                            "detail": detail,
                        }),
                    )
                    .await;
                    return Err(OutboundMailError::UnsupportedTransportForRawEml(detail));
                }
            }
        }

        // 2. Enforce item existence & mailing_list protocol directly in library layer.
        let item = self.db.get_item(item_id).await?;
        match item {
            None => {
                self.record_blocked(
                    now,
                    input.actor,
                    None,
                    serde_json::json!({
                        "reason": "item_not_found",
                        "item_id": item_id,
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                    }),
                )
                .await;
                return Err(OutboundMailError::ItemNotFound(item_id.to_owned()));
            }
            Some(ref record) if record.protocol != ProtocolKind::MailingList => {
                self.record_blocked(
                    now,
                    input.actor,
                    Some(item_id),
                    serde_json::json!({
                        "reason": "protocol_mismatch",
                        "actual_protocol": record.protocol,
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                    }),
                )
                .await;
                return Err(OutboundMailError::ProtocolMismatch {
                    item_id: item_id.to_owned(),
                    actual: record.protocol,
                });
            }
            Some(_) => {}
        }

        // 3. Re-run pre-send validation and persist dry-run snapshot.
        let dry_run = pre_send_dry_run(
            &self.db,
            input.payload,
            input.options,
            input.verified_build_evidence,
            Some(item_id),
            input.actor,
            now,
        )
        .await?;

        if !dry_run.report.ok {
            let error_codes: Vec<&str> = dry_run
                .report
                .errors
                .iter()
                .map(|e| e.code.as_str())
                .collect();
            self.record_blocked(
                now,
                input.actor,
                Some(item_id),
                serde_json::json!({
                    "reason": "pre_send_validation_failed",
                    "action_kind": action_kind,
                    "transport": input.transport,
                    "payload_sha256": payload_sha256,
                    "dry_run_audit_id": dry_run.dry_run_audit_id,
                    "error_codes": error_codes,
                }),
            )
            .await;
            return Err(OutboundMailError::ValidationFailed(dry_run.report));
        }

        // 4. Format messages and enforce strict flag/header injection checks
        //    BEFORE consuming the approval token or invoking any CLI.
        let delivery_id = next_id("dlv", item_id, &payload_sha256, now);
        let prepared = match format_mailing_list_messages(input.payload, &delivery_id) {
            Ok(msgs) => msgs,
            Err(err) => {
                self.record_blocked(
                    now,
                    input.actor,
                    Some(item_id),
                    serde_json::json!({
                        "reason": "flag_injection_or_format_error",
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                        "dry_run_audit_id": dry_run.dry_run_audit_id,
                        "detail": err.to_string(),
                    }),
                )
                .await;
                return Err(err);
            }
        };

        let total_messages = u32::try_from(prepared.len()).map_err(|_| {
            OutboundMailError::MessageFormatting("too many messages in delivery".to_owned())
        })?;

        // 4b. For `b4_send`, validate the prepared worktree directory, build the
        //     `b4 send` command spec upfront, render the prepared branch series
        //     with `b4 send -o`, and strictly check count, order, Subject,
        //     To/Cc, no Bcc, In-Reply-To, and body against the approved payload
        //     BEFORE consuming the approval token or creating a delivery row.
        let mut prepared_b4_spec = None;
        if input.transport == OutboundMailTransport::B4Send {
            let wt_dir = match input.b4_worktree_dir {
                Some(dir) if dir.is_dir() => dir,
                _ => {
                    let err = OutboundMailError::UnsupportedTransportForRawEml(
                        "missing prepared b4 worktree directory".to_owned(),
                    );
                    self.record_blocked(
                        now,
                        input.actor,
                        Some(item_id),
                        serde_json::json!({
                            "reason": "unsupported_transport_for_raw_eml",
                            "action_kind": action_kind,
                            "transport": input.transport,
                            "payload_sha256": payload_sha256,
                            "dry_run_audit_id": dry_run.dry_run_audit_id,
                            "detail": err.to_string(),
                        }),
                    )
                    .await;
                    return Err(err);
                }
            };
            let spec = match build_b4_send_spec(&self.config, wt_dir) {
                Ok(s) => s,
                Err(err) => {
                    let detail = sanitize_transport_output(err.to_string().as_bytes());
                    self.record_blocked(
                        now,
                        input.actor,
                        Some(item_id),
                        serde_json::json!({
                            "reason": "b4_send_spec_invalid",
                            "action_kind": action_kind,
                            "transport": input.transport,
                            "payload_sha256": payload_sha256,
                            "dry_run_audit_id": dry_run.dry_run_audit_id,
                            "detail": detail,
                        }),
                    )
                    .await;
                    return Err(err);
                }
            };
            if let Err(err) = verify_b4_generated_series(
                &self.config,
                wt_dir,
                input.payload,
                &prepared,
                &self.cli_runner,
                input.cancel.clone(),
            )
            .await
            {
                self.record_blocked(
                    now,
                    input.actor,
                    Some(item_id),
                    serde_json::json!({
                        "reason": "b4_series_payload_mismatch",
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                        "dry_run_audit_id": dry_run.dry_run_audit_id,
                        "detail": err.to_string(),
                    }),
                )
                .await;
                return Err(err);
            }
            prepared_b4_spec = Some(spec);
        }

        // 5. Atomic gate: duplicate check + token consumption + ledger creation.
        let mut tx = self.db.begin_immediate().await?;

        if let Some(existing) =
            find_blocking_delivery_by_payload_tx(&mut tx, &payload_sha256).await?
        {
            let existing_msgs = list_delivery_messages_tx(&mut tx, &existing.id).await?;
            let _ = tx.rollback().await;
            self.record_blocked(
                now,
                input.actor,
                Some(item_id),
                serde_json::json!({
                    "reason": "duplicate_or_partial_delivery_blocked",
                    "action_kind": action_kind,
                    "transport": input.transport,
                    "payload_sha256": payload_sha256,
                    "existing_delivery_id": existing.id,
                    "existing_status": existing.status,
                    "existing_sent_count": existing.sent_count,
                    "existing_failed_count": existing.failed_count,
                }),
            )
            .await;
            return Err(OutboundMailError::DuplicateOrPartialDelivery {
                payload_sha256,
                existing: Box::new(existing),
                messages: existing_msgs,
            });
        }

        let consumed = match ApprovalTokenStore::consume_token_tx(
            &mut tx,
            input.raw_token,
            input.payload,
            Some(item_id),
            Some(action_kind),
            now,
            input.actor,
            serde_json::json!({
                "delivery_id": delivery_id,
                "transport": input.transport,
                "total_messages": total_messages,
                "dry_run_audit_id": dry_run.dry_run_audit_id,
            }),
        )
        .await
        {
            Ok(c) => c,
            Err(err) => {
                let _ = tx.rollback().await;
                self.record_blocked(
                    now,
                    input.actor,
                    Some(item_id),
                    serde_json::json!({
                        "reason": approval_error_code(&err),
                        "action_kind": action_kind,
                        "transport": input.transport,
                        "payload_sha256": payload_sha256,
                        "dry_run_audit_id": dry_run.dry_run_audit_id,
                    }),
                )
                .await;
                return Err(OutboundMailError::Approval(err));
            }
        };

        let mut delivery_record = OutboundMailDeliveryRecord {
            id: delivery_id.clone(),
            item_id: item_id.to_owned(),
            action_kind,
            transport: input.transport,
            payload_sha256: payload_sha256.clone(),
            approval_token_id: consumed.token_id.clone(),
            status: OutboundMailDeliveryStatus::InProgress,
            total_messages,
            sent_count: 0,
            failed_count: 0,
            error_summary: None,
            created_at: now,
            updated_at: now,
        };
        insert_delivery_tx(&mut tx, &delivery_record).await?;

        let mut message_records = Vec::with_capacity(prepared.len());
        for msg in &prepared {
            let recipients_json = serde_json::to_string(&msg.all_recipients())?;
            let msg_record = OutboundMailDeliveryMessageRecord {
                id: format!("{delivery_id}-m{}", msg.sequence_index),
                delivery_id: delivery_id.clone(),
                sequence_index: msg.sequence_index,
                label: msg.label.clone(),
                message_id: Some(msg.message_id.clone()),
                subject: msg.subject.clone(),
                recipients_json,
                status: OutboundMailMessageStatus::Pending,
                transport_output: None,
                error_message: None,
                sent_at: None,
            };
            insert_delivery_message_tx(&mut tx, &msg_record).await?;
            message_records.push(msg_record);
        }

        tx.commit().await.map_err(DbError::from)?;

        // 6. Execute transport delivery.
        let mut sent_count: u32 = 0;
        let mut failed_count: u32 = 0;
        let mut has_indeterminate = false;
        let mut error_summary: Option<String> = None;

        match input.transport {
            OutboundMailTransport::B4Send => {
                let spec = match prepared_b4_spec.take() {
                    Some(s) => Some(s),
                    None => {
                        let err_msg = "missing prepared b4 send spec".to_owned();
                        self.record_failure_and_skip_rest(
                            &delivery_id,
                            &mut message_records,
                            0,
                            OutboundMailMessageStatus::Failed,
                            None,
                            err_msg,
                            &mut failed_count,
                            &mut error_summary,
                        )
                        .await;
                        None
                    }
                };
                if let Some(spec) = spec {
                    let cli_res = self
                        .cli_runner
                        .run_with_cancel(&spec, input.cancel.clone())
                        .await;
                    match cli_res {
                        Ok(output) if output.success() => {
                            let combined = combine_sanitized_output(&output.stdout, &output.stderr);
                            let out_opt = (!combined.is_empty()).then_some(combined);
                            let sent_at = current_unix_secs(now);
                            for rec in &mut message_records {
                                if let Err(db_err) = update_delivery_message_outcome(
                                    self.db.pool(),
                                    &rec.id,
                                    OutboundMailMessageStatus::Sent,
                                    out_opt.as_deref(),
                                    None,
                                    Some(sent_at),
                                )
                                .await
                                {
                                    error_summary = Some(format!(
                                        "b4 send succeeded but failed to persist message {}: {db_err}",
                                        rec.label
                                    ));
                                }
                                rec.status = OutboundMailMessageStatus::Sent;
                                rec.transport_output = out_opt.clone();
                                rec.error_message = None;
                                rec.sent_at = Some(sent_at);
                                sent_count += 1;
                            }
                        }
                        Ok(output) => {
                            let combined = combine_sanitized_output(&output.stdout, &output.stderr);
                            let out_opt = (!combined.is_empty()).then_some(combined.clone());
                            let err_msg = if combined.is_empty() {
                                format!(
                                    "b4 send exited with code {:?}, signal {:?}",
                                    output.exit_code, output.signal
                                )
                            } else {
                                format!(
                                    "b4 send exited with code {:?}, signal {:?}: {combined}",
                                    output.exit_code, output.signal
                                )
                            };
                            // b4 rerolls the branch after sending. A nonzero exit
                            // cannot establish non-delivery, even for one patch.
                            has_indeterminate = true;
                            self.record_all_indeterminate(
                                &mut message_records,
                                out_opt,
                                err_msg,
                                &mut error_summary,
                            )
                            .await;
                        }
                        Err(cli_err) => {
                            let (out_opt, err_msg, _) = classify_cli_error(&cli_err);
                            if !matches!(cli_err, CliError::Spawn { .. }) {
                                has_indeterminate = true;
                                self.record_all_indeterminate(
                                    &mut message_records,
                                    out_opt,
                                    err_msg,
                                    &mut error_summary,
                                )
                                .await;
                            } else {
                                self.record_failure_and_skip_rest(
                                    &delivery_id,
                                    &mut message_records,
                                    0,
                                    OutboundMailMessageStatus::Failed,
                                    out_opt,
                                    err_msg,
                                    &mut failed_count,
                                    &mut error_summary,
                                )
                                .await;
                            }
                        }
                    }
                }
            }
            OutboundMailTransport::GitSendEmail => {
                // Write private 0600 temp files in a 0700 RAII directory.
                let temp_dir = match PrivateMessageDir::write_messages(&prepared) {
                    Ok(dir) => dir,
                    Err(err) => {
                        let err_msg = sanitize_transport_output(err.to_string().as_bytes());
                        let _ =
                            mark_all_pending_messages_skipped(self.db.pool(), &delivery_id).await;
                        for rec in &mut message_records {
                            rec.status = OutboundMailMessageStatus::SkippedAfterFailure;
                        }
                        delivery_record.status = OutboundMailDeliveryStatus::Failed;
                        delivery_record.error_summary = Some(err_msg.clone());
                        delivery_record.updated_at = now;
                        let _ = finalize_delivery(
                            self.db.pool(),
                            &delivery_id,
                            delivery_record.status,
                            0,
                            0,
                            Some(&err_msg),
                            now,
                        )
                        .await;
                        let _ = self
                            .record_outcome_audit(
                                now,
                                input.actor,
                                AuditEventKind::OutboundDeliveryFailed,
                                &delivery_record,
                                &message_records,
                            )
                            .await;
                        return Err(err);
                    }
                };

                // Query active `sendemail.identity` once from the same `cwd` so
                // identity-scoped `sendemail.<id>.*` overrides block aliases,
                // unapproved recipients, and headerCmd without clobbering SMTP.
                let active_identity = match self
                    .cli_runner
                    .run_with_cancel(
                        &build_git_identity_query_spec(&self.config, temp_dir.dir_path()),
                        input.cancel.clone(),
                    )
                    .await
                {
                    Ok(output) if output.exit_code == Some(0) && output.signal.is_none() => {
                        match parse_git_identity(&output.stdout) {
                            Ok(id) => id,
                            Err(err) => {
                                let err_msg = sanitize_transport_output(err.to_string().as_bytes());
                                self.record_failure_and_skip_rest(
                                    &delivery_id,
                                    &mut message_records,
                                    0,
                                    OutboundMailMessageStatus::Failed,
                                    None,
                                    err_msg,
                                    &mut failed_count,
                                    &mut error_summary,
                                )
                                .await;
                                let finished_at = current_unix_secs(now);
                                delivery_record.status = OutboundMailDeliveryStatus::Failed;
                                delivery_record.failed_count = failed_count;
                                delivery_record.error_summary = error_summary.clone();
                                delivery_record.updated_at = finished_at;
                                let _ = finalize_delivery(
                                    self.db.pool(),
                                    &delivery_id,
                                    delivery_record.status,
                                    0,
                                    failed_count,
                                    error_summary.as_deref(),
                                    finished_at,
                                )
                                .await;
                                let _ = self
                                    .record_outcome_audit(
                                        finished_at,
                                        input.actor,
                                        AuditEventKind::OutboundDeliveryFailed,
                                        &delivery_record,
                                        &message_records,
                                    )
                                    .await;
                                return Err(err);
                            }
                        }
                    }
                    Ok(output) if output.exit_code == Some(1) && output.signal.is_none() => None,
                    Ok(output) => {
                        let combined = combine_sanitized_output(&output.stdout, &output.stderr);
                        let err_msg = format!(
                            "failed to query sendemail.identity (exit_code={:?}, signal={:?}): {combined}",
                            output.exit_code, output.signal
                        );
                        self.record_failure_and_skip_rest(
                            &delivery_id,
                            &mut message_records,
                            0,
                            OutboundMailMessageStatus::Failed,
                            (!combined.is_empty()).then_some(combined),
                            err_msg.clone(),
                            &mut failed_count,
                            &mut error_summary,
                        )
                        .await;
                        let finished_at = current_unix_secs(now);
                        delivery_record.status = OutboundMailDeliveryStatus::Failed;
                        delivery_record.failed_count = failed_count;
                        delivery_record.error_summary = error_summary.clone();
                        delivery_record.updated_at = finished_at;
                        let _ = finalize_delivery(
                            self.db.pool(),
                            &delivery_id,
                            delivery_record.status,
                            0,
                            failed_count,
                            error_summary.as_deref(),
                            finished_at,
                        )
                        .await;
                        let _ = self
                            .record_outcome_audit(
                                finished_at,
                                input.actor,
                                AuditEventKind::OutboundDeliveryFailed,
                                &delivery_record,
                                &message_records,
                            )
                            .await;
                        return Err(OutboundMailError::MessageFormatting(err_msg));
                    }
                    Err(cli_err) => {
                        let (out_opt, err_msg, _is_indet) = classify_cli_error(&cli_err);
                        self.record_failure_and_skip_rest(
                            &delivery_id,
                            &mut message_records,
                            0,
                            OutboundMailMessageStatus::Failed,
                            out_opt,
                            format!("failed to query sendemail.identity: {err_msg}"),
                            &mut failed_count,
                            &mut error_summary,
                        )
                        .await;
                        let finished_at = current_unix_secs(now);
                        delivery_record.status = OutboundMailDeliveryStatus::Failed;
                        delivery_record.failed_count = failed_count;
                        delivery_record.error_summary = error_summary.clone();
                        delivery_record.updated_at = finished_at;
                        let _ = finalize_delivery(
                            self.db.pool(),
                            &delivery_id,
                            delivery_record.status,
                            0,
                            failed_count,
                            error_summary.as_deref(),
                            finished_at,
                        )
                        .await;
                        let _ = self
                            .record_outcome_audit(
                                finished_at,
                                input.actor,
                                AuditEventKind::OutboundDeliveryFailed,
                                &delivery_record,
                                &message_records,
                            )
                            .await;
                        return Err(OutboundMailError::Cli(cli_err));
                    }
                };

                // Deliver messages sequentially, persisting immediately and halting on first failure.
                for (idx, (msg, file_path)) in prepared
                    .iter()
                    .zip(temp_dir.file_paths().iter())
                    .enumerate()
                {
                    if input.cancel.is_cancelled() {
                        let reason =
                            "outbound delivery cancelled before message transmission".to_owned();
                        self.record_failure_and_skip_rest(
                            &delivery_id,
                            &mut message_records,
                            idx,
                            OutboundMailMessageStatus::Failed,
                            None,
                            reason,
                            &mut failed_count,
                            &mut error_summary,
                        )
                        .await;
                        break;
                    }

                    let spec = match build_git_send_email_spec(
                        &self.config,
                        msg,
                        file_path.as_path(),
                        active_identity.as_deref(),
                    ) {
                        Ok(s) => s,
                        Err(err) => {
                            let reason = sanitize_transport_output(err.to_string().as_bytes());
                            self.record_failure_and_skip_rest(
                                &delivery_id,
                                &mut message_records,
                                idx,
                                OutboundMailMessageStatus::Failed,
                                None,
                                reason,
                                &mut failed_count,
                                &mut error_summary,
                            )
                            .await;
                            break;
                        }
                    };

                    let cli_res = self
                        .cli_runner
                        .run_with_cancel(&spec, input.cancel.clone())
                        .await;

                    match cli_res {
                        Ok(output) if output.success() => {
                            let combined = combine_sanitized_output(&output.stdout, &output.stderr);
                            let out_opt = (!combined.is_empty()).then_some(combined);
                            let sent_at = current_unix_secs(now);
                            message_records[idx].status = OutboundMailMessageStatus::Sent;
                            message_records[idx].transport_output = out_opt.clone();
                            message_records[idx].error_message = None;
                            message_records[idx].sent_at = Some(sent_at);
                            sent_count += 1;

                            if let Err(db_err) = update_delivery_message_outcome(
                                self.db.pool(),
                                &message_records[idx].id,
                                OutboundMailMessageStatus::Sent,
                                out_opt.as_deref(),
                                None,
                                Some(sent_at),
                            )
                            .await
                            {
                                // Halt rather than continuing blind when ledger persistence fails.
                                error_summary = Some(format!(
                                    "message {} sent but failed to persist outcome: {db_err}",
                                    msg.label
                                ));
                                let _ = mark_remaining_messages_skipped(
                                    self.db.pool(),
                                    &delivery_id,
                                    msg.sequence_index,
                                )
                                .await;
                                for remaining in &mut message_records[idx + 1..] {
                                    remaining.status =
                                        OutboundMailMessageStatus::SkippedAfterFailure;
                                }
                                break;
                            }
                        }
                        Ok(output) => {
                            let combined = combine_sanitized_output(&output.stdout, &output.stderr);
                            let out_opt = (!combined.is_empty()).then_some(combined.clone());
                            let err_msg = if combined.is_empty() {
                                format!(
                                    "transport exited with code {:?}, signal {:?}",
                                    output.exit_code, output.signal
                                )
                            } else {
                                format!(
                                    "transport exited with code {:?}, signal {:?}: {combined}",
                                    output.exit_code, output.signal
                                )
                            };
                            let status = if git_outcome_uncertain(
                                output.exit_code,
                                output.signal,
                                &output.stdout,
                                &output.stderr,
                            ) {
                                has_indeterminate = true;
                                OutboundMailMessageStatus::Indeterminate
                            } else {
                                OutboundMailMessageStatus::Failed
                            };
                            self.record_failure_and_skip_rest(
                                &delivery_id,
                                &mut message_records,
                                idx,
                                status,
                                out_opt,
                                err_msg,
                                &mut failed_count,
                                &mut error_summary,
                            )
                            .await;
                            break;
                        }
                        Err(cli_err) => {
                            let (out_opt, err_msg, is_indeterminate) = classify_cli_error(&cli_err);
                            let msg_status = if is_indeterminate {
                                has_indeterminate = true;
                                OutboundMailMessageStatus::Indeterminate
                            } else {
                                OutboundMailMessageStatus::Failed
                            };
                            self.record_failure_and_skip_rest(
                                &delivery_id,
                                &mut message_records,
                                idx,
                                msg_status,
                                out_opt,
                                err_msg,
                                &mut failed_count,
                                &mut error_summary,
                            )
                            .await;
                            break;
                        }
                    }
                }

                // Explicitly drop temp dir so all 0600 message files are removed right away.
                drop(temp_dir);
            }
        }

        // 7. Always attempt to finalize delivery ledger & append outcome audit entry.
        let finished_at = current_unix_secs(now);
        let (final_status, audit_kind) = if has_indeterminate {
            (
                OutboundMailDeliveryStatus::Indeterminate,
                AuditEventKind::OutboundDeliveryIndeterminate,
            )
        } else if failed_count == 0 && sent_count == total_messages {
            if error_summary.is_some() {
                (
                    OutboundMailDeliveryStatus::PartialFailure,
                    AuditEventKind::OutboundDeliveryPartialFailure,
                )
            } else {
                (
                    OutboundMailDeliveryStatus::Sent,
                    AuditEventKind::OutboundDeliveryCompleted,
                )
            }
        } else if sent_count > 0 {
            (
                OutboundMailDeliveryStatus::PartialFailure,
                AuditEventKind::OutboundDeliveryPartialFailure,
            )
        } else {
            (
                OutboundMailDeliveryStatus::Failed,
                AuditEventKind::OutboundDeliveryFailed,
            )
        };

        delivery_record.status = final_status;
        delivery_record.sent_count = sent_count;
        delivery_record.failed_count = failed_count;
        delivery_record.error_summary = error_summary.clone();
        delivery_record.updated_at = finished_at;

        let _updated = finalize_delivery(
            self.db.pool(),
            &delivery_id,
            final_status,
            sent_count,
            failed_count,
            error_summary.as_deref(),
            finished_at,
        )
        .await?;

        let outcome_audit_id = self
            .record_outcome_audit(
                finished_at,
                input.actor,
                audit_kind,
                &delivery_record,
                &message_records,
            )
            .await?;

        Ok(SendOutboundMailOutcome {
            delivery: delivery_record,
            messages: message_records,
            approval_audit_id: consumed.audit_id,
            outcome_audit_id,
        })
    }

    /// Resumes only the unsent messages from an existing `partial_failure`
    /// mailing list series delivery.
    ///
    /// Enforces:
    /// - delivery exists (`DeliveryNotFound`) and has status `partial_failure`
    ///   (`DeliveryNotResumable`),
    /// - `original_payload` matches the recorded `item_id` and canonical SHA-256
    ///   of the original delivery,
    /// - no indeterminate messages exist (via [`resume_unsent_payload`]),
    /// - `raw_token` is a fresh single-use approval token bound strictly to the
    ///   reduced unsent-subset payload SHA-256.
    pub async fn resume_delivery_with_approval(
        &self,
        input: ResumeOutboundMailInput<'_>,
    ) -> Result<SendOutboundMailOutcome, OutboundMailError> {
        let now = input.now_unix_secs;
        let item_id = input.original_payload.item_id();
        let Some((existing, prev_messages)) =
            get_delivery_with_messages(self.db.pool(), input.delivery_id).await?
        else {
            return Err(OutboundMailError::DeliveryNotFound(
                input.delivery_id.to_owned(),
            ));
        };

        if existing.status != OutboundMailDeliveryStatus::PartialFailure {
            self.record_blocked(
                now,
                input.actor,
                Some(&existing.item_id),
                serde_json::json!({
                    "reason": "delivery_not_resumable",
                    "delivery_id": existing.id,
                    "existing_status": existing.status,
                    "transport": input.transport,
                }),
            )
            .await;
            return Err(OutboundMailError::DeliveryNotResumable {
                delivery_id: existing.id,
                status: existing.status,
            });
        }

        if existing.item_id != item_id {
            self.record_blocked(
                now,
                input.actor,
                Some(&existing.item_id),
                serde_json::json!({
                    "reason": "resume_item_mismatch",
                    "delivery_id": existing.id,
                    "expected_item_id": existing.item_id,
                    "provided_item_id": item_id,
                }),
            )
            .await;
            return Err(OutboundMailError::ResumeMismatch(format!(
                "delivery `{}` belongs to item `{}`, got `{item_id}`",
                existing.id, existing.item_id
            )));
        }

        let original_sha256 = canonical_payload_sha256(input.original_payload);
        if original_sha256 != existing.payload_sha256 {
            self.record_blocked(
                now,
                input.actor,
                Some(&existing.item_id),
                serde_json::json!({
                    "reason": "resume_payload_sha256_mismatch",
                    "delivery_id": existing.id,
                    "expected_payload_sha256": existing.payload_sha256,
                    "provided_payload_sha256": original_sha256,
                }),
            )
            .await;
            return Err(OutboundMailError::ResumeMismatch(format!(
                "original payload SHA-256 `{original_sha256}` does not match delivery `{}` (`{}`)",
                existing.id, existing.payload_sha256
            )));
        }

        let resumed_payload = resume_unsent_payload(input.original_payload, &prev_messages)?;
        self.send_with_approval(SendOutboundMailInput {
            raw_token: input.raw_token,
            transport: input.transport,
            payload: &resumed_payload,
            options: input.options,
            verified_build_evidence: input.verified_build_evidence,
            b4_worktree_dir: input.b4_worktree_dir,
            actor: input.actor,
            now_unix_secs: now,
            cancel: input.cancel,
        })
        .await
    }

    async fn record_all_indeterminate(
        &self,
        message_records: &mut [OutboundMailDeliveryMessageRecord],
        out_opt: Option<String>,
        err_msg: String,
        error_summary: &mut Option<String>,
    ) {
        let mut summary = format!("b4 send outcome indeterminate for all messages: {err_msg}");
        for rec in message_records.iter_mut() {
            rec.status = OutboundMailMessageStatus::Indeterminate;
            rec.transport_output = out_opt.clone();
            rec.error_message = Some(err_msg.clone());
            if let Err(db_err) = update_delivery_message_outcome(
                self.db.pool(),
                &rec.id,
                OutboundMailMessageStatus::Indeterminate,
                out_opt.as_deref(),
                Some(&err_msg),
                None,
            )
            .await
            {
                summary.push_str(&format!(
                    " (ledger update error for {}: {db_err})",
                    rec.label
                ));
            }
        }
        *error_summary = Some(summary);
    }

    #[allow(clippy::too_many_arguments)]
    async fn record_failure_and_skip_rest(
        &self,
        delivery_id: &str,
        message_records: &mut [OutboundMailDeliveryMessageRecord],
        idx: usize,
        msg_status: OutboundMailMessageStatus,
        out_opt: Option<String>,
        err_msg: String,
        failed_count: &mut u32,
        error_summary: &mut Option<String>,
    ) {
        let label = message_records[idx].label.clone();
        let seq_index = message_records[idx].sequence_index;
        let msg_row_id = message_records[idx].id.clone();

        message_records[idx].status = msg_status;
        message_records[idx].transport_output = out_opt.clone();
        message_records[idx].error_message = Some(err_msg.clone());
        if msg_status == OutboundMailMessageStatus::Failed {
            *failed_count += 1;
        }

        let verb = if msg_status == OutboundMailMessageStatus::Indeterminate {
            "indeterminate"
        } else {
            "failed"
        };
        let mut summary = format!("message {label} {verb}: {err_msg}");
        if let Err(db_err) = update_delivery_message_outcome(
            self.db.pool(),
            &msg_row_id,
            msg_status,
            out_opt.as_deref(),
            Some(&err_msg),
            None,
        )
        .await
        {
            summary.push_str(&format!(" (ledger update error: {db_err})"));
        }
        *error_summary = Some(summary);

        let _ = mark_remaining_messages_skipped(self.db.pool(), delivery_id, seq_index).await;
        for remaining in &mut message_records[idx + 1..] {
            remaining.status = OutboundMailMessageStatus::SkippedAfterFailure;
        }
    }

    async fn record_blocked(
        &self,
        now_unix_secs: i64,
        actor: &str,
        item_id: Option<&str>,
        payload: serde_json::Value,
    ) {
        let Ok(payload_json) = serde_json::to_string(&payload) else {
            return;
        };
        let Ok(mut tx) = self.db.begin_immediate().await else {
            return;
        };
        if append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: now_unix_secs,
                actor: actor.to_owned(),
                event_type: AuditEventKind::OutboundBlocked,
                item_id: item_id.map(str::to_owned),
                payload_json,
            },
        )
        .await
        .is_ok()
        {
            let _ = tx.commit().await;
        }
    }

    async fn record_outcome_audit(
        &self,
        now_unix_secs: i64,
        actor: &str,
        event_type: AuditEventKind,
        delivery: &OutboundMailDeliveryRecord,
        messages: &[OutboundMailDeliveryMessageRecord],
    ) -> Result<i64, OutboundMailError> {
        let msg_summaries: Vec<serde_json::Value> = messages
            .iter()
            .map(|m| {
                serde_json::json!({
                    "sequence_index": m.sequence_index,
                    "label": m.label,
                    "message_id": m.message_id,
                    "status": m.status,
                    "sent_at": m.sent_at,
                    "error_message": m.error_message,
                })
            })
            .collect();
        let payload_json = serde_json::to_string(&serde_json::json!({
            "delivery_id": delivery.id,
            "approval_token_id": delivery.approval_token_id,
            "action_kind": delivery.action_kind,
            "transport": delivery.transport,
            "payload_sha256": delivery.payload_sha256,
            "status": delivery.status,
            "total_messages": delivery.total_messages,
            "sent_count": delivery.sent_count,
            "failed_count": delivery.failed_count,
            "error_summary": delivery.error_summary,
            "messages": msg_summaries,
        }))?;
        let mut tx = self.db.begin_immediate().await?;
        let audit_id = append_audit_log_tx(
            &mut tx,
            &NewAuditLogEntry {
                created_at: now_unix_secs,
                actor: actor.to_owned(),
                event_type,
                item_id: Some(delivery.item_id.clone()),
                payload_json,
            },
        )
        .await?;
        tx.commit().await.map_err(DbError::from)?;
        Ok(audit_id)
    }
}

/// Builds a reduced `MailingListSeries` payload containing **only** messages
/// that have not yet reached `sent` in `previous_messages`.
///
/// Guarantees:
/// - Verifies positional `label` and `subject` correspondence against `previous_messages`.
/// - Preserves original `total_patches` so resumed patch 2 of 2 stays `[2/2]`.
/// - Carries forward the already-sent cover letter's `Message-ID` into
///   `in_reply_to` and `references` so resumed child patches stay threaded.
/// - Handles the cover-letter-only unsent case cleanly.
/// - Produces a strictly distinct `canonical_payload_sha256`, requiring a new
///   human-confirmed `approval_token` bound solely to the unsent subset.
pub fn resume_unsent_payload(
    original: &OutboundPayloadDto,
    previous_messages: &[OutboundMailDeliveryMessageRecord],
) -> Result<OutboundPayloadDto, OutboundMailError> {
    let OutboundPayloadDto::MailingListSeries {
        item_id,
        cover_letter,
        patches,
        to,
        cc,
        trailers,
        target_revision,
        total_patches,
        in_reply_to,
        references,
    } = original
    else {
        return Err(OutboundMailError::ResumeMismatch(
            "only mailing_list_series deliveries support partial resume".to_owned(),
        ));
    };

    let inferred_total = u32::try_from(patches.len())
        .map_err(|_| OutboundMailError::ResumeMismatch("too many patches in series".to_owned()))?;
    let orig_total = total_patches.unwrap_or(inferred_total);
    if orig_total == 0 {
        return Err(OutboundMailError::ResumeMismatch(
            "original series must have total_patches >= 1".to_owned(),
        ));
    }

    let expected_total = patches.len() + usize::from(cover_letter.is_some());
    if previous_messages.len() != expected_total {
        return Err(OutboundMailError::ResumeMismatch(format!(
            "previous delivery has {} messages, expected {expected_total}",
            previous_messages.len()
        )));
    }

    if let Some(ambig) = previous_messages
        .iter()
        .find(|m| m.status == OutboundMailMessageStatus::Indeterminate)
    {
        return Err(OutboundMailError::ResumeMismatch(format!(
            "cannot resume delivery containing indeterminate message {} (`{}`); reconcile manually before retrying",
            ambig.label, ambig.subject
        )));
    }

    let mut ordered: Vec<&OutboundMailDeliveryMessageRecord> = previous_messages.iter().collect();
    ordered.sort_by_key(|m| m.sequence_index);

    let mut cursor = 0usize;
    let mut sent_cover_message_id: Option<String> = None;
    let remaining_cover = if let Some(cover) = cover_letter {
        let prev = ordered[cursor];
        cursor += 1;
        let expected_label = format!("[0/{orig_total}]");
        let (expected_subject, _) =
            derive_cover_letter_subject_and_body(cover, target_revision.as_deref(), orig_total);
        if prev.label != expected_label || prev.subject != expected_subject {
            return Err(OutboundMailError::ResumeMismatch(format!(
                "cover letter mismatch: expected ({expected_label}, `{expected_subject}`), got ({}, `{}`)",
                prev.label, prev.subject
            )));
        }
        if prev.status == OutboundMailMessageStatus::Sent {
            sent_cover_message_id = prev.message_id.as_deref().map(normalize_message_id);
            None
        } else {
            Some(cover.clone())
        }
    } else {
        None
    };

    let mut remaining_patches = Vec::new();
    for patch in patches {
        let prev = ordered[cursor];
        cursor += 1;
        let expected_label = format!("[{}/{orig_total}]", patch.index);
        let expected_subject = patch.subject.trim();
        if prev.label != expected_label || prev.subject != expected_subject {
            return Err(OutboundMailError::ResumeMismatch(format!(
                "patch mismatch: expected ({expected_label}, `{expected_subject}`), got ({}, `{}`)",
                prev.label, prev.subject
            )));
        }
        if prev.status != OutboundMailMessageStatus::Sent {
            remaining_patches.push(patch.clone());
        }
    }

    if remaining_cover.is_none() && remaining_patches.is_empty() {
        return Err(OutboundMailError::ResumeNothingUnsent);
    }

    let next_in_reply_to = if remaining_cover.is_none() {
        sent_cover_message_id
            .clone()
            .or_else(|| in_reply_to.clone())
    } else {
        in_reply_to.clone()
    };

    let mut next_references = references.clone();
    if remaining_cover.is_none() {
        if next_references.is_empty() {
            if let Some(old_thread) = in_reply_to.as_deref().map(normalize_message_id) {
                next_references.push(old_thread);
            }
        }
        if let Some(cover_mid) = &sent_cover_message_id {
            if !next_references.contains(cover_mid) {
                next_references.push(cover_mid.clone());
            }
        }
    }

    if !previous_messages
        .iter()
        .any(|m| m.status == OutboundMailMessageStatus::Sent)
    {
        return Err(OutboundMailError::ResumeMismatch(
            "no messages were previously sent; retry with the original payload instead".to_owned(),
        ));
    }

    let next_total_patches = if remaining_cover.as_deref() == cover_letter.as_deref()
        && remaining_patches.len() == patches.len()
    {
        *total_patches
    } else {
        Some(orig_total)
    };

    Ok(OutboundPayloadDto::MailingListSeries {
        item_id: item_id.clone(),
        cover_letter: remaining_cover,
        patches: remaining_patches,
        to: to.clone(),
        cc: cc.clone(),
        trailers: trailers.clone(),
        target_revision: target_revision.clone(),
        total_patches: next_total_patches,
        in_reply_to: next_in_reply_to,
        references: next_references,
    })
}

fn approval_error_code(err: &ApprovalError) -> &'static str {
    match err {
        ApprovalError::MissingToken => "missing_token",
        ApprovalError::InvalidToken => "invalid_token",
        ApprovalError::ExpiredToken => "expired_token",
        ApprovalError::AlreadyConsumed => "token_already_consumed",
        ApprovalError::PayloadMismatch => "payload_sha256_mismatch",
        ApprovalError::ItemMismatch => "token_item_mismatch",
        ApprovalError::ActionMismatch => "token_action_mismatch",
        ApprovalError::InvalidTtl => "invalid_ttl",
        ApprovalError::ValidationFailed(_) => "pre_send_validation_failed",
        ApprovalError::Rng(_) => "rng_error",
        ApprovalError::Db(_) => "db_error",
        ApprovalError::Serialization(_) => "serialization_error",
        ApprovalError::SenderFailed(_) => "sender_failed",
    }
}

fn combine_sanitized_output(stdout: &[u8], stderr: &[u8]) -> String {
    let out = sanitize_transport_output(stdout);
    let err = sanitize_transport_output(stderr);
    match (out.is_empty(), err.is_empty()) {
        (true, true) => String::new(),
        (false, true) => out,
        (true, false) => err,
        (false, false) => format!("{out}\n{err}"),
    }
}

// A sendmail subprocess can accept all input and still fail on close. A
// nonzero exit alone does not prove rejection. Only retain the retryable
// state for a connection refusal or an explicit negative SMTP response.
fn git_outcome_uncertain(
    exit_code: Option<i32>,
    signal: Option<i32>,
    stdout: &[u8],
    stderr: &[u8],
) -> bool {
    // Mixed output may include an acceptance followed by a later diagnostic.
    if signal.is_some() || exit_code.is_none() || !stdout.is_empty() {
        return true;
    }
    let Ok(text) = std::str::from_utf8(stderr) else {
        return true;
    };
    let Some(last) = text.trim_end().lines().next_back() else {
        return true;
    };
    if last.eq_ignore_ascii_case("connection refused") {
        return false;
    }
    let response = last.strip_prefix("SMTP ").unwrap_or(last);
    !matches!(
        response.as_bytes(),
        [b'4' | b'5', b'0'..=b'9', b'0'..=b'9', b' ', _, ..]
    )
}

fn classify_cli_error(err: &CliError) -> (Option<String>, String, bool) {
    match err {
        CliError::Timeout {
            stdout,
            stderr,
            timeout,
            ..
        } => {
            let combined = combine_sanitized_output(stdout, stderr);
            let out_opt = (!combined.is_empty()).then_some(combined);
            (
                out_opt,
                format!("transport command timed out after {timeout:?} (delivery outcome indeterminate)"),
                true,
            )
        }
        CliError::Cancelled { stdout, stderr, .. } => {
            let combined = combine_sanitized_output(stdout, stderr);
            let out_opt = (!combined.is_empty()).then_some(combined);
            (
                out_opt,
                "transport command was cancelled (delivery outcome indeterminate)".to_owned(),
                true,
            )
        }
        CliError::NonZeroExit {
            exit_code,
            signal,
            stdout,
            stderr,
            ..
        } => {
            let combined = combine_sanitized_output(stdout, stderr);
            let out_opt = (!combined.is_empty()).then_some(combined);
            (
                out_opt,
                format!("transport exited with code {exit_code:?}, signal {signal:?}"),
                git_outcome_uncertain(*exit_code, *signal, stdout, stderr),
            )
        }
        other => (
            None,
            sanitize_transport_output(other.to_string().as_bytes()),
            matches!(other, CliError::Io { .. }),
        ),
    }
}

fn current_unix_secs(fallback: i64) -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(fallback)
}

fn next_id(prefix: &str, item_id: &str, payload_sha256: &str, now_unix_secs: i64) -> String {
    let seq = ID_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let mut hasher = Sha256::new();
    hasher.update(prefix.as_bytes());
    hasher.update([0]);
    hasher.update(item_id.as_bytes());
    hasher.update([0]);
    hasher.update(payload_sha256.as_bytes());
    hasher.update(now_unix_secs.to_be_bytes());
    hasher.update(seq.to_be_bytes());
    hasher.update(nanos.to_be_bytes());
    hasher.update(std::process::id().to_be_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("{prefix}-{}", &digest[..16])
}
