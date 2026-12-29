//! Active device connection registry enforcing immediate local revocation and 30s cross-node revalidation.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use uuid::Uuid;

#[derive(Clone)]
struct ActiveConnection {
    device_id: Uuid,
    close_tx: mpsc::Sender<()>,
    last_validated: Instant,
}

#[derive(Default)]
struct RegistryInner {
    connections: HashMap<u64, ActiveConnection>,
    by_device: HashMap<Uuid, Vec<u64>>,
}

#[derive(Clone)]
pub struct DeviceConnectionRegistry {
    max_connections: usize,
    inner: Arc<Mutex<RegistryInner>>,
}

impl Default for DeviceConnectionRegistry {
    fn default() -> Self {
        Self::new(1000)
    }
}

impl DeviceConnectionRegistry {
    pub fn new(max_connections: usize) -> Self {
        Self {
            max_connections,
            inner: Arc::new(Mutex::new(RegistryInner::default())),
        }
    }

    /// Atomically registers an active connection for a device.
    pub fn register(
        &self,
        device_id: Uuid,
        connection_id: u64,
        close_tx: mpsc::Sender<()>,
    ) -> bool {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if inner.connections.len() >= self.max_connections {
            return false;
        }
        inner.connections.insert(
            connection_id,
            ActiveConnection {
                device_id,
                close_tx,
                last_validated: Instant::now(),
            },
        );
        inner
            .by_device
            .entry(device_id)
            .or_default()
            .push(connection_id);
        true
    }

    /// Whether `device_id` currently holds at least one live local connection.
    pub fn is_connected(&self, device_id: Uuid) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .by_device
            .get(&device_id)
            .is_some_and(|ids| !ids.is_empty())
    }

    /// Atomically unregisters a connection when it disconnects or terminates.
    pub fn unregister(&self, connection_id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(conn) = inner.connections.remove(&connection_id)
            && let Some(list) = inner.by_device.get_mut(&conn.device_id)
        {
            list.retain(|&id| id != connection_id);
            if list.is_empty() {
                inner.by_device.remove(&conn.device_id);
            }
        }
    }

    /// Atomically closes all active local connections associated with `device_id`.
    pub fn close_local(&self, device_id: Uuid) {
        let to_close: Vec<mpsc::Sender<()>> = {
            let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
            let conn_ids = inner.by_device.remove(&device_id).unwrap_or_default();
            conn_ids
                .into_iter()
                .filter_map(|id| inner.connections.remove(&id).map(|c| c.close_tx))
                .collect()
        };
        for tx in to_close {
            let _ = tx.try_send(());
        }
    }

    /// Checks whether this connection has exceeded `max_age` since its last validation.
    pub fn requires_revalidation(&self, connection_id: u64, max_age: Duration) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        match inner.connections.get(&connection_id) {
            Some(conn) => conn.last_validated.elapsed() >= max_age,
            None => false,
        }
    }

    /// Updates the last validated timestamp for a connection.
    pub fn mark_validated(&self, connection_id: u64) {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(conn) = inner.connections.get_mut(&connection_id) {
            conn.last_validated = Instant::now();
        }
    }
}
