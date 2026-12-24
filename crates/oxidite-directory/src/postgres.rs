//! Postgres-backed [`SessionDirectory`] shared by every gateway node.
//!
//! All lease timing uses the database server's clock (`NOW()`), never the node's, so clock skew
//! between gateways cannot make two nodes believe they both hold an unexpired lease. Fencing
//! tokens come from a single Postgres sequence, so they are strictly increasing across all
//! sessions and nodes; a stale owner's token can therefore never match a newer lease.

use crate::{DirectoryError, Lease, NodeId, Owner, Result, SessionDirectory};
use async_trait::async_trait;
use oxidite_proto::SessionId;
use sqlx::{PgPool, Row, postgres::PgPoolOptions};
use std::time::{Duration, Instant};

/// Serializes concurrent schema creation from gateways that boot at the same time.
const SCHEMA_LOCK_KEY: i64 = 0x6f78_6964_6972;
/// Upper bound on rows returned by [`SessionDirectory::list_orphans`].
const MAX_ORPHANS: i64 = 1000;
const MAX_POOL_CONNECTIONS: u32 = 8;
const ACQUIRE_TIMEOUT: Duration = Duration::from_secs(5);

fn storage(err: sqlx::Error) -> DirectoryError {
    DirectoryError::Storage(err.to_string())
}

fn token_from_db(raw: i64) -> Result<u64> {
    u64::try_from(raw)
        .map_err(|_| DirectoryError::Storage(format!("negative fencing token in database: {raw}")))
}

fn token_to_db(raw: u64) -> Result<i64> {
    i64::try_from(raw)
        .map_err(|_| DirectoryError::Storage(format!("fencing token out of range: {raw}")))
}

#[derive(Clone)]
pub struct PostgresDirectory {
    pool: PgPool,
}

impl PostgresDirectory {
    /// Connects with a bounded pool and creates the schema if needed.
    pub async fn connect(database_url: &str) -> Result<Self> {
        let pool = PgPoolOptions::new()
            .max_connections(MAX_POOL_CONNECTIONS)
            .acquire_timeout(ACQUIRE_TIMEOUT)
            .connect(database_url)
            .await
            .map_err(storage)?;
        Self::from_pool(pool).await
    }

    /// Uses an existing pool (shared with other stores) and creates the schema if needed.
    pub async fn from_pool(pool: PgPool) -> Result<Self> {
        Self::migrate(&pool).await?;
        Ok(Self { pool })
    }

    pub fn pool(&self) -> &PgPool {
        &self.pool
    }

    async fn migrate(pool: &PgPool) -> Result<()> {
        let mut tx = pool.begin().await.map_err(storage)?;
        sqlx::query("SELECT pg_advisory_xact_lock($1)")
            .bind(SCHEMA_LOCK_KEY)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query("CREATE SEQUENCE IF NOT EXISTS oxidite_fencing_seq")
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        sqlx::query(
            "CREATE TABLE IF NOT EXISTS session_leases (
                session_id    UUID PRIMARY KEY,
                node_id       TEXT NOT NULL,
                fencing_token BIGINT NOT NULL,
                expires_at    TIMESTAMPTZ NOT NULL
            )",
        )
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        sqlx::query(
            "CREATE INDEX IF NOT EXISTS idx_session_leases_expires ON session_leases (expires_at)",
        )
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
        tx.commit().await.map_err(storage)
    }
}

#[async_trait]
impl SessionDirectory for PostgresDirectory {
    async fn claim(&self, session: SessionId, node: NodeId, ttl: Duration) -> Result<Lease> {
        // Inserts a new lease, or takes over a row whose lease has expired. The WHERE clause makes the
        // takeover atomic: if another node's lease is still live, no row is updated or returned.
        let row = sqlx::query(
            "INSERT INTO session_leases (session_id, node_id, fencing_token, expires_at)
             VALUES ($1, $2, nextval('oxidite_fencing_seq'), NOW() + make_interval(secs => $3))
             ON CONFLICT (session_id) DO UPDATE
                SET node_id = EXCLUDED.node_id,
                    fencing_token = EXCLUDED.fencing_token,
                    expires_at = EXCLUDED.expires_at
                WHERE session_leases.expires_at <= NOW()
             RETURNING fencing_token",
        )
        .bind(session)
        .bind(&node)
        .bind(ttl.as_secs_f64())
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;

        let Some(row) = row else {
            return Err(DirectoryError::AlreadyClaimed(session));
        };
        let fencing_token = token_from_db(row.try_get("fencing_token").map_err(storage)?)?;
        let expires_at = Instant::now()
            .checked_add(ttl)
            .ok_or_else(|| DirectoryError::Storage("Lease TTL overflow".into()))?;
        Ok(Lease {
            session,
            node,
            fencing_token,
            expires_at,
        })
    }

