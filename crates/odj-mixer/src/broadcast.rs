//! Broadcasting the live mix to an Icecast or SHOUTcast server, as MP3:
//! the main output's finished mix (see `routing::MasterTap`) is encoded
//! by an `ffmpeg` process and sent on to the server, from a background
//! thread, until stopped. A dropped connection (or a server refusing
//! one) is retried every [`RETRY_AFTER`] for as long as it's on, the mix
//! meanwhile thrown away rather than piling up, so it resumes live.
//!
//! `ffmpeg` (with LAME, as every common build has) does the encoding
//! only; talking to the server is done here. MP3 is the one format both
//! kinds of server take.
//!
//! - Icecast: an HTTP `PUT` to the mount point, the source user and
//!   password as Basic auth — or, for a server too old to take `PUT`,
//!   the `SOURCE` method it used before.
//! - SHOUTcast: the v1 source protocol, which v2 (DNAS) takes too: the
//!   password on the port after the listeners' one, then `icy-` headers.

use std::io::{BufReader, Read, Write};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use odj_core::memory::{BroadcastServer, BroadcastSettings};
use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Split};

use crate::routing::MasterTap;

/// How long to wait before trying again after a failed or dropped
/// connection.
pub const RETRY_AFTER: Duration = Duration::from_secs(5);
/// Connecting, and each step of the handshake, gives up after this.
const TIMEOUT: Duration = Duration::from_secs(10);
/// How much of the mix can wait to be encoded, in seconds: the encoder
/// keeps up in real time, so this only covers a hiccup.
const BUFFER_SECS: usize = 2;
/// The longest stopping waits for the connection to close.
const STOP_WAIT: Duration = Duration::from_secs(1);
/// How often the feeding thread looks for more of the mix, or a stop.
const POLL: Duration = Duration::from_millis(10);

/// Where a broadcast is at, for the screen.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Connecting,
    /// Connected and sending, since then.
    OnAir { since: Instant },
    /// The last attempt failed (or the connection dropped) with this;
    /// trying again [`RETRY_AFTER`] after `at`.
    Retrying { error: String, at: Instant },
}

