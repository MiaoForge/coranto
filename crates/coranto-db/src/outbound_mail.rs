use std::str::FromStr;

use coranto_core::{
    OutboundActionKind, OutboundMailDeliveryStatus, OutboundMailMessageStatus,
    OutboundMailTransport,
};
use sqlx::{sqlite::SqliteRow, Row, Sqlite, SqlitePool, Transaction};

use crate::error::DbError;

/// Row model for `outbound_mail_deliveries`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMailDeliveryRecord {
    pub id: String,
    pub item_id: String,
    pub action_kind: OutboundActionKind,
    pub transport: OutboundMailTransport,
    pub payload_sha256: String,
    pub approval_token_id: String,
    pub status: OutboundMailDeliveryStatus,
    pub total_messages: u32,
    pub sent_count: u32,
    pub failed_count: u32,
    pub error_summary: Option<String>,
    pub created_at: i64,
    pub updated_at: i64,
}

/// Row model for `outbound_mail_delivery_messages`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OutboundMailDeliveryMessageRecord {
    pub id: String,
    pub delivery_id: String,
    pub sequence_index: u32,
    pub label: String,
    pub message_id: Option<String>,
    pub subject: String,
    pub recipients_json: String,
    pub status: OutboundMailMessageStatus,
    pub transport_output: Option<String>,
    pub error_message: Option<String>,
    pub sent_at: Option<i64>,
}

/// Finds the most recent delivery for `payload_sha256` whose status blocks a
/// blind whole-batch retry (`in_progress`, `sent`, `partial_failure`, or
/// `indeterminate`).
pub async fn find_blocking_delivery_by_payload_tx(
    tx: &mut Transaction<'_, Sqlite>,
    payload_sha256: &str,
) -> Result<Option<OutboundMailDeliveryRecord>, DbError> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, action_kind, transport, payload_sha256, approval_token_id,
               status, total_messages, sent_count, failed_count, error_summary,
               created_at, updated_at
        FROM outbound_mail_deliveries
        WHERE payload_sha256 = ?1
          AND status IN ('in_progress', 'sent', 'partial_failure', 'indeterminate')
        ORDER BY created_at DESC, rowid DESC
        LIMIT 1
        "#,
    )
    .bind(payload_sha256)
    .fetch_optional(&mut **tx)
    .await?;

    row.map(delivery_from_row).transpose()
}

