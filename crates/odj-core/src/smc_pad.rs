//! The M-VAVE SMC-PAD (sold under the SINCO name too): 16 RGB pads, 8
//! endless knobs in two banks and five transport buttons, every one of
//! which its owner can reassign in M-VAVE's own app. So odj doesn't take
//! what it sends on trust: it reads the pad's active preset from the
//! device itself, over the same System Exclusive protocol the app uses,
//! and turns whatever the pad sends into one fixed layout — its factory
//! Performance preset's, the one `crate::midi_profiles` maps — whatever
//! octave, pad bank or preset it's on ([`Translator`]). The same protocol
//! sets the pads' colours, which plain MIDI can't ([`Device::set_colour`]):
//! odj's lights reach them that way (`crate::midi_out`).
//!
//! The protocol was found by others decompiling the app
//! (github.com/fedepaj/open-smc-pad, github.com/spectalive/smc-pad) and
//! checked against a pad running firmware `SMC-PAD_004`. A packet is
//! `00 59 <command> <length, 24-bit little-endian> <payload> <checksum>`
//! (the checksum `!sum(payload)`), bit-packed least significant bit first
//! into 7-bit bytes between `F0` and `F7`, with no manufacturer ID, on
//! the pad's `SMC-PAD-Private` port. Command `0x23` reads memory (`type,
//! address u32, length u24`, at most 1009 bytes at a time; the reply
//! repeats those 8 bytes, then the data), `0x22` writes it (`type,
//! address, length, data`; the reply is command `0x00` with a status
//! byte, 0 for done). Memory type 4 is 12 bytes of global state, type 5
//! the 8 presets. Writes reach the pad's working copy only: a colour
//! shows at once and is gone at the next power-up (the app's Save is a
//! separate command, never sent here).

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, OnceLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// What the pad's controls port's stable name contains: the port odj
/// reads it on (its `SMC-PAD-Private` port sends all the same, and is
/// the one spoken to; its third port only sends in the DAW preset).
pub const PORT: &str = "SMC-PAD-Master";
const PRIVATE_PORT: &str = "SMC-PAD-Private";

/// The fixed layout [`Translator`] turns everything into: pad n (0-based,
/// as printed 1–16 from the bottom left, row by row) is Note On
/// [`PAD_NOTE`]` + n` on channel 10, knob n (0–7 bank A, 8–15 bank B)
/// CC [`KNOB_CC`]` + n` on channel 1, at 0–127, and transport button n
/// (`<`, `>`, Play, Stop, Rec) CC [`BUTTON_CC`]` + n` on channel 1, 127
/// pressed and 0 let go.
pub const PAD_STATUS: u8 = 0x99;
pub const PAD_NOTE: u8 = 36;
pub const KNOB_CC: u8 = 30;
pub const BUTTON_CC: u8 = 20;
pub const PADS: usize = 16;
pub const KNOBS: usize = 16;
pub const BUTTONS: usize = 5;

/// The pad's colours as odj lights them: a light's value (see
/// `crate::midi_profiles::Light`) is one of these. [`OWN`] is the colour
/// the pad's own preset gives it, which is what a light going dark
/// restores; [`OFF`] is unlit. Each colour comes [`dim`] and [`bright`].
pub mod colour {
    pub const OWN: u8 = 0;
    pub const OFF: u8 = 1;
    pub const RED: u8 = 1;
    pub const GREEN: u8 = 2;
    pub const BLUE: u8 = 3;
    pub const YELLOW: u8 = 4;
    pub const ORANGE: u8 = 5;
    pub const PURPLE: u8 = 6;
    pub const CYAN: u8 = 7;
    pub const WHITE: u8 = 8;
    const RGB: [[u8; 3]; 8] = [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 200, 0],
        [255, 70, 0],
        [150, 0, 255],
        [0, 200, 255],
        [255, 255, 255],
    ];
    /// How much dimmer [`dim`] is.
    const DIM: u16 = 8;

    pub const fn dim(c: u8) -> u8 {
        2 * c
    }

    pub const fn bright(c: u8) -> u8 {
        2 * c + 1
    }

    /// The RGB value `value` lights a pad with; `None` for [`OWN`].
    pub fn rgb(value: u8) -> Option<[u8; 3]> {
        if value == OWN {
            return None;
        }
        let Some(&full) = RGB.get(usize::from(value / 2).wrapping_sub(1)) else { return Some([0; 3]) };
        Some(if value % 2 == 1 { full } else { full.map(|v| (u16::from(v) / DIM) as u8) })
    }
}

// The protocol.

const HEADER: [u8; 2] = [0x00, 0x59];
const QUERY: u8 = 0x11;
const READ: u8 = 0x23;
const WRITE: u8 = 0x22;
const STATUS: u8 = 0x00;
const GLOBAL: u8 = 4;
const PRESETS_TYPE: u8 = 5;
const GLOBAL_LEN: usize = 12;
const READ_MAX: usize = 1009;

fn packet(command: u8, payload: &[u8]) -> Vec<u8> {
    let n = payload.len() as u32;
    let sum = payload.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    let mut p = HEADER.to_vec();
    p.push(command);
    p.extend_from_slice(&n.to_le_bytes()[..3]);
    p.extend_from_slice(payload);
    p.push(!sum);
    p
}

/// `data` bit-packed into 7-bit bytes, least significant bit first,
/// between `F0` and `F7`.
fn to_sysex(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0xF0];
    let (mut acc, mut bits) = (0u32, 0);
    for &b in data {
        acc |= u32::from(b) << bits;
        bits += 8;
        while bits >= 7 {
            out.push((acc & 0x7F) as u8);
            acc >>= 7;
            bits -= 7;
        }
    }
    if bits > 0 {
        out.push((acc & 0x7F) as u8);
    }
    out.push(0xF7);
    out
}

/// The inverse of [`to_sysex`], from a whole System Exclusive message.
fn from_sysex(message: &[u8]) -> Vec<u8> {
    let body = message.strip_prefix(&[0xF0]).unwrap_or(message);
    let body = body.strip_suffix(&[0xF7]).unwrap_or(body);
    let mut out = Vec::with_capacity(body.len() * 7 / 8);
    let (mut acc, mut bits) = (0u32, 0);
    for &b in body {
        acc |= u32::from(b & 0x7F) << bits;
        bits += 7;
        while bits >= 8 {
            out.push(acc as u8);
            acc >>= 8;
            bits -= 8;
        }
    }
    out
}

/// A reply's command and payload, if `message` is one with its checksum
/// right.
fn parse(message: &[u8]) -> Option<(u8, Vec<u8>)> {
    let p = from_sysex(message);
    if p.len() < 7 || p[..2] != HEADER {
        return None;
    }
    let n = u32::from_le_bytes([p[3], p[4], p[5], 0]) as usize;
    let payload = p.get(6..6 + n)?;
    let sum = payload.iter().fold(0u8, |s, &b| s.wrapping_add(b));
    (p.get(6 + n) == Some(&!sum)).then(|| (p[2], payload.to_vec()))
}