/// A broadcast in progress, until [`stop`](Self::stop)ped or dropped.
pub struct Broadcast {
    rate: u32,
    tap: MasterTap,
    stop: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
    sent: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl Broadcast {
    /// Starts broadcasting what `tap` receives — interleaved stereo at
    /// `rate` — as `settings` say.
    pub fn start(settings: BroadcastSettings, rate: u32, tap: MasterTap) -> Self {
        let (prod, cons) = HeapRb::<f32>::new(rate as usize * 2 * BUFFER_SECS).split();
        *tap.lock().unwrap_or_else(|e| e.into_inner()) = Some(prod);
        let stop = Arc::new(AtomicBool::new(false));
        let state = Arc::new(Mutex::new(State::Connecting));
        let sent = Arc::new(AtomicU64::new(0));
        let (stop2, state2, sent2) = (stop.clone(), state.clone(), sent.clone());
        let thread = std::thread::Builder::new()
            .name("odj-broadcast".into())
            .spawn(move || run(&settings, rate, cons, &stop2, &state2, &sent2))
            .expect("spawns the broadcast thread");
        Self { rate, tap, stop, state, sent, thread: Some(thread) }
    }

    /// The sample rate it was started at: the main output's, which can
    /// change when that's reopened, needing a restart to follow.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    pub fn state(&self) -> State {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Encoded bytes sent to the server so far, over every connection.
    pub fn sent(&self) -> u64 {
        self.sent.load(Ordering::Relaxed)
    }

    /// Stops and waits for the connection to close.
    pub fn stop(mut self) {
        self.shut_down();
    }

    /// Waits for the thread at most [`STOP_WAIT`]: once on air it sees
    /// the stop within a few milliseconds and closes the connection, but
    /// mid-connect it can be stuck for up to [`TIMEOUT`], and the screen
    /// shouldn't be. It then finishes on its own, sending nothing more:
    /// the tap is already gone.
    fn shut_down(&mut self) {
        self.tap.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.stop.store(true, Ordering::Relaxed);
        let Some(t) = self.thread.take() else { return };
        let deadline = Instant::now() + STOP_WAIT;
        while !t.is_finished() && Instant::now() < deadline {
            std::thread::sleep(POLL);
        }
        if t.is_finished() {
            let _ = t.join();
        }
    }
}

impl Drop for Broadcast {
    fn drop(&mut self) {
        self.shut_down();
    }
}

fn set(state: &Mutex<State>, s: State) {
    *state.lock().unwrap_or_else(|e| e.into_inner()) = s;
}

/// The broadcast thread: one session after another until stopped,
/// waiting [`RETRY_AFTER`] between them while throwing the mix away.
fn run(
    settings: &BroadcastSettings,
    rate: u32,
    mut cons: ringbuf::HeapCons<f32>,
    stop: &AtomicBool,
    state: &Mutex<State>,
    sent: &Arc<AtomicU64>,
) {
    let mut scratch = vec![0.0f32; 4096];
    while !stop.load(Ordering::Relaxed) {
        set(state, State::Connecting);
        let error = match session(settings, rate, &mut cons, stop, state, sent) {
            Ok(()) => return,
            Err(e) => e,
        };
        crate::log::log(&format!("Broadcast: {error}"));
        let at = Instant::now();
        set(state, State::Retrying { error, at });
        while !stop.load(Ordering::Relaxed) && at.elapsed() < RETRY_AFTER {
            while cons.pop_slice(&mut scratch) > 0 {}
            std::thread::sleep(POLL * 10);
        }
    }
}

/// One connection: connect, start the encoder, and feed it until
/// stopped (`Ok`) or something fails (`Err`, to retry).
fn session(
    settings: &BroadcastSettings,
    rate: u32,
    cons: &mut ringbuf::HeapCons<f32>,
    stop: &AtomicBool,
    state: &Mutex<State>,
    sent: &Arc<AtomicU64>,
) -> Result<(), String> {
    let sock = connect(settings)?;
    let mut encoder = Encoder::start(rate, settings.bitrate, sock.try_clone().map_err(|e| e.to_string())?, sent)?;
    // What piled up while connecting is stale by now: start live.
    let mut buf = vec![0.0f32; 4096];
    while cons.pop_slice(&mut buf) > 0 {}
    set(state, State::OnAir { since: Instant::now() });
    let mut bytes = Vec::with_capacity(buf.len() * 4);
    let result = loop {
        if stop.load(Ordering::Relaxed) {
            break Ok(());
        }
        if let Some(e) = encoder.failed() {
            break Err(e);
        }
        let n = cons.pop_slice(&mut buf);
        if n == 0 {
            std::thread::sleep(POLL);
            continue;
        }
        bytes.clear();
        bytes.extend(buf[..n].iter().flat_map(|s| s.to_le_bytes()));
        if let Err(e) = encoder.write(&bytes) {
            break Err(e);
        }
    };
    encoder.finish();
    let _ = sock.shutdown(Shutdown::Both);
    result
}

/// `ffmpeg` turning raw float samples into MP3, a thread copying its
/// output to the server as it comes.
struct Encoder {
    child: Child,
    copier: Option<JoinHandle<()>>,
    /// Set by the copier when the server stops taking the stream.
    error: Arc<Mutex<Option<String>>>,
}

impl Encoder {
    fn start(rate: u32, bitrate: u32, mut sock: TcpStream, sent: &Arc<AtomicU64>) -> Result<Self, String> {
        let mut child = Command::new("ffmpeg")
            .args(["-hide_banner", "-loglevel", "error", "-f", "f32le", "-ar", &rate.to_string(), "-ac", "2", "-i", "pipe:0"])
            .args(["-c:a", "libmp3lame", "-b:a", &format!("{bitrate}k"), "-f", "mp3", "pipe:1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run ffmpeg, which encodes the stream: {e}"))?;
        let mut out = child.stdout.take().expect("stdout was piped");
        let error = Arc::new(Mutex::new(None));
        let error2 = error.clone();
        let sent = sent.clone();
        let copier = std::thread::spawn(move || {
            let mut chunk = [0u8; 4096];
            loop {
                match out.read(&mut chunk) {
                    Ok(0) => return,
                    Ok(n) => {
                        if let Err(e) = sock.write_all(&chunk[..n]) {
                            *error2.lock().unwrap_or_else(|e| e.into_inner()) = Some(format!("the server stopped taking the stream: {e}"));
                            return;
                        }
                        sent.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(_) => return,
                }
            }
        });
        Ok(Self { child, copier: Some(copier), error })
    }

    fn failed(&mut self) -> Option<String> {
        if let Some(e) = self.error.lock().unwrap_or_else(|e| e.into_inner()).take() {
            return Some(e);
        }
        match self.child.try_wait() {
            Ok(Some(status)) => Some(format!("the encoder stopped ({status}){}", self.stderr())),
            _ => None,
        }
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        let stdin = self.child.stdin.as_mut().expect("stdin is open until finish");
        stdin.write_all(bytes).map_err(|e| self.failed().unwrap_or_else(|| format!("the encoder stopped: {e}")))
    }

    /// What the encoder said, if anything, for an error message.
    fn stderr(&mut self) -> String {
        let mut text = String::new();
        if let Some(err) = self.child.stderr.take() {
            let _ = BufReader::new(err).take(2000).read_to_string(&mut text);
        }
        let last = text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        if last.is_empty() { last } else { format!(": {last}") }
    }

    fn finish(mut self) {
        drop(self.child.stdin.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
        if let Some(t) = self.copier.take() {
            let _ = t.join();
        }
    }
}

/// Connects and hands over the stream's details; what's returned is
/// ready to take MP3 data.
fn connect(settings: &BroadcastSettings) -> Result<TcpStream, String> {
    match settings.server {
        BroadcastServer::Icecast => {
            let sock = open(&settings.host, settings.port)?;
            match icecast_handshake(&sock, settings, "PUT") {
                // Older Icecast (before 2.4) knows only `SOURCE`.
                Err(Refused::Method(_)) => {
                    let sock = open(&settings.host, settings.port)?;
                    icecast_handshake(&sock, settings, "SOURCE").map_err(Refused::into_message)?;
                    Ok(sock)
                }
                other => other.map(|()| sock).map_err(Refused::into_message),
            }
        }
        BroadcastServer::Shoutcast => {
            // The source port is the one after the listeners'.
            let port = settings.port.checked_add(1).ok_or("the port is too high for SHOUTcast, which uses the next one")?;
            let sock = open(&settings.host, port)?;
            shoutcast_handshake(&sock, settings)?;
            Ok(sock)
        }
    }
}

fn open(host: &str, port: u16) -> Result<TcpStream, String> {
    let host = host.trim();
    if host.is_empty() {
        return Err("no server set: add one in Settings, Broadcast".into());
    }
    let addrs = (host, port).to_socket_addrs().map_err(|e| format!("could not find {host}: {e}"))?;
    let mut last = format!("could not find {host}");
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(sock) => {
                let _ = sock.set_nodelay(true);
                sock.set_read_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
                sock.set_write_timeout(Some(TIMEOUT)).map_err(|e| e.to_string())?;
                return Ok(sock);
            }
            Err(e) => last = format!("could not connect to {host}:{port}: {e}"),
        }
    }
    Err(last)
}

/// Why a server turned the stream down.
#[derive(Debug, PartialEq)]
enum Refused {
    /// It doesn't know the method: try the other one.
    Method(String),
    Other(String),
}

impl Refused {
    fn into_message(self) -> String {
        match self {
            Refused::Method(m) | Refused::Other(m) => m,
        }
    }
}

/// A header's value, kept on its one line.
fn clean(value: &str) -> String {
    value.chars().filter(|c| !c.is_control()).collect()
}

fn icecast_handshake(mut sock: &TcpStream, s: &BroadcastSettings, method: &str) -> Result<(), Refused> {
    let mount = if s.mount.starts_with('/') { clean(&s.mount) } else { format!("/{}", clean(&s.mount)) };
    let auth = base64(format!("{}:{}", s.user, s.password).as_bytes());
    let mut request = format!(
        "{method} {mount} HTTP/1.1\r\nHost: {}:{}\r\nAuthorization: Basic {auth}\r\nUser-Agent: odj-mixer\r\n\
         Content-Type: audio/mpeg\r\nIce-Public: {}\r\nIce-Name: {}\r\nIce-Description: {}\r\nIce-Genre: {}\r\n\
         Ice-Audio-Info: bitrate={}\r\n",
        clean(&s.host),
        s.port,
        u8::from(s.public),
        clean(&s.name),
        clean(&s.description),
        clean(&s.genre),
        s.bitrate,
    );
    if method == "PUT" {
        request.push_str("Expect: 100-continue\r\n");
    }
    request.push_str("\r\n");
    sock.write_all(request.as_bytes()).map_err(|e| Refused::Other(format!("could not send to the server: {e}")))?;
    let response = read_head(sock).map_err(|e| Refused::Other(format!("no answer from the server: {e}")))?;
    let status_line = response.lines().next().unwrap_or("").trim().to_string();
    let code: u16 = status_line.split_whitespace().nth(1).and_then(|c| c.parse().ok()).unwrap_or(0);
    match code {
        100 | 200 => Ok(()),
        401 => Err(Refused::Other("the server refused the user or password".into())),
        403 => Err(Refused::Other(format!("the server refused the mount point {mount}: it may be in use already ({status_line})"))),
        400 | 405 | 501 => Err(Refused::Method(format!("the server refused the stream: {status_line}"))),
        _ if status_line.is_empty() => Err(Refused::Other("the server closed the connection without answering".into())),
        _ => Err(Refused::Other(format!("the server refused the stream: {status_line}"))),
    }
}

fn shoutcast_handshake(mut sock: &TcpStream, s: &BroadcastSettings) -> Result<(), String> {
    sock.write_all(format!("{}\r\n", clean(&s.password)).as_bytes()).map_err(|e| format!("could not send to the server: {e}"))?;
    let answer = read_line(sock).map_err(|e| format!("no answer from the server: {e}"))?;
    if !answer.trim().starts_with("OK") {
        return Err(match answer.trim() {
            "" => "the server closed the connection without answering".to_string(),
            a if a.to_ascii_lowercase().contains("password") => "the server refused the password".to_string(),
            a => format!("the server refused the stream: {a}"),
        });
    }
    let headers = format!(
        "content-type:audio/mpeg\r\nicy-name:{}\r\nicy-genre:{}\r\nicy-url:\r\nicy-pub:{}\r\nicy-br:{}\r\n\r\n",
        clean(&s.name),
        clean(&s.genre),
        u8::from(s.public),
        s.bitrate,
    );
    sock.write_all(headers.as_bytes()).map_err(|e| format!("could not send to the server: {e}"))
}

/// Reads up to and including the blank line ending a response's head.
fn read_head(mut sock: &TcpStream) -> std::io::Result<String> {
    let mut head = Vec::new();
    let mut byte = [0u8];
    while !head.ends_with(b"\r\n\r\n") && !head.ends_with(b"\n\n") && head.len() < 8192 {
        if sock.read(&mut byte)? == 0 {
            break;
        }
        head.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&head).into_owned())
}

