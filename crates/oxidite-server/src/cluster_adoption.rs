//! Multi-node orphan adoption (SSH + tmux) and cluster-wide `GET /api/sessions` aggregation.
//!
//! Design principles:
//! 1. **Zero split-brain via atomic PostgreSQL CAS + fencing epochs (`lease_epoch`):**
//!    Only the single gateway whose `UPDATE ... RETURNING` succeeds is permitted to adopt
//!    the orphaned `tmux` session. Every subsequent heartbeat/metadata write checks
//!    `(id, owner_node_id, lease_epoch)` so a recovering zombie owner is fenced out immediately.
//! 2. **Lazy-on-attach + bounded background adoption:**
//!    - If a user attaches to an expired-lease SSH+tmux session, the receiving gateway
//!      adopts it on demand immediately.
//!    - A low-rate background task reaps expired non-adoptable local PTYs from crashed
//!      gateways and processes adoptable orphans in bounded batches (`LIMIT 10`).
//! 3. **Sub-5ms cluster-wide `GET /api/sessions`:**
//!    Reads directly from PostgreSQL (`sessions LEFT JOIN cluster_nodes`) instead of
//!    fanning out blocking HTTP requests to peers, then overlays live local metadata
//!    (`active_agent`, `cwd`) from in-memory `SessionManager`.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sqlx::{PgPool, Row};

pub const DEFAULT_NODE_HEARTBEAT_SECS: u64 = 5;
pub const DEFAULT_NODE_STALE_SECS: i64 = 20;
pub const DEFAULT_SESSION_LEASE_SECS: i64 = 30;
pub const DEFAULT_ADOPTION_SSH_TIMEOUT: Duration = Duration::from_secs(12);
const SCHEMA_LOCK_KEY: i64 = 0x6f78_6964_6164;

/// Non-secret SSH + tmux coordinates stored in PostgreSQL for orphan adoption.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AdoptableSshTarget {
    pub session_id: String,
    pub lease_epoch: i64,
    pub ssh_host: String,
    pub ssh_port: u16,
    pub ssh_user: String,
    pub tmux_session_name: String,
    pub cwd: Option<String>,
    pub owner_user_id: Option<String>,
}

/// Live local session overlay supplied by this gateway's in-memory `SessionManager`.
#[derive(Debug, Clone, Default)]
pub struct LocalSessionOverlay {
    pub cwd: Option<String>,
    pub active_agent: Option<String>,
    pub agent_label: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum NodeHealth {
    Online,
    Stale,
    Orphaned,
}

/// Cluster-wide session view returned by `GET /api/sessions`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterSessionView {
    pub id: String,
    pub owner_node_id: String,
    pub is_local: bool,
    pub node_status: NodeHealth,
    pub adoptable: bool,
    pub adoption_state: String,
    pub lease_epoch: i64,
    pub owner_user_id: Option<String>,
    pub cwd: Option<String>,
    pub active_agent: Option<String>,
    pub agent_label: Option<String>,
}

#[derive(Debug)]
pub enum AdoptionError {
    /// Session does not exist, is not adoptable, or another healthy gateway owns it.
    NotAdoptable,
    /// Another gateway won the atomic CAS race for this session.
    LostRace,
    /// SSH/tmux probe or reattach failed (session may have exited on remote host).
    SshFailed(String),
    /// Database error.
    Db(sqlx::Error),
}

impl std::fmt::Display for AdoptionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotAdoptable => write!(f, "Session is not eligible for orphan adoption"),
            Self::LostRace => write!(f, "Another gateway already adopted this session"),
            Self::SshFailed(msg) => write!(f, "SSH+tmux reattach failed: {msg}"),
            Self::Db(e) => write!(f, "Database error: {e}"),
        }
    }
}

impl std::error::Error for AdoptionError {}

impl From<sqlx::Error> for AdoptionError {
    fn from(value: sqlx::Error) -> Self {
        Self::Db(value)
    }
}

/// Splits a SQL migration into executable statements.
///
/// Line comments are stripped before splitting so a semicolon inside a `--` comment cannot
/// create a fragment that starts mid-sentence (Postgres reports that as a syntax error).
fn sql_statements(sql: &str) -> Vec<String> {
    let mut code = String::with_capacity(sql.len());
    for line in sql.lines() {
        let without_comment = line.split_once("--").map_or(line, |(before, _)| before);
        code.push_str(without_comment);
        code.push('\n');
    }
    code.split(';')
        .map(str::trim)
        .filter(|stmt| !stmt.is_empty())
        .map(str::to_string)
        .collect()
}