/// The 8 bytes saying where in memory a read or write is.
fn place(kind: u8, address: u32, len: usize) -> Vec<u8> {
    let mut p = vec![kind];
    p.extend_from_slice(&address.to_le_bytes());
    p.extend_from_slice(&(len as u32).to_le_bytes()[..3]);
    p
}

// The pad's memory.

const PRESETS: usize = 8;
const PRESET_LEN: usize = 3539;
const BUTTON_LEN: usize = 23;
const KNOBS_AT: usize = BUTTONS * BUTTON_LEN;
const KNOB_LEN: usize = 6;
/// A knob record's kind: sending where it is, 0–127, stopping at either
/// end.
const KNOB_ABSOLUTE: u8 = 0;
/// A knob record's kind: one message per click, 127 turned right and 0
/// left, endlessly.
const KNOB_RELATIVE: u8 = 3;
const PADS_AT: usize = 212;
const PAD_LEN: usize = 26;
const PAD_RGB: usize = 4;
/// Pad records: 16 for each of the octave positions the pads shift
/// through, then the pad bank's.
const GROUPS: usize = 8;
/// The pad records Pad Bank's bank B uses (the last): the pads are
/// odj-sampler's there, and a deck's in bank A's (the rest).
const BANK_B: usize = 7;

/// The global state's part odj reads: the preset in use, the pads'
/// octave position and whether Pad Bank has them on bank B.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Global {
    pub preset: usize,
    pub group: usize,
    pub bank_b: bool,
}

impl Global {
    fn decode(bytes: &[u8]) -> Option<Self> {
        (bytes.len() >= GLOBAL_LEN).then(|| Self {
            preset: usize::from(bytes[10]).min(PRESETS - 1),
            group: usize::from(bytes[6]).min(GROUPS - 1),
            bank_b: bytes[11] != 0,
        })
    }
}

/// What a transport button sends: pressed, a Control Change above 0 or a
/// Note On; let go, 0 or a Note Off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Trigger {
    Cc { channel: u8, cc: u8 },
    Note { channel: u8, note: u8 },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Knob {
    /// [`KNOB_ABSOLUTE`] or [`KNOB_RELATIVE`].
    kind: u8,
    channel: u8,
    cc: u8,
    min: u8,
    max: u8,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PadRecord {
    channel: u8,
    note: u8,
    rgb: [u8; 3],
}

/// One preset, as far as odj reads it.
#[derive(Debug, Clone, PartialEq)]
struct Preset {
    buttons: Vec<Option<Trigger>>,
    /// `None` for a knob sending something other than Control Change
    /// (aftertouch, Mackie Control).
    knobs: Vec<Option<Knob>>,
    pads: Vec<PadRecord>,
}

impl Preset {
    /// Each record: a button's `type, channel, number, min, max, …` (type
    /// 2 a Control Change, type 5 a note; the factory presets' carry an
    /// MMC message after that too, which the pad doesn't send); a knob's `mode, type, channel, CC, min,
    /// max` (kind 0 absolute Control Change, 3 relative, 1 aftertouch, 2
    /// Mackie Control; type always 2); a pad's `channel,
    /// note, min velocity, max velocity, R, G, B, …`.
    fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() < PRESET_LEN {
            return None;
        }
        let buttons = (0..BUTTONS)
            .map(|i| {
                let r = &bytes[i * BUTTON_LEN..(i + 1) * BUTTON_LEN];
                match r[0] {
                    2 => Some(Trigger::Cc { channel: r[1] & 0x0F, cc: r[2] & 0x7F }),
                    5 => Some(Trigger::Note { channel: r[1] & 0x0F, note: r[2] & 0x7F }),
                    _ => None,
                }
            })
            .collect();
        let knobs = (0..KNOBS)
            .map(|i| {
                let r = &bytes[KNOBS_AT + i * KNOB_LEN..KNOBS_AT + (i + 1) * KNOB_LEN];
                (r[1] == 2 && matches!(r[0], KNOB_ABSOLUTE | KNOB_RELATIVE))
                    .then(|| Knob { kind: r[0], channel: r[2] & 0x0F, cc: r[3] & 0x7F, min: r[4], max: r[5] })
            })
            .collect();
        let pads = (0..GROUPS * PADS)
            .map(|i| {
                let r = &bytes[PADS_AT + i * PAD_LEN..];
                PadRecord { channel: r[0] & 0x0F, note: r[1], rgb: [r[PAD_RGB], r[PAD_RGB + 1], r[PAD_RGB + 2]] }
            })
            .collect();
        Some(Self { buttons, knobs, pads })
    }

    /// The pad (0-based) a note on `channel` comes from, and whether
    /// from bank B ([`BANK_B`]): the bank `global` says first, then the
    /// other, as the same note can be on more than one octave position
    /// (bank B's notes are one of them). The note itself tells the bank
    /// as soon as Pad Bank's pressed, before the global state's read
    /// again, unless it's on both.
    fn pad(&self, channel: u8, note: u8, global: Global) -> Option<(usize, bool)> {
        let hit = |r: &PadRecord| r.channel == channel && r.note == note;
        let group = global.group.min(BANK_B - 1);
        let order = if global.bank_b { [BANK_B, group] } else { [group, BANK_B] };
        order
            .into_iter()
            .find_map(|g| self.pads[g * PADS..(g + 1) * PADS].iter().position(hit).map(|i| i + g * PADS))
            .or_else(|| self.pads.iter().position(hit))
            .map(|i| (i % PADS, i / PADS == BANK_B))
    }
}

/// Where pad record `record` of preset `preset`'s colour is.
fn rgb_address(preset: usize, record: usize) -> u32 {
    (preset * PRESET_LEN + PADS_AT + record * PAD_LEN + PAD_RGB) as u32
}

/// What's been read from the pad.
#[derive(Clone)]
struct Loaded {
    global: Global,
    preset: Arc<Preset>,
}

// Translating.

/// Turns what the pad sends into the fixed layout (see [`PAD_NOTE`]),
/// by its active preset. Until that's been read, messages pass as they
/// are: the factory Performance preset's, at its starting octave, are
/// that layout already. In an app that can control the pad (see
/// `crate::smc_hold`), nothing passes while another app is controlling
/// it, and `<` and `>` never do: they're the pad's own, for moving it
/// between apps.
pub struct Translator {
    device: Arc<Device>,
    /// Where each knob sending where it is was last: see [`translate`].
    last: Mutex<[u8; KNOBS]>,
}

