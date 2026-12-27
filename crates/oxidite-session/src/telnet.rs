//! Telnet client backend (RFC 854). Nothing is encrypted: the app says so before connecting.

use crate::{Backend, BackendEvent, Result, SessionError};
use async_trait::async_trait;
use oxidite_proto::TermSize;
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::net::tcp::{OwnedReadHalf, OwnedWriteHalf};
use tokio::sync::{mpsc, watch};
use tokio::task::AbortHandle;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);

const SE: u8 = 240;
const SB: u8 = 250;
const WILL: u8 = 251;
const WONT: u8 = 252;
const DO: u8 = 253;
const DONT: u8 = 254;
const IAC: u8 = 255;

const OPT_BINARY: u8 = 0;
const OPT_ECHO: u8 = 1;
const OPT_SGA: u8 = 3;
const OPT_TTYPE: u8 = 24;
const OPT_NAWS: u8 = 31;

/// Longest subnegotiation kept; the ones answered here are two bytes.
const MAX_SUBNEGOTIATION: usize = 64;

#[derive(Debug, Default, Clone, Copy)]
enum State {
    #[default]
    Data,
    Iac,
    Verb(u8),
    Sub,
    SubIac,
}

/// Splits the incoming stream into screen output and replies to the server. Keeps its state
/// between reads, so a command cut in half by the network is still understood.
#[derive(Debug)]
struct Protocol {
    state: State,
    sub: Vec<u8>,
    /// Options we have said WILL to, and options we have said DO to.
    will: [bool; 256],
    wanted: [bool; 256],
    after_cr: bool,
    size: TermSize,
}

impl Protocol {
    fn new(size: TermSize) -> Self {
        Self {
            state: State::Data,
            sub: Vec::new(),
            will: [false; 256],
            wanted: [false; 256],
            after_cr: false,
            size,
        }
    }

    fn receive(&mut self, input: &[u8], output: &mut Vec<u8>, reply: &mut Vec<u8>) {
        for &byte in input {
            match self.state {
                State::Data if byte == IAC => self.state = State::Iac,
                State::Data => self.data(byte, output),
                State::Iac => match byte {
                    IAC => {
                        self.data(IAC, output);
                        self.state = State::Data;
                    }
                    WILL | WONT | DO | DONT => self.state = State::Verb(byte),
                    SB => {
                        self.sub.clear();
                        self.state = State::Sub;
                    }
                    _ => self.state = State::Data,
                },
                State::Verb(verb) => {
                    self.option(verb, byte, reply);
                    self.state = State::Data;
                }
                State::Sub if byte == IAC => self.state = State::SubIac,
                State::Sub => self.push_sub(byte),
                State::SubIac if byte == SE => {
                    self.subnegotiation(reply);
                    self.state = State::Data;
                }
                State::SubIac => {
                    self.push_sub(byte);
                    self.state = State::Sub;
                }
            }
        }
    }

    fn data(&mut self, byte: u8, output: &mut Vec<u8>) {
        // A bare carriage return arrives as CR NUL.
        if !(self.after_cr && byte == 0) {
            output.push(byte);
        }
        self.after_cr = byte == b'\r';
    }

    fn push_sub(&mut self, byte: u8) {
        if self.sub.len() < MAX_SUBNEGOTIATION {
            self.sub.push(byte);
        }
    }

    /// Answers only when something changes, so two ends cannot reply to each other forever.
    fn option(&mut self, verb: u8, opt: u8, reply: &mut Vec<u8>) {
        let slot = usize::from(opt);
        match verb {
            DO => {
                let ours = matches!(opt, OPT_BINARY | OPT_SGA | OPT_TTYPE | OPT_NAWS);
                if !ours {
                    reply.extend([IAC, WONT, opt]);
                } else if !self.will[slot] {
                    self.will[slot] = true;
                    reply.extend([IAC, WILL, opt]);
                    if opt == OPT_NAWS {
                        self.window_size(reply);
                    }
                }
            }
            DONT => {
                if std::mem::take(&mut self.will[slot]) {
                    reply.extend([IAC, WONT, opt]);
                }
            }
            WILL => {
                let theirs = matches!(opt, OPT_BINARY | OPT_ECHO | OPT_SGA);
                if !theirs {
                    reply.extend([IAC, DONT, opt]);
                } else if !self.wanted[slot] {
                    self.wanted[slot] = true;
                    reply.extend([IAC, DO, opt]);
                }
            }
            _ => {
                if std::mem::take(&mut self.wanted[slot]) {
                    reply.extend([IAC, DONT, opt]);
                }
            }
        }
    }

