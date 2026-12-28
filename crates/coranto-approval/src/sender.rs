use std::future::Future;
use std::sync::{Arc, Mutex};

use coranto_core::{FakeSendResponse, OutboundPayloadDto, PreSendValidationOptionsDto};

use crate::error::ApprovalError;
use crate::store::{ApprovalTokenStore, ConsumedApproval};
use crate::validate::{validate_outbound_payload, VerifiedBuildEvidence};

/// Receipt returned after an outbound sender accepts an approved payload.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundSendReceipt {
    pub receipt_id: String,
}

/// Outbound delivery boundary strictly gated by an atomically consumed
/// [`ConsumedApproval`].
pub trait OutboundSender: Send + Sync {
    fn send(
        &self,
        payload: &OutboundPayloadDto,
        approval: &ConsumedApproval,
    ) -> impl Future<Output = Result<OutboundSendReceipt, ApprovalError>> + Send;
}

/// Record captured by [`FakeOutboundSender`] for offline verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSentRecord {
    pub receipt_id: String,
    pub payload: OutboundPayloadDto,
    pub approval: ConsumedApproval,
}

/// Offline in-memory outbound sender harness (no real `git send-email`, `b4`,
/// or `gh` mutations).
#[derive(Debug, Clone, Default)]
pub struct FakeOutboundSender {
    records: Arc<Mutex<Vec<FakeSentRecord>>>,
}

impl FakeOutboundSender {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn records(&self) -> Vec<FakeSentRecord> {
        self.records
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}

impl OutboundSender for FakeOutboundSender {
    async fn send(
        &self,
        payload: &OutboundPayloadDto,
        approval: &ConsumedApproval,
    ) -> Result<OutboundSendReceipt, ApprovalError> {
        let mut guard = self.records.lock().unwrap_or_else(|p| p.into_inner());
        let seq = guard.len() + 1;
        let receipt_id = format!("fake-msg-{seq}");
        guard.push(FakeSentRecord {
            receipt_id: receipt_id.clone(),
            payload: payload.clone(),
            approval: approval.clone(),
        });
        Ok(OutboundSendReceipt { receipt_id })
    }
}

/// Executes the full gated outbound send pipeline:
/// 1. Validates the payload before touching the token store or sender.
/// 2. Atomically consumes the single-use SHA-256-bound token and logs the
///    approval event to SQLite `audit_log`.
/// 3. Invokes `sender.send(...)` only after the token has been committed as consumed.
#[allow(clippy::too_many_arguments)]
pub async fn execute_with_approval<S: OutboundSender>(
    store: &ApprovalTokenStore,
    raw_token: &str,
    payload: &OutboundPayloadDto,
    options: PreSendValidationOptionsDto,
    verified_build_evidence: Option<&VerifiedBuildEvidence>,
    now_unix_secs: i64,
    actor: &str,
    sender: &S,
) -> Result<FakeSendResponse, ApprovalError> {
    let report = validate_outbound_payload(payload, options, verified_build_evidence);
    if !report.ok {
        return Err(ApprovalError::ValidationFailed(report));
    }

    let consumed = store
        .consume_token_and_audit(
            raw_token,
            payload,
            now_unix_secs,
            actor,
            serde_json::json!({ "sender": "outbound_gate" }),
        )
        .await?;

    let receipt = sender.send(payload, &consumed).await?;

    Ok(FakeSendResponse {
        receipt_id: receipt.receipt_id,
        token_id: consumed.token_id,
        audit_id: consumed.audit_id,
        protocol: consumed.protocol,
        action_kind: consumed.action_kind,
        payload_sha256: consumed.payload_sha256,
        consumed_at: consumed.consumed_at,
    })
}