/// Applies the multi-node adoption schema idempotently under an advisory lock.
pub async fn ensure_migrated(pool: &PgPool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock($1)")
        .bind(SCHEMA_LOCK_KEY)
        .execute(&mut *tx)
        .await?;
    let statements = sql_statements(include_str!(
        "../migrations/20261202_01_multi_node_adoption.sql"
    ));
    for stmt in statements {
        sqlx::query(&stmt).execute(&mut *tx).await?;
    }
    tx.commit().await?;
    Ok(())
}

/// Registers a newly created local or SSH+tmux session in Postgres without secrets.
#[allow(clippy::too_many_arguments)]
pub async fn register_session(
    pool: &PgPool,
    session_id: &str,
    owner_node_id: &str,
    owner_user_id: &str,
    adoptable: bool,
    ssh_host: Option<&str>,
    ssh_port: Option<u16>,
    ssh_user: Option<&str>,
    tmux_session_name: Option<&str>,
    cwd: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO sessions (
            id, owner_node_id, owner_user_id, lease_epoch, lease_expires_at,
            adoption_state, adoptable, ssh_host, ssh_port, ssh_user, tmux_session_name, cwd
        )
        VALUES ($1, $2, $3, 1, NOW() + ($4 * INTERVAL '1 second'), 'active', $5, $6, $7, $8, $9, $10)
        ON CONFLICT (id) DO UPDATE
        SET owner_node_id = EXCLUDED.owner_node_id,
            owner_user_id = EXCLUDED.owner_user_id,
            lease_epoch = sessions.lease_epoch + 1,
            lease_expires_at = EXCLUDED.lease_expires_at,
            adoption_state = 'active',
            adoptable = EXCLUDED.adoptable,
            ssh_host = EXCLUDED.ssh_host,
            ssh_port = EXCLUDED.ssh_port,
            ssh_user = EXCLUDED.ssh_user,
            tmux_session_name = EXCLUDED.tmux_session_name,
            cwd = COALESCE(EXCLUDED.cwd, sessions.cwd),
            last_activity_at = NOW()
        "#,
    )
    .bind(session_id)
    .bind(owner_node_id)
    .bind(owner_user_id)
    .bind(DEFAULT_SESSION_LEASE_SECS)
    .bind(adoptable)
    .bind(ssh_host)
    .bind(ssh_port.map(i32::from))
    .bind(ssh_user)
    .bind(tmux_session_name)
    .bind(cwd)
    .execute(pool)
    .await?;
    Ok(())
}

/// Upserts this gateway's liveness heartbeat into `cluster_nodes`.
pub async fn heartbeat_node(
    pool: &PgPool,
    node_id: &str,
    peer_url: &str,
    version: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        INSERT INTO cluster_nodes (node_id, peer_url, last_heartbeat_at, version)
        VALUES ($1, $2, NOW(), $3)
        ON CONFLICT (node_id) DO UPDATE
        SET peer_url = EXCLUDED.peer_url,
            last_heartbeat_at = NOW(),
            version = EXCLUDED.version
        "#,
    )
    .bind(node_id)
    .bind(peer_url)
    .bind(version)
    .execute(pool)
    .await?;
    Ok(())
}

