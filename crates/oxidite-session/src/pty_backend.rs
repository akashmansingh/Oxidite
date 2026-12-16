//! Local PTY backend implementation with non-blocking Tokio worker offloading.

use super::{Backend, BackendEvent, Result, SessionError};
use async_trait::async_trait;
use oxidite_proto::TermSize;
use oxidite_pty::{PtySize, PtyWriter, spawn_in_directory};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub struct LocalPtyBackend {
    writer: Arc<Mutex<PtyWriter>>,
    reader_rx: Option<mpsc::Receiver<BackendEvent>>,
    child_pid: Option<u32>,
    shell_kind: Option<&'static str>,
}

impl LocalPtyBackend {
    pub fn spawn(shell: Option<String>, cwd: Option<String>, size: TermSize) -> Result<Self> {
        let cmd = oxidite_pty::resolve_safe_shell(shell.as_deref())
            .map_err(|e| SessionError::Backend(e.to_string()))?;
        let shell_kind = oxidite_pty::shell_kind_from_program(&cmd.program);

        let pty_size = PtySize {
            rows: size.rows,
            cols: size.cols,
            px_w: 0,
            px_h: 0,
        };

        let (writer, mut reader) =
            spawn_in_directory(cmd, pty_size, cwd.as_deref().map(std::path::Path::new))
                .map_err(|e| SessionError::Backend(e.to_string()))?;

        let (tx, rx) = mpsc::channel(128);

        std::thread::Builder::new()
            .name("pty-reader-bridge".into())
            .spawn(move || {
                loop {
                    match reader.recv() {
                        Some(bytes) => {
                            if tx.blocking_send(BackendEvent::Output(bytes)).is_err() {
                                break;
                            }
                        }
                        None => {
                            let _ = tx.blocking_send(BackendEvent::Exited(None));
                            break;
                        }
                    }
                }
            })
            .map_err(SessionError::Io)?;

        let child_pid = writer.process_id();
        Ok(Self {
            writer: Arc::new(Mutex::new(writer)),
            reader_rx: Some(rx),
            child_pid,
            shell_kind,
        })
    }
}

#[async_trait]
impl Backend for LocalPtyBackend {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let writer = self.writer.clone();
        let data = bytes.to_vec();
        tokio::task::spawn_blocking(move || {
            let mut guard = writer
                .lock()
                .map_err(|_| SessionError::Backend("PTY writer lock poisoned".into()))?;
            guard
                .write(&data)
                .map_err(|e| SessionError::Backend(e.to_string()))?;
            Ok(())
        })
        .await
        .map_err(|e| SessionError::Backend(e.to_string()))?
    }

    async fn resize(&mut self, size: TermSize) -> Result<()> {
        let writer = self.writer.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = writer
                .lock()
                .map_err(|_| SessionError::Backend("PTY writer lock poisoned".into()))?;
            guard
                .resize(PtySize {
                    rows: size.rows,
                    cols: size.cols,
                    px_w: 0,
                    px_h: 0,
                })
                .map_err(|e| SessionError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| SessionError::Backend(e.to_string()))?
    }

    fn events(&mut self) -> mpsc::Receiver<BackendEvent> {
        self.reader_rx
            .take()
            .expect("events() called more than once")
    }

    async fn kill(&mut self) -> Result<()> {
        let writer = self.writer.clone();
        tokio::task::spawn_blocking(move || {
            let mut guard = writer
                .lock()
                .map_err(|_| SessionError::Backend("PTY writer lock poisoned".into()))?;
            guard
                .kill()
                .map_err(|e| SessionError::Backend(e.to_string()))
        })
        .await
        .map_err(|e| SessionError::Backend(e.to_string()))?
    }

    fn current_cwd(&self) -> Option<std::path::PathBuf> {
        self.writer
            .try_lock()
            .ok()
            .and_then(|writer| writer.current_working_directory())
    }

    fn current_cwd_probe(&self) -> Option<Box<dyn FnOnce() -> Option<std::path::PathBuf> + Send>> {
        let writer = self.writer.clone();
        Some(Box::new(move || {
            writer
                .try_lock()
                .ok()
                .and_then(|guard| guard.current_working_directory())
        }))
    }

    fn shell_pid(&self) -> Option<u32> {
        self.child_pid
    }

    fn shell_kind(&self) -> Option<&'static str> {
        self.shell_kind
    }

    fn is_local(&self) -> bool {
        true
    }
}
