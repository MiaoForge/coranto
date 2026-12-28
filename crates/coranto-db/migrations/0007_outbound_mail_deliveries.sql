-- Coranto M3.3b forward migration: outbound mailing list delivery ledger.
-- Forward migrations only: never drop user state or history tables.
-- Note: version 0006 is reserved for M2.1b build recipes.

CREATE TABLE outbound_mail_deliveries (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items(id) ON DELETE RESTRICT,
  action_kind TEXT NOT NULL
    CHECK (action_kind IN ('mailing_list_reply', 'mailing_list_series')),
  transport TEXT NOT NULL
    CHECK (transport IN ('git_send_email', 'b4_send')),
  payload_sha256 TEXT NOT NULL,
  approval_token_id TEXT NOT NULL UNIQUE REFERENCES approval_tokens(id) ON DELETE RESTRICT,
  status TEXT NOT NULL
    CHECK (status IN ('in_progress', 'sent', 'partial_failure', 'indeterminate', 'failed')),
  total_messages INTEGER NOT NULL CHECK (total_messages >= 1),
  sent_count INTEGER NOT NULL DEFAULT 0,
  failed_count INTEGER NOT NULL DEFAULT 0,
  error_summary TEXT,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE outbound_mail_delivery_messages (
  id TEXT PRIMARY KEY,
  delivery_id TEXT NOT NULL REFERENCES outbound_mail_deliveries(id) ON DELETE CASCADE,
  sequence_index INTEGER NOT NULL,
  label TEXT NOT NULL,
  message_id TEXT,
  subject TEXT NOT NULL,
  recipients_json TEXT NOT NULL,
  status TEXT NOT NULL
    CHECK (status IN ('pending', 'sent', 'indeterminate', 'failed', 'skipped_after_failure')),
  transport_output TEXT,
  error_message TEXT,
  sent_at INTEGER,
  UNIQUE(delivery_id, sequence_index)
);

CREATE INDEX idx_outbound_mail_deliveries_item_created
  ON outbound_mail_deliveries (item_id, created_at DESC);

CREATE INDEX idx_outbound_mail_deliveries_payload_status
  ON outbound_mail_deliveries (payload_sha256, status);

CREATE UNIQUE INDEX idx_outbound_mail_deliveries_active_payload
  ON outbound_mail_deliveries (payload_sha256)
  WHERE status IN ('in_progress', 'sent', 'partial_failure', 'indeterminate');