impl Translator {
    /// Calls `f` with each message `message` stands for, if it's one of
    /// the pad's.
    pub fn map(&self, message: &[u8], mut f: impl FnMut(&[u8])) {
        let follower = crate::smc_hold::target().is_none();
        let holding = follower || self.device.shared.holding.load(Ordering::Relaxed);
        // The knobs are the holder's pair of decks'.
        let knobs = match crate::smc_hold::target() {
            Some(crate::smc_hold::Target::Deck(n)) => {
                let first = self.device.shared.knob_deck.load(Ordering::Relaxed).max(1);
                n == first || n == first + 1
            }
            _ => follower,
        };
        let loaded = self.device.shared.loaded.lock().unwrap_or_else(|e| e.into_inner()).clone();
        // Bank B's pads are odj-sampler's, bank A's the deck's holding them.
        let bank_b = loaded.as_ref().is_some_and(|loaded| in_bank_b(loaded, message));
        if matches!(*message, [status, _, velocity, ..] if status & 0xF0 == 0x90 && velocity > 0)
            && loaded.as_ref().is_some_and(|loaded| is_pad_note(loaded, message))
        {
            self.device.shared.bank_b.store(bank_b, Ordering::Relaxed);
        }
        let on_bank_b = self.device.shared.bank_b.load(Ordering::Relaxed);
        let sampler = crate::smc_hold::target() == Some(crate::smc_hold::Target::Sampler);
        let messages = match loaded {
            Some(loaded) => translate(&loaded, message, &mut self.last.lock().unwrap_or_else(|e| e.into_inner())),
            None => vec![message.to_vec()],
        };
        // Play is every deck's, as Rec is odj-mixer's, whoever has the
        // pads; Stop too on bank A, and odj-sampler's alone on bank B.
        let deck = matches!(crate::smc_hold::target(), Some(crate::smc_hold::Target::Deck(_)));
        for m in messages {
            // The knobs go by the pair the holder's in, not the holder;
            // `<` and `>` are only `crate::smc_hold`'s.
            let wanted = if is_knob(&m) {
                knobs
            } else if is_stop(&m) && on_bank_b {
                sampler || follower
            } else if is_play_or_stop(&m) {
                deck || follower
            } else if is_pad(&m) && bank_b {
                // Not odj-mixer's: bank A's headphone cue pad is.
                sampler
            } else {
                holding
            };
            if wanted && (follower || moves(&m).is_none()) {
                f(&m);
            }
        }
    }
}

/// Whether `message` (in the fixed layout) is a knob's.
fn is_knob(message: &[u8]) -> bool {
    matches!(*message, [0xB0, cc, _] if (KNOB_CC..KNOB_CC + 16).contains(&cc))
}

/// Whether `message` (in the fixed layout) is a pad's.
fn is_pad(message: &[u8]) -> bool {
    matches!(*message, [status, note, _]
        if status & 0xEF == PAD_STATUS & 0xEF && (PAD_NOTE..PAD_NOTE + PADS as u8).contains(&note))
}

/// Whether `message`, as the pad sends it, is a pad's on bank B.
fn in_bank_b(loaded: &Loaded, message: &[u8]) -> bool {
    match *message {
        [status, note, ..] if matches!(status & 0xF0, 0x80 | 0x90) => {
            loaded.preset.pad(status & 0x0F, note, loaded.global).is_some_and(|(_, bank_b)| bank_b)
        }
        _ => false,
    }
}

/// Whether `message`, as the pad sends it, is a pad's.
fn is_pad_note(loaded: &Loaded, message: &[u8]) -> bool {
    matches!(*message, [status, note, ..] if loaded.preset.pad(status & 0x0F, note, loaded.global).is_some())
}

/// Whether `message` (in the fixed layout) is Stop pressed.
pub fn is_stop_pressed(message: &[u8]) -> bool {
    is_stop(message) && message[2] > 0
}

fn is_stop(message: &[u8]) -> bool {
    matches!(*message, [0xB0, cc, _] if cc == BUTTON_CC + 3)
}

/// Whether `message` (in the fixed layout) is Play's or Stop's.
fn is_play_or_stop(message: &[u8]) -> bool {
    matches!(*message, [0xB0, cc, _] if cc == BUTTON_CC + 2 || cc == BUTTON_CC + 3)
}

/// Whether `message` (in the fixed layout) is `<` (`(false, _)`) or `>`
/// (`(true, _)`), going down (`(_, true)`) or let go.
fn moves(message: &[u8]) -> Option<(bool, bool)> {
    match *message {
        [0xB0, cc, value] if cc == BUTTON_CC || cc == BUTTON_CC + 1 => Some((cc == BUTTON_CC + 1, value > 0)),
        _ => None,
    }
}

/// [`Translator::map`]'s messages for `message`, with `loaded` read.
/// The knobs come out relative, whatever the preset has them send: as
/// two's complement steps (1 one click right, 127 one left). `last` is
/// where each knob sending where it is was last (`u8::MAX` not yet
/// known).
fn translate(loaded: &Loaded, message: &[u8], last: &mut [u8; KNOBS]) -> Vec<Vec<u8>> {
    let preset = &loaded.preset;
    let &[status, number, value, ..] = message else { return Vec::new() };
    let channel = status & 0x0F;
    match status & 0xF0 {
        kind @ (0x80 | 0x90) => {
            let down = kind == 0x90 && value > 0;
            if let Some((pad, _)) = preset.pad(channel, number, loaded.global) {
                let note = PAD_NOTE + pad as u8;
                return vec![if down { vec![PAD_STATUS, note, value] } else { vec![PAD_STATUS & 0xEF, note, 0] }];
            }
            let button = preset
                .buttons
                .iter()
                .position(|b| matches!(b, Some(Trigger::Note { channel: c, note }) if *c == channel && *note == number));
            match button {
                Some(i) => vec![vec![0xB0, BUTTON_CC + i as u8, if down { 127 } else { 0 }]],
                None => Vec::new(),
            }
        }
        0xB0 => {
            let button = preset
                .buttons
                .iter()
                .position(|b| matches!(b, Some(Trigger::Cc { channel: c, cc }) if *c == channel && *cc == number));
            if let Some(i) = button {
                return vec![vec![0xB0, BUTTON_CC + i as u8, if value > 0 { 127 } else { 0 }]];
            }
            let knob = preset.knobs.iter().position(|k| k.is_some_and(|k| k.channel == channel && k.cc == number));
            let Some(i) = knob else { return Vec::new() };
            let Some(k) = preset.knobs[i] else { return Vec::new() };
            let steps: i16 = if k.kind == KNOB_RELATIVE {
                // A click: its max one way, its min the other. Anything
                // else is it sending where it is, before odj's made it
                // relative (see `make_relative`): not a click.
                match value {
                    v if v == k.max => 1,
                    v if v == k.min => -1,
                    _ => return Vec::new(),
                }
            } else {
                // Its own range stretched to the whole of 0–127, read as
                // how far it's moved since the last.
                let value = if k.max > k.min {
                    (u32::from(value.clamp(k.min, k.max) - k.min) * 127 / u32::from(k.max - k.min)) as u8
                } else {
                    value
                };
                let was = std::mem::replace(&mut last[i], value);
                if was == u8::MAX {
                    return Vec::new();
                }
                i16::from(value) - i16::from(was)
            };
            if steps == 0 {
                return Vec::new();
            }
            vec![vec![0xB0, KNOB_CC + i as u8, (steps.clamp(-63, 63) as i8) as u8 & 0x7F]]
        }
        _ => Vec::new(),
    }
}

// The device.

