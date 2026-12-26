//! A controller's display, shared between the apps that each drive part of
//! the controller: odj-mixer writes it (one writer, so nothing overwrites
//! anything else), and each odj-player deck sends it its own half — what
//! the deck shows while nothing's being touched, the values of its own
//! controls, and which of them was last touched — as a small datagram to
//! the mixer's socket, `display` in the same folder the decks' own
//! sockets are in (see `crate::link`).
//!
//! The display is in halves, one per deck, each four columns wide, as the
//! Novation Zero SL MkII's controls are. A half shows the row of controls
//! last touched in it (whichever app's) for [`TOUCH_SECS`]: their names
//! on the top line and their values below. Otherwise it shows the deck.

use std::fs;
use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::os::unix::net::UnixDatagram;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// How long a touched row stays up, in seconds.
pub const TOUCH_SECS: f64 = 2.0;
/// Characters per column, and per half.
pub const COLUMN: usize = 9;
pub const HALF: usize = 4 * COLUMN;

/// A row of controls with values to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Row {
    Encoders,
    Pots,
    Faders,
}

/// One control's name and value, in column `column` (0–3) of its deck's
/// half.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cell {
    pub row: Row,
    pub column: u8,
    pub label: String,
    pub value: String,
}

/// What a deck sends: its half of the display.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DeckView {
    pub deck: u8,
    /// Its two lines while nothing's being touched.
    pub idle: [String; 2],
    /// Its own controls.
    pub cells: Vec<Cell>,
    /// The row of its own controls last touched, and when (on the
    /// `crate::link::now` clock, the same in every process).
    pub touched: Option<(Row, f64)>,
    /// Its track's artist and title, if it has a track: for the display's
    /// page of tracks.
    #[serde(default)]
    pub track: Option<(String, String)>,
}

fn socket_path() -> PathBuf {
    runtime_path("display")
}

fn runtime_path(name: &str) -> PathBuf {
    match std::env::var_os("XDG_RUNTIME_DIR") {
        Some(dir) => PathBuf::from(dir).join("odj").join(name),
        None => std::env::temp_dir().join(format!("odj-{}/{name}", unsafe { libc::getuid() })),
    }
}

/// A sampler pad's state, as [`SamplerPads`] shares it: one character
/// each.
pub const PAD_EMPTY: char = '-';
pub const PAD_LOADED: char = 'o';
pub const PAD_PLAYING: char = '*';

/// odj-sampler's pads' state, shared with the decks' displays (see
/// [`sampler_pads`]): a file under the runtime directory, gone when
/// odj-sampler is.
pub struct SamplerPads {
    path: PathBuf,
    last: Option<String>,
}

impl SamplerPads {
    pub fn new() -> Self {
        Self::at(runtime_path("sampler-pads"))
    }

    fn at(path: PathBuf) -> Self {
        Self { path, last: None }
    }

    /// Shares `pads`, one of [`PAD_EMPTY`], [`PAD_LOADED`] and
    /// [`PAD_PLAYING`] per pad: only when it's changed.
    pub fn publish(&mut self, pads: &str) {
        if self.last.as_deref() == Some(pads) {
            return;
        }
        if let Some(dir) = self.path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("tmp");
        if std::fs::write(&tmp, format!("{}\n{pads}\n", std::process::id())).is_ok()
            && std::fs::rename(&tmp, &self.path).is_ok()
        {
            self.last = Some(pads.to_string());
        }
    }
}

impl Default for SamplerPads {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for SamplerPads {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// odj-sampler's pads' state (see [`SamplerPads::publish`]), `None`
/// while it isn't running.
pub fn sampler_pads() -> Option<String> {
    sampler_pads_at(&runtime_path("sampler-pads"))
}

fn sampler_pads_at(path: &std::path::Path) -> Option<String> {
    let text = std::fs::read_to_string(path).ok()?;
    let (pid, pads) = text.trim_end().split_once('\n')?;
    // Left behind by one that didn't get to remove it.
    let pid: u32 = pid.parse().ok()?;
    std::path::Path::new(&format!("/proc/{pid}")).exists().then(|| pads.to_string())
}

/// A deck's way to the display.
pub struct Sender {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Sender {
    pub fn open() -> io::Result<Self> {
        Self::to(socket_path())
    }

