//! Discord Rich Presence, spoken straight to Discord's local socket (a named pipe on Windows, a Unix socket elsewhere).
//! The page sends a ready-made activity, so it is passed on as it is, after the same clean-up the Electron build did.
//! A thread keeps the connection: it reconnects every 10 seconds while Discord isn't there, and sends the latest
//! activity as soon as it is.

use std::{
    io::{self, Read, Write},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::Duration,
};

use serde_json::{json, Map, Value};

const CLIENT_ID: &str = "1261305104397500437";
const RECONNECT: Duration = Duration::from_secs(10);
const OP_HANDSHAKE: u32 = 0;
const OP_FRAME: u32 = 1;
const OP_CLOSE: u32 = 2;
const OP_PING: u32 = 3;
const OP_PONG: u32 = 4;

pub struct Rpc {
    tx: Sender<Value>,
}

impl Rpc {
    pub fn start() -> Self {
        let (tx, rx) = mpsc::channel();
        if let Err(error) = thread::Builder::new().name("discord-rpc".into()).spawn(move || run(rx)) {
            log::error!("Could not start the Discord RPC thread: {error}");
        }
        Self { tx }
    }

    /// Queues an activity. Never waits for Discord.
    pub fn set_activity(&self, activity: Value) {
        let _ = self.tx.send(clean(activity));
    }
}

/// Drops everything empty (null, false, 0, "", empty lists and objects), as the Electron build's library did.
fn clean(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let cleaned: Map<String, Value> = map
                .into_iter()
                .map(|(key, value)| (key, clean(value)))
                .filter(|(_, value)| !is_empty(value))
                .collect();
            Value::Object(cleaned)
        }
        Value::Array(items) => Value::Array(items.into_iter().map(clean).filter(|v| !is_empty(v)).collect()),
        other => other,
    }
}

fn is_empty(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::Bool(b) => !b,
        Value::Number(n) => n.as_f64() == Some(0.0),
        Value::String(s) => s.is_empty(),
        Value::Array(a) => a.is_empty(),
        Value::Object(o) => o.is_empty(),
    }
}