/// odj's conversation with one pad, shared by everything in this process
/// reading it ([`Translator`]) or lighting it ([`Device::set_colour`]): a
/// thread that reads its preset, follows its global state twice a
/// second (rereading the preset when it changes), keeps up with which
/// app is controlling the pad (`crate::smc_hold`), moving it on `<` and
/// `>`, and while it's this one's, writes the pads' colours — after
/// showing for a moment which app it is ([`sign`]). It connects again
/// whenever the pad comes back after being unplugged, and puts the
/// pad's own colours back when dropped while it's no other app's.
pub struct Device {
    shared: Arc<Shared>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

#[derive(Default)]
struct Shared {
    loaded: Mutex<Option<Loaded>>,
    /// The colour each pad should be (see [`colour`]), and whether to stop.
    want: Mutex<Want>,
    wake: Condvar,
    /// Whether the pad is this process's to control.
    holding: AtomicBool,
    /// Which app holds the pad: `crate::smc_hold::knob_decks`' first
    /// deck, 0 before it's known.
    knob_deck: AtomicU8,
    /// Whether the pads are on bank B, as last heard: from a pad pressed,
    /// or the global state changing, whichever came last.
    bank_b: AtomicBool,
}

#[derive(Default)]
struct Want {
    colours: [u8; PADS],
    /// `<` (`false`) or `>` (`true`) pressed, not yet acted on.
    step: Option<bool>,
    stop: bool,
}

/// How often the global state is read.
const POLL: Duration = Duration::from_millis(500);
/// How long a reply is waited for.
const REPLY: Duration = Duration::from_millis(300);
/// How long after losing the pad it's looked for again.
const RETRY: Duration = Duration::from_secs(1);
/// How many times running the global state can go unread before the pad
/// counts as lost: several apps asking it at once, a reply can go
/// missing.
const MISSED: u32 = 3;
/// How often who's controlling the pad is looked at.
const HOLD_EVERY: Duration = Duration::from_millis(100);
/// How long an app taking the pad shows which it is.
const SIGN_FOR: Duration = Duration::from_millis(500);

impl Device {
    /// The pad whose controls port's stable name is `name`, if it is one:
    /// the same one for everything in this process asking for it while
    /// it's in use.
    pub fn for_port(name: &str) -> Option<Arc<Self>> {
        if !name.contains(PORT) {
            return None;
        }
        static DEVICES: OnceLock<Mutex<HashMap<String, Weak<Device>>>> = OnceLock::new();
        let mut devices = DEVICES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
        if let Some(device) = devices.get(name).and_then(Weak::upgrade) {
            return Some(device);
        }
        let shared = Arc::new(Shared::default());
        let master = name.to_string();
        let thread = std::thread::Builder::new()
            .name("odj-smc-pad".into())
            .spawn({
                let shared = shared.clone();
                move || run(&master, &shared)
            })
            .ok();
        let device = Arc::new(Self { shared, thread: Mutex::new(thread) });
        devices.insert(name.to_string(), Arc::downgrade(&device));
        Some(device)
    }

    /// Lights pad `pad` (0-based) with `value` (see [`colour`]).
    pub fn set_colour(&self, pad: usize, value: u8) {
        let mut want = self.shared.want.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = want.colours.get_mut(pad)
            && *c != value
        {
            *c = value;
            self.shared.wake.notify_all();
        }
    }
}

impl Drop for Device {
    fn drop(&mut self) {
        self.shared.want.lock().unwrap_or_else(|e| e.into_inner()).stop = true;
        self.shared.wake.notify_all();
        if let Some(thread) = self.thread.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = thread.join();
        }
    }
}

/// [`Translator`] for the pad whose controls port is `name`, if it is one.
pub fn translator(name: &str) -> Option<Translator> {
    Device::for_port(name).map(|device| Translator { device, last: Mutex::new([u8::MAX; KNOBS]) })
}

/// Calls `f` with `message`, or with what `translator` makes of it.
pub fn each(translator: &Option<Translator>, message: &[u8], f: impl FnMut(&[u8])) {
    let mut f = f;
    match translator {
        Some(t) => t.map(message, f),
        None => f(message),
    }
}

/// An open conversation with the pad on its private port, and what its
/// `<` and `>` do on its controls port.
struct Link {
    out: midir::MidiOutputConnection,
    replies: Receiver<(u8, Vec<u8>)>,
    _in: midir::MidiInputConnection<()>,
    _buttons: midir::MidiInputConnection<()>,
}

impl Link {
    fn open(master: &str, shared: &Arc<Shared>) -> Option<Self> {
        let private = master.replace(PORT, PRIVATE_PORT);
        let private = private.as_str();
        let output = midir::MidiOutput::new("odj").ok()?;
        let port = output
            .ports()
            .into_iter()
            .find(|p| output.port_name(p).is_ok_and(|label| crate::midi::stable_name(&p.id(), &label) == private))?;
        let out = output.connect(&port, "odj-smc-pad").ok()?;
        let mut input = midir::MidiInput::new("odj").ok()?;
        input.ignore(midir::Ignore::ActiveSense | midir::Ignore::Time);
        let port = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|label| crate::midi::stable_name(&p.id(), &label) == private))?;
        let (tx, replies) = mpsc::channel();
        let conn = input
            .connect(
                &port,
                "odj-smc-pad-in",
                move |_stamp, message, &mut ()| {
                    if message.first() == Some(&0xF0)
                        && let Some(reply) = parse(message)
                    {
                        let _ = tx.send(reply);
                    }
                },
                (),
            )
            .ok()?;
        Some(Self { out, replies, _in: conn, _buttons: watch_moves(master, shared.clone())? })
    }

    /// Sends `command` with `payload` and waits for the reply `wanted`
    /// accepts (other apps talking to the pad get their replies here too).
    fn ask(&mut self, command: u8, payload: &[u8], wanted: impl Fn(u8, &[u8]) -> bool) -> Option<Vec<u8>> {
        while self.replies.try_recv().is_ok() {}
        self.out.send(&to_sysex(&packet(command, payload))).ok()?;
        let until = Instant::now() + REPLY;
        loop {
            let left = until.checked_duration_since(Instant::now())?;
            let (cmd, reply) = self.replies.recv_timeout(left).ok()?;
            if wanted(cmd, &reply) {
                return Some(reply);
            }
        }
    }

    fn read(&mut self, kind: u8, address: u32, len: usize) -> Option<Vec<u8>> {
        let mut data = Vec::with_capacity(len);
        let (mut at, mut left) = (address, len);
        while left > 0 {
            let n = left.min(READ_MAX);
            let head = place(kind, at, n);
            let reply = self.ask(READ, &head, |cmd, r| cmd == READ && r.starts_with(&head))?;
            data.extend_from_slice(reply.get(head.len()..)?);
            at += n as u32;
            left -= n;
        }
        (data.len() == len).then_some(data)
    }

    fn write(&mut self, kind: u8, address: u32, data: &[u8]) -> bool {
        let mut payload = place(kind, address, data.len());
        payload.extend_from_slice(data);
        self.ask(WRITE, &payload, |cmd, r| cmd == STATUS && !r.is_empty()).is_some_and(|r| r[0] == 0)
    }

    /// Reads the global state and every preset: the app's own way in,
    /// which is also what has the pad take writes.
    fn load(&mut self) -> Option<(Global, Vec<u8>)> {
        self.ask(QUERY, &[], |cmd, _| cmd == QUERY)?;
        let global = Global::decode(&self.read(GLOBAL, 0, GLOBAL_LEN)?)?;
        let presets = self.read(PRESETS_TYPE, 0, PRESETS * PRESET_LEN)?;
        Some((global, presets))
    }
}