    fn to(path: PathBuf) -> io::Result<Self> {
        Ok(Self { socket: UnixDatagram::unbound()?, path })
    }

    /// Sends `view`, if a mixer's listening.
    pub fn send(&self, view: &DeckView) {
        if let Ok(bytes) = serde_json::to_vec(view) {
            let _ = self.socket.send_to(&bytes, &self.path);
        }
    }
}

/// The mixer's end: what the decks send.
pub struct Receiver {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Receiver {
    pub fn open() -> io::Result<Self> {
        Self::at(socket_path())
    }

    fn at(path: PathBuf) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        // Left behind by a mixer that crashed, or another one's: the
        // newest mixer takes the display.
        let _ = fs::remove_file(&path);
        let socket = UnixDatagram::bind(&path)?;
        socket.set_nonblocking(true)?;
        Ok(Self { socket, path })
    }

    /// The next view waiting, if any.
    pub fn recv(&self) -> Option<DeckView> {
        let mut buf = [0; 4096];
        loop {
            let n = self.socket.recv(&mut buf).ok()?;
            if let Ok(view) = serde_json::from_slice(&buf[..n]) {
                return Some(view);
            }
        }
    }
}

impl Drop for Receiver {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

/// `text` cut or padded to exactly `width` characters.
pub fn fit(text: &str, width: usize) -> String {
    format!("{:<width$}", text.chars().take(width).collect::<String>())
}

/// Deck `deck`'s half of the display, as its two lines: the row last
/// touched — in `view` (the deck's own) or `mine` (the mixer's own, with
/// its touch) — if that was under [`TOUCH_SECS`] before `now`, else the
/// deck's idle lines, or with no word from the deck, just its name.
pub fn half(deck: u8, view: Option<&DeckView>, mine: &[Cell], my_touch: Option<(Row, f64)>, now: f64) -> [String; 2] {
    if let Some(lines) = touched_half(view, mine, my_touch, now) {
        return lines;
    }
    match view {
        Some(v) => [fit(&v.idle[0], HALF), fit(&v.idle[1], HALF)],
        None => [fit("", HALF), fit(&format!("Deck {deck}"), HALF)],
    }
}

/// The row last touched in a deck's half, as [`half`] shows it, if one
/// was touched under [`TOUCH_SECS`] before `now`.
pub fn touched_half(view: Option<&DeckView>, mine: &[Cell], my_touch: Option<(Row, f64)>, now: f64) -> Option<[String; 2]> {
    let touched = [view.and_then(|v| v.touched), my_touch]
        .into_iter()
        .flatten()
        .filter(|&(_, at)| now - at < TOUCH_SECS)
        .max_by(|a, b| a.1.total_cmp(&b.1));
    if let Some((row, _)) = touched {
        let cells: Vec<&Cell> = view.map(|v| v.cells.iter()).into_iter().flatten().chain(mine).filter(|c| c.row == row).collect();
        let line = |text: fn(&Cell) -> &str| -> String {
            (0..4u8)
                .map(|column| {
                    let cell = cells.iter().find(|c| c.column == column);
                    fit(cell.map_or("", |c| text(c)), COLUMN - 1) + " "
                })
                .collect()
        };
        return Some([line(|c| &c.label), line(|c| &c.value)]);
    }
    None
}

/// `text` as the display can show it: accented letters plain, anything
/// else outside ASCII a `?`.
pub fn ascii(text: &str) -> String {
    const FROM: &str = "ÀÁÂÃÄÅàáâãäåÇçÈÉÊËèéêëÌÍÎÏìíîïÑñÒÓÔÕÖØòóôõöøÙÚÛÜùúûüÝýÿŠšŽžŁłŃńŚśŹźŻżĆćĘęĄąĂăÎîȘșȚțŞşŢţ";
    const TO: &str = "AAAAAAaaaaaaCcEEEEeeeeIIIIiiiiNnOOOOOOooooooUUUUuuuuYyySsZzLlNnSsZzZzCcEeAaAaIiSsTtSsTt";
    text.chars()
        .map(|c| match FROM.chars().position(|f| f == c) {
            Some(i) => TO.chars().nth(i).unwrap_or('?'),
            None if c.is_ascii() && !c.is_ascii_control() => c,
            None => '?',
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cell(row: Row, column: u8, label: &str, value: &str) -> Cell {
        Cell { row, column, label: label.into(), value: value.into() }
    }

    fn view(touched: Option<(Row, f64)>) -> DeckView {
        DeckView {
            deck: 1,
            idle: ["HOT CUE".into(), "D1 > 124.0".into()],
            cells: vec![cell(Row::Faders, 1, "TEMPO", "+1.2%"), cell(Row::Encoders, 1, "LOOP", "4")],
            touched,
            track: None,
        }
    }

    #[test]
    fn a_half_shows_the_deck_until_a_row_is_touched() {
        let mine = [cell(Row::Faders, 0, "VOLUME", "80%"), cell(Row::Pots, 0, "HIGH", "+2.0dB")];
        let idle = half(1, Some(&view(None)), &mine, None, 10.0);
        assert_eq!(idle[1].trim_end(), "D1 > 124.0");
        assert_eq!(idle[0].len(), HALF);

        let touched = half(1, Some(&view(Some((Row::Faders, 9.0)))), &mine, Some((Row::Pots, 8.5)), 10.0);
        assert_eq!(touched[0], "VOLUME   TEMPO                      ", "the deck's touch is newer: its row, both apps' cells");
        assert_eq!(touched[1].trim_end(), "80%      +1.2%");

        let mixer = half(1, Some(&view(Some((Row::Faders, 7.0)))), &mine, Some((Row::Pots, 9.5)), 10.0);
        assert_eq!(mixer[0].trim_end(), "HIGH");

        let stale = half(1, Some(&view(Some((Row::Faders, 7.0)))), &mine, None, 10.0);
        assert_eq!(stale[1].trim_end(), "D1 > 124.0", "touched too long ago");
        assert_eq!(half(2, None, &[], None, 0.0)[1].trim_end(), "Deck 2", "no word from deck 2");
    }

    #[test]
    fn the_samplers_pads_are_shared_while_it_runs() {
        let dir = std::env::temp_dir().join(format!("odj-sampler-pads-test-{}", std::process::id()));
        let path = dir.join("sampler-pads");
        let mut pads = SamplerPads::at(path.clone());
        assert_eq!(sampler_pads_at(&path), None, "nothing shared yet");
        pads.publish("oo-*");
        assert_eq!(sampler_pads_at(&path).as_deref(), Some("oo-*"));
        drop(pads);
        assert_eq!(sampler_pads_at(&path), None, "gone with the sampler");
        std::fs::write(&path, "4294967295\noooo\n").unwrap();
        assert_eq!(sampler_pads_at(&path), None, "left behind by one that's gone");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn titles_lose_their_accents() {
        assert_eq!(ascii("Café Ștefan — Ünü"), "Cafe Stefan ? Unu");
    }

    #[test]
    fn views_go_from_a_deck_to_the_mixer() {
        let path = std::env::temp_dir().join(format!("odj-display-test-{}/display", std::process::id()));
        let receiver = Receiver::at(path.clone()).unwrap();
        Sender::to(path).unwrap().send(&view(None));
        assert_eq!(receiver.recv(), Some(view(None)));
        assert_eq!(receiver.recv(), None);
    }
}
