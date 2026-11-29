//! Keeps this node's session leases alive in the shared [`SessionDirectory`].
//!
//! A lease is claimed when a session is created, with a finite TTL so that a crashed node's sessions
//! become adoptable. This task renews the lease of every session the local manager still owns,
//! re-claims a lease that lapsed while the session is still running here (only if nobody else took it),
//! never touches a lease another node holds, and releases leases of sessions that ended (and, on
//! shutdown, all of them) so peers see accurate ownership.

use oxidite_directory::{DirectoryError, Lease, SessionDirectory};
use oxidite_proto::SessionId;
use oxidite_session::manager::SessionManager;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio::task::JoinHandle;

/// How long a freshly claimed or renewed lease stays valid without another renewal.
pub const SESSION_LEASE_TTL: Duration = Duration::from_secs(60);

pub struct LeaseKeeper {
    directory: Arc<dyn SessionDirectory>,
    node_id: String,
    ttl: Duration,
    known: HashSet<SessionId>,
}

impl LeaseKeeper {
    pub fn new(directory: Arc<dyn SessionDirectory>, node_id: String, ttl: Duration) -> Self {
        Self {
            directory,
            node_id,
            ttl,
            known: HashSet::new(),
        }
    }

    /// One maintenance pass over the sessions currently alive on this node.
    pub async fn tick(&mut self, live: &[SessionId]) {
        let live_set: HashSet<SessionId> = live.iter().copied().collect();
        for sid in &live_set {
            self.keep(*sid).await;
        }
        let ended: Vec<SessionId> = self.known.difference(&live_set).copied().collect();
        for sid in ended {
            self.release(sid).await;
        }
        self.known = live_set;
    }

    /// Releases every lease this keeper has been maintaining (graceful shutdown).
    pub async fn release_all(&mut self) {
        let all: Vec<SessionId> = self.known.drain().collect();
        for sid in all {
            self.release(sid).await;
        }
    }

    fn lease_for(&self, session: SessionId, fencing_token: u64) -> Lease {
        Lease {
            session,
            node: self.node_id.clone(),
            fencing_token,
            expires_at: Instant::now(),
        }
    }

    async fn keep(&self, session: SessionId) {
        match self.directory.lookup(session).await {
            Ok(Some(owner)) if owner.node == self.node_id => {
                let lease = self.lease_for(session, owner.fencing_token);
                if let Err(err) = self.directory.renew(&lease, self.ttl).await {
                    // FencingMismatch here means another node adopted the session between our lookup and
                    // renew; the fencing token already stopped us from extending its lease.
                    tracing::warn!(%session, error = %err, "failed to renew session lease");
                }
            }
            Ok(Some(owner)) => {
                tracing::warn!(%session, owner = %owner.node, "session is running here but leased by another node");
            }
            Ok(None) => match self
                .directory
                .claim(session, self.node_id.clone(), self.ttl)
                .await
            {
                Ok(_) => tracing::info!(%session, "claimed lease for running session"),
                Err(DirectoryError::AlreadyClaimed(_)) => {
                    tracing::warn!(%session, "lease was taken by another node while the session still runs here");
                }
                Err(err) => tracing::warn!(%session, error = %err, "failed to claim session lease"),
            },
            Err(err) => tracing::warn!(%session, error = %err, "session directory lookup failed"),
        }
    }

    async fn release(&self, session: SessionId) {
        match self.directory.lookup(session).await {
            Ok(Some(owner)) if owner.node == self.node_id => {
                let lease = self.lease_for(session, owner.fencing_token);
                if let Err(err) = self.directory.release(lease).await {
                    tracing::warn!(%session, error = %err, "failed to release session lease");
                }
            }
            Ok(_) => {}
            Err(err) => tracing::warn!(%session, error = %err, "session directory lookup failed"),
        }
    }
}

/// Handle to the background renewal task.
pub struct LeaseKeeperHandle {
    stop: Arc<Notify>,
    join: JoinHandle<()>,
}

impl LeaseKeeperHandle {
    /// Stops renewing, releases this node's leases, and waits (bounded) for the task to finish.
    pub async fn shutdown(self) {
        self.stop.notify_one();
        let _ = tokio::time::timeout(Duration::from_secs(5), self.join).await;
    }
}

