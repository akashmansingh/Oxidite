//! Local PTY backend implementation with non-blocking Tokio worker offloading.

use super::{Backend, BackendEvent, Result, SessionError};
use async_trait::async_trait;
use oxidite_proto::TermSize;
use oxidite_pty::{PtySize, PtyWriter, spawn_in_directory};
use std::io::Write as _;
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

pub struct LocalPtyBackend {
    writer: Arc<Mutex<PtyWriter>>,
    write_tx: mpsc::Sender<Vec<u8>>,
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

        let (mut writer, mut reader) =
            spawn_in_directory(cmd, pty_size, cwd.as_deref().map(std::path::Path::new))
                .map_err(|e| SessionError::Backend(e.to_string()))?;

        let (tx, rx) = mpsc::channel(128);
        let (write_tx, mut write_rx) = mpsc::channel::<Vec<u8>>(64);
        let mut raw_writer = writer
            .take_write_half()
            .ok_or_else(|| SessionError::Backend("PTY write half unavailable".into()))?;

        std::thread::Builder::new()
            .name("pty-writer-bridge".into())
            .spawn(move || {
                while let Some(bytes) = write_rx.blocking_recv() {
                    if raw_writer.write_all(&bytes).is_err() {
                        break;
                    }
                    let _ = raw_writer.flush();
                }
            })
            .map_err(SessionError::Io)?;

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
            write_tx,
            reader_rx: Some(rx),
            child_pid,
            shell_kind,
        })
    }
}

#[async_trait]
impl Backend for LocalPtyBackend {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let data = bytes.to_vec();
        match self.write_tx.try_send(data) {
            Ok(()) => Ok(()),
            Err(mpsc::error::TrySendError::Closed(_)) => {
                Err(SessionError::Backend("PTY writer thread closed".into()))
            }
            Err(mpsc::error::TrySendError::Full(data)) => {
                match tokio::time::timeout(
                    std::time::Duration::from_millis(50),
                    self.write_tx.send(data),
                )
                .await
                {
                    Ok(Ok(())) => Ok(()),
                    Ok(Err(_)) => Err(SessionError::Backend("PTY writer thread closed".into())),
                    Err(_) => Err(SessionError::Backend(
                        "PTY input buffer full; child process is not reading stdin".into(),
                    )),
                }
            }
        }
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
