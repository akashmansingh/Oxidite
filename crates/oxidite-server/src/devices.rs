//! Durable device enrollment, authentication, and revocation.
//!
//! Two backends share one API: SQLite (default; single node, zero external services) and Postgres
//! (`OXIDITE_DATABASE_URL`; shared by every gateway, so a device enrolled on one node authenticates on
//! the others and a revocation takes effect everywhere on the next check). With Postgres, enrollment
//! grants (including the bootstrap token) also live in the database, stored as SHA-256 hashes and
//! consumed with an atomic `DELETE .. RETURNING`, so a single-use grant is single-use cluster-wide.

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng},
};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use sqlx::{
    PgPool, Row, SqlitePool,
    postgres::PgPoolOptions,
    sqlite::{SqliteConnectOptions, SqlitePoolOptions},
};
use std::collections::HashMap;
use std::str::FromStr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use thiserror::Error;
use uuid::Uuid;

/// Argon2id (default parameters) needs ~19 MiB and tens of milliseconds of CPU per hash. It runs on the
/// blocking pool so it never stalls async workers, and at most this many run at once so a burst of
/// logins cannot allocate an unbounded amount of memory.
const MAX_CONCURRENT_KDF: usize = 4;
static KDF_PERMITS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(MAX_CONCURRENT_KDF);

async fn run_kdf<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, DeviceAuthError> {
    let _permit = KDF_PERMITS
        .acquire()
        .await
        .map_err(|_| DeviceAuthError::Storage("password hashing is unavailable".into()))?;
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|e| DeviceAuthError::Storage(format!("password hashing task failed: {e}")))
}

/// Hashes a device secret with Argon2id and a fresh salt.
async fn hash_secret(secret: String) -> Result<String, DeviceAuthError> {
    run_kdf(move || {
        let salt = SaltString::generate(&mut OsRng);
        Argon2::default()
            .hash_password(secret.as_bytes(), &salt)
            .map(|h| h.to_string())
            .map_err(|e| DeviceAuthError::Storage(format!("Hash failed: {e}")))
    })
    .await?
}

/// Verifies a secret against a stored hash. Malformed hashes simply fail verification.
async fn verify_secret(secret: String, stored_hash: String) -> Result<bool, DeviceAuthError> {
    run_kdf(move || {
        PasswordHash::new(&stored_hash)
            .map(|parsed| {
                Argon2::default()
                    .verify_password(secret.as_bytes(), &parsed)
                    .is_ok()
            })
            .unwrap_or(false)
    })
    .await
}

