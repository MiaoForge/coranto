-- Daemon-only cursor. Never expose the provider ID or cache key over HTTP or WS.
ALTER TABLE agent_runs ADD COLUMN native_session TEXT;
