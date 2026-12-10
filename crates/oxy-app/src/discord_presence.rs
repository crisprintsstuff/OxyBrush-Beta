//! Opt-in Discord activity over local IPC. The worker has no project access.

use serde_json::{Value, json};
use std::io::{self, ErrorKind, Read, Write};
use std::sync::mpsc::{self, Receiver, Sender, TryRecvError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

const APPLICATION_ID: &str = "1580684273277473052";
const HANDSHAKE: u32 = 0;
const FRAME: u32 = 1;
const CLOSE: u32 = 2;
const PING: u32 = 3;
const PONG: u32 = 4;
const MAX_PACKET: usize = 64 * 1024;
const POLL: Duration = Duration::from_millis(100);
const WRITE_TIMEOUT: Duration = Duration::from_millis(200);

#[derive(Default)]
pub(crate) struct Presence {
    worker: Option<Worker>,
}

struct Worker {
    stop: Option<Sender<()>>,
    handle: JoinHandle<()>,
}

impl Presence {
    pub(crate) fn sync(&mut self, enabled: bool) {
        if self.worker.as_ref().is_some_and(|worker| worker.handle.is_finished())
            && let Some(worker) = self.worker.take()
        {
            let _ = worker.handle.join();
        }
        if !enabled {
            if let Some(worker) = &mut self.worker {
                worker.stop.take();
            }
        } else if self.worker.is_none() {
            let (stop, rx) = mpsc::channel();
            match thread::Builder::new().name("oxy-discord".into()).spawn(move || run(&rx)) {
                Ok(handle) => self.worker = Some(Worker { stop: Some(stop), handle }),
                Err(error) => log::debug!("Could not start Discord presence worker: {error}"),
            }
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        if let Some(Worker { stop, handle }) = self.worker.take() {
            drop(stop);
            // Give the worker time to clear the card before process exit.
            // The socket closes on exit even if the desktop client has stalled.
            let deadline = Instant::now() + WRITE_TIMEOUT + POLL;
            while !handle.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(5));
            }
            if handle.is_finished() {
                let _ = handle.join();
            }
        }
    }
}

fn running(stop: &Receiver<()>) -> bool {
    matches!(stop.try_recv(), Err(TryRecvError::Empty))
}

fn run(stop: &Receiver<()>) {
    while running(stop) {
        if let Some(mut stream) = connect() {
            session(&mut stream, stop);
        }
        if !matches!(stop.recv_timeout(Duration::from_secs(10)), Err(mpsc::RecvTimeoutError::Timeout)) {
            break;
        }
    }
}

#[cfg(unix)]
fn connect() -> Option<std::os::unix::net::UnixStream> {
    use std::path::PathBuf;
    let directories = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .into_iter()
        .filter_map(std::env::var_os)
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .chain(std::iter::once(PathBuf::from("/tmp")));
    for directory in directories {
        for dir in [directory.clone(), directory.join("app/com.discordapp.Discord")] {
            for i in 0..10 {
                if let Ok(stream) = std::os::unix::net::UnixStream::connect(dir.join(format!("discord-ipc-{i}")))
                    && stream.set_nonblocking(true).is_ok()
                {
                    return Some(stream);
                }
            }
        }
    }
    None
}

#[cfg(windows)]
use windows::connect;

#[cfg(windows)]
mod windows {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::windows::named_pipe::{ClientOptions, NamedPipeClient};
    use tokio::runtime::{Builder, Runtime};
    use tokio::time::timeout;

    const IO_POLL: Duration = Duration::from_millis(10);

    pub(super) struct DiscordPipe {
        client: NamedPipeClient,
        runtime: Runtime,
    }

    fn pipe_runtime() -> io::Result<Runtime> {
        Builder::new_current_thread().enable_io().enable_time().build()
    }

    pub(super) fn connect() -> Option<DiscordPipe> {
        let runtime = pipe_runtime().ok()?;
        let client = {
            let _guard = runtime.enter();
            (0..10).find_map(|i| ClientOptions::new().open(format!(r"\\.\pipe\discord-ipc-{i}")).ok())
        }?;
        Some(DiscordPipe { client, runtime })
    }

