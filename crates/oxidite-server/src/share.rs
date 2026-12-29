//! Scoped, expiring, revocable share tokens for collaborative sessions.

use oxidite_proto::{AttachMode, SessionId};
use std::collections::HashMap;
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};
use uuid::Uuid;

pub const MIN_SHARE_TTL_SECS: u64 = 10;
pub const MAX_SHARE_TTL_SECS: u64 = 86_400;
const MAX_STORED_SHARES: usize = 4096;

#[derive(Debug, Clone)]
pub struct ShareToken {
    pub token: String,
    pub session_id: SessionId,
    pub owner_user_id: String,
    pub mode: AttachMode,
    pub expires_at: Instant,
    pub revoked: bool,
}

#[derive(Clone, Default)]
pub struct ShareStore {
    shares: Arc<RwLock<HashMap<String, ShareToken>>>,
}

impl ShareStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Creates a new scoped share token owned by `"admin"` (backwards-compatible helper).
    pub fn create_share(
        &self,
        session_id: SessionId,
        mode: AttachMode,
        ttl: Duration,
    ) -> ShareToken {
        self.create_share_for_owner(session_id, "admin", mode, ttl)
    }

    /// Creates a new scoped share token attributed to `owner_user_id`, with bounded TTL & pruning.
    pub fn create_share_for_owner(
        &self,
        session_id: SessionId,
        owner_user_id: &str,
        mode: AttachMode,
        ttl: Duration,
    ) -> ShareToken {
        let clamped_secs = ttl.as_secs().clamp(MIN_SHARE_TTL_SECS, MAX_SHARE_TTL_SECS);
        let safe_ttl = Duration::from_secs(clamped_secs);
        let now = Instant::now();
        let expires_at = now
            .checked_add(safe_ttl)
            .unwrap_or_else(|| now + Duration::from_secs(3600));
        let token = format!("share_{}", Uuid::new_v4());
        let share = ShareToken {
            token: token.clone(),
            session_id,
            owner_user_id: owner_user_id.to_string(),
            mode,
            expires_at,
            revoked: false,
        };

        let mut shares = self.shares.write().unwrap_or_else(|p| p.into_inner());
        shares.retain(|_, s| !s.revoked && s.expires_at > now);
        if shares.len() >= MAX_STORED_SHARES {
            if let Some(oldest_key) = shares
                .iter()
                .min_by_key(|(_, s)| s.expires_at)
                .map(|(k, _)| k.clone())
            {
                shares.remove(&oldest_key);
            }
        }
        shares.insert(token, share.clone());
        share
    }

    /// Validates a share token. Returns (SessionId, AttachMode) if valid, active, and unexpired.
    pub fn validate_share(&self, token: &str) -> Option<(SessionId, AttachMode)> {
        let shares = self.shares.read().unwrap_or_else(|p| p.into_inner());
        if let Some(share) = shares.get(token) {
            if !share.revoked && share.expires_at > Instant::now() {
                return Some((share.session_id, share.mode));
            }
        }
        None
    }

    /// Revokes a share token unconditionally (admin/internal helper).
    pub fn revoke_share(&self, token: &str) -> bool {
        self.revoke_share_for_user(token, "admin")
    }

    /// Revokes a share token only if `user_id` is `"admin"` or owns the share token.
    pub fn revoke_share_for_user(&self, token: &str, user_id: &str) -> bool {
        let mut shares = self.shares.write().unwrap_or_else(|p| p.into_inner());
        if let Some(share) = shares.get_mut(token) {
            if user_id != "admin" && share.owner_user_id != user_id {
                return false;
            }
            share.revoked = true;
            true
        } else {
            false
        }
    }

    /// Lists active share tokens for a given session.
    pub fn session_shares(&self, session_id: SessionId) -> Vec<ShareToken> {
        let shares = self.shares.read().unwrap_or_else(|p| p.into_inner());
        let now = Instant::now();
        shares
            .values()
            .filter(|s| s.session_id == session_id && !s.revoked && s.expires_at > now)
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_share_token_lifecycle() {
        let store = ShareStore::new();
        let sid = SessionId::new_v4();

        let share = store.create_share(sid, AttachMode::Viewer, Duration::from_secs(60));
        assert!(share.token.starts_with("share_"));
        assert_eq!(share.mode, AttachMode::Viewer);

        // Valid token
        let validated = store.validate_share(&share.token);
        assert_eq!(validated, Some((sid, AttachMode::Viewer)));

        // Revoke token
        assert!(store.revoke_share(&share.token));
        assert_eq!(store.validate_share(&share.token), None);
    }
}