/// Refreshes `lease_expires_at` for all locally alive sessions owned by `node_id` so live
/// sessions never falsely appear `Orphaned` in Postgres after `DEFAULT_SESSION_LEASE_SECS`.
pub async fn renew_node_sessions(
    pool: &PgPool,
    node_id: &str,
    live_session_ids: &[String],
) -> Result<u64, sqlx::Error> {
    if live_session_ids.is_empty() {
        return Ok(0);
    }
    let res = sqlx::query(
        r#"
        UPDATE sessions
        SET lease_expires_at = NOW() + ($3 * INTERVAL '1 second')
        WHERE owner_node_id = $1
          AND adoption_state = 'active'
          AND id = ANY($2)
        "#,
    )
    .bind(node_id)
    .bind(live_session_ids)
    .bind(DEFAULT_SESSION_LEASE_SECS)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Renews a session lease ONLY if `(id, owner_node_id, lease_epoch)` still matches.
/// Returns `Ok(false)` if this gateway was fenced out by a newer owner.
pub async fn renew_session_lease_fenced(
    pool: &PgPool,
    session_id: &str,
    node_id: &str,
    lease_epoch: i64,
    cwd: Option<&str>,
    active_agent: Option<&str>,
    agent_label: Option<&str>,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(
        r#"
        UPDATE sessions
        SET lease_expires_at = NOW() + ($4 * INTERVAL '1 second'),
            cwd = COALESCE($5, cwd),
            active_agent = $6,
            agent_label = $7,
            last_activity_at = NOW()
        WHERE id = $1
          AND owner_node_id = $2
          AND lease_epoch = $3
          AND adoption_state = 'active'
        "#,
    )
    .bind(session_id)
    .bind(node_id)
    .bind(lease_epoch)
    .bind(DEFAULT_SESSION_LEASE_SECS)
    .bind(cwd)
    .bind(active_agent)
    .bind(agent_label)
    .execute(pool)
    .await?;

    Ok(result.rows_affected() == 1)
}

/// Atomically claims an orphaned SSH+tmux session for `adopting_node_id` using CAS + epoch bump.
///
/// Enforces ownership authorization (`is_admin || s.owner_user_id == caller_user_id`) inside the
/// SQL `WHERE` predicate so an unauthorized user can NEVER mutate or kill another user's orphan.
pub async fn try_claim_orphaned_session(
    pool: &PgPool,
    session_id: &str,
    adopting_node_id: &str,
    caller_user_id: &str,
    is_admin: bool,
) -> Result<AdoptableSshTarget, AdoptionError> {
    let row = sqlx::query(
        r#"
        UPDATE sessions AS s
        SET owner_node_id = $2,
            lease_epoch = s.lease_epoch + 1,
            lease_expires_at = NOW() + ($3 * INTERVAL '1 second'),
            adoption_state = 'adopting'
        WHERE s.id = $1
          AND s.adoptable = TRUE
          AND s.adoption_state IN ('active', 'adopting')
          AND s.ssh_host IS NOT NULL
          AND s.tmux_session_name IS NOT NULL
          AND ($5::BOOLEAN OR s.owner_user_id = $6)
          AND (
              s.lease_expires_at < NOW()
              OR NOT EXISTS (
                  SELECT 1 FROM cluster_nodes cn
                  WHERE cn.node_id = s.owner_node_id
                    AND cn.last_heartbeat_at >= NOW() - ($4 * INTERVAL '1 second')
              )
          )
        RETURNING
            s.id,
            s.lease_epoch,
            s.ssh_host,
            s.ssh_port,
            s.ssh_user,
            s.tmux_session_name,
            s.cwd,
            s.owner_user_id
        "#,
    )
    .bind(session_id)
    .bind(adopting_node_id)
    .bind(DEFAULT_SESSION_LEASE_SECS)
    .bind(DEFAULT_NODE_STALE_SECS)
    .bind(is_admin)
    .bind(caller_user_id)
    .fetch_optional(pool)
    .await?;

    let Some(claimed) = row else {
        return Err(AdoptionError::LostRace);
    };

    let ssh_host: Option<String> = claimed.try_get("ssh_host")?;
    let tmux_session_name: Option<String> = claimed.try_get("tmux_session_name")?;
    let (Some(ssh_host), Some(tmux_session_name)) = (ssh_host, tmux_session_name) else {
        return Err(AdoptionError::NotAdoptable);
    };
    let ssh_port: Option<i32> = claimed.try_get("ssh_port")?;
    let ssh_user: Option<String> = claimed.try_get("ssh_user")?;

    Ok(AdoptableSshTarget {
        session_id: claimed.try_get("id")?,
        lease_epoch: claimed.try_get("lease_epoch")?,
        ssh_host,
        ssh_port: u16::try_from(ssh_port.unwrap_or(22).clamp(1, 65535)).unwrap_or(22),
        ssh_user: ssh_user.unwrap_or_default(),
        tmux_session_name,
        cwd: claimed.try_get("cwd")?,
        owner_user_id: claimed.try_get("owner_user_id")?,
    })
}

/// Promotes a claimed session from `'adopting'` -> `'active'` once SSH+tmux reattach succeeds.
pub async fn finalize_adoption(
    pool: &PgPool,
    session_id: &str,
    node_id: &str,
    lease_epoch: i64,
) -> Result<bool, sqlx::Error> {
    let res = sqlx::query(
        r#"
        UPDATE sessions
        SET adoption_state = 'active',
            lease_expires_at = NOW() + ($4 * INTERVAL '1 second'),
            last_activity_at = NOW()
        WHERE id = $1
          AND owner_node_id = $2
          AND lease_epoch = $3
          AND adoption_state = 'adopting'
        "#,
    )
    .bind(session_id)
    .bind(node_id)
    .bind(lease_epoch)
    .bind(DEFAULT_SESSION_LEASE_SECS)
    .execute(pool)
    .await?;
    Ok(res.rows_affected() == 1)
}

/// Marks a claimed session as `'exited'` when the remote tmux session no longer exists.
pub async fn mark_session_exited_fenced(
    pool: &PgPool,
    session_id: &str,
    node_id: &str,
    lease_epoch: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET adoption_state = 'exited',
            lease_expires_at = NOW()
        WHERE id = $1
          AND owner_node_id = $2
          AND lease_epoch = $3
        "#,
    )
    .bind(session_id)
    .bind(node_id)
    .bind(lease_epoch)
    .execute(pool)
    .await?;
    Ok(())
}