    async fn renew(&self, lease: &Lease, ttl: Duration) -> Result<Lease> {
        let sent_at = Instant::now();
        let expires_at = sent_at
            .checked_add(ttl)
            .ok_or_else(|| DirectoryError::Storage("Lease TTL overflow".into()))?;
        let token = token_to_db(lease.fencing_token)?;
        let updated = sqlx::query(
            "UPDATE session_leases
                SET expires_at = NOW() + make_interval(secs => $3)
              WHERE session_id = $1
                AND fencing_token = $2
                AND node_id = $4
                AND expires_at > NOW()
          RETURNING node_id",
        )
        .bind(lease.session)
        .bind(token)
        .bind(ttl.as_secs_f64())
        .bind(&lease.node)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;

        if let Some(row) = updated {
            return Ok(Lease {
                session: lease.session,
                node: row.try_get("node_id").map_err(storage)?,
                fencing_token: lease.fencing_token,
                expires_at,
            });
        }

        // Nothing matched: distinguish "no such/expired lease" from "someone else holds it now".
        let current = sqlx::query(
            "SELECT fencing_token FROM session_leases WHERE session_id = $1 AND expires_at > NOW()",
        )
        .bind(lease.session)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;
        match current {
            None => Err(DirectoryError::LeaseNotFound(lease.session)),
            Some(row) => Err(DirectoryError::FencingMismatch {
                expected: token_from_db(row.try_get("fencing_token").map_err(storage)?)?,
                got: lease.fencing_token,
            }),
        }
    }

    async fn release(&self, lease: Lease) -> Result<()> {
        let token = token_to_db(lease.fencing_token)?;
        sqlx::query("DELETE FROM session_leases WHERE session_id = $1 AND fencing_token = $2")
            .bind(lease.session)
            .bind(token)
            .execute(&self.pool)
            .await
            .map_err(storage)?;
        Ok(())
    }