/// Reads one line, for SHOUTcast's `OK2`.
fn read_line(mut sock: &TcpStream) -> std::io::Result<String> {
    let mut line = Vec::new();
    let mut byte = [0u8];
    while !line.ends_with(b"\n") && line.len() < 1024 {
        if sock.read(&mut byte)? == 0 {
            break;
        }
        line.push(byte[0]);
    }
    Ok(String::from_utf8_lossy(&line).into_owned())
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The bitrates offered, in kbit/s.
pub const BITRATES: [u32; 6] = [96, 128, 160, 192, 256, 320];

/// One row of Settings' Broadcast tab.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Field {
    Server,
    Host,
    Port,
    Mount,
    User,
    Password,
    Name,
    Description,
    Genre,
    Bitrate,
    Public,
}

impl Field {
    pub const ALL: [Field; 11] = [
        Field::Server,
        Field::Host,
        Field::Port,
        Field::Mount,
        Field::User,
        Field::Password,
        Field::Name,
        Field::Description,
        Field::Genre,
        Field::Bitrate,
        Field::Public,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Field::Server => "Server",
            Field::Host => "Host",
            Field::Port => "Port",
            Field::Mount => "Mount point",
            Field::User => "User",
            Field::Password => "Password",
            Field::Name => "Stream name",
            Field::Description => "Description",
            Field::Genre => "Genre",
            Field::Bitrate => "Bitrate",
            Field::Public => "Listed publicly",
        }
    }

    /// Typed in, rather than picked from a few choices.
    pub fn is_text(self) -> bool {
        !matches!(self, Field::Server | Field::Bitrate | Field::Public)
    }

    /// Whether this kind of server uses it at all: SHOUTcast has no
    /// mount point or user.
    pub fn applies(self, s: &BroadcastSettings) -> bool {
        s.server == BroadcastServer::Icecast || !matches!(self, Field::Mount | Field::User)
    }

    /// As shown: the password hidden.
    pub fn shown(self, s: &BroadcastSettings) -> String {
        match self {
            Field::Password if s.password.is_empty() => "(none)".into(),
            Field::Password => "•".repeat(s.password.chars().count()),
            Field::Server => match s.server {
                BroadcastServer::Icecast => "Icecast".into(),
                BroadcastServer::Shoutcast => "SHOUTcast".into(),
            },
            Field::Bitrate => format!("{} kbit/s MP3", s.bitrate),
            Field::Public => if s.public { "yes" } else { "no" }.into(),
            _ => self.text(s),
        }
    }

    /// The value to start editing from.
    pub fn text(self, s: &BroadcastSettings) -> String {
        match self {
            Field::Host => s.host.clone(),
            Field::Port => s.port.to_string(),
            Field::Mount => s.mount.clone(),
            Field::User => s.user.clone(),
            Field::Password => s.password.clone(),
            Field::Name => s.name.clone(),
            Field::Description => s.description.clone(),
            Field::Genre => s.genre.clone(),
            Field::Server | Field::Bitrate | Field::Public => self.shown(s),
        }
    }

    /// Sets a typed-in value, or says what's wrong with it.
    pub fn set(self, s: &mut BroadcastSettings, value: &str) -> Result<(), String> {
        let value = value.trim();
        match self {
            Field::Host => s.host = value.to_string(),
            Field::Port => s.port = value.parse().ok().filter(|&p| p > 0).ok_or("The port is a number from 1 to 65535")?,
            Field::Mount => s.mount = if value.starts_with('/') { value.to_string() } else { format!("/{value}") },
            Field::User => s.user = value.to_string(),
            Field::Password => s.password = value.to_string(),
            Field::Name => s.name = value.to_string(),
            Field::Description => s.description = value.to_string(),
            Field::Genre => s.genre = value.to_string(),
            Field::Server | Field::Bitrate | Field::Public => {}
        }
        Ok(())
    }

    /// Steps a choice forward or back: the server, bitrate, or listing.
    pub fn cycle(self, s: &mut BroadcastSettings, forward: bool) {
        match self {
            Field::Server => {
                s.server = match s.server {
                    BroadcastServer::Icecast => BroadcastServer::Shoutcast,
                    BroadcastServer::Shoutcast => BroadcastServer::Icecast,
                }
            }
            Field::Bitrate => {
                let i = BITRATES.iter().position(|&b| b == s.bitrate).unwrap_or(3);
                let i = if forward { (i + 1).min(BITRATES.len() - 1) } else { i.saturating_sub(1) };
                s.bitrate = BITRATES[i];
            }
            Field::Public => s.public = !s.public,
            _ => {}
        }
    }
}