pub async fn insert_delivery_tx(
    tx: &mut Transaction<'_, Sqlite>,
    record: &OutboundMailDeliveryRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO outbound_mail_deliveries (
          id, item_id, action_kind, transport, payload_sha256, approval_token_id,
          status, total_messages, sent_count, failed_count, error_summary,
          created_at, updated_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
        "#,
    )
    .bind(&record.id)
    .bind(&record.item_id)
    .bind(record.action_kind.as_str())
    .bind(record.transport.as_str())
    .bind(&record.payload_sha256)
    .bind(&record.approval_token_id)
    .bind(record.status.as_str())
    .bind(i64::from(record.total_messages))
    .bind(i64::from(record.sent_count))
    .bind(i64::from(record.failed_count))
    .bind(&record.error_summary)
    .bind(record.created_at)
    .bind(record.updated_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn insert_delivery_message_tx(
    tx: &mut Transaction<'_, Sqlite>,
    msg: &OutboundMailDeliveryMessageRecord,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        INSERT INTO outbound_mail_delivery_messages (
          id, delivery_id, sequence_index, label, message_id, subject,
          recipients_json, status, transport_output, error_message, sent_at
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
        "#,
    )
    .bind(&msg.id)
    .bind(&msg.delivery_id)
    .bind(i64::from(msg.sequence_index))
    .bind(&msg.label)
    .bind(&msg.message_id)
    .bind(&msg.subject)
    .bind(&msg.recipients_json)
    .bind(msg.status.as_str())
    .bind(&msg.transport_output)
    .bind(&msg.error_message)
    .bind(msg.sent_at)
    .execute(&mut **tx)
    .await?;
    Ok(())
}

pub async fn update_delivery_message_outcome(
    pool: &SqlitePool,
    message_row_id: &str,
    status: OutboundMailMessageStatus,
    transport_output: Option<&str>,
    error_message: Option<&str>,
    sent_at: Option<i64>,
) -> Result<(), DbError> {
    sqlx::query(
        r#"
        UPDATE outbound_mail_delivery_messages
        SET status = ?1,
            transport_output = ?2,
            error_message = ?3,
            sent_at = ?4
        WHERE id = ?5
        "#,
    )
    .bind(status.as_str())
    .bind(transport_output)
    .bind(error_message)
    .bind(sent_at)
    .bind(message_row_id)
    .execute(pool)
    .await?;
    Ok(())
}

pub async fn mark_remaining_messages_skipped(
    pool: &SqlitePool,
    delivery_id: &str,
    after_sequence_index: u32,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE outbound_mail_delivery_messages
        SET status = 'skipped_after_failure'
        WHERE delivery_id = ?1
          AND sequence_index > ?2
          AND status = 'pending'
        "#,
    )
    .bind(delivery_id)
    .bind(i64::from(after_sequence_index))
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn mark_all_pending_messages_skipped(
    pool: &SqlitePool,
    delivery_id: &str,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE outbound_mail_delivery_messages
        SET status = 'skipped_after_failure'
        WHERE delivery_id = ?1
          AND status = 'pending'
        "#,
    )
    .bind(delivery_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn finalize_delivery(
    pool: &SqlitePool,
    delivery_id: &str,
    status: OutboundMailDeliveryStatus,
    sent_count: u32,
    failed_count: u32,
    error_summary: Option<&str>,
    updated_at: i64,
) -> Result<u64, DbError> {
    let res = sqlx::query(
        r#"
        UPDATE outbound_mail_deliveries
        SET status = ?1,
            sent_count = ?2,
            failed_count = ?3,
            error_summary = ?4,
            updated_at = ?5
        WHERE id = ?6 AND status = 'in_progress'
        "#,
    )
    .bind(status.as_str())
    .bind(i64::from(sent_count))
    .bind(i64::from(failed_count))
    .bind(error_summary)
    .bind(updated_at)
    .bind(delivery_id)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

pub async fn list_delivery_messages_tx(
    tx: &mut Transaction<'_, Sqlite>,
    delivery_id: &str,
) -> Result<Vec<OutboundMailDeliveryMessageRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, delivery_id, sequence_index, label, message_id, subject,
               recipients_json, status, transport_output, error_message, sent_at
        FROM outbound_mail_delivery_messages
        WHERE delivery_id = ?1
        ORDER BY sequence_index ASC
        "#,
    )
    .bind(delivery_id)
    .fetch_all(&mut **tx)
    .await?;

    rows.into_iter().map(message_from_row).collect()
}

pub async fn list_delivery_messages(
    pool: &SqlitePool,
    delivery_id: &str,
) -> Result<Vec<OutboundMailDeliveryMessageRecord>, DbError> {
    let rows = sqlx::query(
        r#"
        SELECT id, delivery_id, sequence_index, label, message_id, subject,
               recipients_json, status, transport_output, error_message, sent_at
        FROM outbound_mail_delivery_messages
        WHERE delivery_id = ?1
        ORDER BY sequence_index ASC
        "#,
    )
    .bind(delivery_id)
    .fetch_all(pool)
    .await?;

    rows.into_iter().map(message_from_row).collect()
}

pub async fn get_delivery_with_messages(
    pool: &SqlitePool,
    delivery_id: &str,
) -> Result<
    Option<(
        OutboundMailDeliveryRecord,
        Vec<OutboundMailDeliveryMessageRecord>,
    )>,
    DbError,
> {
    let row = sqlx::query(
        r#"
        SELECT id, item_id, action_kind, transport, payload_sha256, approval_token_id,
               status, total_messages, sent_count, failed_count, error_summary,
               created_at, updated_at
        FROM outbound_mail_deliveries
        WHERE id = ?1
        "#,
    )
    .bind(delivery_id)
    .fetch_optional(pool)
    .await?;

    let Some(row) = row else {
        return Ok(None);
    };
    let delivery = delivery_from_row(row)?;
    let messages = list_delivery_messages(pool, &delivery.id).await?;
    Ok(Some((delivery, messages)))
}

pub async fn list_deliveries_for_item(
    pool: &SqlitePool,
    item_id: &str,
) -> Result<
    Vec<(
        OutboundMailDeliveryRecord,
        Vec<OutboundMailDeliveryMessageRecord>,
    )>,
    DbError,
> {
    let rows = sqlx::query(
        r#"
        SELECT id, item_id, action_kind, transport, payload_sha256, approval_token_id,
               status, total_messages, sent_count, failed_count, error_summary,
               created_at, updated_at
        FROM outbound_mail_deliveries
        WHERE item_id = ?1
        ORDER BY created_at DESC, rowid DESC
        "#,
    )
    .bind(item_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let delivery = delivery_from_row(row)?;
        let messages = list_delivery_messages(pool, &delivery.id).await?;
        out.push((delivery, messages));
    }
    Ok(out)
}

fn parse_u32_col(value: i64, col: &str) -> Result<u32, DbError> {
    u32::try_from(value).map_err(|_| DbError::InvalidData(format!("invalid {col}: {value}")))
}

fn delivery_from_row(row: SqliteRow) -> Result<OutboundMailDeliveryRecord, DbError> {
    let action_kind_str: String = row.try_get("action_kind")?;
    let transport_str: String = row.try_get("transport")?;
    let status_str: String = row.try_get("status")?;
    Ok(OutboundMailDeliveryRecord {
        id: row.try_get("id")?,
        item_id: row.try_get("item_id")?,
        action_kind: OutboundActionKind::from_str(&action_kind_str)
            .map_err(DbError::InvalidData)?,
        transport: OutboundMailTransport::from_str(&transport_str).map_err(DbError::InvalidData)?,
        payload_sha256: row.try_get("payload_sha256")?,
        approval_token_id: row.try_get("approval_token_id")?,
        status: OutboundMailDeliveryStatus::from_str(&status_str).map_err(DbError::InvalidData)?,
        total_messages: parse_u32_col(row.try_get("total_messages")?, "total_messages")?,
        sent_count: parse_u32_col(row.try_get("sent_count")?, "sent_count")?,
        failed_count: parse_u32_col(row.try_get("failed_count")?, "failed_count")?,
        error_summary: row.try_get("error_summary")?,
        created_at: row.try_get("created_at")?,
        updated_at: row.try_get("updated_at")?,
    })
}

fn message_from_row(row: SqliteRow) -> Result<OutboundMailDeliveryMessageRecord, DbError> {
    let status_str: String = row.try_get("status")?;
    Ok(OutboundMailDeliveryMessageRecord {
        id: row.try_get("id")?,
        delivery_id: row.try_get("delivery_id")?,
        sequence_index: parse_u32_col(row.try_get("sequence_index")?, "sequence_index")?,
        label: row.try_get("label")?,
        message_id: row.try_get("message_id")?,
        subject: row.try_get("subject")?,
        recipients_json: row.try_get("recipients_json")?,
        status: OutboundMailMessageStatus::from_str(&status_str).map_err(DbError::InvalidData)?,
        transport_output: row.try_get("transport_output")?,
        error_message: row.try_get("error_message")?,
        sent_at: row.try_get("sent_at")?,
    })
}