    async fn lookup(&self, session: SessionId) -> Result<Option<Owner>> {
        let row = sqlx::query(
            "SELECT node_id, fencing_token FROM session_leases
              WHERE session_id = $1 AND expires_at > NOW()",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await
        .map_err(storage)?;
        row.map(|r| {
            Ok(Owner {
                node: r.try_get("node_id").map_err(storage)?,
                fencing_token: token_from_db(r.try_get("fencing_token").map_err(storage)?)?,
            })
        })
        .transpose()
    }

    async fn list_orphans(&self) -> Result<Vec<SessionId>> {
        let rows = sqlx::query(
            "SELECT session_id FROM session_leases WHERE expires_at <= NOW()
              ORDER BY expires_at LIMIT $1",
        )
        .bind(MAX_ORPHANS)
        .fetch_all(&self.pool)
        .await
        .map_err(storage)?;
        rows.into_iter()
            .map(|r| r.try_get("session_id").map_err(storage))
            .collect()
    }
}

/// Integration tests. They need a real Postgres, so they only run when `OXIDITE_TEST_POSTGRES_URL`
/// is set (e.g. `postgres://oxidite:oxidite_secret@127.0.0.1:5432/oxidite_directory`); otherwise
/// each test prints a skip notice and passes, so plain `cargo test` works without a database.
#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    async fn connect() -> Option<PostgresDirectory> {
        let Ok(url) = std::env::var("OXIDITE_TEST_POSTGRES_URL") else {
            eprintln!("skipping: OXIDITE_TEST_POSTGRES_URL not set");
            return None;
        };
        Some(
            PostgresDirectory::connect(&url)
                .await
                .expect("connect to test postgres"),
        )
    }

    fn sid() -> SessionId {
        SessionId::new_v4()
    }

    #[tokio::test]
    async fn lifecycle_claim_lookup_renew_release() {
        let Some(dir) = connect().await else { return };
        let s = sid();
        let lease = dir
            .claim(s, "node-1".into(), Duration::from_secs(60))
            .await
            .unwrap();
        assert_eq!(lease.node, "node-1");
        assert!(lease.fencing_token > 0);

        let owner = dir.lookup(s).await.unwrap().unwrap();
        assert_eq!(
            owner,
            Owner {
                node: "node-1".into(),
                fencing_token: lease.fencing_token
            }
        );

        let renewed = dir.renew(&lease, Duration::from_secs(120)).await.unwrap();
        assert_eq!(renewed.fencing_token, lease.fencing_token);
        assert_eq!(renewed.node, "node-1");

        dir.release(renewed).await.unwrap();
        assert!(dir.lookup(s).await.unwrap().is_none());
        // Releasing again is a harmless no-op.
        dir.release(lease).await.unwrap();
    }

    #[tokio::test]
    async fn live_lease_cannot_be_claimed_by_another_node() {
        let Some(dir) = connect().await else { return };
        let s = sid();
        dir.claim(s, "node-1".into(), Duration::from_secs(60))
            .await
            .unwrap();
        let err = dir
            .claim(s, "node-2".into(), Duration::from_secs(60))
            .await
            .unwrap_err();
        assert!(
            matches!(err, DirectoryError::AlreadyClaimed(id) if id == s),
            "{err:?}"
        );
        assert_eq!(dir.lookup(s).await.unwrap().unwrap().node, "node-1");
    }

    #[tokio::test]
    async fn expired_lease_is_orphaned_adopted_and_stale_owner_is_fenced_off() {
        let Some(dir) = connect().await else { return };
        let s = sid();
        let old = dir
            .claim(s, "node-1".into(), Duration::from_millis(200))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(400)).await;

        assert!(
            dir.lookup(s).await.unwrap().is_none(),
            "expired lease must not resolve"
        );
        assert!(dir.list_orphans().await.unwrap().contains(&s));

        let new = dir
            .claim(s, "node-2".into(), Duration::from_secs(60))
            .await
            .unwrap();
        assert!(new.fencing_token > old.fencing_token);
        assert!(!dir.list_orphans().await.unwrap().contains(&s));

        match dir.renew(&old, Duration::from_secs(60)).await {
            Err(DirectoryError::FencingMismatch { expected, got }) => {
                assert_eq!(expected, new.fencing_token);
                assert_eq!(got, old.fencing_token);
            }
            other => panic!("expected FencingMismatch, got {other:?}"),
        }
        // A stale release must not delete the new owner's lease.
        dir.release(old).await.unwrap();
        let owner = dir.lookup(s).await.unwrap().unwrap();
        assert_eq!(
            (owner.node.as_str(), owner.fencing_token),
            ("node-2", new.fencing_token)
        );
    }

    #[tokio::test]
    async fn renew_of_unknown_lease_reports_not_found() {
        let Some(dir) = connect().await else { return };
        let s = sid();
        let lease = dir
            .claim(s, "node-1".into(), Duration::from_secs(60))
            .await
            .unwrap();
        dir.release(lease.clone()).await.unwrap();
        let err = dir
            .renew(&lease, Duration::from_secs(60))
            .await
            .unwrap_err();
        assert!(
            matches!(err, DirectoryError::LeaseNotFound(id) if id == s),
            "{err:?}"
        );
    }

    #[tokio::test]
    async fn concurrent_claims_from_two_nodes_have_exactly_one_winner() {
        let Some(a) = connect().await else { return };
        // A second, independent pool stands in for the second gateway process.
        let b = PostgresDirectory::connect(&std::env::var("OXIDITE_TEST_POSTGRES_URL").unwrap())
            .await
            .unwrap();
        let (a, b) = (Arc::new(a), Arc::new(b));
        let s = sid();
        let mut tasks = Vec::new();
        for i in 0..16 {
            let dir = if i % 2 == 0 { a.clone() } else { b.clone() };
            tasks.push(tokio::spawn(async move {
                dir.claim(s, format!("node-{i}"), Duration::from_secs(60))
                    .await
            }));
        }
        let mut winners = 0;
        for t in tasks {
            match t.await.unwrap() {
                Ok(_) => winners += 1,
                Err(DirectoryError::AlreadyClaimed(_)) => {}
                Err(e) => panic!("unexpected error: {e:?}"),
            }
        }
        assert_eq!(
            winners, 1,
            "split brain: more than one node claimed the same session"
        );
    }

    #[tokio::test]
    async fn concurrent_schema_creation_from_booting_gateways_is_safe() {
        let Some(dir) = connect().await else { return };
        let mut tasks = Vec::new();
        for _ in 0..6 {
            let pool = dir.pool().clone();
            tasks.push(tokio::spawn(async move {
                PostgresDirectory::from_pool(pool).await.map(|_| ())
            }));
        }
        for t in tasks {
            t.await.unwrap().expect("migrate");
        }
    }
}