/// Spawns the renewal loop: one pass every `ttl / 3`.
pub fn spawn(
    manager: SessionManager,
    directory: Arc<dyn SessionDirectory>,
    node_id: String,
    ttl: Duration,
) -> LeaseKeeperHandle {
    let stop = Arc::new(Notify::new());
    let stop_rx = stop.clone();
    let mut keeper = LeaseKeeper::new(directory, node_id, ttl);
    let join = tokio::spawn(async move {
        let mut interval = tokio::time::interval(ttl / 3);
        interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        loop {
            tokio::select! {
                _ = interval.tick() => keeper.tick(&manager.list()).await,
                _ = stop_rx.notified() => break,
            }
        }
        keeper.release_all().await;
    });
    LeaseKeeperHandle { stop, join }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidite_directory::InMemoryDirectory;

    fn keeper(dir: &InMemoryDirectory, node: &str, ttl: Duration) -> LeaseKeeper {
        LeaseKeeper::new(Arc::new(dir.clone()), node.into(), ttl)
    }

    #[tokio::test]
    async fn renews_own_lease_so_it_outlives_its_original_ttl() {
        let dir = InMemoryDirectory::new();
        let sid = SessionId::new_v4();
        dir.claim(sid, "n1".into(), Duration::from_millis(150))
            .await
            .unwrap();
        let mut k = keeper(&dir, "n1", Duration::from_millis(400));
        k.tick(&[sid]).await; // extends to ~400ms
        tokio::time::sleep(Duration::from_millis(250)).await;
        assert_eq!(dir.lookup(sid).await.unwrap().unwrap().node, "n1");
    }

    #[tokio::test]
    async fn reclaims_a_lapsed_lease_for_a_session_still_running_here() {
        let dir = InMemoryDirectory::new();
        let sid = SessionId::new_v4();
        dir.claim(sid, "n1".into(), Duration::from_millis(50))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(dir.lookup(sid).await.unwrap().is_none());
        keeper(&dir, "n1", Duration::from_secs(60))
            .tick(&[sid])
            .await;
        assert_eq!(dir.lookup(sid).await.unwrap().unwrap().node, "n1");
    }

    #[tokio::test]
    async fn never_extends_or_steals_a_lease_held_by_another_node() {
        let dir = InMemoryDirectory::new();
        let sid = SessionId::new_v4();
        let theirs = dir
            .claim(sid, "n2".into(), Duration::from_secs(60))
            .await
            .unwrap();
        keeper(&dir, "n1", Duration::from_secs(60))
            .tick(&[sid])
            .await;
        let owner = dir.lookup(sid).await.unwrap().unwrap();
        assert_eq!(
            (owner.node.as_str(), owner.fencing_token),
            ("n2", theirs.fencing_token)
        );
    }

    #[tokio::test]
    async fn releases_leases_of_ended_sessions_and_everything_on_shutdown() {
        let dir = InMemoryDirectory::new();
        let (a, b) = (SessionId::new_v4(), SessionId::new_v4());
        let mut k = keeper(&dir, "n1", Duration::from_secs(60));
        dir.claim(a, "n1".into(), Duration::from_secs(60))
            .await
            .unwrap();
        dir.claim(b, "n1".into(), Duration::from_secs(60))
            .await
            .unwrap();
        k.tick(&[a, b]).await;
        k.tick(&[b]).await; // `a` ended
        assert!(dir.lookup(a).await.unwrap().is_none());
        assert!(dir.lookup(b).await.unwrap().is_some());
        k.release_all().await;
        assert!(dir.lookup(b).await.unwrap().is_none());
    }

    #[tokio::test]
    async fn an_ended_session_that_another_node_adopted_is_not_released_by_us() {
        let dir = InMemoryDirectory::new();
        let sid = SessionId::new_v4();
        let mut k = keeper(&dir, "n1", Duration::from_millis(50));
        dir.claim(sid, "n1".into(), Duration::from_millis(50))
            .await
            .unwrap();
        k.tick(&[sid]).await; // renews for 50ms and remembers the session
        tokio::time::sleep(Duration::from_millis(120)).await; // our lease lapses
        dir.claim(sid, "n2".into(), Duration::from_secs(60)) // n2 adopts it
            .await
            .unwrap();
        k.tick(&[]).await;
        assert_eq!(dir.lookup(sid).await.unwrap().unwrap().node, "n2");
    }
}