/// `elapsed` as `h:mm:ss`, or `m:ss` under an hour.
pub fn clock(elapsed: Duration) -> String {
    let t = elapsed.as_secs();
    if t >= 3600 { format!("{}:{:02}:{:02}", t / 3600, t / 60 % 60, t % 60) } else { format!("{}:{:02}", t / 60, t % 60) }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;
    use std::thread;

    fn settings(server: BroadcastServer, port: u16) -> BroadcastSettings {
        BroadcastSettings {
            server,
            host: "127.0.0.1".into(),
            port,
            password: "hackme".into(),
            name: "Friday\r\nnight".into(),
            genre: "techno".into(),
            ..BroadcastSettings::default()
        }
    }

    /// A fake server on a free port: `answer` gets what it read of the
    /// source's request head and returns its reply.
    fn fake_server(answer: impl Fn(&str) -> String + Send + 'static) -> (u16, thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let head = read_head(&sock).unwrap();
            (&sock).write_all(answer(&head).as_bytes()).unwrap();
            head
        });
        (port, handle)
    }

    #[test]
    fn fields_edit_and_cycle_their_settings() {
        let mut s = BroadcastSettings::default();
        Field::Mount.set(&mut s, "radio").unwrap();
        assert_eq!(s.mount, "/radio", "a mount point always starts with /");
        assert!(Field::Port.set(&mut s, "eighty").is_err());
        Field::Port.set(&mut s, "8010").unwrap();
        assert_eq!(s.port, 8010);
        Field::Password.set(&mut s, "pw").unwrap();
        assert_eq!(Field::Password.shown(&s), "••", "never shown");
        Field::Bitrate.cycle(&mut s, true);
        assert_eq!(s.bitrate, 256);
        Field::Bitrate.cycle(&mut s, true);
        Field::Bitrate.cycle(&mut s, true);
        assert_eq!(s.bitrate, 320, "stops at the top");
        Field::Server.cycle(&mut s, true);
        assert_eq!(s.server, BroadcastServer::Shoutcast);
        assert!(!Field::Mount.applies(&s) && !Field::User.applies(&s) && Field::Password.applies(&s));
        assert_eq!(clock(Duration::from_secs(3725)), "1:02:05");
        assert_eq!(clock(Duration::from_secs(65)), "1:05");
    }

    #[test]
    fn base64_matches_the_standard_encoding() {
        assert_eq!(base64(b"source:hackme"), "c291cmNlOmhhY2ttZQ==");
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abc"), "YWJj");
        assert_eq!(base64(b""), "");
    }

    #[test]
    fn icecast_puts_to_the_mount_with_basic_auth_and_the_streams_details() {
        let (port, server) = fake_server(|_| "HTTP/1.1 100 Continue\r\n\r\n".into());
        let s = settings(BroadcastServer::Icecast, port);
        let sock = open(&s.host, s.port).unwrap();
        icecast_handshake(&sock, &s, "PUT").unwrap();
        let head = server.join().unwrap();
        assert!(head.starts_with("PUT /live HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("Authorization: Basic c291cmNlOmhhY2ttZQ==\r\n"), "{head}");
        assert!(head.contains("Content-Type: audio/mpeg\r\n"), "{head}");
        assert!(head.contains("Ice-Name: Fridaynight\r\n"), "a line break can't split a header: {head}");
        assert!(head.contains("Ice-Audio-Info: bitrate=192\r\n"), "{head}");
    }

    #[test]
    fn icecast_says_why_it_was_refused() {
        let (port, _server) = fake_server(|_| "HTTP/1.1 401 Authentication Required\r\n\r\n".into());
        let s = settings(BroadcastServer::Icecast, port);
        let sock = open(&s.host, s.port).unwrap();
        assert_eq!(icecast_handshake(&sock, &s, "PUT"), Err(Refused::Other("the server refused the user or password".into())));

        let (port, _server) = fake_server(|_| "HTTP/1.0 405 Method Not Allowed\r\n\r\n".into());
        let s = settings(BroadcastServer::Icecast, port);
        let sock = open(&s.host, s.port).unwrap();
        assert!(matches!(icecast_handshake(&sock, &s, "PUT"), Err(Refused::Method(_))), "so SOURCE is tried next");
    }

    #[test]
    fn shoutcast_sends_the_password_on_the_next_port_then_icy_headers() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let source_port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let password = read_line(&sock).unwrap();
            (&sock).write_all(b"OK2\r\nicy-caps:11\r\n\r\n").unwrap();
            let headers = read_head(&sock).unwrap();
            (password, headers)
        });
        let s = settings(BroadcastServer::Shoutcast, source_port - 1);
        connect(&s).unwrap();
        let (password, headers) = server.join().unwrap();
        assert_eq!(password, "hackme\r\n");
        assert!(headers.contains("content-type:audio/mpeg\r\n"), "{headers}");
        assert!(headers.contains("icy-br:192\r\n"), "{headers}");
        assert!(headers.contains("icy-genre:techno\r\n"), "{headers}");
    }

    #[test]
    fn shoutcast_says_when_the_password_is_wrong() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let source_port = listener.local_addr().unwrap().port();
        thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            let _ = read_line(&sock);
            (&sock).write_all(b"invalid password\r\n").unwrap();
        });
        let s = settings(BroadcastServer::Shoutcast, source_port - 1);
        assert_eq!(connect(&s).unwrap_err(), "the server refused the password");
    }

    #[test]
    fn no_host_is_explained() {
        let s = BroadcastSettings { host: " ".into(), ..BroadcastSettings::default() };
        assert!(connect(&s).unwrap_err().contains("Settings, Broadcast"));
    }

    fn has_ffmpeg() -> bool {
        Command::new("ffmpeg").arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    /// The whole way through, with `ffmpeg`: the mix put in the tap
    /// arrives at the server as MP3.
    #[test]
    fn the_mix_reaches_an_icecast_server_as_mp3() {
        if !has_ffmpeg() {
            eprintln!("skipped: no ffmpeg");
            return;
        }
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = thread::spawn(move || {
            let (sock, _) = listener.accept().unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            read_head(&sock).unwrap();
            (&sock).write_all(b"HTTP/1.1 200 OK\r\n\r\n").unwrap();
            let mut body = vec![0u8; 4096];
            let mut got = 0;
            while got < body.len() {
                match (&sock).read(&mut body[got..]) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => got += n,
                }
            }
            body.truncate(got);
            body
        });
        let tap: MasterTap = Arc::new(Mutex::new(None));
        let broadcast = Broadcast::start(settings(BroadcastServer::Icecast, port), 48_000, tap.clone());
        // A second of a 440 Hz tone, fed in real time-ish.
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut t = 0u64;
        while !server.is_finished() && Instant::now() < deadline {
            if let Some(prod) = tap.lock().unwrap().as_mut() {
                use ringbuf::traits::Producer;
                let block: Vec<f32> = (0..960)
                    .flat_map(|_| {
                        t += 1;
                        let v = (t as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin() * 0.5;
                        [v, v]
                    })
                    .collect();
                prod.push_slice(&block);
            }
            thread::sleep(Duration::from_millis(20));
        }
        let body = server.join().unwrap();
        assert!(matches!(broadcast.state(), State::OnAir { .. }), "{:?}", broadcast.state());
        assert!(broadcast.sent() > 0);
        broadcast.stop();
        assert!(tap.lock().unwrap().is_none(), "stopping takes the tap away");
        assert_eq!(body.len(), 4096, "a steady stream");
        // An MP3 frame's sync word: 11 set bits.
        assert!(body.windows(2).any(|w| w[0] == 0xFF && w[1] & 0xE0 == 0xE0), "MP3 frames");
    }
}