    fn subnegotiation(&mut self, reply: &mut Vec<u8>) {
        // TERMINAL-TYPE SEND
        if self.sub == [OPT_TTYPE, 1] {
            reply.extend([IAC, SB, OPT_TTYPE, 0]);
            reply.extend_from_slice(b"XTERM-256COLOR");
            reply.extend([IAC, SE]);
        }
    }

    fn window_size(&self, reply: &mut Vec<u8>) {
        if !self.will[usize::from(OPT_NAWS)] {
            return;
        }
        reply.extend([IAC, SB, OPT_NAWS]);
        for value in [self.size.cols, self.size.rows] {
            for byte in value.to_be_bytes() {
                reply.push(byte);
                if byte == IAC {
                    reply.push(IAC);
                }
            }
        }
        reply.extend([IAC, SE]);
    }

    /// Keyboard input as sent on the wire.
    fn encode(&self, input: &[u8]) -> Vec<u8> {
        let binary = self.will[usize::from(OPT_BINARY)];
        let mut out = Vec::with_capacity(input.len() + 4);
        for (index, &byte) in input.iter().enumerate() {
            out.push(byte);
            if byte == IAC {
                out.push(IAC);
            } else if byte == b'\r' && !binary && input.get(index + 1) != Some(&b'\n') {
                out.push(0);
            }
        }
        out
    }
}

pub struct TelnetBackend {
    input: mpsc::Sender<Vec<u8>>,
    resize: watch::Sender<TermSize>,
    events: Option<mpsc::Receiver<BackendEvent>>,
    task: AbortHandle,
}

impl TelnetBackend {
    /// # Errors
    /// Returns a message for the user when the host cannot be reached.
    pub async fn connect(
        host: &str,
        port: u16,
        size: TermSize,
    ) -> std::result::Result<Self, String> {
        let plain = |c: char| !c.is_whitespace() && !c.is_control();
        if host.is_empty() || host.len() > 253 || !host.chars().all(plain) || port == 0 {
            return Err("Enter a valid Telnet host and port".into());
        }
        let stream = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect((host, port)))
            .await
            .map_err(|_| format!("Telnet connection to {host}:{port} timed out"))?
            .map_err(|e| format!("Telnet connection to {host}:{port} failed: {e}"))?;
        let _ = stream.set_nodelay(true);

        let (input_tx, input_rx) = mpsc::channel(128);
        let (resize_tx, resize_rx) = watch::channel(size);
        let (event_tx, event_rx) = mpsc::channel(128);
        let task = tokio::spawn(run(stream, size, input_rx, resize_rx, event_tx)).abort_handle();
        Ok(Self {
            input: input_tx,
            resize: resize_tx,
            events: Some(event_rx),
            task,
        })
    }
}

async fn run(
    stream: TcpStream,
    size: TermSize,
    input: mpsc::Receiver<Vec<u8>>,
    resize: watch::Receiver<TermSize>,
    events: mpsc::Sender<BackendEvent>,
) {
    let (reader, writer) = stream.into_split();
    let protocol = parking_lot::Mutex::new(Protocol::new(size));
    let (reply_tx, reply_rx) = mpsc::channel(16);
    // Separate halves: a screen that is slow to take output must not hold up typing.
    let code = tokio::select! {
        code = read_loop(reader, &protocol, reply_tx, &events) => code,
        code = write_loop(writer, &protocol, input, resize, reply_rx) => code,
    };
    let _ = events.send(BackendEvent::Exited(code)).await;
}

async fn read_loop(
    mut reader: OwnedReadHalf,
    protocol: &parking_lot::Mutex<Protocol>,
    replies: mpsc::Sender<Vec<u8>>,
    events: &mpsc::Sender<BackendEvent>,
) -> Option<i32> {
    let mut buf = vec![0u8; 8192];
    loop {
        let read = match reader.read(&mut buf).await {
            Ok(0) => return Some(0),
            Ok(n) => n,
            Err(_) => return None,
        };
        let (mut output, mut reply) = (Vec::new(), Vec::new());
        protocol
            .lock()
            .receive(&buf[..read], &mut output, &mut reply);
        if !reply.is_empty() && replies.send(reply).await.is_err() {
            return None;
        }
        if !output.is_empty() && events.send(BackendEvent::Output(output)).await.is_err() {
            return None;
        }
    }
}