fn run(rx: Receiver<Value>) {
    let mut latest: Option<Value> = None;
    let mut sent = true;
    let mut conn: Option<Conn> = None;
    let mut announced_missing = false;

    loop {
        if conn.is_none() {
            match Conn::connect() {
                Ok(connected) => {
                    log::info!("Discord RPC ready");
                    announced_missing = false;
                    conn = Some(connected);
                    sent = false;
                }
                Err(error) => {
                    if !announced_missing {
                        log::info!("Discord RPC not available: {error}");
                        announced_missing = true;
                    }
                }
            }
        }

        if let (Some(c), Some(activity), false) = (conn.as_mut(), latest.as_ref(), sent) {
            match c.set_activity(activity) {
                Ok(()) => sent = true,
                Err(error) => {
                    log::info!("Disconnected from Discord RPC: {error}");
                    conn = None;
                }
            }
        }

        // Connected and nothing to send: sleep until the page has something. Not connected: look for Discord again soon.
        let wait = if conn.is_some() { Duration::from_secs(3600) } else { RECONNECT };
        match rx.recv_timeout(wait) {
            Ok(activity) => {
                latest = Some(activity);
                sent = false;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

trait Pipe: Read + Write + Send {}
impl<T: Read + Write + Send> Pipe for T {}

struct Conn {
    pipe: Box<dyn Pipe>,
    nonce: u64,
}

impl Conn {
    fn connect() -> io::Result<Self> {
        let mut pipe = open_pipe()?;
        write_frame(&mut pipe, OP_HANDSHAKE, &json!({ "v": 1, "client_id": CLIENT_ID }))?;
        let (op, reply) = read_frame(&mut pipe)?;
        if op != OP_FRAME || reply["evt"] != "READY" {
            return Err(io::Error::other(format!("Discord did not accept the handshake: {reply}")));
        }
        Ok(Self { pipe, nonce: 0 })
    }

    fn set_activity(&mut self, activity: &Value) -> io::Result<()> {
        self.nonce += 1;
        let nonce = format!("harmony-{}", self.nonce);
        let request = json!({
            "cmd": "SET_ACTIVITY",
            "args": { "pid": std::process::id(), "activity": activity },
            "nonce": nonce,
        });
        write_frame(&mut self.pipe, OP_FRAME, &request)?;

        loop {
            let (op, reply) = read_frame(&mut self.pipe)?;
            match op {
                OP_PING => write_frame(&mut self.pipe, OP_PONG, &reply)?,
                OP_CLOSE => return Err(io::Error::other("Discord closed the connection")),
                OP_FRAME if reply["nonce"] == nonce.as_str() => {
                    if reply["evt"] == "ERROR" {
                        log::warn!("Discord refused the activity: {}", reply["data"]);
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
    }
}

fn write_frame(pipe: &mut dyn Write, op: u32, payload: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(payload)?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    pipe.write_all(&frame)?;
    pipe.flush()
}

fn read_frame(pipe: &mut dyn Read) -> io::Result<(u32, Value)> {
    let mut header = [0u8; 8];
    pipe.read_exact(&mut header)?;
    let op = u32::from_le_bytes(header[0..4].try_into().expect("4 bytes"));
    let len = u32::from_le_bytes(header[4..8].try_into().expect("4 bytes")) as usize;
    if len > 1 << 20 {
        return Err(io::Error::other("Discord sent a frame that is too large"));
    }
    let mut body = vec![0u8; len];
    pipe.read_exact(&mut body)?;
    Ok((op, serde_json::from_slice(&body).unwrap_or(Value::Null)))
}

#[cfg(windows)]
fn open_pipe() -> io::Result<Box<dyn Pipe>> {
    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for i in 0..10 {
        match std::fs::OpenOptions::new().read(true).write(true).open(format!(r"\\.\pipe\discord-ipc-{i}")) {
            Ok(file) => return Ok(Box::new(file)),
            Err(error) => last = error,
        }
    }
    Err(last)
}

#[cfg(unix)]
fn open_pipe() -> io::Result<Box<dyn Pipe>> {
    use std::{env, os::unix::net::UnixStream, path::PathBuf};

    let mut roots: Vec<PathBuf> = ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"]
        .iter()
        .filter_map(|name| env::var_os(name).map(PathBuf::from))
        .collect();
    roots.push(PathBuf::from("/tmp"));

    // Discord installed as a Flatpak or a Snap keeps its socket in a folder of its own.
    let mut dirs = Vec::new();
    for root in roots {
        dirs.push(root.clone());
        dirs.push(root.join("app/com.discordapp.Discord"));
        dirs.push(root.join("snap.discord"));
    }

    let mut last = io::Error::from(io::ErrorKind::NotFound);
    for dir in dirs {
        for i in 0..10 {
            match UnixStream::connect(dir.join(format!("discord-ipc-{i}"))) {
                Ok(stream) => return Ok(Box::new(stream)),
                Err(error) => last = error,
            }
        }
    }
    Err(last)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clean_drops_empty_values_like_the_electron_build() {
        let activity = json!({
            "type": 2,
            "instance": true,
            "details": "Song",
            "state": "",
            "assets": { "large_image": "https://x/y.jpg", "small_image": null },
            "timestamps": { "start": 0, "end": 0 },
            "buttons": [],
        });
        assert_eq!(
            clean(activity),
            json!({ "type": 2, "instance": true, "details": "Song", "assets": { "large_image": "https://x/y.jpg" } })
        );
    }

    #[test]
    fn frames_round_trip() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, OP_FRAME, &json!({ "cmd": "SET_ACTIVITY" })).unwrap();
        assert_eq!(&bytes[..4], &1u32.to_le_bytes());
        let (op, value) = read_frame(&mut bytes.as_slice()).unwrap();
        assert_eq!((op, value), (OP_FRAME, json!({ "cmd": "SET_ACTIVITY" })));
    }

    #[test]
    fn oversized_frames_are_refused() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&1u32.to_le_bytes());
        bytes.extend_from_slice(&(2u32 << 20).to_le_bytes());
        assert!(read_frame(&mut bytes.as_slice()).is_err());
    }
}