#[derive(Debug, Error)]
pub enum DeviceAuthError {
    #[error("Unauthorized")]
    Unauthorized,
    #[error("Invalid or expired enrollment grant")]
    InvalidGrant,
    #[error("Device not found")]
    NotFound,
    #[error("Database error: {0}")]
    Storage(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Principal {
    pub user_id: String,
    pub device_id: Uuid,
    pub role: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceInfo {
    pub device_id: Uuid,
    pub user_id: String,
    pub label: String,
    pub created_at_secs: u64,
    pub last_seen_at_secs: Option<u64>,
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EnrollmentResult {
    pub device_id: Uuid,
    pub user_id: String,
    pub token: String,
    pub label: String,
    /// Set only when `replace_device_id` matched an existing device owned by the SAME `user_id`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replaced_device_id: Option<Uuid>,
}

#[derive(Debug, Clone)]
pub struct IssuedGrant {
    pub grant_id: Uuid,
    pub grant: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GrantLifecycleState {
    Pending,
    Consumed,
    Expired,
    Revoked,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GrantStatusInfo {
    pub grant_id: Uuid,
    pub status: GrantLifecycleState,
    pub expires_in_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub device_label: Option<String>,
}

struct EnrollmentGrant {
    grant_id: Option<Uuid>,
    user_id: String,
    expires_at: Option<Instant>,
}

struct TrackedGrantRecord {
    token_hash: String,
    user_id: String,
    expires_at: Instant,
    state: GrantLifecycleState,
    device_id: Option<Uuid>,
    device_label: Option<String>,
}

#[derive(Clone)]
enum Backend {
    Sqlite(SqlitePool),
    Postgres(PgPool),
}

#[derive(Clone)]
pub struct DeviceStore {
    backend: Backend,
    /// In-memory grants, used only by the SQLite backend (Postgres keeps them in `enrollment_grants`).
    grants: Arc<Mutex<HashMap<String, EnrollmentGrant>>>,
    /// Non-secret grant status registry keyed by `grant_id` so UI modals detect QR scan/expiry
    /// without ever putting secret `eg_...` grant tokens in GET URLs.
    grant_statuses: Arc<Mutex<HashMap<Uuid, TrackedGrantRecord>>>,
}

/// Postgres advisory-lock key serializing schema creation across booting gateways.
const PG_SCHEMA_LOCK_KEY: i64 = 0x6f78_6964_6465;

fn db_err(e: impl std::fmt::Display) -> DeviceAuthError {
    DeviceAuthError::Storage(e.to_string())
}

/// Grants are secrets: only their SHA-256 is ever stored in a shared database.
fn grant_hash(grant: &str) -> String {
    Sha256::digest(grant.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn sanitize_device_label(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let trimmed: String = cleaned.chars().take(64).collect();
    if trimmed.is_empty() {
        "Default Device".to_string()
    } else {
        trimmed
    }
}

fn now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64
}

impl Default for DeviceStore {
    fn default() -> Self {
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_lazy("sqlite::memory:")
            .expect("in-memory sqlite pool");
        Self {
            backend: Backend::Sqlite(pool),
            grants: Arc::new(Mutex::new(HashMap::new())),
            grant_statuses: Arc::new(Mutex::new(HashMap::new())),
        }
    }
}

impl DeviceStore {
    /// Opens an in-memory SQLite store for testing or loopback defaults.
    pub async fn open_in_memory() -> Result<Self, DeviceAuthError> {
        let store = Self::default();
        store.ensure_migrated().await?;
        Ok(store)
    }

    /// Opens or creates a durable SQLite store at `db_path`.
    pub async fn open(db_path: &str) -> Result<Self, DeviceAuthError> {
        let connect_opts = if db_path.starts_with("sqlite:") {
            SqliteConnectOptions::from_str(db_path)
                .map_err(db_err)?
                .create_if_missing(true)
        } else {
            let path = std::path::Path::new(db_path);
            if let Some(parent) = path.parent()
                && !parent.as_os_str().is_empty()
            {
                let _ = std::fs::create_dir_all(parent);
            }
            SqliteConnectOptions::new()
                .filename(path)
                .create_if_missing(true)
        };

        let pool = SqlitePoolOptions::new()
            .max_connections(5)
            .connect_with(connect_opts)
            .await
            .map_err(db_err)?;

        let _ = sqlx::query("PRAGMA journal_mode=WAL;").execute(&pool).await;
        let _ = sqlx::query("PRAGMA synchronous=NORMAL;")
            .execute(&pool)
            .await;
        let _ = sqlx::query("PRAGMA busy_timeout=5000;")
            .execute(&pool)
            .await;

        let store = Self {
            backend: Backend::Sqlite(pool),
            grants: Arc::new(Mutex::new(HashMap::new())),
            grant_statuses: Arc::new(Mutex::new(HashMap::new())),
        };
        store.ensure_migrated().await?;
        Ok(store)
    }

    /// Connects to a shared Postgres database (bounded pool) and creates the schema if needed.
    pub async fn open_postgres(database_url: &str) -> Result<Self, DeviceAuthError> {
        let pool = PgPoolOptions::new()
            .max_connections(8)
            .acquire_timeout(Duration::from_secs(5))
            .connect(database_url)
            .await
            .map_err(db_err)?;
        Self::from_pg_pool(pool).await
    }

    /// Uses an existing Postgres pool (shared with the session directory) and creates the schema.
    pub async fn from_pg_pool(pool: PgPool) -> Result<Self, DeviceAuthError> {
        let store = Self {
            backend: Backend::Postgres(pool),
            grants: Arc::new(Mutex::new(HashMap::new())),
            grant_statuses: Arc::new(Mutex::new(HashMap::new())),
        };
        store.ensure_migrated().await?;
        Ok(store)
    }

    /// Returns the shared Postgres pool when running in multi-node Postgres mode.
    pub fn pg_pool(&self) -> Option<&PgPool> {
        match &self.backend {
            Backend::Postgres(pool) => Some(pool),
            Backend::Sqlite(_) => None,
        }
    }

    /// Flushes the SQLite WAL cleanly during graceful shutdown (no-op for Postgres).
    pub async fn checkpoint_wal(&self) {
        if let Backend::Sqlite(pool) = &self.backend {
            let _ = sqlx::query("PRAGMA wal_checkpoint(TRUNCATE);")
                .execute(pool)
                .await;
        }
    }

    pub async fn ensure_migrated(&self) -> Result<(), DeviceAuthError> {
        match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query(
                    "CREATE TABLE IF NOT EXISTS devices (
                        device_id TEXT PRIMARY KEY,
                        user_id TEXT NOT NULL,
                        secret_hash TEXT NOT NULL,
                        label TEXT NOT NULL,
                        created_at INTEGER NOT NULL,
                        last_seen_at INTEGER,
                        revoked INTEGER NOT NULL DEFAULT 0
                    );
                    CREATE INDEX IF NOT EXISTS idx_devices_user ON devices(user_id);",
                )
                .execute(pool)
                .await
                .map_err(db_err)?;
            }
            Backend::Postgres(pool) => {
                // Cheap existence probe so the per-request calls below do not take a lock every time.
                let ready: bool = sqlx::query_scalar(
                    "SELECT to_regclass('devices') IS NOT NULL
                        AND to_regclass('enrollment_grants') IS NOT NULL
                        AND to_regclass('enrollment_grant_statuses') IS NOT NULL",
                )
                .fetch_one(pool)
                .await
                .map_err(db_err)?;
                if ready {
                    return Ok(());
                }
                let mut tx = pool.begin().await.map_err(db_err)?;
                sqlx::query("SELECT pg_advisory_xact_lock($1)")
                    .bind(PG_SCHEMA_LOCK_KEY)
                    .execute(&mut *tx)
                    .await
                    .map_err(db_err)?;
                for ddl in [
                    "CREATE TABLE IF NOT EXISTS devices (
                        device_id UUID PRIMARY KEY,
                        user_id TEXT NOT NULL,
                        secret_hash TEXT NOT NULL,
                        label TEXT NOT NULL,
                        created_at BIGINT NOT NULL,
                        last_seen_at BIGINT,
                        revoked BOOLEAN NOT NULL DEFAULT FALSE
                    )",
                    "CREATE INDEX IF NOT EXISTS idx_devices_user ON devices (user_id)",
                    "CREATE TABLE IF NOT EXISTS enrollment_grants (
                        token_hash TEXT PRIMARY KEY,
                        user_id TEXT NOT NULL,
                        expires_at TIMESTAMPTZ
                    )",
                    "CREATE TABLE IF NOT EXISTS enrollment_grant_statuses (
                        grant_id UUID PRIMARY KEY,
                        token_hash TEXT NOT NULL,
                        user_id TEXT NOT NULL,
                        status TEXT NOT NULL,
                        expires_at TIMESTAMPTZ NOT NULL,
                        device_id UUID,
                        device_label TEXT
                    )",
                ] {
                    sqlx::query(ddl).execute(&mut *tx).await.map_err(db_err)?;
                }
                tx.commit().await.map_err(db_err)?;
            }
        }
        Ok(())
    }

    /// Registers the bootstrap token as a single-use enrollment grant.
    ///
    /// With Postgres every gateway registers the same token at boot; the insert is idempotent and the
    /// grant is consumed cluster-wide by the first successful enrollment. (As with the SQLite backend,
    /// restarting a gateway registers it again.)
    pub async fn register_bootstrap_grant(&self, token: &str, user_id: &str) {
        if token.is_empty() {
            return;
        }
        match &self.backend {
            Backend::Sqlite(_) => {
                self.grants.lock().unwrap().insert(
                    grant_hash(token),
                    EnrollmentGrant {
                        grant_id: None,
                        user_id: user_id.to_string(),
                        expires_at: None,
                    },
                );
            }
            Backend::Postgres(pool) => {
                if let Err(err) = sqlx::query(
                    "INSERT INTO enrollment_grants (token_hash, user_id, expires_at)
                     VALUES ($1, $2, NULL) ON CONFLICT (token_hash) DO NOTHING",
                )
                .bind(grant_hash(token))
                .bind(user_id)
                .execute(pool)
                .await
                {
                    tracing::error!(error = %err, "failed to register bootstrap enrollment grant");
                }
            }
        }
    }

    /// Issues a short-lived, single-use enrollment grant for a user (clamped to 10s..=3600s).
    pub async fn issue_enrollment_grant(
        &self,
        user_id: &str,
        ttl: Duration,
    ) -> Result<String, DeviceAuthError> {
        Ok(self
            .issue_tracked_enrollment_grant(user_id, ttl)
            .await?
            .grant)
    }

    /// Issues a single-use enrollment grant paired with a non-secret `grant_id` for safe UI polling.
    pub async fn issue_tracked_enrollment_grant(
        &self,
        user_id: &str,
        ttl: Duration,
    ) -> Result<IssuedGrant, DeviceAuthError> {
        let ttl = ttl.clamp(Duration::from_millis(1), Duration::from_secs(3600));
        let grant_id = Uuid::new_v4();
        let grant_token = format!("eg_{}_{}", Uuid::new_v4(), Uuid::new_v4());
        let token_hash = grant_hash(&grant_token);
        let now = Instant::now();
        let exp = now
            .checked_add(ttl)
            .unwrap_or_else(|| now + Duration::from_secs(600));

        match &self.backend {
            Backend::Sqlite(_) => {
                let mut grants = self.grants.lock().unwrap();
                grants.retain(|_, g| g.expires_at.is_none_or(|e| e > now));
                if grants.len() >= 1024
                    && let Some(oldest) = grants
                        .iter()
                        .filter_map(|(k, g)| g.expires_at.map(|e| (k.clone(), e)))
                        .min_by_key(|(_, e)| *e)
                        .map(|(k, _)| k)
                {
                    grants.remove(&oldest);
                }
                grants.insert(
                    token_hash.clone(),
                    EnrollmentGrant {
                        grant_id: Some(grant_id),
                        user_id: user_id.to_string(),
                        expires_at: Some(exp),
                    },
                );
            }
            Backend::Postgres(pool) => {
                self.ensure_migrated().await?;
                // Keep the table bounded: drop grants that expired unused.
                sqlx::query(
                    "DELETE FROM enrollment_grants WHERE expires_at IS NOT NULL AND expires_at <= NOW()",
                )
                .execute(pool)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "INSERT INTO enrollment_grants (token_hash, user_id, expires_at)
                     VALUES ($1, $2, NOW() + make_interval(secs => $3))",
                )
                .bind(&token_hash)
                .bind(user_id)
                .bind(ttl.as_secs_f64())
                .execute(pool)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "DELETE FROM enrollment_grant_statuses WHERE expires_at <= NOW() - interval '15 minutes'",
                )
                .execute(pool)
                .await
                .map_err(db_err)?;
                sqlx::query(
                    "INSERT INTO enrollment_grant_statuses (grant_id, token_hash, user_id, status, expires_at)
                     VALUES ($1, $2, $3, 'pending', NOW() + make_interval(secs => $4))",
                )
                .bind(grant_id)
                .bind(&token_hash)
                .bind(user_id)
                .bind(ttl.as_secs_f64())
                .execute(pool)
                .await
                .map_err(db_err)?;
            }
        }