/// Marks a local session as `'exited'` when killed/exited normally.
pub async fn mark_session_exited(
    pool: &PgPool,
    session_id: &str,
    node_id: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"
        UPDATE sessions
        SET adoption_state = 'exited',
            lease_expires_at = NOW()
        WHERE id = $1 AND owner_node_id = $2
        "#,
    )
    .bind(session_id)
    .bind(node_id)
    .execute(pool)
    .await?;
    Ok(())
}

/// Reaps non-adoptable local-PTY sessions whose owner gateway died (prevents stale ghost rows).
pub async fn reap_dead_non_adoptable_sessions(pool: &PgPool) -> Result<u64, sqlx::Error> {
    let res = sqlx::query(
        r#"
        UPDATE sessions AS s
        SET adoption_state = 'exited'
        WHERE s.adoptable = FALSE
          AND s.adoption_state = 'active'
          AND s.lease_expires_at < NOW()
          AND NOT EXISTS (
              SELECT 1 FROM cluster_nodes cn
              WHERE cn.node_id = s.owner_node_id
                AND cn.last_heartbeat_at >= NOW() - ($1 * INTERVAL '1 second')
          )
        "#,
    )
    .bind(DEFAULT_NODE_STALE_SECS)
    .execute(pool)
    .await?;
    Ok(res.rows_affected())
}