/// Listens on the pad's controls port `master` for `<` and `>`, for
/// the pad thread to move the pad between apps.
fn watch_moves(master: &str, shared: Arc<Shared>) -> Option<midir::MidiInputConnection<()>> {
    let mut input = midir::MidiInput::new("odj").ok()?;
    input.ignore(midir::Ignore::All);
    let port = input
        .ports()
        .into_iter()
        .find(|p| input.port_name(p).is_ok_and(|label| crate::midi::stable_name(&p.id(), &label) == master))?;
    input
        .connect(
            &port,
            "odj-smc-pad-moves",
            move |_stamp, message, &mut ()| {
                let loaded = shared.loaded.lock().unwrap_or_else(|e| e.into_inner()).clone();
                let messages = match loaded {
                    Some(loaded) => translate(&loaded, message, &mut [u8::MAX; KNOBS]),
                    None => vec![message.to_vec()],
                };
                if let Some((forward, true)) = messages.iter().find_map(|m| moves(m)) {
                    shared.want.lock().unwrap_or_else(|e| e.into_inner()).step = Some(forward);
                    shared.wake.notify_all();
                }
            },
            (),
        )
        .ok()
}

/// The pad thread: see [`Device`].
fn run(master: &str, shared: &Arc<Shared>) {
    let mut hold = crate::smc_hold::Hold::new(0);
    loop {
        if shared.want.lock().unwrap_or_else(|e| e.into_inner()).stop {
            return;
        }
        if let Some(mut link) = Link::open(master, shared)
            && let Some((global, presets)) = link.load()
        {
            let stopped = talk(&mut link, shared, &mut hold, global, presets);
            *shared.loaded.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if stopped {
                return;
            }
        }
        // Not answering isn't gone: whichever app has the pad keeps it
        // while it's plugged in, and gets it straight back on answering
        // again. Unplugged, it's no app's.
        if crate::midi::port_id_for(master).is_none() {
            shared.holding.store(false, Ordering::Relaxed);
            hold.release();
        }
        let want = shared.want.lock().unwrap_or_else(|e| e.into_inner());
        if want.stop {
            return;
        }
        drop(shared.wake.wait_timeout(want, RETRY));
    }
}

/// Keeps talking to a pad that's just been read, until it stops
/// answering (`false`) or the device is dropped (`true`, with every
/// pad's own colour back unless another app is there to take the pad).
fn talk(link: &mut Link, shared: &Shared, hold: &mut crate::smc_hold::Hold, mut global: Global, mut presets: Vec<u8>) -> bool {
    let decode = |presets: &[u8], global: Global| {
        Preset::decode(&presets[global.preset * PRESET_LEN..(global.preset + 1) * PRESET_LEN]).map(Arc::new)
    };
    let Some(mut preset) = decode(&presets, global) else { return false };
    make_relative(link, global.preset, &mut preset);
    *shared.loaded.lock().unwrap_or_else(|e| e.into_inner()) = Some(Loaded { global, preset: preset.clone() });
    shared.bank_b.store(global.bank_b, Ordering::Relaxed);
    // What each pad's been lit with in the preset in use, as far as this
    // process knows: once another app's had the pad, nothing.
    let mut shown: [Option<u8>; PADS] = [Some(colour::OWN); PADS];
    let mut polled = Instant::now();
    let mut looked = Instant::now() - HOLD_EVERY;
    let mut holding = false;
    // Global state reads gone unanswered in a row.
    let mut missed = 0;
    // Which app this is, shown until then.
    let mut signing: Option<(Instant, [u8; PADS])> = None;
    loop {
        // odj-sampler lights bank B's pads whoever holds bank A's.
        let writing = holding || crate::smc_hold::target() == Some(crate::smc_hold::Target::Sampler);
        let (colours, step, stop) = {
            let want = shared.want.lock().unwrap_or_else(|e| e.into_inner());
            let wanted = |w: &Want| match signing {
                Some((_, sign)) => sign,
                None => w.colours,
            };
            let idle = |w: &Want| !w.stop && w.step.is_none() && (!writing || wanted(w).map(Some) == shown);
            let mut wait = POLL.saturating_sub(polled.elapsed()).min(HOLD_EVERY.saturating_sub(looked.elapsed()));
            if let Some((until, _)) = signing {
                wait = wait.min(until.saturating_duration_since(Instant::now()));
            }
            let mut want = if idle(&want) {
                shared.wake.wait_timeout(want, wait).map_or_else(|e| e.into_inner().0, |(w, _)| w)
            } else {
                want
            };
            (want.colours, want.step.take(), want.stop)
        };
        if stop {
            // Bank B's are odj-sampler's alone: its own colours back
            // whoever else is listening.
            let alone = !hold.others_listening();
            if writing && (alone || !holding) {
                for (pad, value) in shown.iter().enumerate() {
                    if *value != Some(colour::OWN) {
                        light(link, global.preset, &preset, pad, colour::OWN, groups());
                    }
                }
            }
            if alone {
                make_absolute(link, global.preset, &preset);
            }
            return true;
        }
        if let Some(forward) = step
            && holding
        {
            hold.step(forward);
            looked = Instant::now() - HOLD_EVERY;
        }
        if looked.elapsed() >= HOLD_EVERY {
            looked = Instant::now();
            let now = hold.tick();
            if now && !holding {
                shown = [None; PADS];
                signing = crate::smc_hold::target().map(|t| (Instant::now() + SIGN_FOR, sign(t)));
            } else if !now {
                signing = None;
            }
            holding = now;
            shared.holding.store(holding, Ordering::Relaxed);
            shared.knob_deck.store(crate::smc_hold::knob_decks(hold.holder())[0], Ordering::Relaxed);
        }
        if signing.is_some_and(|(until, _)| Instant::now() >= until) {
            signing = None;
        }
        if writing {
            let colours = signing.map_or(colours, |(_, sign)| sign);
            for (pad, (&want, shown)) in colours.iter().zip(shown.iter_mut()).enumerate() {
                if Some(want) != *shown {
                    // Not taken: tried again next time round.
                    if !light(link, global.preset, &preset, pad, want, groups()) {
                        *shown = None;
                        break;
                    }
                    *shown = Some(want);
                }
            }
        }
        if polled.elapsed() >= POLL {
            polled = Instant::now();
            let Some(now) = link.read(GLOBAL, 0, GLOBAL_LEN).and_then(|g| Global::decode(&g)) else {
                missed += 1;
                if missed >= MISSED {
                    return false;
                }
                continue;
            };
            missed = 0;
            if now.preset != global.preset {
                // The old preset's pads back as they were, and the new one read.
                if writing {
                    for (pad, &value) in shown.iter().enumerate() {
                        if value != Some(colour::OWN) {
                            light(link, global.preset, &preset, pad, colour::OWN, groups());
                        }
                    }
                }
                shown = [Some(colour::OWN); PADS];
                make_absolute(link, global.preset, &preset);
                let Some(read) = link.read(PRESETS_TYPE, 0, PRESETS * PRESET_LEN) else { return false };
                presets = read;
                let Some(p) = decode(&presets, now) else { return false };
                preset = p;
            }
            // Relative still: another app quitting may have put them back.
            let knobs = preset.knobs.clone();
            make_relative(link, now.preset, &mut preset);
            if now.bank_b != global.bank_b {
                shared.bank_b.store(now.bank_b, Ordering::Relaxed);
            }
            if now != global || preset.knobs != knobs {
                global = now;
                *shared.loaded.lock().unwrap_or_else(|e| e.into_inner()) = Some(Loaded { global, preset: preset.clone() });
            }
        }
    }
}