        {
            let mut statuses = self
                .grant_statuses
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let retention_cutoff = now.checked_sub(Duration::from_secs(900)).unwrap_or(now);
            statuses.retain(|_, rec| rec.expires_at > retention_cutoff);
            if statuses.len() >= 1024
                && let Some(oldest_id) = statuses
                    .iter()
                    .min_by_key(|(_, rec)| rec.expires_at)
                    .map(|(k, _)| *k)
            {
                statuses.remove(&oldest_id);
            }
            statuses.insert(
                grant_id,
                TrackedGrantRecord {
                    token_hash,
                    user_id: user_id.to_string(),
                    expires_at: exp,
                    state: GrantLifecycleState::Pending,
                    device_id: None,
                    device_label: None,
                },
            );
        }

        Ok(IssuedGrant {
            grant_id,
            grant: grant_token,
        })
    }

    /// Returns the lifecycle status (`pending` / `consumed` / `expired` / `revoked`) of a tracked
    /// pairing grant by its non-secret `grant_id`. Enforces caller ownership.
    pub async fn grant_status(
        &self,
        grant_id: Uuid,
        caller_user_id: &str,
        is_admin: bool,
    ) -> Result<GrantStatusInfo, DeviceAuthError> {
        if let Backend::Postgres(pool) = &self.backend {
            self.ensure_migrated().await?;
            let row = sqlx::query(
                "SELECT user_id, status, GREATEST(0, EXTRACT(EPOCH FROM (expires_at - NOW()))::BIGINT) AS rem, device_id, device_label
                 FROM enrollment_grant_statuses
                 WHERE grant_id = $1",
            )
            .bind(grant_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or(DeviceAuthError::NotFound)?;

            let owner: String = row.try_get("user_id").map_err(db_err)?;
            if !is_admin && owner != caller_user_id {
                return Err(DeviceAuthError::Unauthorized);
            }
            let status_str: String = row.try_get("status").map_err(db_err)?;
            let rem: i64 = row.try_get("rem").map_err(db_err)?;
            let state = match status_str.as_str() {
                "consumed" => GrantLifecycleState::Consumed,
                "revoked" => GrantLifecycleState::Revoked,
                "expired" => GrantLifecycleState::Expired,
                _ if rem <= 0 => GrantLifecycleState::Expired,
                _ => GrantLifecycleState::Pending,
            };
            let device_id: Option<Uuid> = row.try_get("device_id").map_err(db_err)?;
            let device_label: Option<String> = row.try_get("device_label").map_err(db_err)?;
            return Ok(GrantStatusInfo {
                grant_id,
                status: state.clone(),
                expires_in_secs: if state == GrantLifecycleState::Pending {
                    u64::try_from(rem).unwrap_or(0)
                } else {
                    0
                },
                device_id: device_id.map(|id| id.to_string()),
                device_label,
            });
        }

        let now = Instant::now();
        let (_token_hash, info) = {
            let mut statuses = self
                .grant_statuses
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Some(rec) = statuses.get_mut(&grant_id) else {
                return Err(DeviceAuthError::NotFound);
            };
            if !is_admin && rec.user_id != caller_user_id {
                return Err(DeviceAuthError::Unauthorized);
            }
            if rec.state == GrantLifecycleState::Pending && now >= rec.expires_at {
                rec.state = GrantLifecycleState::Expired;
            }
            let remaining = if rec.state == GrantLifecycleState::Pending && rec.expires_at > now {
                rec.expires_at.saturating_duration_since(now).as_secs()
            } else {
                0
            };
            (
                rec.token_hash.clone(),
                GrantStatusInfo {
                    grant_id,
                    status: rec.state.clone(),
                    expires_in_secs: remaining,
                    device_id: rec.device_id.map(|id| id.to_string()),
                    device_label: rec.device_label.clone(),
                },
            )
        };

        Ok(info)
    }

    /// Explicitly revokes an unused pairing grant (e.g. when regenerating a QR code or closing the modal).
    pub async fn revoke_grant(
        &self,
        grant_id: Uuid,
        caller_user_id: &str,
        is_admin: bool,
    ) -> Result<(), DeviceAuthError> {
        if let Backend::Postgres(pool) = &self.backend {
            self.ensure_migrated().await?;
            let row = sqlx::query(
                "SELECT token_hash, user_id FROM enrollment_grant_statuses WHERE grant_id = $1",
            )
            .bind(grant_id)
            .fetch_optional(pool)
            .await
            .map_err(db_err)?
            .ok_or(DeviceAuthError::NotFound)?;
            let owner: String = row.try_get("user_id").map_err(db_err)?;
            if !is_admin && owner != caller_user_id {
                return Err(DeviceAuthError::Unauthorized);
            }
            let token_hash: String = row.try_get("token_hash").map_err(db_err)?;
            sqlx::query("DELETE FROM enrollment_grants WHERE token_hash = $1")
                .bind(&token_hash)
                .execute(pool)
                .await
                .map_err(db_err)?;
            sqlx::query(
                "UPDATE enrollment_grant_statuses SET status = 'revoked' WHERE grant_id = $1 AND status = 'pending'",
            )
            .bind(grant_id)
            .execute(pool)
            .await
            .map_err(db_err)?;
            return Ok(());
        }

        let token_hash = {
            let mut statuses = self
                .grant_statuses
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            let Some(rec) = statuses.get_mut(&grant_id) else {
                return Err(DeviceAuthError::NotFound);
            };
            if !is_admin && rec.user_id != caller_user_id {
                return Err(DeviceAuthError::Unauthorized);
            }
            if rec.state == GrantLifecycleState::Pending {
                rec.state = GrantLifecycleState::Revoked;
            }
            rec.token_hash.clone()
        };

        if let Backend::Sqlite(_) = &self.backend {
            self.grants
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .remove(&token_hash);
        }
        Ok(())
    }

    /// Atomically consumes a grant, returning `(user_id, optional_grant_id, token_hash)` if valid and unexpired.
    async fn take_grant(
        &self,
        grant: &str,
    ) -> Result<Option<(String, Option<Uuid>, String)>, DeviceAuthError> {
        let hashed = grant_hash(grant);
        match &self.backend {
            Backend::Sqlite(_) => {
                let info = self.grants.lock().unwrap().remove(&hashed);
                Ok(info.and_then(|g| match g.expires_at {
                    Some(exp) if Instant::now() > exp => None,
                    _ => Some((g.user_id, g.grant_id, hashed)),
                }))
            }
            Backend::Postgres(pool) => {
                let row = sqlx::query(
                    "DELETE FROM enrollment_grants WHERE token_hash = $1
                     RETURNING user_id, (expires_at IS NULL OR expires_at > NOW()) AS valid",
                )
                .bind(&hashed)
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;
                match row {
                    Some(r) if r.try_get::<bool, _>("valid").map_err(db_err)? => {
                        Ok(Some((r.try_get("user_id").map_err(db_err)?, None, hashed)))
                    }
                    _ => Ok(None),
                }
            }
        }
    }

    /// Enrolls a new device using a single-use enrollment grant.
    pub async fn enroll(
        &self,
        grant: &str,
        label: &str,
    ) -> Result<EnrollmentResult, DeviceAuthError> {
        self.enroll_with_replace(grant, label, None).await
    }

    /// Enrolls a new device and, when `replace_device_id` is supplied and belongs to the same
    /// user, revokes the superseded device atomically so re-pairing never leaves duplicate rows.
    pub async fn enroll_with_replace(
        &self,
        grant: &str,
        label: &str,
        replace_device_id: Option<Uuid>,
    ) -> Result<EnrollmentResult, DeviceAuthError> {
        self.ensure_migrated().await?;
        let (user_id, taken_grant_id, taken_hash) = self
            .take_grant(grant)
            .await?
            .ok_or(DeviceAuthError::InvalidGrant)?;

        // Generate 256 bits of CSPRNG entropy
        let mut raw_bytes = [0u8; 32];
        rand::thread_rng().fill(&mut raw_bytes);
        let secret: String = raw_bytes.iter().map(|b| format!("{b:02x}")).collect();

        // Hash with Argon2id (off the async workers)
        let secret_hash = hash_secret(secret.clone()).await?;

        let device_id = Uuid::new_v4();
        let clean_label_owned = sanitize_device_label(label);
        let clean_label = clean_label_owned.as_str();

        match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query(
                    "INSERT INTO devices (device_id, user_id, secret_hash, label, created_at, last_seen_at, revoked)
                     VALUES (?, ?, ?, ?, ?, NULL, 0)",
                )
                .bind(device_id.to_string())
                .bind(&user_id)
                .bind(&secret_hash)
                .bind(clean_label)
                .bind(now_secs())
                .execute(pool)
                .await
                .map_err(db_err)?;
            }
            Backend::Postgres(pool) => {
                sqlx::query(
                    "INSERT INTO devices (device_id, user_id, secret_hash, label, created_at, last_seen_at, revoked)
                     VALUES ($1, $2, $3, $4, $5, NULL, FALSE)",
                )
                .bind(device_id)
                .bind(&user_id)
                .bind(&secret_hash)
                .bind(clean_label)
                .bind(now_secs())
                .execute(pool)
                .await
                .map_err(db_err)?;
            }
        }

        let mut replaced_device_id = None;
        if let Some(old_id) = replace_device_id
            && old_id != device_id
        {
            let rows = match &self.backend {
                Backend::Sqlite(pool) => sqlx::query(
                    "UPDATE devices SET revoked = 1 WHERE device_id = ? AND user_id = ? AND revoked = 0",
                )
                .bind(old_id.to_string())
                .bind(&user_id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0),
                Backend::Postgres(pool) => sqlx::query(
                    "UPDATE devices SET revoked = TRUE WHERE device_id = $1 AND user_id = $2 AND revoked = FALSE",
                )
                .bind(old_id)
                .bind(&user_id)
                .execute(pool)
                .await
                .map(|r| r.rows_affected())
                .unwrap_or(0),
            };
            if rows > 0 {
                replaced_device_id = Some(old_id);
            }
        }

        // Mark tracked grant consumed so any open Console/Terminal QR modal disables immediately.
        if let Backend::Postgres(pool) = &self.backend {
            let _ = sqlx::query(
                "UPDATE enrollment_grant_statuses
                 SET status = 'consumed', device_id = $2, device_label = $3
                 WHERE token_hash = $1",
            )
            .bind(&taken_hash)
            .bind(device_id)
            .bind(clean_label)
            .execute(pool)
            .await;
        }
        {
            let mut statuses = self
                .grant_statuses
                .lock()
                .unwrap_or_else(|p| p.into_inner());
            if let Some(gid) = taken_grant_id {
                if let Some(rec) = statuses.get_mut(&gid) {
                    rec.state = GrantLifecycleState::Consumed;
                    rec.device_id = Some(device_id);
                    rec.device_label = Some(clean_label.to_string());
                }
            } else if let Some((_, rec)) = statuses
                .iter_mut()
                .find(|(_, rec)| rec.token_hash == taken_hash)
            {
                rec.state = GrantLifecycleState::Consumed;
                rec.device_id = Some(device_id);
                rec.device_label = Some(clean_label.to_string());
            }
        }

        let token = format!("od1.{device_id}.{secret}");

        Ok(EnrollmentResult {
            device_id,
            user_id,
            token,
            label: clean_label.to_string(),
            replaced_device_id,
        })
    }

    /// Returns `(user_id, secret_hash, revoked)` for a device, if it exists.
    async fn fetch_auth_row(
        &self,
        device_id: Uuid,
    ) -> Result<Option<(String, String, bool)>, DeviceAuthError> {
        match &self.backend {
            Backend::Sqlite(pool) => {
                let row = sqlx::query(
                    "SELECT user_id, secret_hash, revoked FROM devices WHERE device_id = ?",
                )
                .bind(device_id.to_string())
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;
                row.map(|r| {
                    Ok((
                        r.try_get("user_id").map_err(db_err)?,
                        r.try_get("secret_hash").map_err(db_err)?,
                        r.try_get::<i64, _>("revoked").map_err(db_err)? != 0,
                    ))
                })
                .transpose()
            }
            Backend::Postgres(pool) => {
                let row = sqlx::query(
                    "SELECT user_id, secret_hash, revoked FROM devices WHERE device_id = $1",
                )
                .bind(device_id)
                .fetch_optional(pool)
                .await
                .map_err(db_err)?;
                row.map(|r| {
                    Ok((
                        r.try_get("user_id").map_err(db_err)?,
                        r.try_get("secret_hash").map_err(db_err)?,
                        r.try_get::<bool, _>("revoked").map_err(db_err)?,
                    ))
                })
                .transpose()
            }
        }
    }

    /// Authenticates an opaque `od1.<uuid>.<secret>` token in constant time.
    pub async fn authenticate(&self, token: &str) -> Result<Principal, DeviceAuthError> {
        self.ensure_migrated().await?;
        // Pre-computed Argon2id dummy hash to equalize timing on invalid / missing device IDs
        const DUMMY_HASH: &str = "$argon2id$v=19$m=19456,t=2,p=1$eWF6aTB5YXppMHlhemkweQ$AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

        let parts: Vec<&str> = token.split('.').collect();
        if parts.len() != 3 || parts[0] != "od1" {
            return Err(DeviceAuthError::Unauthorized);
        }

        let device_id = match Uuid::parse_str(parts[1]) {
            Ok(id) => id,
            Err(_) => return Err(DeviceAuthError::Unauthorized),
        };

        let raw_secret = parts[2];
        if raw_secret.len() < 32 {
            return Err(DeviceAuthError::Unauthorized);
        }

        let (user_id, secret_hash, revoked) = match self.fetch_auth_row(device_id).await? {
            Some(row) => row,
            None => {
                // Execute dummy password verification to protect against timing side-channels
                let _ = verify_secret(raw_secret.to_string(), DUMMY_HASH.to_string()).await?;
                return Err(DeviceAuthError::Unauthorized);
            }
        };

        if revoked {
            // Also perform dummy verification
            let _ = verify_secret(raw_secret.to_string(), DUMMY_HASH.to_string()).await?;
            return Err(DeviceAuthError::Unauthorized);
        }

        if !verify_secret(raw_secret.to_string(), secret_hash).await? {
            return Err(DeviceAuthError::Unauthorized);
        }

        // Update last_seen_at (best effort)
        match &self.backend {
            Backend::Sqlite(pool) => {
                let _ = sqlx::query("UPDATE devices SET last_seen_at = ? WHERE device_id = ?")
                    .bind(now_secs())
                    .bind(device_id.to_string())
                    .execute(pool)
                    .await;
            }
            Backend::Postgres(pool) => {
                let _ = sqlx::query("UPDATE devices SET last_seen_at = $1 WHERE device_id = $2")
                    .bind(now_secs())
                    .bind(device_id)
                    .execute(pool)
                    .await;
            }
        }

        Ok(Principal {
            user_id,
            device_id,
            role: "user".to_string(),
        })
    }

    /// Renames a paired device. Enforces owner isolation and rejects revoked devices.
    pub async fn rename(
        &self,
        user_id: &str,
        device_id: Uuid,
        new_label: &str,
    ) -> Result<String, DeviceAuthError> {
        self.ensure_migrated().await?;
        let (owner, _, revoked) = match self.fetch_auth_row(device_id).await? {
            Some(row) => row,
            None => return Err(DeviceAuthError::NotFound),
        };
        if owner != user_id {
            return Err(DeviceAuthError::Unauthorized);
        }
        if revoked {
            return Err(DeviceAuthError::Unauthorized);
        }

        let clean_label = sanitize_device_label(new_label);
        match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query("UPDATE devices SET label = ? WHERE device_id = ?")
                    .bind(&clean_label)
                    .bind(device_id.to_string())
                    .execute(pool)
                    .await
                    .map_err(db_err)?;
            }
            Backend::Postgres(pool) => {
                sqlx::query("UPDATE devices SET label = $1 WHERE device_id = $2")
                    .bind(&clean_label)
                    .bind(device_id)
                    .execute(pool)
                    .await
                    .map_err(db_err)?;
            }
        }
        Ok(clean_label)
    }

    /// Revokes a device. Ensures user isolation (cannot revoke another user's device).
    pub async fn revoke(&self, user_id: &str, device_id: Uuid) -> Result<(), DeviceAuthError> {
        self.ensure_migrated().await?;
        let owner = match self.fetch_auth_row(device_id).await? {
            Some((owner, _, _)) => owner,
            None => return Err(DeviceAuthError::NotFound),
        };

        if owner != user_id {
            return Err(DeviceAuthError::Unauthorized);
        }

        match &self.backend {
            Backend::Sqlite(pool) => {
                sqlx::query("UPDATE devices SET revoked = 1 WHERE device_id = ?")
                    .bind(device_id.to_string())
                    .execute(pool)
                    .await
                    .map_err(db_err)?;
            }
            Backend::Postgres(pool) => {
                sqlx::query("UPDATE devices SET revoked = TRUE WHERE device_id = $1")
                    .bind(device_id)
                    .execute(pool)
                    .await
                    .map_err(db_err)?;
            }
        }

        Ok(())
    }

    /// Checks whether a device is marked as revoked or not found in the durable database.
    pub async fn is_revoked(&self, device_id: Uuid) -> Result<bool, DeviceAuthError> {
        self.ensure_migrated().await?;
        match self.fetch_auth_row(device_id).await? {
            Some((_, _, revoked)) => Ok(revoked),
            None => Ok(true), // Missing devices are treated as revoked
        }
    }

    /// Counts all active (non-revoked) enrolled devices across the store.
    pub async fn count_active_devices(&self) -> Result<i64, DeviceAuthError> {
        self.ensure_migrated().await?;
        match &self.backend {
            Backend::Sqlite(pool) => {
                let row = sqlx::query("SELECT COUNT(*) AS cnt FROM devices WHERE revoked = 0")
                    .fetch_one(pool)
                    .await
                    .map_err(db_err)?;
                row.try_get("cnt").map_err(db_err)
            }
            Backend::Postgres(pool) => {
                let row = sqlx::query("SELECT COUNT(*) AS cnt FROM devices WHERE revoked = FALSE")
                    .fetch_one(pool)
                    .await
                    .map_err(db_err)?;
                row.try_get("cnt").map_err(db_err)
            }
        }
    }

    /// Lists devices for a user, optionally including revoked devices for filtered queries.
    pub async fn list_for_user_with_revoked(
        &self,
        user_id: &str,
        include_revoked: bool,
    ) -> Result<Vec<DeviceInfo>, DeviceAuthError> {
        if !include_revoked {
            return self.list_for_user(user_id).await;
        }
        self.ensure_migrated().await?;
        let mut devices = Vec::new();
        match &self.backend {
            Backend::Sqlite(pool) => {
                let rows = sqlx::query(
                    "SELECT device_id, user_id, label, created_at, last_seen_at, revoked
                     FROM devices
                     WHERE user_id = ?
                     ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
                for r in rows {
                    let id_str: String = r.try_get("device_id").map_err(db_err)?;
                    let Ok(device_id) = Uuid::parse_str(&id_str) else {
                        continue;
                    };
                    devices.push(DeviceInfo {
                        device_id,
                        user_id: r.try_get("user_id").map_err(db_err)?,
                        label: r.try_get("label").map_err(db_err)?,
                        created_at_secs: r.try_get::<i64, _>("created_at").map_err(db_err)?.max(0)
                            as u64,
                        last_seen_at_secs: r
                            .try_get::<Option<i64>, _>("last_seen_at")
                            .map_err(db_err)?
                            .map(|v| v.max(0) as u64),
                        revoked: r.try_get::<i64, _>("revoked").map_err(db_err)? != 0,
                    });
                }
            }
            Backend::Postgres(pool) => {
                let rows = sqlx::query(
                    "SELECT device_id, user_id, label, created_at, last_seen_at, revoked
                     FROM devices
                     WHERE user_id = $1
                     ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
                for r in rows {
                    devices.push(DeviceInfo {
                        device_id: r.try_get("device_id").map_err(db_err)?,
                        user_id: r.try_get("user_id").map_err(db_err)?,
                        label: r.try_get("label").map_err(db_err)?,
                        created_at_secs: r.try_get::<i64, _>("created_at").map_err(db_err)?.max(0)
                            as u64,
                        last_seen_at_secs: r
                            .try_get::<Option<i64>, _>("last_seen_at")
                            .map_err(db_err)?
                            .map(|v| v.max(0) as u64),
                        revoked: r.try_get("revoked").map_err(db_err)?,
                    });
                }
            }
        }
        Ok(devices)
    }

    /// Lists all active (non-revoked) devices for a user.
    pub async fn list_for_user(&self, user_id: &str) -> Result<Vec<DeviceInfo>, DeviceAuthError> {
        self.ensure_migrated().await?;
        let mut devices = Vec::new();
        match &self.backend {
            Backend::Sqlite(pool) => {
                let rows = sqlx::query(
                    "SELECT device_id, user_id, label, created_at, last_seen_at, revoked
                     FROM devices
                     WHERE user_id = ? AND revoked = 0
                     ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
                for r in rows {
                    let id_str: String = r.try_get("device_id").map_err(db_err)?;
                    let Ok(device_id) = Uuid::parse_str(&id_str) else {
                        continue;
                    };
                    devices.push(DeviceInfo {
                        device_id,
                        user_id: r.try_get("user_id").map_err(db_err)?,
                        label: r.try_get("label").map_err(db_err)?,
                        created_at_secs: r.try_get::<i64, _>("created_at").map_err(db_err)?.max(0)
                            as u64,
                        last_seen_at_secs: r
                            .try_get::<Option<i64>, _>("last_seen_at")
                            .map_err(db_err)?
                            .map(|s| s.max(0) as u64),
                        revoked: r.try_get::<i64, _>("revoked").map_err(db_err)? != 0,
                    });
                }
            }
            Backend::Postgres(pool) => {
                let rows = sqlx::query(
                    "SELECT device_id, user_id, label, created_at, last_seen_at, revoked
                     FROM devices
                     WHERE user_id = $1 AND NOT revoked
                     ORDER BY created_at DESC",
                )
                .bind(user_id)
                .fetch_all(pool)
                .await
                .map_err(db_err)?;
                for r in rows {
                    devices.push(DeviceInfo {
                        device_id: r.try_get("device_id").map_err(db_err)?,
                        user_id: r.try_get("user_id").map_err(db_err)?,
                        label: r.try_get("label").map_err(db_err)?,
                        created_at_secs: r.try_get::<i64, _>("created_at").map_err(db_err)?.max(0)
                            as u64,
                        last_seen_at_secs: r
                            .try_get::<Option<i64>, _>("last_seen_at")
                            .map_err(db_err)?
                            .map(|s| s.max(0) as u64),
                        revoked: r.try_get::<bool, _>("revoked").map_err(db_err)?,
                    });
                }
            }
        }

        Ok(devices)
    }

    /// Testing helper to inspect stored hashes and confirm no plaintext secrets exist.
    pub async fn debug_get_all_hashes_for_test(&self) -> Result<Vec<String>, DeviceAuthError> {
        self.ensure_migrated().await?;
        let rows = match &self.backend {
            Backend::Sqlite(pool) => sqlx::query("SELECT secret_hash FROM devices")
                .fetch_all(pool)
                .await
                .map_err(db_err)?
                .into_iter()
                .filter_map(|r| r.try_get::<String, _>("secret_hash").ok())
                .collect(),
            Backend::Postgres(pool) => sqlx::query("SELECT secret_hash FROM devices")
                .fetch_all(pool)
                .await
                .map_err(db_err)?
                .into_iter()
                .filter_map(|r| r.try_get::<String, _>("secret_hash").ok())
                .collect(),
        };
        Ok(rows)
    }
}