    impl Read for DiscordPipe {
        fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
            // A synchronous PIPE_NOWAIT read can report an idle pipe as EOF.
            // With overlapped I/O, the deadline leaves idle reads pending.
            self.runtime.block_on(async {
                timeout(IO_POLL, self.client.read(buffer)).await.unwrap_or_else(|_| Err(ErrorKind::WouldBlock.into()))
            })
        }
    }

    impl Write for DiscordPipe {
        fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
            self.runtime.block_on(async {
                timeout(IO_POLL, self.client.write(buffer)).await.unwrap_or_else(|_| Err(ErrorKind::WouldBlock.into()))
            })
        }

        fn flush(&mut self) -> io::Result<()> {
            self.runtime.block_on(self.client.flush())
        }
    }

    #[cfg(test)]
    #[test]
    fn discord_pipe_distinguishes_idle_reads_from_disconnects() {
        use tokio::net::windows::named_pipe::ServerOptions;

        const DEADLINE: Duration = Duration::from_secs(2);
        let path = format!(r"\\.\pipe\oxybrush-discord-test-{}", std::process::id());
        let runtime = pipe_runtime().unwrap();
        let (mut peer, client) = runtime.block_on(async {
            assert!(ClientOptions::new().open(&path).is_err());
            let peer = ServerOptions::new().first_pipe_instance(true).create(&path).unwrap();
            let client = ClientOptions::new().open(&path).unwrap();
            timeout(DEADLINE, peer.connect()).await.unwrap().unwrap();
            (peer, client)
        });
        let mut app = DiscordPipe { client, runtime };
        let mut frames = Frames::default();
        assert!(frames.read(&mut app).unwrap().is_none());

        let mut packet = Vec::new();
        send(&mut packet, PING, b"test nonce").unwrap();
        app.runtime.block_on(async {
            timeout(DEADLINE, async {
                peer.write_all(&packet).await?;
                app.client.readable().await
            })
            .await
            .unwrap()
            .unwrap();
        });
        assert_eq!(frames.read(&mut app).unwrap(), Some((PING, b"test nonce".to_vec())));

        send(&mut app, PONG, b"test nonce").unwrap();
        let mut reply = vec![0; packet.len()];
        app.runtime.block_on(async { timeout(DEADLINE, peer.read_exact(&mut reply)).await }).unwrap().unwrap();
        packet[..4].copy_from_slice(&PONG.to_le_bytes());
        assert_eq!(reply, packet);

        drop(peer);
        let deadline = Instant::now() + DEADLINE;
        loop {
            match frames.read(&mut app) {
                Err(error) if matches!(error.kind(), ErrorKind::UnexpectedEof | ErrorKind::BrokenPipe) => break,
                Ok(None) if Instant::now() < deadline => {}
                result => panic!("expected a disconnected pipe, got {result:?}"),
            }
        }
    }
}

fn activity(enabled: bool) -> Value {
    let activity = if enabled {
        json!({
            "type": 0,
            "details": "Sculpting in OxyBrush Beta",
            "assets": {"large_image": "oxybrush_beta", "large_text": "OxyBrush Beta"}
        })
    } else {
        Value::Null
    };
    json!({
        "cmd": "SET_ACTIVITY",
        "nonce": if enabled { "oxybrush-show" } else { "oxybrush-clear" },
        "args": {"pid": std::process::id(), "activity": activity}
    })
}

fn session(stream: &mut (impl Read + Write), stop: &Receiver<()>) {
    let hello = json!({"v": 1, "client_id": APPLICATION_ID}).to_string();
    if send(stream, HANDSHAKE, hello.as_bytes()).is_err() {
        return;
    }
    let mut input = Frames::default();
    let mut announced = false;
    let ready_by = Instant::now() + Duration::from_secs(3);
    while running(stop) && (announced || Instant::now() < ready_by) {
        match input.read(stream) {
            Ok(Some((PING, data))) => {
                if send(stream, PONG, &data).is_err() {
                    break;
                }
            }
            Ok(Some((FRAME, data))) => {
                let Ok(message) = serde_json::from_slice::<Value>(&data) else { break };
                match message.get("evt").and_then(Value::as_str) {
                    Some("READY") if !announced && running(stop) => {
                        if send(stream, FRAME, activity(true).to_string().as_bytes()).is_err() {
                            break;
                        }
                        announced = true;
                    }
                    Some("ERROR") => break,
                    _ => {}
                }
            }
            Ok(Some((CLOSE, _))) | Err(_) => return,
            Ok(Some(_)) => {}
            Ok(None) => {
                if !matches!(stop.recv_timeout(POLL), Err(mpsc::RecvTimeoutError::Timeout)) {
                    break;
                }
            }
        }
    }
    if announced {
        let _ = send(stream, FRAME, activity(false).to_string().as_bytes());
    }
}