/// The pad records this process lights: bank B's in odj-sampler,
/// bank A's (every octave position's) in a deck.
fn groups() -> std::ops::Range<usize> {
    if crate::smc_hold::target() == Some(crate::smc_hold::Target::Sampler) { BANK_B..GROUPS } else { 0..BANK_B }
}

/// What an app taking the pad shows for a moment (see [`SIGN_FOR`]):
/// its deck's number across the pads, or an S for odj-sampler.
fn sign(target: crate::smc_hold::Target) -> [u8; PADS] {
    use crate::smc_hold::Target;
    // Top row first, as the pads are seen.
    let (rows, c) = match target {
        Target::Deck(1) => (["..#.", ".##.", "..#.", "..#."], colour::WHITE),
        Target::Deck(2) => (["###.", "...#", ".##.", "####"], colour::WHITE),
        Target::Deck(3) => (["###.", ".##.", "...#", "###."], colour::WHITE),
        Target::Deck(_) => (["#.#.", "#.#.", "####", "..#."], colour::WHITE),
        Target::Sampler => ([".###", "##..", "..##", "###."], colour::RED),
    };
    let mut pads = [colour::OFF; PADS];
    for (row, line) in rows.iter().enumerate() {
        for (column, dot) in line.chars().enumerate() {
            if dot == '#' {
                pads[(3 - row) * 4 + column] = colour::bright(c);
            }
        }
    }
    pads
}

/// Makes preset `index`'s (`preset`'s) knobs that send where they are
/// relative ([`KNOB_RELATIVE`]) in the pad's working copy, reading what
/// they are now first (another app may have changed them), and keeps
/// `preset`'s knobs as the pad has them.
fn make_relative(link: &mut Link, index: usize, preset: &mut Arc<Preset>) {
    let at = index * PRESET_LEN + KNOBS_AT;
    let Some(records) = link.read(PRESETS_TYPE, at as u32, KNOBS * KNOB_LEN) else { return };
    let mut knobs = preset.knobs.clone();
    for (i, r) in records.chunks(KNOB_LEN).enumerate() {
        let mut kind = r[0];
        if r[1] == 2 && kind == KNOB_ABSOLUTE && link.write(PRESETS_TYPE, (at + i * KNOB_LEN) as u32, &[KNOB_RELATIVE]) {
            kind = KNOB_RELATIVE;
        }
        knobs[i] = (r[1] == 2 && matches!(kind, KNOB_ABSOLUTE | KNOB_RELATIVE))
            .then(|| Knob { kind, channel: r[2] & 0x0F, cc: r[3] & 0x7F, min: r[4], max: r[5] });
    }
    if knobs != preset.knobs {
        Arc::make_mut(preset).knobs = knobs;
    }
}

/// Puts preset `index`'s (`preset`'s) relative knobs back to sending where
/// they are, as presets have them (odj made them relative: see
/// [`make_relative`]).
fn make_absolute(link: &mut Link, index: usize, preset: &Preset) {
    let at = index * PRESET_LEN + KNOBS_AT;
    for (i, knob) in preset.knobs.iter().enumerate() {
        if knob.is_some_and(|k| k.kind == KNOB_RELATIVE) {
            link.write(PRESETS_TYPE, (at + i * KNOB_LEN) as u32, &[KNOB_ABSOLUTE]);
        }
    }
}

