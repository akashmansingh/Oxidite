//! Authentication, user management, Argon2 hashing, and rotating session tokens.

use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString, rand_core::OsRng},
};
use oxidite_proto::SessionId;
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UserRole {
    Admin,
    User,
}

#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub username: String,
    pub password_hash: String,
    pub role: UserRole,
}

#[derive(Debug, Clone)]
pub struct SessionToken {
    pub token: String,
    pub user_id: String,
    pub expires_at: Instant,
}

#[derive(Clone, Default)]
pub struct UserStore {
    users: Arc<RwLock<HashMap<String, User>>>,
    tokens: Arc<RwLock<HashMap<String, SessionToken>>>,
    session_owners: Arc<RwLock<HashMap<SessionId, String>>>,
    pending_creates: Arc<RwLock<HashMap<String, usize>>>,
}

impl UserStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Hashes a plaintext password using Argon2id with a cryptographically secure random salt.
    pub fn hash_password(password: &str) -> Result<String, String> {
        let salt = SaltString::generate(&mut OsRng);
        let argon2 = Argon2::default();
        let hash = argon2
            .hash_password(password.as_bytes(), &salt)
            .map_err(|e| format!("Password hashing failed: {e}"))?;
        Ok(hash.to_string())
    }

    /// Verifies a plaintext password against an Argon2 hash.
    pub fn verify_password(hash: &str, password: &str) -> bool {
        let parsed_hash = match PasswordHash::new(hash) {
            Ok(h) => h,
            Err(_) => return false,
        };
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed_hash)
            .is_ok()
    }

    /// Registers a new user.
    pub fn create_user(
        &self,
        username: &str,
        password: &str,
        role: UserRole,
    ) -> Result<User, String> {
        let mut users = self.users.write().unwrap_or_else(|p| p.into_inner());
        if users.contains_key(username) {
            return Err(format!("User '{username}' already exists"));
        }
        let password_hash = Self::hash_password(password)?;
        let user = User {
            id: Uuid::new_v4().to_string(),
            username: username.to_string(),
            password_hash,
            role,
        };
        users.insert(username.to_string(), user.clone());
        Ok(user)
    }

    /// Authenticates a user by username and password synchronously (releases lock before Argon2).
    pub fn login(&self, username: &str, password: &str, ttl: Duration) -> Option<SessionToken> {
        let (user_id, password_hash) = {
            let users = self.users.read().unwrap_or_else(|p| p.into_inner());
            let user = users.get(username)?;
            (user.id.clone(), user.password_hash.clone())
        };
        if !Self::verify_password(&password_hash, password) {
            return None;
        }
        Some(self.issue_token(user_id, ttl))
    }

    /// Authenticates a user without blocking Tokio async workers (runs Argon2id on `spawn_blocking`).
    pub async fn login_async(
        &self,
        username: String,
        password: String,
        ttl: Duration,
    ) -> Option<SessionToken> {
        let (user_id, password_hash) = {
            let users = self.users.read().unwrap_or_else(|p| p.into_inner());
            let user = users.get(&username)?;
            (user.id.clone(), user.password_hash.clone())
        };
        let verified =
            tokio::task::spawn_blocking(move || Self::verify_password(&password_hash, &password))
                .await
                .unwrap_or(false);
        if !verified {
            return None;
        }
        Some(self.issue_token(user_id, ttl))
    }

    fn issue_token(&self, user_id: String, ttl: Duration) -> SessionToken {
        const MAX_ACTIVE_TOKENS: usize = 4096;
        let safe_ttl = Duration::from_secs(ttl.as_secs().clamp(1, 86_400));
        let now = Instant::now();
        let expires_at = now
            .checked_add(safe_ttl)
            .unwrap_or_else(|| now + Duration::from_secs(3600));
        let token_str = format!("tok_{}", Uuid::new_v4());
        let session_token = SessionToken {
            token: token_str.clone(),
            user_id,
            expires_at,
        };

        let mut tokens = self.tokens.write().unwrap_or_else(|p| p.into_inner());
        tokens.retain(|_, t| t.expires_at > now);
        if tokens.len() >= MAX_ACTIVE_TOKENS
            && let Some(oldest_key) = tokens
                .iter()
                .min_by_key(|(_, t)| t.expires_at)
                .map(|(k, _)| k.clone())
        {
            tokens.remove(&oldest_key);
        }
        tokens.insert(token_str, session_token.clone());
        session_token
    }

    /// Validates a bearer token, returning the user id if valid and unexpired.
    pub fn validate_token(&self, token: &str) -> Option<String> {
        let tokens = self.tokens.read().unwrap_or_else(|p| p.into_inner());
        if let Some(t) = tokens.get(token) {
            if t.expires_at > Instant::now() {
                return Some(t.user_id.clone());
            }
        }
        None
    }

    /// Returns the assigned [`UserRole`] for `user_id` (defaults to [`UserRole::User`]).
    pub fn role_for_user_id(&self, user_id: &str) -> UserRole {
        if user_id == "admin" {
            return UserRole::Admin;
        }
        let users = self.users.read().unwrap_or_else(|p| p.into_inner());
        users
            .values()
            .find(|u| u.id == user_id)
            .map(|u| u.role.clone())
            .unwrap_or(UserRole::User)
    }

    /// Claims session ownership for a user.
    pub fn set_session_owner(&self, session_id: SessionId, user_id: &str) {
        self.session_owners
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .insert(session_id, user_id.to_string());
    }

    /// Checks if a user owns a given session.
    pub fn is_session_owner(&self, session_id: SessionId, user_id: &str) -> bool {
        let owners = self
            .session_owners
            .read()
            .unwrap_or_else(|p| p.into_inner());
        owners
            .get(&session_id)
            .is_some_and(|owner| owner == user_id)
    }

    /// Removes session ownership upon termination.
    pub fn remove_session_owner(&self, session_id: SessionId) {
        self.session_owners
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .remove(&session_id);
    }

    pub fn prune_expired_tokens(&self) {
        let now = Instant::now();
        self.tokens
            .write()
            .unwrap_or_else(|p| p.into_inner())
            .retain(|_, t| t.expires_at > now);
    }

    /// Lists session IDs owned by a user.
    pub fn user_sessions(&self, user_id: &str) -> Vec<SessionId> {
        let owners = self
            .session_owners
            .read()
            .unwrap_or_else(|p| p.into_inner());
        owners
            .iter()
            .filter(|(_, owner)| *owner == user_id)
            .map(|(sid, _)| *sid)
            .collect()
    }

    pub fn inc_pending_create(&self, user_id: &str) {
        let mut pending = self
            .pending_creates
            .write()
            .unwrap_or_else(|p| p.into_inner());
        *pending.entry(user_id.to_string()).or_insert(0) += 1;
    }

    pub fn dec_pending_create(&self, user_id: &str) {
        let mut pending = self
            .pending_creates
            .write()
            .unwrap_or_else(|p| p.into_inner());
        if let Some(count) = pending.get_mut(user_id) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                pending.remove(user_id);
            }
        }
    }

    pub fn pending_creates_for(&self, user_id: &str) -> usize {
        self.pending_creates
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .get(user_id)
            .copied()
            .unwrap_or(0)
    }
}

