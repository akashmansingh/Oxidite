-- Multi-node liveness, fencing-epoch lease adoption, and cluster-wide session metadata.
-- Safe to run on PostgreSQL 14+ (idempotent IF NOT EXISTS guards).

CREATE TABLE IF NOT EXISTS cluster_nodes (
    node_id           TEXT PRIMARY KEY,
    peer_url          TEXT NOT NULL,
    last_heartbeat_at TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    started_at        TIMESTAMPTZ NOT NULL DEFAULT NOW(),
    version           TEXT NOT NULL DEFAULT ''
);

CREATE INDEX IF NOT EXISTS idx_cluster_nodes_heartbeat
    ON cluster_nodes (last_heartbeat_at);

CREATE TABLE IF NOT EXISTS sessions (
    id                 TEXT PRIMARY KEY,
    owner_node_id      TEXT NOT NULL,
    owner_user_id      TEXT,
    lease_epoch        BIGINT NOT NULL DEFAULT 1,
    lease_expires_at   TIMESTAMPTZ NOT NULL DEFAULT (NOW() + INTERVAL '30 seconds'),
    adoption_state     TEXT NOT NULL DEFAULT 'active',
    adoptable          BOOLEAN NOT NULL DEFAULT FALSE,
    ssh_host           TEXT,
    ssh_port           INTEGER,
    ssh_user           TEXT,
    tmux_session_name  TEXT,
    cwd                TEXT,
    active_agent       TEXT,
    agent_label        TEXT,
    last_activity_at   TIMESTAMPTZ NOT NULL DEFAULT NOW()
);

-- NOTE: Never store SSH passwords or raw private keys here. Only non-secret coordinates.
ALTER TABLE sessions
    ADD COLUMN IF NOT EXISTS owner_user_id      TEXT,
    ADD COLUMN IF NOT EXISTS lease_epoch        BIGINT NOT NULL DEFAULT 1,
    ADD COLUMN IF NOT EXISTS lease_expires_at   TIMESTAMPTZ NOT NULL DEFAULT (NOW() + INTERVAL '30 seconds'),
    ADD COLUMN IF NOT EXISTS adoption_state     TEXT NOT NULL DEFAULT 'active',
    ADD COLUMN IF NOT EXISTS adoptable          BOOLEAN NOT NULL DEFAULT FALSE,
    ADD COLUMN IF NOT EXISTS ssh_host           TEXT,
    ADD COLUMN IF NOT EXISTS ssh_port           INTEGER,
    ADD COLUMN IF NOT EXISTS ssh_user           TEXT,
    ADD COLUMN IF NOT EXISTS tmux_session_name  TEXT,
    ADD COLUMN IF NOT EXISTS cwd                TEXT,
    ADD COLUMN IF NOT EXISTS active_agent       TEXT,
    ADD COLUMN IF NOT EXISTS agent_label        TEXT,
    ADD COLUMN IF NOT EXISTS last_activity_at   TIMESTAMPTZ NOT NULL DEFAULT NOW();

CREATE INDEX IF NOT EXISTS idx_sessions_lease_expiry
    ON sessions (adoption_state, lease_expires_at)
    WHERE adoption_state IN ('active', 'adopting');

CREATE INDEX IF NOT EXISTS idx_sessions_owner_user
    ON sessions (owner_user_id, last_activity_at DESC);