/// Lights pad `pad` with `value` in the pad records `groups` of preset
/// `index` (`preset`): every octave position's, so it shows whichever
/// the pad's on, for a deck, or bank B's for odj-sampler ([`groups`]).
fn light(link: &mut Link, index: usize, preset: &Preset, pad: usize, value: u8, groups: std::ops::Range<usize>) -> bool {
    groups.into_iter().all(|group| {
        let record = group * PADS + pad;
        let rgb = colour::rgb(value).unwrap_or(preset.pads[record].rgb);
        link.write(PRESETS_TYPE, rgb_address(index, record), &rgb)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// [`translate`] with no knob heard yet.
    fn tr(at: &Loaded, message: &[u8]) -> Vec<Vec<u8>> {
        translate(at, message, &mut [u8::MAX; KNOBS])
    }

    /// The factory Performance preset, as the pad holds it.
    fn factory() -> Vec<u8> {
        let mut p = vec![0u8; PRESET_LEN];
        for (i, mmc) in [1u8, 2, 3, 4, 5].into_iter().enumerate() {
            let r = &mut p[i * BUTTON_LEN..];
            r[..12].copy_from_slice(&[2, 0, 0x19 + i as u8, 0, 0x7F, 6, 0xF0, 0x7F, 0x7F, 0x06, mmc, 0xF7]);
            r[BUTTON_LEN - 1] = 0xFF;
        }
        for k in 0..KNOBS {
            p[KNOBS_AT + k * KNOB_LEN..][..KNOB_LEN].copy_from_slice(&[0, 2, 0, 30 + k as u8, 0, 0x7F]);
        }
        for r in 0..GROUPS * PADS {
            let note = (4 + r).min(127) as u8;
            p[PADS_AT + r * PAD_LEN..][..8].copy_from_slice(&[9, note, 0, 0x7F, 0xF0, 0, 0, 0xFF]);
        }
        p
    }

    fn loaded(preset: &[u8], group: usize) -> Loaded {
        Loaded { global: Global { preset: 0, group, bank_b: false }, preset: Arc::new(Preset::decode(preset).unwrap()) }
    }

    #[test]
    fn packets_are_packed_as_the_pad_sends_them() {
        // The query, and the pad's "done" reply, as captured from the app.
        assert_eq!(to_sysex(&packet(QUERY, &[])), [0xF0, 0x00, 0x32, 0x45, 0x00, 0x00, 0x00, 0x40, 0x7F, 0xF7]);
        let done = [0xF0, 0x00, 0x32, 0x01, 0x08, 0x00, 0x00, 0x00, 0x00, 0x7F, 0x01, 0xF7];
        assert_eq!(parse(&done), Some((STATUS, vec![0])));
        let read = packet(READ, &place(GLOBAL, 0, 12));
        assert_eq!(to_sysex(&read), [
            0xF0, 0x00, 0x32, 0x0D, 0x41, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x00, 0x40, 0x01, 0x00, 0x00, 0x6F,
            0x01, 0xF7
        ]);
        let bytes: Vec<u8> = (0..=255).collect();
        assert_eq!(parse(&to_sysex(&packet(READ, &bytes))), Some((READ, bytes)));
        let mut bad = to_sysex(&packet(READ, &[1, 2, 3]));
        bad[8] ^= 1;
        assert_eq!(parse(&bad), None, "a wrong checksum");
    }

    #[test]
    fn the_pads_turn_into_the_fixed_layout_at_any_octave() {
        let p = factory();
        // At the octave position the user's pad was found on: notes 84–99.
        let at = loaded(&p, 5);
        assert_eq!(tr(&at, &[0x99, 84, 127]), [vec![PAD_STATUS, PAD_NOTE, 127]], "pad 1");
        assert_eq!(tr(&at, &[0x89, 99, 0]), [vec![0x89, PAD_NOTE + 15, 0]], "pad 16 let go");
        assert_eq!(tr(&at, &[0x99, 99, 0]), [vec![0x89, PAD_NOTE + 15, 0]], "a Note On at 0 too");
        assert_eq!(tr(&at, &[0x99, 52, 100]), [vec![PAD_STATUS, PAD_NOTE, 100]], "another position's");
        assert!(tr(&at, &[0x90, 84, 127]).is_empty(), "the wrong channel");
    }

    #[test]
    fn bank_b_pads_are_told_apart_by_their_notes_or_else_by_the_global_state() {
        let mut p = factory();
        // As the pad has them: bank B's records on notes 52–67, the same
        // as the fourth octave position's.
        for n in 0..PADS {
            p[PADS_AT + (BANK_B * PADS + n) * PAD_LEN + 1] = 52 + n as u8;
        }
        let at = |group, bank_b| Loaded { global: Global { group, bank_b, ..loaded(&p, group).global }, ..loaded(&p, group) };
        // At the octave position the user's pad was found on (84–99),
        // Pad Bank pressed, not yet read: the note says.
        assert!(!in_bank_b(&at(5, false), &[0x99, 84, 127]));
        assert!(in_bank_b(&at(5, false), &[0x99, 52, 127]), "pad 1 as captured on bank B");
        assert!(in_bank_b(&at(5, false), &[0x89, 67, 0]), "pad 16 let go");
        assert_eq!(tr(&at(5, false), &[0x99, 67, 90]), [vec![PAD_STATUS, PAD_NOTE + 15, 90]], "the same pads as bank A's");
        // On the octave position with bank B's notes, the global state.
        assert!(!in_bank_b(&at(3, false), &[0x99, 52, 127]));
        assert!(in_bank_b(&at(3, true), &[0x99, 52, 127]));
        assert!(!in_bank_b(&at(5, true), &[0x99, 84, 127]), "bank A's note: bank A, not yet read");
        assert!(!in_bank_b(&at(5, true), &[0xB0, 52, 127]), "not a pad");

        assert!(is_pad_note(&at(5, false), &[0x99, 84, 127]) && is_pad_note(&at(5, false), &[0x99, 52, 127]));
        assert!(!is_pad_note(&at(5, false), &[0x90, 84, 127]), "the wrong channel");
        assert!(is_stop_pressed(&[0xB0, BUTTON_CC + 3, 127]) && !is_stop_pressed(&[0xB0, BUTTON_CC + 3, 0]));
        assert!(!is_stop_pressed(&[0xB0, BUTTON_CC + 2, 127]), "Play");
        assert!(is_pad(&[PAD_STATUS, PAD_NOTE + 15, 1]) && is_pad(&[0x89, PAD_NOTE, 0]));
        assert!(!is_pad(&[PAD_STATUS, PAD_NOTE + 16, 1]) && !is_pad(&[0xB0, BUTTON_CC + 2, 127]));
        let mut global = [0u8; GLOBAL_LEN];
        global[6] = 5;
        assert_eq!(Global::decode(&global).map(|g| g.bank_b), Some(false));
        global[11] = 1;
        assert_eq!(Global::decode(&global), Some(Global { preset: 0, group: 5, bank_b: true }));
    }

    #[test]
    fn a_reassigned_knob_is_where_it_is_on_the_pad() {
        let mut p = factory();
        // Knob 1 moved to CC 74 on channel 3, its range halved.
        p[KNOBS_AT..KNOBS_AT + KNOB_LEN].copy_from_slice(&[0, 2, 2, 74, 0, 63]);
        let at = loaded(&p, 2);
        let mut last = [u8::MAX; KNOBS];
        assert!(translate(&at, &[0xB2, 74, 30], &mut last).is_empty(), "only where it is, the first time");
        assert_eq!(translate(&at, &[0xB2, 74, 31], &mut last), [vec![0xB0, KNOB_CC, 2]], "its range is the whole of it");
        assert_eq!(translate(&at, &[0xB2, 74, 30], &mut last), [vec![0xB0, KNOB_CC, 126]], "two steps back");
        assert!(translate(&at, &[0xB0, 30, 5], &mut last).is_empty(), "where it was");
        assert!(translate(&at, &[0xB0, 45, 5], &mut last).is_empty(), "bank B's last knob, first heard");
        assert_eq!(translate(&at, &[0xB0, 45, 9], &mut last), [vec![0xB0, KNOB_CC + 15, 4]]);
    }

    #[test]
    fn relative_knobs_click_a_step_at_a_time() {
        let mut p = factory();
        p[KNOBS_AT] = KNOB_RELATIVE;
        let at = loaded(&p, 2);
        assert_eq!(tr(&at, &[0xB0, 30, 127]), [vec![0xB0, KNOB_CC, 1]], "a click right");
        assert_eq!(tr(&at, &[0xB0, 30, 0]), [vec![0xB0, KNOB_CC, 127]], "a click left");
        assert!(tr(&at, &[0xB0, 30, 54]).is_empty(), "where it is: not relative yet after all");
        let records: Vec<_> = Preset::decode(&p).unwrap().knobs;
        assert_eq!(records[0].map(|k| k.kind), Some(KNOB_RELATIVE));
        assert_eq!(records[1].map(|k| k.kind), Some(KNOB_ABSOLUTE));
        p[KNOBS_AT + KNOB_LEN] = 1;
        assert_eq!(Preset::decode(&p).unwrap().knobs[1], None, "aftertouch isn't a knob odj reads");
    }

    #[test]
    fn the_transport_buttons_press_and_let_go() {
        // The factory Performance preset's, as `<` and `>` sent them: CC 25
        // and 26 (not the MMC their records carry).
        let at = loaded(&factory(), 2);
        assert_eq!(tr(&at, &[0xB0, 25, 127]), [vec![0xB0, BUTTON_CC, 127]]);
        assert_eq!(tr(&at, &[0xB0, 26, 0]), [vec![0xB0, BUTTON_CC + 1, 0]]);
        assert!(tr(&at, &[0xF0, 0x7F, 0x7F, 0x06, 0x02, 0xF7]).is_empty(), "no MMC");
        let mut p = factory();
        // The DAW preset's: notes.
        p[..6].copy_from_slice(&[5, 0, 0x2E, 0, 0, 6]);
        let at = loaded(&p, 2);
        assert_eq!(tr(&at, &[0x90, 0x2E, 127]), [vec![0xB0, BUTTON_CC, 127]]);
        assert_eq!(tr(&at, &[0x80, 0x2E, 0]), [vec![0xB0, BUTTON_CC, 0]]);
    }

    #[test]
    fn an_app_taking_the_pad_shows_its_number_and_lt_gt_move_it() {
        use crate::smc_hold::Target;
        let one = sign(Target::Deck(1));
        let lit: Vec<usize> = (0..PADS).filter(|&p| one[p] != colour::OFF).collect();
        // A 1: the third column all the way up, and its flag.
        assert_eq!(lit, [2, 6, 9, 10, 14]);
        assert!(lit.iter().all(|&p| one[p] == colour::bright(colour::WHITE)));
        assert_eq!(sign(Target::Sampler)[0], colour::bright(colour::RED), "an S, in the sampler's red");
        assert_eq!(moves(&[0xB0, BUTTON_CC, 127]), Some((false, true)), "< down");
        assert_eq!(moves(&[0xB0, BUTTON_CC + 1, 0]), Some((true, false)), "> let go");
        assert_eq!(moves(&[0xB0, BUTTON_CC + 2, 127]), None, "Play");
        assert!(is_knob(&[0xB0, KNOB_CC, 5]) && is_knob(&[0xB0, KNOB_CC + 15, 5]), "every app hears the knobs");
        assert!(!is_knob(&[0xB0, BUTTON_CC + 2, 127]) && !is_knob(&[PAD_STATUS, PAD_NOTE, 127]));
        assert!(is_play_or_stop(&[0xB0, BUTTON_CC + 2, 127]) && is_play_or_stop(&[0xB0, BUTTON_CC + 3, 0]), "every deck hears Play and Stop");
        assert!(!is_play_or_stop(&[0xB0, BUTTON_CC + 4, 127]) && !is_play_or_stop(&[0xB0, BUTTON_CC + 1, 127]), "Rec is the mixer's, > the pad's");
    }

    #[test]
    fn colours_come_dim_and_bright_and_own() {
        use colour::*;
        assert_eq!(rgb(OWN), None);
        assert_eq!(rgb(OFF), Some([0, 0, 0]));
        assert_eq!(rgb(bright(GREEN)), Some([0, 255, 0]));
        assert_eq!(rgb(dim(GREEN)), Some([0, 31, 0]));
        assert_eq!(rgb(bright(WHITE)), Some([255, 255, 255]));
        assert_eq!(rgb(127), Some([0, 0, 0]), "no such colour");
        // The address of pad 1's colour at the factory starting octave,
        // as found on the pad.
        assert_eq!(rgb_address(0, 2 * PADS), 0x418);
    }
}

/// Against a pad plugged in: `cargo test -p odj-core smc_pad::live -- --ignored --nocapture`.
#[cfg(test)]
mod live {
    use super::*;

    #[test]
    #[ignore]
    fn reads_the_pad_and_lights_it() {
        let name = crate::midi::list_ports()
            .into_iter()
            .map(|(id, label)| crate::midi::stable_name(&id, &label))
            .find(|n| n.contains(PORT))
            .expect("no SMC-PAD plugged in");
        println!("port {name}");
        let device = Device::for_port(&name).unwrap();
        let t0 = Instant::now();
        while device.shared.loaded.lock().unwrap().is_none() {
            assert!(t0.elapsed() < Duration::from_secs(5), "never read");
            std::thread::sleep(Duration::from_millis(10));
        }
        let loaded = device.shared.loaded.lock().unwrap().clone().unwrap();
        println!("read in {:?}: {:?}", t0.elapsed(), loaded.global);
        println!("knobs {:?}", loaded.preset.knobs.iter().map(|k| k.map(|k| (k.channel + 1, k.cc))).collect::<Vec<_>>());
        println!("buttons {:?}", loaded.preset.buttons);
        let g = loaded.global.group;
        println!("pads {:?}", loaded.preset.pads[g * PADS..(g + 1) * PADS].iter().map(|p| p.note).collect::<Vec<_>>());
        for pad in 0..PADS {
            device.set_colour(pad, colour::bright(1 + (pad % 8) as u8));
        }
        std::thread::sleep(Duration::from_secs(4));
        drop(device);
        println!("restored");
    }

    /// Prints every preset's knob records.
    #[test]
    #[ignore]
    fn knob_records() {
        let master = crate::midi::list_ports()
            .into_iter()
            .map(|(id, label)| crate::midi::stable_name(&id, &label))
            .find(|n| n.contains(PORT))
            .expect("no SMC-PAD plugged in");
        let mut link = Link::open(&master, &Arc::new(Shared::default())).expect("open");
        let (global, presets) = link.load().expect("load");
        println!("active preset {}", global.preset);
        for p in 0..PRESETS {
            let at = p * PRESET_LEN + KNOBS_AT;
            let records: Vec<_> = presets[at..at + KNOBS * KNOB_LEN].chunks(KNOB_LEN).collect();
            println!("preset {p}: {records:?}");
        }
    }

    /// Prints what knob 1 (bottom left, bank A) sends for 10 s each with
    /// its record's first two bytes as `SMC_PROBE` says, on CC 100 (the
    /// pad's working copy), then puts it back.
    #[test]
    #[ignore]
    fn knob_in_relative_mode() {
        let master = crate::midi::list_ports()
            .into_iter()
            .map(|(id, label)| crate::midi::stable_name(&id, &label))
            .find(|n| n.contains(PORT))
            .expect("no SMC-PAD plugged in");
        let mut link = Link::open(&master, &Arc::new(Shared::default())).expect("open");
        let (global, presets) = link.load().expect("load");
        let at = global.preset * PRESET_LEN + KNOBS_AT;
        let original = presets[at..at + KNOB_LEN].to_vec();
        println!("knob 1 record {original:?}");
        let mut input = midir::MidiInput::new("odj-probe").unwrap();
        input.ignore(midir::Ignore::All);
        let port = input
            .ports()
            .into_iter()
            .find(|p| input.port_name(p).is_ok_and(|label| crate::midi::stable_name(&p.id(), &label) == master))
            .unwrap();
        let t0 = Instant::now();
        let _conn = input
            .connect(
                &port,
                "odj-probe",
                move |_, m, _| {
                    if m.first() != Some(&0xF0) {
                        println!("{:>6} ms  {m:?}", t0.elapsed().as_millis());
                    }
                },
                (),
            )
            .unwrap();
        // SMC_PROBE: the records' first two bytes to try, as
        // "a,b;a,b;…", CC 100 each; 10 s each.
        let phases: Vec<(u8, u8)> = std::env::var("SMC_PROBE")
            .unwrap_or_else(|_| "2,2;1,2".into())
            .split(';')
            .map(|p| {
                let (a, b) = p.split_once(',').unwrap();
                (a.parse().unwrap(), b.parse().unwrap())
            })
            .collect();
        for (phase, (first, second)) in phases.into_iter().enumerate() {
            let mut record = original.clone();
            (record[0], record[1], record[3]) = (first, second, 100);
            assert!(link.write(PRESETS_TYPE, at as u32, &record), "write");
            println!("PHASE {}: record {record:?} — TURN KNOB 1", phase + 1);
            std::thread::sleep(Duration::from_secs(10));
        }
        let ok = link.write(PRESETS_TYPE, at as u32, &original);
        println!("restored: {ok}");
    }
}