fn send(stream: &mut impl Write, opcode: u32, data: &[u8]) -> io::Result<()> {
    let mut packet = Vec::with_capacity(8 + data.len());
    packet.extend_from_slice(&opcode.to_le_bytes());
    packet.extend_from_slice(&(data.len() as u32).to_le_bytes());
    packet.extend_from_slice(data);
    let deadline = Instant::now() + WRITE_TIMEOUT;
    let mut pending = packet.as_slice();
    while !pending.is_empty() {
        match stream.write(pending) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => pending = &pending[count..],
            Err(error) if error.kind() == ErrorKind::WouldBlock && Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Err(error) if error.kind() == ErrorKind::Interrupted && Instant::now() < deadline => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

#[derive(Default)]
struct Frames {
    pending: Vec<u8>,
}

impl Frames {
    fn read(&mut self, stream: &mut impl Read) -> io::Result<Option<(u32, Vec<u8>)>> {
        loop {
            if self.pending.len() >= 8 {
                let opcode = u32::from_le_bytes(self.pending[..4].try_into().unwrap());
                let len = u32::from_le_bytes(self.pending[4..8].try_into().unwrap()) as usize;
                if len > MAX_PACKET {
                    return Err(ErrorKind::InvalidData.into());
                }
                if self.pending.len() >= len + 8 {
                    let data = self.pending[8..8 + len].to_vec();
                    self.pending.drain(..8 + len);
                    return Ok(Some((opcode, data)));
                }
            }
            let mut buffer = [0; 4096];
            match stream.read(&mut buffer) {
                Ok(0) => return Err(ErrorKind::UnexpectedEof.into()),
                Ok(count) => self.pending.extend_from_slice(&buffer[..count]),
                Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {
                    return Ok(None);
                }
                Err(error) => return Err(error),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_bound_incoming_payloads() {
        let mut too_large = [0; 8];
        too_large[4..].copy_from_slice(&((MAX_PACKET + 1) as u32).to_le_bytes());
        let result = Frames::default().read(&mut too_large.as_slice());
        assert_eq!(result.unwrap_err().kind(), ErrorKind::InvalidData);
    }

    #[cfg(unix)]
    #[test]
    fn discord_session_waits_for_ready_then_publishes_and_clears() {
        use std::os::unix::net::UnixStream;

        let (mut app, mut peer) = UnixStream::pair().unwrap();
        app.set_nonblocking(true).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let (stop, rx) = mpsc::channel();
        let worker = thread::spawn(move || session(&mut app, &rx));
        let mut frames = Frames::default();
        let (op, hello) = frames.read(&mut peer).unwrap().unwrap();
        assert_eq!(op, HANDSHAKE);
        assert_eq!(serde_json::from_slice::<Value>(&hello).unwrap()["client_id"], APPLICATION_ID);
        send(&mut peer, PING, b"test nonce").unwrap();
        assert_eq!(frames.read(&mut peer).unwrap().unwrap(), (PONG, b"test nonce".to_vec()));
        send(&mut peer, FRAME, br#"{"evt":"READY"}"#).unwrap();
        let (op, payload) = frames.read(&mut peer).unwrap().unwrap();
        assert_eq!(op, FRAME);
        assert_eq!(serde_json::from_slice::<Value>(&payload).unwrap(), activity(true));
        drop(stop);
        let (op, payload) = frames.read(&mut peer).unwrap().unwrap();
        assert_eq!(op, FRAME);
        assert_eq!(serde_json::from_slice::<Value>(&payload).unwrap(), activity(false));
        worker.join().unwrap();
    }
}
