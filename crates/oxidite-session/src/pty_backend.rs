//! Local PTY backend implementation with non-blocking Tokio worker offloading.

use super::{Backend, BackendEvent, Result, SessionError};
use async_trait::async_trait;
use oxidite_proto::TermSize;
use oxidite_pty::{PtySize, PtyWriter, spawn_in_directory};
use std::io::Write as _;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use tokio::sync::mpsc;

/// Upper bound on input bytes queued for the PTY writer thread. Input is accepted without ever
/// waiting (so the session actor stays responsive when the child stops reading stdin) until this
/// many bytes are pending; beyond that `write` fails loudly instead of growing without bound.
pub const MAX_QUEUED_INPUT_BYTES: usize = 16 * 1024 * 1024;

pub struct LocalPtyBackend {
    writer: Arc<Mutex<PtyWriter>>,
    write_tx: mpsc::UnboundedSender<Vec<u8>>,
    queued_input_bytes: Arc<AtomicUsize>,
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
        let (write_tx, mut write_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let queued_input_bytes = Arc::new(AtomicUsize::new(0));
        let writer_queued = Arc::clone(&queued_input_bytes);
        let mut raw_writer = writer
            .take_write_half()
            .ok_or_else(|| SessionError::Backend("PTY write half unavailable".into()))?;

        std::thread::Builder::new()
            .name("pty-writer-bridge".into())
            .spawn(move || {
                while let Some(bytes) = write_rx.blocking_recv() {
                    let charged = bytes.len().saturating_add(64);
                    let ok = raw_writer.write_all(&bytes).is_ok();
                    writer_queued.fetch_sub(charged, Ordering::AcqRel);
                    if !ok {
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
            queued_input_bytes,
            reader_rx: Some(rx),
            child_pid,
            shell_kind,
        })
    }
}

#[async_trait]
impl Backend for LocalPtyBackend {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        if bytes.is_empty() {
            return Ok(());
        }
        let charged = bytes.len().saturating_add(64);
        // Reserve `charged` bytes (including per-frame overhead) so tiny/empty frames cannot
        // bypass the 16 MiB bound on the unbounded writer channel.
        let mut queued = self.queued_input_bytes.load(Ordering::Acquire);
        let reserved = loop {
            let Some(total) = queued
                .checked_add(charged)
                .filter(|total| *total <= MAX_QUEUED_INPUT_BYTES)
            else {
                break false;
            };
            match self.queued_input_bytes.compare_exchange_weak(
                queued,
                total,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => break true,
                Err(current) => queued = current,
            }
        };
        if !reserved {
            return Err(SessionError::Backend(
                "PTY input buffer full; the program is not reading input, so this input was discarded"
                    .into(),
            ));
        }
        if self.write_tx.send(bytes.to_vec()).is_err() {
            self.queued_input_bytes.fetch_sub(charged, Ordering::AcqRel);
            return Err(SessionError::Backend("PTY writer thread closed".into()));
        }
        Ok(())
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

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn input_to_a_non_reading_child_is_queued_and_overflow_is_reported() {
        let mut backend =
            LocalPtyBackend::spawn(None, None, TermSize { rows: 24, cols: 80 }).unwrap();
        backend.write(b"stty -echo; sleep 3\n").await.unwrap();
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;

        // A 6 MB paste while the child is not reading must be accepted without blocking or loss.
        let chunk = vec![b'a'; 60_000];
        let started = std::time::Instant::now();
        for _ in 0..100 {
            backend
                .write(&chunk)
                .await
                .expect("queued input must not be dropped");
        }
        assert!(started.elapsed() < std::time::Duration::from_secs(1));

        // Past the byte cap the failure is an error, never a silent drop.
        let mut overflowed = false;
        for _ in 0..400 {
            if backend.write(&chunk).await.is_err() {
                overflowed = true;
                break;
            }
        }
        assert!(overflowed, "queue must stay bounded");
    }
}