async fn write_loop(
    mut writer: OwnedWriteHalf,
    protocol: &parking_lot::Mutex<Protocol>,
    mut input: mpsc::Receiver<Vec<u8>>,
    mut resize: watch::Receiver<TermSize>,
    mut replies: mpsc::Receiver<Vec<u8>>,
) -> Option<i32> {
    loop {
        let bytes = tokio::select! {
            Some(reply) = replies.recv() => reply,
            Some(typed) = input.recv() => protocol.lock().encode(&typed),
            Ok(()) = resize.changed() => {
                let mut protocol = protocol.lock();
                protocol.size = *resize.borrow_and_update();
                let mut out = Vec::new();
                protocol.window_size(&mut out);
                out
            }
            else => return None,
        };
        if writer.write_all(&bytes).await.is_err() {
            return None;
        }
    }
}

#[async_trait]
impl Backend for TelnetBackend {
    async fn write(&mut self, bytes: &[u8]) -> Result<()> {
        self.input
            .send(bytes.to_vec())
            .await
            .map_err(|_| SessionError::ChannelSend)
    }

    async fn resize(&mut self, size: TermSize) -> Result<()> {
        let _ = self.resize.send(size);
        Ok(())
    }

    fn events(&mut self) -> mpsc::Receiver<BackendEvent> {
        self.events.take().expect("events() called more than once")
    }

    async fn kill(&mut self) -> Result<()> {
        self.task.abort();
        Ok(())
    }
}

impl Drop for TelnetBackend {
    fn drop(&mut self) {
        self.task.abort();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    const SIZE: TermSize = TermSize { cols: 80, rows: 24 };

    fn feed(protocol: &mut Protocol, input: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let (mut output, mut reply) = (Vec::new(), Vec::new());
        protocol.receive(input, &mut output, &mut reply);
        (output, reply)
    }

    #[test]
    fn negotiates_across_split_reads_without_looping() {
        let mut protocol = Protocol::new(SIZE);
        assert_eq!(feed(&mut protocol, &[b'a', IAC]), (b"a".to_vec(), vec![]));
        assert_eq!(feed(&mut protocol, &[DO]), (vec![], vec![]));
        let (output, reply) = feed(&mut protocol, &[OPT_NAWS, b'b']);
        assert_eq!(output, b"b");
        assert_eq!(
            reply,
            [
                IAC, WILL, OPT_NAWS, IAC, SB, OPT_NAWS, 0, 80, 0, 24, IAC, SE
            ]
        );
        assert!(feed(&mut protocol, &[IAC, DO, OPT_NAWS]).1.is_empty());
        assert_eq!(
            feed(&mut protocol, &[IAC, WILL, OPT_ECHO, IAC, DO, 39]).1,
            [IAC, DO, OPT_ECHO, IAC, WONT, 39]
        );
        let (_, reply) = feed(&mut protocol, &[IAC, SB, OPT_TTYPE, 1, IAC, SE]);
        assert!(reply.ends_with(&[b'R', IAC, SE]));
    }

    #[test]
    fn escapes_iac_and_carriage_returns() {
        let mut protocol = Protocol::new(SIZE);
        assert_eq!(protocol.encode(&[b'\r', IAC]), [b'\r', 0, IAC, IAC]);
        assert_eq!(protocol.encode(b"\r\n"), b"\r\n");
        assert_eq!(feed(&mut protocol, &[b'\r', 0, IAC, IAC]).0, [b'\r', IAC]);
    }

    #[tokio::test]
    async fn talks_to_a_server_and_reports_the_close() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            socket.write_all(b"login: ").await.unwrap();
            let mut typed = [0u8; 4];
            socket.read_exact(&mut typed).await.unwrap();
            typed
        });

        let mut backend = TelnetBackend::connect("127.0.0.1", port, SIZE)
            .await
            .unwrap();
        let mut events = backend.events();
        assert!(matches!(
            events.recv().await,
            Some(BackendEvent::Output(text)) if text == b"login: "
        ));
        backend.write(b"me\r").await.unwrap();
        assert_eq!(server.await.unwrap(), *b"me\r\0");
        assert!(matches!(
            events.recv().await,
            Some(BackendEvent::Exited(Some(0)))
        ));
    }
}