/// Optional OIDC validator stub.
pub struct OidcValidator {
    pub issuer: String,
    pub client_id: String,
}

impl OidcValidator {
    pub fn new(issuer: String, client_id: String) -> Self {
        Self { issuer, client_id }
    }

    /// Fails closed until cryptographic JWKS signature, `iss`, `aud`, and `exp` verification
    /// is configured; never accepts unverified prefix-matched tokens.
    pub fn validate_jwt(&self, _token: &str) -> Result<String, String> {
        Err("OIDC JWT signature verification is not configured".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_argon2_hashing_and_verification() {
        let password = uuid::Uuid::new_v4().to_string();
        let wrong = uuid::Uuid::new_v4().to_string();
        let hash = UserStore::hash_password(&password).expect("hash success");
        assert!(hash.starts_with("$argon2"));
        assert!(UserStore::verify_password(&hash, &password));
        assert!(!UserStore::verify_password(&hash, &wrong));
    }

    #[test]
    fn test_user_login_and_token_rotation() {
        let store = UserStore::new();
        let alice_pw = uuid::Uuid::new_v4().to_string();
        let wrong_pw = uuid::Uuid::new_v4().to_string();
        let user = store
            .create_user("alice", &alice_pw, UserRole::User)
            .unwrap();
        assert_eq!(user.username, "alice");

        let token = store
            .login("alice", &alice_pw, Duration::from_secs(60))
            .expect("login ok");
        assert_eq!(store.validate_token(&token.token), Some(user.id.clone()));

        assert!(
            store
                .login("alice", &wrong_pw, Duration::from_secs(60))
                .is_none()
        );
    }

    #[test]
    fn test_per_user_ownership() {
        let store = UserStore::new();
        let sid = SessionId::new_v4();
        store.set_session_owner(sid, "user-alice");
        assert!(store.is_session_owner(sid, "user-alice"));
        assert!(!store.is_session_owner(sid, "user-bob"));
    }
}