/// Lists a bounded batch of orphaned SSH+tmux session IDs eligible for background adoption.
pub async fn find_orphaned_adoptable_batch(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<String>, sqlx::Error> {
    let rows: Vec<(String,)> = sqlx::query_as(
        r#"
        SELECT s.id
        FROM sessions AS s
        WHERE s.adoptable = TRUE
          AND s.adoption_state = 'active'
          AND (
              s.lease_expires_at < NOW()
              OR NOT EXISTS (
                  SELECT 1 FROM cluster_nodes cn
                  WHERE cn.node_id = s.owner_node_id
                    AND cn.last_heartbeat_at >= NOW() - ($1 * INTERVAL '1 second')
              )
          )
        ORDER BY s.last_activity_at DESC
        LIMIT $2
        "#,
    )
    .bind(DEFAULT_NODE_STALE_SECS)
    .bind(limit)
    .fetch_all(pool)
    .await?;

    Ok(rows.into_iter().map(|(id,)| id).collect())
}

/// Validates and builds the remote `tmux` probe + ANSI scrollback capture command for `russh`.
pub fn tmux_probe_capture_command(tmux_session_name: &str) -> Result<String, AdoptionError> {
    validate_tmux_session_name(tmux_session_name)?;
    Ok(format!(
        "tmux has-session -t '{tmux_session_name}' && tmux capture-pane -p -e -S -2000 -t '{tmux_session_name}'"
    ))
}

/// Strictly validates tmux session names to prevent remote shell injection.
pub fn validate_tmux_session_name(name: &str) -> Result<(), AdoptionError> {
    let valid = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'));
    if valid {
        Ok(())
    } else {
        Err(AdoptionError::SshFailed(
            "Invalid tmux session name characters".into(),
        ))
    }
}

/// Cluster-wide `GET /api/sessions` query backed by PostgreSQL + in-memory local overlay.
pub async fn list_cluster_sessions(
    pool: &PgPool,
    self_node_id: &str,
    caller_user_id: Option<&str>,
    is_admin: bool,
    local_overlays: &HashMap<String, LocalSessionOverlay>,
) -> Result<Vec<ClusterSessionView>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT
            s.id,
            s.owner_node_id,
            s.adoption_state,
            s.adoptable,
            s.lease_epoch,
            s.owner_user_id,
            s.cwd,
            s.active_agent,
            s.agent_label,
            COALESCE(cn.last_heartbeat_at >= NOW() - ($1 * INTERVAL '1 second'), FALSE) AS node_online,
            (s.lease_expires_at >= NOW()) AS lease_valid
        FROM sessions AS s
        LEFT JOIN cluster_nodes AS cn ON cn.node_id = s.owner_node_id
        WHERE s.adoption_state IN ('active', 'adopting')
          AND ($2::BOOLEAN OR s.owner_user_id = $3)
        ORDER BY s.last_activity_at DESC
        LIMIT 200
        "#,
    )
    .bind(DEFAULT_NODE_STALE_SECS)
    .bind(is_admin)
    .bind(caller_user_id)
    .fetch_all(pool)
    .await?;

    let mut out = Vec::with_capacity(rows.len());
    for r in rows {
        let id: String = r.try_get("id")?;
        let owner_node_id: String = r.try_get("owner_node_id")?;
        let adoptable: bool = r.try_get("adoptable")?;
        let node_online: bool = r.try_get("node_online")?;
        let lease_valid: bool = r.try_get("lease_valid")?;
        let is_local = owner_node_id == self_node_id;
        let node_status = if node_online && lease_valid {
            NodeHealth::Online
        } else if adoptable {
            NodeHealth::Orphaned
        } else {
            NodeHealth::Stale
        };

        if matches!(node_status, NodeHealth::Stale) && !is_local {
            continue;
        }

        let overlay = if is_local {
            local_overlays.get(&id)
        } else {
            None
        };

        let db_cwd: Option<String> = r.try_get("cwd")?;
        let db_agent: Option<String> = r.try_get("active_agent")?;
        let db_agent_label: Option<String> = r.try_get("agent_label")?;

        out.push(ClusterSessionView {
            id,
            owner_node_id,
            is_local,
            node_status,
            adoptable,
            adoption_state: r.try_get("adoption_state")?,
            lease_epoch: r.try_get("lease_epoch")?,
            owner_user_id: r.try_get("owner_user_id")?,
            cwd: overlay.and_then(|o| o.cwd.clone()).or(db_cwd),
            active_agent: overlay.and_then(|o| o.active_agent.clone()).or(db_agent),
            agent_label: overlay
                .and_then(|o| o.agent_label.clone())
                .or(db_agent_label),
        });
    }

    Ok(out)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClusterNodeInfo {
    pub node_id: String,
    pub peer_url: String,
    pub healthy: bool,
    pub is_self: bool,
}

/// Lists known gateway nodes from `cluster_nodes` with liveness status.
pub async fn list_cluster_nodes(
    pool: &PgPool,
    self_node_id: &str,
) -> Result<Vec<ClusterNodeInfo>, sqlx::Error> {
    let rows = sqlx::query(
        r#"
        SELECT
            node_id,
            peer_url,
            (last_heartbeat_at >= NOW() - ($1 * INTERVAL '1 second')) AS healthy
        FROM cluster_nodes
        ORDER BY node_id ASC
        "#,
    )
    .bind(DEFAULT_NODE_STALE_SECS)
    .fetch_all(pool)
    .await?;

    let mut nodes = Vec::with_capacity(rows.len());
    for r in rows {
        let nid: String = r.try_get("node_id")?;
        nodes.push(ClusterNodeInfo {
            is_self: nid == self_node_id,
            node_id: nid,
            peer_url: r.try_get("peer_url")?,
            healthy: r.try_get("healthy")?,
        });
    }
    Ok(nodes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_shell_metacharacters_in_tmux_session_name() {
        assert!(validate_tmux_session_name("oxidite-dev_01.main").is_ok());
        assert!(tmux_probe_capture_command("oxidite-dev_01.main").is_ok());
        assert!(validate_tmux_session_name("bad; rm -rf /").is_err());
        assert!(validate_tmux_session_name("bad$(whoami)").is_err());
        assert!(validate_tmux_session_name("bad'quote").is_err());
        assert!(validate_tmux_session_name("").is_err());
    }

    #[test]
    fn migration_splitter_ignores_semicolons_in_line_comments() {
        let sql = "-- keep this; together\nCREATE TABLE a (id INT);\n-- and; this\nALTER TABLE a ADD COLUMN b INT;";
        let statements = sql_statements(sql);
        assert_eq!(statements.len(), 2);
        assert!(statements[0].starts_with("CREATE TABLE a"));
        assert!(statements[1].starts_with("ALTER TABLE a"));
        assert!(statements.iter().all(|s| !s.starts_with("together")));
    }
}
