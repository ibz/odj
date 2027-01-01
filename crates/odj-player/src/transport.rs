//! A DJ controller's deck section driving this deck: Play, Cue, Sync,
//! loops, the tempo fader, the jog wheel, the Roll and Beatjump pads, the
//! browser and Load, for a controller with a built-in mapping
//! (`odj_core::midi_profiles::deck_controls`) — nothing to learn — and
//! its lights showing this deck (`deck_lights`). Opened on whichever device this deck's pads use (see
//! `midi.rs`), so picking a controller for a deck picks its whole deck
//! section, and each deck takes only its own part of a two-deck one.
//!
//! Buttons act on the deck right on the MIDI thread, as the pads do, so
//! Play and Cue land as soon as they're pressed rather than on the app's
//! next frame. What they have to say goes back as [`Event`]s, and so does
//! anything that's the app's to do (the browser). The jog wheel bends a
//! playing deck, or searches with Shift held, through [`Jog`], which the
//! app reads each frame along with the keys' own bend and search.

use std::collections::HashMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use odj_core::display::{Cell, DeckView, Row};
use odj_core::lights::Lights;
use odj_core::midi::MidiKey;
use odj_core::midi_profiles::{self, RING_STEPS, Ring, RingLight, AUTO_LOOP_BEATS, DeckControl, DeckLight, Light, MessageKind, PAD_JUMP_BEATS, PAD_ROLL_BEATS, PadMode, ROLL_BEATS};

use crate::engine::{Deck, LoopEdge, Snapshot};

/// How far a paused deck's playhead moves per jog tick, in CD frames
/// (1/75 s) — the same unit `,`/`.` step by — and so does a loop's out
/// point while it's being adjusted (×[`JOG_SHIFT_FACTOR`] with Shift
/// held, as `Shift+,`/`.` move it ×10).
const JOG_PAUSED_FRAMES: f64 = 0.5;
const JOG_SHIFT_FACTOR: f64 = 10.0;
/// How much a playing deck is bent per jog tick per second, in percent:
/// a steady turn of about a revolution a second bends by around 10%.
const JOG_BEND_PER_TICK_PER_SEC: f64 = 0.04;
const JOG_BEND_MAX: f64 = 16.0;
/// How fast Shift+jog searches per tick per second, in multiples of
/// normal speed: a revolution a second searches at about 8×.
const JOG_SEARCH_PER_TICK_PER_SEC: f64 = 0.032;
const JOG_SEARCH_MAX: f64 = 32.0;
/// On a controller without Shift whose encoders speed up when turned
/// fast (the Zero SL MkII's, see `midi_profiles::sign_bit_encoders`), a
/// jog step this big searches rather than bends — and so does every step
/// for [`FAST_JOG_HOLD`] after one, so a spin doesn't flick back to
/// bending on the smaller steps it sends along the way.
const FAST_JOG_STEPS: f64 = 12.0;
const FAST_JOG_HOLD: std::time::Duration = std::time::Duration::from_millis(250);
/// How many tempo steps a click of an endless tempo knob
/// (`DeckControl::TempoStep`) is, turned fast: [`FAST_CLICKS`] within
/// [`FAST_CLICK_WINDOW`], as a fast-turned jog searches.
const FAST_TEMPO_STEPS: f64 = 8.0;
/// On a controller whose encoders send a click at a time (an SMC-PAD's,
/// see `midi_profiles::click_encoders`), this many jog clicks within
/// [`FAST_CLICK_WINDOW`] search rather than bend, then on for
/// [`FAST_JOG_HOLD`] after each.
const FAST_CLICKS: usize = 4;
const FAST_CLICK_WINDOW: std::time::Duration = std::time::Duration::from_millis(120);
/// How far off the tempo can be, as a factor, and the phase, in beats,
/// and still read as matched on the beatmatch guide.
const GUIDE_TEMPO: f64 = 0.001;
const GUIDE_PHASE: f64 = 0.02;
/// How close (as a share of the tempo range) the tempo fader has to come
/// to the deck's actual tempo before it takes over — so a fader left
/// somewhere else after the keys moved the tempo doesn't make it jump.
const PICKUP: f64 = 0.02;

/// What a controller's button has to say, or ask of the app.
#[derive(Debug, PartialEq)]
pub enum Event {
    Status(&'static str),
    /// A loop size changed: the app saves it, as for `[`/`]`.
    SizesChanged,
    /// A memory point was deleted: the app saves the track's memory, as
    /// for `X`.
    MemoryDeleted(u8),
    Browse(Browse),
}

/// The browser's controls, for the app to act on: they work its browse
/// screens as their keys do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Browse {
    /// This deck's Load button.
    Load,
    /// Another deck's Load button.
    OtherLoad,
    /// The browse encoder turned, by this many steps (negative: up).
    Scroll(i32),
    /// The browse encoder turned with Shift held, by this many steps
    /// (negative: back).
    ShiftScroll(i32),
    /// This deck's own browse encoder turned, by this many steps
    /// (negative: up): opens the browser first.
    Turn(i32),
    /// Back out of the browser.
    Back,
    /// The browse encoder pushed…
    Push,
    /// …with Shift held.
    ShiftPush,
}

/// The jog wheel's turning, for bending a playing deck or, with Shift
/// held, searching.
pub struct Jog {
    ticks: f64,
    search_ticks: f64,
    velocity: f64,
    search_velocity: f64,
    read_at: Instant,
}

impl Default for Jog {
    fn default() -> Self {
        Self { ticks: 0.0, search_ticks: 0.0, velocity: 0.0, search_velocity: 0.0, read_at: Instant::now() }
    }
}

impl Jog {
    /// The bend, in percent, and the search speed, in multiples of normal,
    /// for how fast the wheel's turned since the last call — smoothed, and
    /// easing back to 0 within a few frames once it stops. Call once a
    /// frame.
    pub fn read(&mut self) -> (f64, f64) {
        let now = Instant::now();
        let dt = now.duration_since(self.read_at).as_secs_f64().max(0.005);
        self.read_at = now;
        let smooth = |velocity: &mut f64, ticks: &mut f64| {
            let rate = std::mem::take(ticks) / dt;
            *velocity = 0.5 * *velocity + 0.5 * rate;
            if velocity.abs() < 1.0 {
                *velocity = 0.0;
            }
            *velocity
        };
        let bend = smooth(&mut self.velocity, &mut self.ticks) * JOG_BEND_PER_TICK_PER_SEC;
        let search = smooth(&mut self.search_velocity, &mut self.search_ticks) * JOG_SEARCH_PER_TICK_PER_SEC;
        (bend.clamp(-JOG_BEND_MAX, JOG_BEND_MAX), search.clamp(-JOG_SEARCH_MAX, JOG_SEARCH_MAX))
    }
}

/// This deck's controls on one controller, live while this is.
pub struct Transport {
    pub jog: Arc<Mutex<Jog>>,
    pub events: Receiver<Event>,
    /// The controller's lights for this deck, if it has any and its output
    /// opened.
    lights: Option<(Lights, Vec<(DeckLight, Light)>)>,
    /// Its encoder rings showing this deck, if it has any.
    rings: Vec<(Ring, RingLight)>,
    /// The controller's display, if it has one: this deck's half goes to
    /// odj-mixer, which writes it (see `odj_core::display`).
    display: Option<Display>,
    /// This deck's number.
    deck: u8,
    /// odj-sampler's pads as last read (see
    /// `odj_core::display::sampler_pads`), and when, for pads lit by them.
    sampler: Option<(Instant, Option<String>)>,
    /// Whether odj-mixer has this deck on the headphones, as last looked
    /// at, and when (see `DeckLight::HeadphoneCue`).
    cued: Option<(Instant, bool)>,
    _conn: midir::MidiInputConnection<()>,
}

/// How often this deck's half of the display is sent.
const DISPLAY_EVERY: std::time::Duration = std::time::Duration::from_millis(100);

struct Display {
    sender: odj_core::display::Sender,
    deck: u8,
    /// The row of this deck's controls last touched, and when.
    touched: Arc<Mutex<Option<(Row, f64)>>>,
    /// Where its fine tempo fader is (see `State::tempo_fine`).
    fine: Arc<AtomicU8>,
    sent_at: Option<Instant>,
}

impl Transport {
    /// Shows `snap` on the controller's lights, with the beatmatch guide's
    /// tempo (see `Deck::tempo_guide`). Call once a frame: only what
    /// changed is sent.
    pub fn show(&mut self, snap: &Snapshot, tempo_guide: Option<f64>) {
        let Some((lights, map)) = &mut self.lights else { return };
        // Twice a second, on the clock every deck shares, so two decks'
        // lights blink together.
        let blink = (odj_core::link::now() * 2.0) as i64 % 2 == 0;
        if snap.pad_mode != PadMode::Sampler {
            self.sampler = None;
        } else if self.sampler.as_ref().is_none_or(|(at, _)| at.elapsed() >= DISPLAY_EVERY) {
            self.sampler = Some((Instant::now(), odj_core::display::sampler_pads()));
        }
        let sampler = self.sampler.as_ref().and_then(|(_, pads)| pads.as_deref());
        if map.iter().any(|&(light, _)| light == DeckLight::HeadphoneCue)
            && self.cued.is_none_or(|(at, _)| at.elapsed() >= DISPLAY_EVERY)
        {
            self.cued = Some((Instant::now(), odj_core::control::any_running(&odj_core::control::cued_role(self.deck))));
        }
        let cued = self.cued.is_some_and(|(_, cued)| cued);
        for &(light, out) in map.iter() {
            if let DeckLight::ModePad(i) = light {
                lights.set(out.status, out.number, mode_pad_value(self.deck, i, snap, sampler));
                continue;
            }
            if light == DeckLight::CueBeat {
                lights.set(out.status, out.number, cue_beat_value(snap, tempo_guide));
                continue;
            }
            if light == DeckLight::PlayBeat {
                lights.set(out.status, out.number, play_beat_value(snap));
                continue;
            }
            if light == DeckLight::SyncGuide {
                lights.set(out.status, out.number, sync_guide_value(snap, tempo_guide, blink));
                continue;
            }
            let on = match light {
                DeckLight::SyncOrMaster if snap.sync.master => blink,
                DeckLight::PadMode(mode) if mode == snap.pad_mode && snap.pad_page == 1 => blink,
                DeckLight::PadMode(mode)
                    if snap.pad_mode == PadMode::Sampler
                        && snap.pad_page == 1
                        && midi_profiles::SAMPLER_MODE_PAIR.contains(&mode) =>
                {
                    blink
                }
                DeckLight::HeadphoneCue => cued,
                DeckLight::LoopIn if snap.loop_adjust == Some(LoopEdge::In) => blink,
                DeckLight::LoopOut if snap.loop_adjust == Some(LoopEdge::Out) => blink,
                light => lit(light, snap, tempo_guide),
            };
            lights.show(out, on);
        }
        for &(ring, out) in &self.rings {
            lights.set(out.status, out.style_cc, out.style_value());
            lights.set(out.status, out.value_cc, ring_value(ring, snap));
        }
    }

    /// Sends this deck's half of the controller's display, if it has
    /// one, for a deck in state `snap`. Call once a frame.
    pub fn show_display(&mut self, snap: &Snapshot, tempo_guide: Option<f64>) {
        let Some(display) = &mut self.display else { return };
        if display.sent_at.is_some_and(|at| at.elapsed() < DISPLAY_EVERY) {
            return;
        }
        display.sent_at = Some(Instant::now());
        let touched = *display.touched.lock().unwrap_or_else(|e| e.into_inner());
        let sampler = (snap.pad_mode == PadMode::Sampler).then(odj_core::display::sampler_pads).flatten();
        let fine = display.fine.load(Ordering::Relaxed);
        display.sender.send(&deck_view_with(display.deck, snap, tempo_guide, touched, fine, sampler.as_deref()));
    }
}

/// What ring `ring` shows for a deck in state `snap`: dark with nothing
/// to show.
fn ring_value(ring: Ring, snap: &Snapshot) -> u8 {
    match ring {
        Ring::Progress => snap.track.as_ref().map_or(0, |t| {
            let duration = t.duration();
            if duration > 0.0 { RingLight::value(snap.pos / f64::from(t.sample_rate) / duration) } else { 0 }
        }),
        // A step per light, from 1/16 of a beat to 32 beats (and 64 on the
        // last light).
        Ring::LoopSize => {
            let beats = if snap.looping { snap.loop_beats.unwrap_or(snap.loop_size) } else { snap.loop_size };
            1 + (beats.log2() + 4.0).round().clamp(0.0, f64::from(RING_STEPS - 1)) as u8
        }
        Ring::Trim | Ring::Level => 0,
    }
}

/// Deck `deck`'s half of a controller's display, in state `snap`.
#[cfg(test)]
fn deck_view(deck: u8, snap: &Snapshot, tempo_guide: Option<f64>, touched: Option<(Row, f64)>) -> DeckView {
    deck_view_with(deck, snap, tempo_guide, touched, 64, None)
}

/// [`deck_view`], with odj-sampler's pads' state (see
/// `odj_core::display::sampler_pads`) while it's running.
fn deck_view_with(
    deck: u8,
    snap: &Snapshot,
    tempo_guide: Option<f64>,
    touched: Option<(Row, f64)>,
    fine: u8,
    sampler: Option<&str>,
) -> DeckView {
    const MODES: [(PadMode, &str); 4] =
        [(PadMode::HotCue, "HOT CUE"), (PadMode::AutoLoop, "AUTOLOOP"), (PadMode::Roll, "ROLL"), (PadMode::BeatJump, "BEATJUMP")];
    let top: String = MODES
        .iter()
        .map(|&(mode, name)| {
            // `>` on the first page of pads, `*` on the second.
            // In Sampler mode, the two buttons that chose it say so.
            if snap.pad_mode == PadMode::Sampler && midi_profiles::SAMPLER_MODE_PAIR.contains(&mode) {
                return odj_core::display::fit(if snap.pad_page == 1 { "*SAMPLER" } else { ">SAMPLER" }, 9);
            }
            let mark = match (mode == snap.pad_mode, snap.pad_page) {
                (false, _) => ' ',
                (true, 0) => '>',
                (true, _) => '*',
            };
            odj_core::display::fit(&format!("{mark}{name}"), 9)
        })
        .collect();
    // The right end shows what the pads do in their mode: in Hot Cue
    // mode, which hold a memory (`[12--]`, the first two); in the others,
    // the loop, roll or jump each pad makes, the one playing in brackets.
    let page = usize::from(snap.pad_page.min(1));
    let memories = match snap.pad_mode {
        PadMode::HotCue => snap.track.is_some().then(|| {
            let pads: String = (0..4)
                .map(|i| {
                    let n = i + 4 * page;
                    if snap.memories.len() > n { char::from(b'1' + n as u8) } else { '-' }
                })
                .collect();
            format!("[{pads}]")
        }),
        PadMode::AutoLoop => {
            let playing = |i: usize| {
                snap.looping
                    && snap.roll.is_none()
                    && snap.loop_beats.is_some_and(|b| (b - AUTO_LOOP_BEATS[page][i]).abs() < 1e-6)
            };
            Some(pad_legend([["1", "2", "4", "8"], ["/4", "/2", "16", "32"]][page], playing))
        }
        PadMode::Roll => {
            let held =
                |i: usize| snap.roll.is_some_and(|b| (b - ROLL_BEATS[usize::from(PAD_ROLL_BEATS[page][i])]).abs() < 1e-9);
            Some(pad_legend([["/4", "/2", "1", "2"], ["/8", "4", "8", "16"]][page], held))
        }
        PadMode::BeatJump => Some(["-4-1+1+4", "-8-2+2+8"][page].to_string()),
        // Which of the sampler's pads they play.
        // Which of the sampler's pads they play — with it running, from
        // the first, and what's on each: `S9[oo-*]`.
        PadMode::Sampler => {
            let first = 1 + 4 * usize::from(deck.saturating_sub(1).min(1)) + midi_profiles::SAMPLER_PAGE_PADS * page;
            Some(match sampler {
                Some(pads) => {
                    let four: String = pads.chars().skip(first - 1).take(4).collect();
                    format!("S{first}[{four}]")
                }
                None => format!("SMP {first}-{}", first + 3),
            })
        }
    };
    let room = odj_core::display::HALF - memories.as_ref().map_or(0, |m| m.len() + 1);
    let overview = |with_tempo: bool| {
        let mut line = format!("D{deck} ");
        let Some(track) = &snap.track else {
            line.push_str("--  no track");
            return line;
        };
        line.push_str(if snap.playing { ">  " } else { "|| " });
        match snap.bpm {
            Some(bpm) => line.push_str(&format!("{:.1}", bpm * (1.0 + snap.tempo / 100.0))),
            None => line.push_str("---.-"),
        }
        // Not synced, with another deck to match: the beatmatch guide, as
        // the Inpulse's arrows show it, in place of the tempo.
        if let Some(guide) = guide(snap, tempo_guide) {
            line.push_str(&format!(" {guide}"));
        } else if with_tempo {
            line.push_str(&format!(" {:+.1}%", snap.tempo));
        }
        let left = (track.duration() - snap.pos / f64::from(track.sample_rate)).max(0.0);
        line.push_str(&format!(" -{}:{:02}", (left / 60.0) as u32, (left % 60.0) as u32));
        if snap.looping {
            line.push_str(&format!(" L{}", beats(snap.loop_beats.unwrap_or(snap.loop_size))));
        }
        if snap.sync.master {
            line.push_str(" MST");
        } else if snap.sync.synced {
            line.push_str(" SYNC");
        }
        line
    };
    // The tempo goes first when there isn't room: the BPM says as much.
    let mut bottom = overview(true);
    if bottom.len() > room {
        bottom = overview(false);
    }
    if let Some(memories) = memories {
        bottom = odj_core::display::fit(&bottom, room) + " " + &memories;
    }
    let cell = |row, column, label: &str, value: String| Cell { row, column, label: label.into(), value };
    let loop_size = if snap.looping { snap.loop_beats.unwrap_or(snap.loop_size) } else { snap.loop_size };
    DeckView {
        deck,
        idle: [top, bottom],
        cells: vec![
            cell(Row::Encoders, 0, "JOG", String::new()),
            cell(Row::Encoders, 1, "LOOP", format!("{} bt", beats(loop_size))),
            cell(Row::Encoders, 3, "BROWSE", String::new()),
            cell(Row::Faders, 1, "TEMPO", format!("{:+.2}%", snap.tempo)),
            cell(Row::Faders, 2, "FINE", format!("{:+.3}%", fine_percent(fine, snap.range.percent()))),
        ],
        touched,
        track: snap.track.as_ref().map(|t| (t.artist.clone().unwrap_or_default(), t.title.clone())),
    }
}

/// The beatmatch guide for a deck in state `snap` (see [`lit`]): whether
/// to speed up or slow down, then once the tempo matches, whether the
/// beats are behind, ahead or together. `None` while synced, or with
/// nothing to match.
fn guide(snap: &Snapshot, tempo_guide: Option<f64>) -> Option<&'static str> {
    if snap.sync.synced || snap.sync.master || tempo_guide.is_none() {
        return None;
    }
    let on = |light| lit(light, snap, tempo_guide);
    Some(if on(DeckLight::SpeedUp) {
        "FASTER"
    } else if on(DeckLight::SlowDown) {
        "SLOWER"
    } else if on(DeckLight::PhaseBehind) {
        "BEHIND"
    } else if on(DeckLight::PhaseAhead) {
        "AHEAD"
    } else {
        "LOCKED"
    })
}

/// The four pads' `names`, spaced, the one `active` in brackets
/// instead: `1 2[4]8`.
fn pad_legend(names: [&str; 4], active: impl Fn(usize) -> bool) -> String {
    let mut out = String::new();
    for (i, name) in names.iter().enumerate() {
        if active(i) {
            out.push_str(&format!("[{name}]"));
        } else {
            if !out.is_empty() && !out.ends_with(']') {
                out.push(' ');
            }
            out.push_str(name);
        }
    }
    out
}

/// A number of beats as it's read: 4, 1/2, 1/16.
fn beats(b: f64) -> String {
    if b >= 1.0 { format!("{}", b.round() as u32) } else { format!("1/{}", (1.0 / b).round() as u32) }
}

/// What's said when a deck's pads go into `mode`.
fn pad_mode_status(mode: PadMode) -> &'static str {
    match mode {
        PadMode::HotCue => "Pads: hot cues",
        PadMode::AutoLoop => "Pads: auto loops of 1, 2, 4 and 8 beats",
        PadMode::Roll => "Pads: rolls of 1/4, 1/2, 1 and 2 beats",
        PadMode::BeatJump => "Pads: beatjump -4, -1, +1 and +4 beats",
        PadMode::Sampler => "Pads: sampler",
    }
}

/// Whether `light` is lit for a deck in state `snap`.
fn lit(light: DeckLight, snap: &Snapshot, tempo_guide: Option<f64>) -> bool {
    use DeckLight::*;
    // The phase only once the tempo matches: until then it drifts anyway.
    let phase = tempo_guide.filter(|g| (g - 1.0).abs() <= GUIDE_TEMPO).and(snap.sync.phase).map(|(_, beats)| beats);
    match light {
        Play | PlayBeat => snap.playing || snap.sync.waiting,
        // Paused on the cue point, ready to go from there, or previewing it.
        Cue | CueBeat => snap.track.is_some() && (snap.cue_preview || (!snap.playing && (snap.pos - snap.cue).abs() < 1.0)),
        Sync => snap.sync.synced,
        SyncMaster => snap.sync.master,
        SyncOrMaster | SyncGuide => snap.sync.synced || snap.sync.master,
        Slip => snap.slip,
        Quantize => snap.quantize,
        Loop | LoopIn | LoopOut => snap.looping,
        Memory(i) => snap.memories.len() > usize::from(i),
        Roll(i) => snap.roll.is_some_and(|beats| (beats - ROLL_BEATS[usize::from(i)]).abs() < 1e-9),
        BeatJump(_) => false,
        PadMode(mode) => {
            snap.pad_mode == mode
                || (snap.pad_mode == self::PadMode::Sampler && midi_profiles::SAMPLER_MODE_PAIR.contains(&mode))
        }
        SpeedUp => tempo_guide.is_some_and(|g| g > 1.0 + GUIDE_TEMPO),
        SlowDown => tempo_guide.is_some_and(|g| g < 1.0 - GUIDE_TEMPO),
        PhaseBehind => phase.is_some_and(|p| p < -GUIDE_PHASE),
        PhaseAhead => phase.is_some_and(|p| p > GUIDE_PHASE),
        Beat => beat_lit(snap),
        ModePad(_) => false, // see `mode_pad_value`
        HeadphoneCue => false, // odj-mixer's: see `Transport::show`
    }
}

/// The colour (see `odj_core::smc_pad::colour`) pad `i` of deck `deck`'s
/// that its pad mode decides shows, in state `snap`, with odj-sampler's
/// pads `sampler` (see `odj_core::display::sampler_pads`): the mode's
/// colour, bright for a memory there, the loop or roll it makes playing,
/// or its sample playing; dim otherwise, and dark for a sampler pad with
/// nothing on it.
fn mode_pad_value(deck: u8, i: u8, snap: &Snapshot, sampler: Option<&str>) -> u8 {
    use odj_core::smc_pad::colour::{OFF, bright, dim};
    let colour = midi_profiles::mode_pad_colour(snap.pad_mode);
    let (page, i) = midi_profiles::pad_on_page(usize::from(i), snap.pad_page);
    let on = match snap.pad_mode {
        PadMode::HotCue => snap.memories.len() > i + 4 * page,
        PadMode::AutoLoop => snap.looping && snap.loop_beats.is_some_and(|b| (b - AUTO_LOOP_BEATS[page][i]).abs() < 1e-6),
        PadMode::Roll => {
            snap.roll.is_some_and(|b| (b - ROLL_BEATS[usize::from(PAD_ROLL_BEATS[page][i])]).abs() < 1e-9)
        }
        PadMode::BeatJump => false,
        PadMode::Sampler => {
            let pad = usize::from(deck - 1) * 4 + i + page * midi_profiles::SAMPLER_PAGE_PADS;
            match sampler.and_then(|pads| pads.chars().nth(pad)) {
                Some('*') => true,
                Some('o') => false,
                _ => return OFF,
            }
        }
    };
    if on { bright(colour) } else { dim(colour) }
}

/// The colour (see `odj_core::smc_pad::colour`) a Play pad flashing the
/// beat (`DeckLight::PlayBeat`) shows in state `snap`: bright green
/// while playing, white at the start of each beat (for longer on the
/// bar's first), dim green while paused.
fn play_beat_value(snap: &Snapshot) -> u8 {
    use odj_core::smc_pad::colour::{GREEN, WHITE, bright, dim};
    if !lit(DeckLight::Play, snap, None) {
        dim(GREEN)
    } else if snap.playing && beat_lit(snap) {
        bright(WHITE)
    } else {
        bright(GREEN)
    }
}

/// The colour a Cue pad showing the other deck's beats
/// (`DeckLight::CueBeat`) shows in state `snap`, with the beatmatch
/// guide's tempo `tempo_guide`: while the guide's showing, bright orange
/// at the start of each beat of the deck this one's matched against
/// (this deck's beat less how far apart they are, see
/// `SyncView::phase`) and dim between; otherwise a Cue pad's.
fn cue_beat_value(snap: &Snapshot, tempo_guide: Option<f64>) -> u8 {
    use odj_core::smc_pad::colour::{ORANGE, bright, dim};
    let other = tempo_guide.and(snap.sync.phase).filter(|_| snap.playing && !snap.sync.synced);
    let on = match (other, &snap.grid, &snap.track) {
        (Some((_, apart)), Some(grid), Some(track)) => {
            (grid.beat_at(snap.pos, f64::from(track.sample_rate)) - apart).rem_euclid(1.0) < BEAT_FLASH
        }
        _ => lit(DeckLight::Cue, snap, tempo_guide),
    };
    if on { bright(ORANGE) } else { dim(ORANGE) }
}

/// The colour a Sync pad showing the beatmatch guide
/// (`DeckLight::SyncGuide`) shows in state `snap`, with the guide's tempo
/// `tempo_guide` (see `Deck::tempo_guide`), `blink` the shared blink's
/// half it's in: synced or master, or with nothing to match, blue as a
/// Sync pad (bright while synced, blinking while master); otherwise red
/// while too slow, cyan while too fast, and green once the tempos
/// match, blinking while the beats are apart.
fn sync_guide_value(snap: &Snapshot, tempo_guide: Option<f64>, blink: bool) -> u8 {
    use odj_core::smc_pad::colour::{BLUE, CYAN, GREEN, RED, bright, dim};
    use DeckLight::*;
    if snap.sync.master {
        return if blink { bright(BLUE) } else { dim(BLUE) };
    }
    if snap.sync.synced || tempo_guide.is_none() {
        return if lit(SyncOrMaster, snap, tempo_guide) { bright(BLUE) } else { dim(BLUE) };
    }
    if lit(SpeedUp, snap, tempo_guide) {
        bright(RED)
    } else if lit(SlowDown, snap, tempo_guide) {
        bright(CYAN)
    } else if (lit(PhaseBehind, snap, tempo_guide) || lit(PhaseAhead, snap, tempo_guide)) && !blink {
        dim(GREEN)
    } else {
        bright(GREEN)
    }
}

/// How much of each beat a beat light stays lit for, while playing, and
/// of the bar's first beat.
const BEAT_FLASH: f64 = 0.2;
const BAR_FLASH: f64 = 0.6;

/// Whether a beat light (see `DeckLight::Beat`) is lit: at the start of
/// each beat while playing, for longer on the bar's first; while paused,
/// while on the bar's first beat. Dark with no beat grid.
fn beat_lit(snap: &Snapshot) -> bool {
    let (Some(grid), Some(track)) = (&snap.grid, &snap.track) else { return false };
    let rate = f64::from(track.sample_rate);
    let first = grid.bar_beat(snap.pos, rate).1 == 1;
    if !snap.playing {
        return first;
    }
    grid.beat_at(snap.pos, rate).rem_euclid(1.0) < if first { BAR_FLASH } else { BEAT_FLASH }
}

/// Opens deck `deck_n`'s controls on controller `device`, if it's plugged
/// in and has any for that deck: built in, or learned (`learned`, see
/// `deck_controls.rs`), a learned one taking the place of whatever built-in
/// one sends the same.
pub fn open(
    device: &str,
    deck_n: u8,
    deck: Arc<Mutex<Deck>>,
    learned: Vec<(MessageKind, MidiKey, DeckControl)>,
) -> Option<Transport> {
    let controls: HashMap<(MessageKind, MidiKey), DeckControl> = midi_profiles::deck_controls(device, deck_n)
        .into_iter()
        .chain(learned)
        .map(|(kind, key, c)| ((kind, key), c))
        .collect();
    if controls.is_empty() {
        return None;
    }
    let port_id = odj_core::midi::port_id_for(device)?;
    let mut input = midir::MidiInput::new("odj").ok()?;
    // A controller that has to be told it's online says when it goes
    // offline in System Exclusive, so it's heard then.
    let mut online = odj_core::online::Online::open(device);
    // One whose messages are turned into its fixed layout first (see
    // `odj_core::smc_pad`).
    let translator = odj_core::smc_pad::translator(device);
    input.ignore(if online.is_some() {
        midir::Ignore::ActiveSense | midir::Ignore::Time
    } else {
        midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex
    });
    let sign_bit = midi_profiles::sign_bit_encoders(device);
    let port = input.find_port_by_id(&port_id)?;
    let (tx, events) = mpsc::channel();
    let jog = Arc::new(Mutex::new(Jog::default()));
    let touched = Arc::new(Mutex::new(None));
    let fine_shown = Arc::new(AtomicU8::new(64));
    let display = midi_profiles::has_display(device)
        .then(odj_core::display::Sender::open)
        .and_then(Result::ok)
        .map(|sender| Display { sender, deck: deck_n, touched: touched.clone(), fine: fine_shown.clone(), sent_at: None });
    let by_clicks = midi_profiles::click_encoders(device);
    let mut state = State { jog: jog.clone(), tx, touched, fine_shown, fast_jog_search: sign_bit || by_clicks,
        clicks: by_clicks.then(Default::default),
        sampler_pair: midi_profiles::sampler_mode_pair(device),
        any_browsing: || odj_core::control::any_running(crate::app::BROWSING),
        any_playing: || odj_core::control::any_running(crate::app::PLAYING),
        ..State::default()
    };
    let deck_lights = midi_profiles::deck_lights(device, deck_n);
    let rings: Vec<(Ring, RingLight)> = midi_profiles::rings(device)
        .into_iter()
        .filter(|&(ring, n, _)| n == deck_n && !matches!(ring, Ring::Trim | Ring::Level)) // odj-mixer's
        .map(|(ring, _, out)| (ring, out))
        .collect();
    let lights = (!deck_lights.is_empty() || !rings.is_empty()).then(|| Lights::open(device)).flatten().map(|l| (l, deck_lights));
    let conn = input
        .connect(
            &port,
            "odj-deck-in",
            move |_stamp, message, &mut ()| {
                if let Some(online) = &mut online {
                    online.heard(message);
                }
                odj_core::smc_pad::each(&translator, message, |message| {
                    let Some((control, input)) = decode(message, &controls, sign_bit) else { return };
                    let mut deck = deck.lock().unwrap_or_else(|e| e.into_inner());
                    state.act(&mut deck, control, input);
                });
            },
            (),
        )
        .ok()?;
    Some(Transport { jog, events, lights, rings, display, deck: deck_n, sampler: None, cued: None, _conn: conn })
}

/// A relative control's value (a jog wheel, an encoder) as signed steps:
/// 1 up to 63 clockwise, 127 down to 64 anticlockwise.
/// How far a fine tempo fader (see `DeckControl::TempoFine`) moves the
/// tempo either way, as a share of the tempo range's: ±0.625% at ±10%,
/// in steps 16 times finer than a 7-bit tempo fader's.
const FINE_SPAN: f64 = 1.0 / 16.0;

/// Where a 7-bit tempo fader at `coarse` puts the tempo, from 0 (slowest)
/// to 1 (fastest), fine-tuned by a fine fader at `fine` (see
/// [`FINE_SPAN`]; 64 is the middle, where it adds nothing).
fn tempo_position(coarse: u8, fine: u8) -> f64 {
    (f64::from(coarse) / 127.0 + (f64::from(fine) - 64.0) / 64.0 * FINE_SPAN / 2.0).clamp(0.0, 1.0)
}

/// What a fine fader at `fine` adds to the tempo, in percent, with a
/// tempo range of ±`max` percent.
fn fine_percent(fine: u8, max: f64) -> f64 {
    (f64::from(fine) - 64.0) / 64.0 * FINE_SPAN * max
}

fn relative(v: u8) -> f64 {
    if v < 64 { f64::from(v) } else { f64::from(v) - 128.0 }
}

/// A relative encoder's `steps`, which grow with how fast it turns (as
/// the Zero's do), growing faster still: as they are turned slowly (two
/// or fewer), up to 9 times as many turned fastest (18 at a time).
fn accelerated(steps: f64) -> f64 {
    steps * (steps.abs() / 2.0).max(1.0)
}

/// How quickly an encoder sending a click at a time is turning (see
/// [`FAST_CLICKS`]).
#[derive(Default)]
struct ClickRate {
    clicks: std::collections::VecDeque<Instant>,
    until: Option<Instant>,
}

impl ClickRate {
    /// Whether a click at `now` is of a fast turn: the last of
    /// [`FAST_CLICKS`] within [`FAST_CLICK_WINDOW`], or within
    /// [`FAST_JOG_HOLD`] of one.
    fn fast(&mut self, now: Instant) -> bool {
        self.clicks.push_back(now);
        while self.clicks.front().is_some_and(|&at| now.duration_since(at) > FAST_CLICK_WINDOW) {
            self.clicks.pop_front();
        }
        if self.clicks.len() >= FAST_CLICKS {
            self.until = Some(now + FAST_JOG_HOLD);
        }
        self.until.is_some_and(|until| now < until)
    }
}

/// A decoded message: a button going down or up, or a fader/wheel value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Input {
    Down,
    Up,
    Value(u8),
}

/// `sign_bit`: the controller's encoders send sign and size (see
/// `midi_profiles::sign_bit_encoders`), turned into the two's complement
/// [`relative`] reads.
fn decode(
    message: &[u8],
    controls: &HashMap<(MessageKind, MidiKey), DeckControl>,
    sign_bit: bool,
) -> Option<(DeckControl, Input)> {
    let &[status, number, value, ..] = message else { return None };
    let (kind, input) = match status & 0xF0 {
        0x90 if value > 0 => (MessageKind::Note, Input::Down),
        0x80 | 0x90 => (MessageKind::Note, Input::Up),
        0xB0 => (MessageKind::Cc, Input::Value(value)),
        _ => return None,
    };
    let control = *controls.get(&(kind, MidiKey::from_message(status, number)))?;
    // A button sending Control Change: pressed above 0, released at 0.
    let input = match input {
        Input::Value(v) if control.is_button() => {
            if v > 0 {
                Input::Down
            } else {
                Input::Up
            }
        }
        Input::Value(v) if sign_bit && control.is_relative() => Input::Value(midi_profiles::sign_bit_to_twos_complement(v)),
        input => input,
    };
    Some((control, input))
}

/// What's kept between messages.
struct State {
    /// The tempo fader's 14-bit halves as last sent.
    pitch_coarse: u8,
    pitch_fine: u8,
    /// Where the fine tempo fader is (see `DeckControl::TempoFine`).
    tempo_fine: u8,
    /// The same, for the display.
    fine_shown: Arc<AtomicU8>,
    /// Where the fader last asked the tempo to be, for picking it up.
    pitch_last: Option<f64>,
    /// The tempo the fader last set — while the deck's still there,
    /// nothing else has moved it, and the fader keeps control.
    pitch_set: Option<f64>,
    jog: Arc<Mutex<Jog>>,
    tx: Sender<Event>,
    /// The Roll pad held, if any: letting go of another (one pressed
    /// before it) doesn't end the roll.
    rolling: Option<u8>,
    /// The row of controls with a value to show last touched, and when
    /// (on the `odj_core::link::now` clock), for the display.
    touched: Arc<Mutex<Option<(Row, f64)>>>,
    /// A fast-turned jog searches (see [`FAST_JOG_STEPS`]): on a
    /// controller without Shift.
    fast_jog_search: bool,
    /// Searching with the jog until then.
    searching_until: Option<Instant>,
    /// When the last jog clicks came, on a controller whose encoders
    /// send a click at a time (see [`FAST_CLICKS`]); `None` on others.
    clicks: Option<std::collections::VecDeque<Instant>>,
    /// The same for the tempo knob's (see [`FAST_TEMPO_STEPS`]).
    tempo_clicks: ClickRate,
    /// Whether Cue's held down (see `DeckControl::PlayOrStart`).
    cue_held: bool,
    /// Whether Play's stuttered while Sync's been held, so letting go of
    /// Sync does nothing (see `DeckControl::PlayOrStart`).
    sync_used: bool,
    /// When Slip went down, while it's held (see `DeckControl::SlipOrQuantize`).
    slip_down: Option<Instant>,
    /// Whether any deck has its browser open.
    any_browsing: fn() -> bool,
    /// Whether any deck is playing (see `DeckControl::PlayPauseAll`).
    any_playing: fn() -> bool,
    /// When Sync went down, while it's held (see `DeckControl::SyncOrMaster`).
    sync_down: Option<Instant>,
    /// The same for `DeckControl::StutterOrStart`.
    stutter_down: Option<Instant>,
    /// The same for `DeckControl::NextPadMode`.
    next_mode_down: Option<Instant>,
    /// The pad mode button last pressed, and when, for a double press.
    mode_pressed: Option<(PadMode, Instant)>,
    /// The pad mode buttons held down, for two together.
    modes_held: Vec<PadMode>,
    /// The deck's pad mode and page as the first of those went down: the
    /// pair pressed in Sampler mode turns its page.
    held_from: (PadMode, u8),
    /// Whether the sampler pair together are the sampler
    /// (`midi_profiles::sampler_mode_pair`).
    sampler_pair: bool,
}

impl Default for State {
    fn default() -> Self {
        Self {
            pitch_coarse: 64,
            pitch_fine: 0,
            tempo_fine: 64,
            fine_shown: Arc::new(AtomicU8::new(64)),
            pitch_last: None,
            pitch_set: None,
            jog: Arc::default(),
            tx: mpsc::channel().0,
            rolling: None,
            touched: Arc::default(),
            fast_jog_search: false,
            searching_until: None,
            clicks: None,
            tempo_clicks: ClickRate::default(),
            cue_held: false,
            sync_used: false,
            slip_down: None,
            any_browsing: || false,
            any_playing: || false,
            sync_down: None,
            stutter_down: None,
            next_mode_down: None,
            mode_pressed: None,
            modes_held: Vec::new(),
            held_from: (PadMode::HotCue, 0),
            sampler_pair: true,
        }
    }
}

impl State {
    fn say(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    fn act(&mut self, deck: &mut Deck, control: DeckControl, input: Input) {
        use DeckControl::*;
        let row = match control {
            Jog | JogSearch | LoopSize | Browse | BrowseShift | BrowseOrOpen => Some(Row::Encoders),
            Tempo | TempoFine | TempoStep | PitchCoarse | PitchFine => Some(Row::Faders),
            _ => None,
        };
        if let Some(row) = row {
            *self.touched.lock().unwrap_or_else(|e| e.into_inner()) = Some((row, odj_core::link::now()));
        }
        match (control, input) {
            (Play, Input::Down) => deck.play_pause(),
            (PlayOrStart, Input::Down) if self.cue_held => deck.start_play(),
            (PlayOrStart, Input::Down) if self.sync_down.is_some() => {
                self.sync_used = true;
                deck.stutter();
            }
            (PlayOrStart, Input::Down) => deck.play_pause(),
            // A controller's button always reports its release, so Cue can
            // always be held to preview.
            (Cue, Input::Down) => {
                self.cue_held = true;
                deck.cue_down(true);
            }
            (Cue, Input::Up) => {
                self.cue_held = false;
                deck.cue_up();
            }
            (Sync, Input::Down) => self.say(Event::Status(crate::actions::toggle_sync(deck))),
            (SyncMaster, Input::Down) => self.say(Event::Status(crate::actions::claim_master(deck))),
            (SyncOrMaster, Input::Down) => {
                self.sync_down = Some(Instant::now());
                self.sync_used = false;
            }
            (SyncOrMaster, Input::Up) => {
                let Some(down) = self.sync_down.take() else { return };
                if std::mem::take(&mut self.sync_used) {
                    return;
                }
                let msg = if down.elapsed().as_secs_f64() >= midi_profiles::SYNC_HOLD_SECS {
                    crate::actions::claim_master(deck)
                } else {
                    crate::actions::toggle_sync(deck)
                };
                self.say(Event::Status(msg));
            }
            (BeatLoop, Input::Down) => {
                if let Some(msg) = crate::actions::beat_loop(deck) {
                    self.say(Event::Status(msg));
                }
            }
            (Reloop, Input::Down) => deck.reloop_exit(),
            (LoopToggle, Input::Down) => {
                if deck.is_looping() || deck.loop_beats().is_some() {
                    deck.reloop_exit();
                } else if let Some(msg) = crate::actions::beat_loop(deck) {
                    self.say(Event::Status(msg));
                }
            }
            (LoopIn, Input::Down) => {
                if let Some(msg) = crate::actions::loop_in(deck) {
                    self.say(Event::Status(msg));
                }
            }
            (LoopOut, Input::Down) => {
                if let Some(msg) = crate::actions::loop_out(deck) {
                    self.say(Event::Status(msg));
                }
            }
            (LoopSize, Input::Value(v)) => self.resize_loop(deck, if v > 64 { 0.5 } else { 2.0 }),
            (LoopHalve, Input::Down) => self.resize_loop(deck, 0.5),
            (LoopDouble, Input::Down) => self.resize_loop(deck, 2.0),
            (Slip, Input::Down) => self.say(Event::Status(crate::actions::toggle_slip(deck))),
            (Quantize, Input::Down) => self.say(Event::Status(crate::actions::toggle_quantize(deck))),
            (SlipOrQuantize, Input::Down) => self.slip_down = Some(Instant::now()),
            (SlipOrQuantize, Input::Up) => {
                let Some(down) = self.slip_down.take() else { return };
                let msg = if down.elapsed().as_secs_f64() >= midi_profiles::SYNC_HOLD_SECS {
                    crate::actions::toggle_quantize(deck)
                } else {
                    crate::actions::toggle_slip(deck)
                };
                self.say(Event::Status(msg));
            }
            (PitchCoarse, Input::Value(v)) => self.pitch_coarse = v,
            // The fine half follows the coarse one: the fader's whole
            // position is known once it's in.
            (PitchFine, Input::Value(v)) => {
                self.pitch_fine = v;
                let position = (f64::from(self.pitch_coarse) * 128.0 + f64::from(self.pitch_fine)) / 16383.0;
                self.move_tempo_fader(deck, position);
            }
            (Tempo, Input::Value(v)) => {
                self.move_tempo_fader(deck, tempo_position(v, self.tempo_fine));
            }
            // Nudging the tempo from wherever it is, by as much as the
            // fader moved: it needs no picking up.
            (TempoFine, Input::Value(v)) => {
                let (tempo, range) = deck.tempo_fader();
                let delta = fine_percent(v, range.percent()) - fine_percent(self.tempo_fine, range.percent());
                self.tempo_fine = v;
                self.fine_shown.store(v, Ordering::Relaxed);
                let holding = self.pitch_set.is_some_and(|set| (set - tempo).abs() < 1e-9);
                if deck.set_tempo_exact(tempo + delta) && holding {
                    // The tempo fader keeps control, the nudge included.
                    self.pitch_set = Some(deck.tempo_fader().0);
                }
            }
            // A knob turned endlessly: from wherever the tempo is, a 7-bit
            // tempo fader's step a click.
            (TempoStep, Input::Value(v)) => {
                let (tempo, range) = deck.tempo_fader();
                let holding = self.pitch_set.is_some_and(|set| (set - tempo).abs() < 1e-9);
                let ticks = relative(v);
                let fast = self.clicks.is_some() && self.tempo_clicks.fast(Instant::now());
                let steps = if fast { ticks * FAST_TEMPO_STEPS } else { ticks };
                if deck.set_tempo_exact(tempo + steps * 2.0 * range.percent() / 127.0) && holding {
                    self.pitch_set = Some(deck.tempo_fader().0);
                }
            }
            // Adjusting a loop's out point (Loop Out pressed while
            // looping), the jog moves it, as on a CDJ.
            // Without Shift for bigger steps (see `fast_jog_search`), they
            // grow with how fast it turns instead: spun fast, ×10 as Shift
            // would, on a controller sending a click at a time.
            (Jog, Input::Value(v)) if deck.is_adjusting_loop() => {
                let ticks = relative(v);
                let steps = if self.clicks.is_some() {
                    if self.fast_jog(ticks) { ticks * JOG_SHIFT_FACTOR } else { ticks }
                } else if self.fast_jog_search {
                    accelerated(ticks)
                } else {
                    ticks
                };
                deck.adjust_loop(steps * JOG_PAUSED_FRAMES);
            }
            (JogSearch, Input::Value(v)) if deck.is_adjusting_loop() => {
                deck.adjust_loop(relative(v) * JOG_PAUSED_FRAMES * JOG_SHIFT_FACTOR);
            }
            (Jog, Input::Value(v)) if self.fast_jog_search && self.fast_jog(relative(v)) => {
                self.act(deck, JogSearch, Input::Value(v));
            }
            (Jog, Input::Value(v)) => {
                let ticks = relative(v);
                if deck.is_playing() {
                    self.jog.lock().unwrap_or_else(|e| e.into_inner()).ticks += ticks;
                } else {
                    deck.step_paused(ticks * JOG_PAUSED_FRAMES);
                }
            }
            (JogSearch, Input::Value(v)) => self.jog.lock().unwrap_or_else(|e| e.into_inner()).search_ticks += relative(v),
            (StartPlay, Input::Down) => deck.start_play(),
            (Stutter, Input::Down) => deck.stutter(),
            (StutterOrStart, Input::Down) => {
                deck.stutter();
                self.stutter_down = Some(Instant::now());
            }
            (StutterOrStart, Input::Up) => {
                let held = self.stutter_down.take().is_some_and(|at| at.elapsed().as_secs_f64() >= midi_profiles::SYNC_HOLD_SECS);
                if held {
                    deck.start_play();
                }
            }
            (Roll(i), Input::Down) => {
                if deck.roll_down(ROLL_BEATS[usize::from(i)]) {
                    self.rolling = Some(i);
                } else {
                    self.say(Event::Status("Rolls need a beat grid (tap the BPM with A)"));
                }
            }
            (Roll(i), Input::Up) if self.rolling == Some(i) => {
                self.rolling = None;
                deck.roll_up();
            }
            (BeatJump(beats), Input::Down) => {
                if !deck.beat_jump_by(f64::from(beats)) {
                    self.say(Event::Status("Beatjump needs a beat grid (tap the BPM with A)"));
                }
            }
            (JumpBack | JumpForward, Input::Down) => {
                if !deck.beat_jump(if control == JumpBack { -1.0 } else { 1.0 }) {
                    self.say(Event::Status("Beatjump needs a beat grid (tap the BPM with A)"));
                }
            }
            (DeleteMemory(i), Input::Down) => {
                if deck.delete_memory_number(usize::from(i)) {
                    self.say(Event::MemoryDeleted(i));
                }
            }
            (Load, Input::Down) => self.say(Event::Browse(self::Browse::Load)),
            (OtherLoad, Input::Down) => self.say(Event::Browse(self::Browse::OtherLoad)),
            (Browse, Input::Value(v)) => self.say(Event::Browse(self::Browse::Scroll(relative(v) as i32))),
            (BrowseShift, Input::Value(v)) => self.say(Event::Browse(self::Browse::ShiftScroll(relative(v) as i32))),
            (BrowsePush, Input::Down) => self.say(Event::Browse(self::Browse::Push)),
            (BrowseShiftPush, Input::Down) => self.say(Event::Browse(self::Browse::ShiftPush)),
            (BrowseStep(rows), Input::Down) => self.say(Event::Browse(self::Browse::Scroll(i32::from(rows)))),
            (BrowseOrOpen, Input::Value(v)) => self.say(Event::Browse(self::Browse::Turn(relative(v) as i32))),
            (OtherBrowse, Input::Value(_)) => self.say(Event::Browse(self::Browse::OtherLoad)),
            (BrowseBack, Input::Down) => self.say(Event::Browse(self::Browse::Back)),
            (Stop, Input::Down) if deck.is_playing() => deck.play_pause(),
            // Any deck browsing (see `odj_core::control`'s "browsing"):
            // the browser's next tab, for whichever deck that is.
            (ExitLoop, Input::Down) if (self.any_browsing)() => self.say(Event::Browse(self::Browse::ShiftScroll(1))),
            (ExitLoop, Input::Down) => {
                if self.rolling.take().is_some() || deck.snapshot().roll.is_some() {
                    deck.roll_up();
                }
                if deck.is_looping() {
                    deck.reloop_exit();
                }
            }
            (Start, Input::Down) if !deck.is_playing() && deck.has_track() => deck.play_pause(),
            (PlayPauseAll, Input::Down) => {
                let any = deck.is_playing() || (self.any_playing)();
                if deck.is_playing() == any && (any || deck.has_track()) {
                    deck.play_pause();
                }
            }
            (PadMode(mode), Input::Up) => {
                self.modes_held.retain(|&m| m != mode);
                if mode == self::PadMode::HotCue {
                    deck.pad_delete = false;
                }
            }
            (PadMode(mode), Input::Down) => {
                let others_held = std::mem::take(&mut self.modes_held);
                if others_held.is_empty() {
                    self.held_from = (deck.pad_mode, deck.pad_page);
                }
                self.modes_held = others_held.iter().copied().chain([mode]).collect();
                // Hot Cue's and Beatjump's together: the sampler's.
                let pair = midi_profiles::SAMPLER_MODE_PAIR;
                if self.sampler_pair && pair.contains(&mode) && others_held.iter().any(|m| m != &mode && pair.contains(m)) {
                    // Already the sampler's: the other page.
                    deck.pad_page = match self.held_from {
                        (self::PadMode::Sampler, page) => 1 - page.min(1),
                        _ => 0,
                    };
                    deck.pad_mode = self::PadMode::Sampler;
                    deck.pad_delete = false;
                    self.mode_pressed = None;
                    self.say(Event::Status(if deck.pad_page == 1 { "Pads: sampler, second page" } else { "Pads: sampler" }));
                    return;
                }
                let now = Instant::now();
                let again = self.mode_pressed.replace((mode, now)).is_some_and(|(m, at)| {
                    m == mode && now.duration_since(at).as_secs_f64() < midi_profiles::DOUBLE_PRESS_SECS
                });
                if mode == deck.pad_mode && again {
                    // Pressed twice: the other page.
                    self.mode_pressed = None;
                    deck.pad_page = 1 - deck.pad_page.min(1);
                    deck.pad_delete = false;
                    self.say(Event::Status(if deck.pad_page == 1 { "Pads: second page" } else { "Pads: first page" }));
                    return;
                }
                // Held while already in Hot Cue mode, the pads delete.
                deck.pad_delete = mode == self::PadMode::HotCue && deck.pad_mode == self::PadMode::HotCue;
                if deck.pad_delete {
                    self.say(Event::Status("Hold and press a pad to delete its memory"));
                    return;
                }
                if mode == deck.pad_mode {
                    return;
                }
                deck.pad_mode = mode;
                deck.pad_page = 0;
                self.say(Event::Status(pad_mode_status(mode)));
            }
            (NextPadMode, Input::Down) => self.next_mode_down = Some(Instant::now()),
            (NextPadMode, Input::Up) if self.next_mode_down.is_some() => {
                let held = self.next_mode_down.take().is_some_and(|at| at.elapsed().as_secs_f64() >= midi_profiles::SYNC_HOLD_SECS);
                deck.pad_delete = false;
                if held {
                    deck.pad_page = 1 - deck.pad_page.min(1);
                    self.say(Event::Status(if deck.pad_page == 1 { "Pads: second page" } else { "Pads: first page" }));
                } else {
                    use self::PadMode::*;
                    deck.pad_mode = match deck.pad_mode {
                        HotCue => AutoLoop,
                        AutoLoop => Roll,
                        Roll => BeatJump,
                        BeatJump => Sampler,
                        Sampler => HotCue,
                    };
                    deck.pad_page = 0;
                    self.say(Event::Status(pad_mode_status(deck.pad_mode)));
                }
            }
            (Pad(i), input) => self.pad(deck, usize::from(i).min(7), input),
            _ => {}
        }
    }

    /// Whether a jog step of `ticks` searches: it's a big one, or the
    /// last of [`FAST_CLICKS`] come quickly, or one came just before.
    fn fast_jog(&mut self, ticks: f64) -> bool {
        self.fast_jog_at(ticks, Instant::now())
    }

    fn fast_jog_at(&mut self, ticks: f64, now: Instant) -> bool {
        let fast = match &mut self.clicks {
            Some(clicks) => {
                clicks.push_back(now);
                while clicks.front().is_some_and(|&at| now.duration_since(at) > FAST_CLICK_WINDOW) {
                    clicks.pop_front();
                }
                clicks.len() >= FAST_CLICKS
            }
            None => ticks.abs() >= FAST_JOG_STEPS,
        };
        if fast {
            self.searching_until = Some(now + FAST_JOG_HOLD);
        }
        self.searching_until.is_some_and(|until| now < until)
    }

    /// Pad `i` pressed or let go, doing what the deck's pad mode says. In
    /// Hot Cue mode the pads are memory pads, which are `midi.rs`'s.
    fn pad(&mut self, deck: &mut Deck, i: usize, input: Input) {
        let (page, i) = midi_profiles::pad_on_page(i, deck.pad_page);
        match deck.pad_mode {
            PadMode::HotCue if deck.pad_delete => self.act(deck, DeckControl::DeleteMemory((i + 4 * page) as u8), input),
            PadMode::HotCue => {}
            PadMode::AutoLoop if input == Input::Down => {
                let beats = AUTO_LOOP_BEATS[page][i];
                let this_loop = deck.is_looping() && deck.loop_beats().is_some_and(|b| (b - beats).abs() < 1e-6);
                if this_loop {
                    deck.reloop_exit();
                } else if !deck.auto_loop(beats) {
                    self.say(Event::Status("Auto loops need a beat grid (tap the BPM with A)"));
                }
            }
            PadMode::AutoLoop => {}
            PadMode::Roll => self.act(deck, DeckControl::Roll(PAD_ROLL_BEATS[page][i]), input),
            PadMode::BeatJump => self.act(deck, DeckControl::BeatJump(PAD_JUMP_BEATS[page][i]), input),
            PadMode::Sampler => {} // odj-sampler's
        }
    }

    fn resize_loop(&self, deck: &mut Deck, factor: f64) {
        deck.resize_loop(factor, false);
        self.say(Event::SizesChanged);
    }

    /// Sets the tempo to where the fader is — top slowest, bottom fastest,
    /// as on a CDJ — once it's picked up: come within [`PICKUP`] of the
    /// deck's actual tempo, or moved across it. From then on it follows
    /// the fader however fast it moves, until something else (the keys,
    /// sync) changes the tempo, when it has to be picked up again.
    /// `position` is the fader's, from 0 (slowest) to 1 (fastest).
    fn move_tempo_fader(&mut self, deck: &mut Deck, position: f64) {
        let (tempo, range) = deck.tempo_fader();
        let max = range.percent();
        let target = (position * 2.0 - 1.0) * max;
        let holding = self.pitch_set.is_some_and(|set| (set - tempo).abs() < 1e-9);
        let near = (target - tempo).abs() <= max * PICKUP + range.step();
        let crossed = self.pitch_last.is_some_and(|last| (last - tempo).signum() != (target - tempo).signum());
        self.pitch_last = Some(target);
        // Exactly where the fader is: its 14 bits, or a fine fader's, are
        // finer than the range's steps.
        if (holding || near || crossed) && deck.set_tempo_exact(target) {
            self.pitch_set = Some(deck.tempo_fader().0);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPULSE: &str = "DJControl Inpulse 500:DJControl Inpulse 500 MIDI 1";

    fn controls(deck: u8) -> HashMap<(MessageKind, MidiKey), DeckControl> {
        midi_profiles::deck_controls(INPULSE, deck).into_iter().map(|(kind, key, c)| ((kind, key), c)).collect()
    }

    #[test]
    fn decode_tells_the_decks_and_shift_apart() {
        let one = controls(1);
        assert_eq!(decode(&[0x91, 7, 127], &one, false), Some((DeckControl::Play, Input::Down)));
        assert_eq!(decode(&[0x91, 6, 0], &one, false), Some((DeckControl::Cue, Input::Up)), "Note On at 0 is a release");
        assert_eq!(decode(&[0x81, 6, 0], &one, false), Some((DeckControl::Cue, Input::Up)));
        assert_eq!(decode(&[0x92, 7, 127], &one, false), None, "deck 2's Play");
        assert_eq!(decode(&[0x94, 5, 127], &one, false), Some((DeckControl::SyncMaster, Input::Down)), "Shift+Sync");
        assert_eq!(decode(&[0xB1, 9, 1], &one, false), Some((DeckControl::Jog, Input::Value(1))));
        assert_eq!(decode(&[0xB1, 7, 1], &one, false), None, "CC 7 isn't a control, though note 7 is");
        assert_eq!(decode(&[0x96, 0, 127], &one, false), None, "the pads are midi.rs's");
    }

    #[test]
    fn the_tempo_fader_picks_up_before_it_moves_the_tempo() {
        let mut deck = Deck::new(48_000);
        let mut state = State::default();
        let fader = |state: &mut State, deck: &mut Deck, value: u16| {
            state.act(deck, DeckControl::PitchCoarse, Input::Value((value >> 7) as u8));
            state.act(deck, DeckControl::PitchFine, Input::Value((value & 0x7F) as u8));
            deck.tempo_fader().0
        };
        // R10 (±10%): the middle is 0%, the bottom +10%.
        assert!(fader(&mut state, &mut deck, 8192).abs() < 1e-9);
        let tempo = fader(&mut state, &mut deck, 8192 + 2048);
        assert!((tempo - 2.5).abs() < 0.01, "picked up: follows even a fast move, {tempo}");
        assert!(tempo != 2.5, "exactly where the fader is, not on the range's 0.05% steps");
        assert!((fader(&mut state, &mut deck, 16383) - 10.0).abs() < 1e-9, "bottom is fastest");

        // The keys take the tempo back to 0; the fader, still at the
        // bottom, does nothing until it comes back to 0% (or across it).
        deck.reset_tempo();
        assert_eq!(fader(&mut state, &mut deck, 16000), 0.0, "far from 0%: not picked up");
        assert_eq!(fader(&mut state, &mut deck, 12000), 0.0);
        let tempo = fader(&mut state, &mut deck, 4000);
        assert!(tempo < -4.0, "crossed 0% on the way: picked up, now {tempo}");
    }

    #[test]
    fn a_learned_button_sending_control_change_presses_above_0_and_releases_at_0() {
        let controls = HashMap::from([
            ((MessageKind::Cc, MidiKey::from_message(0xB0, 20)), DeckControl::Cue),
            ((MessageKind::Cc, MidiKey::from_message(0xB0, 21)), DeckControl::Tempo),
        ]);
        assert_eq!(decode(&[0xB0, 20, 127], &controls, false), Some((DeckControl::Cue, Input::Down)));
        assert_eq!(decode(&[0xB0, 20, 0], &controls, false), Some((DeckControl::Cue, Input::Up)));
        assert_eq!(decode(&[0xB0, 21, 0], &controls, false), Some((DeckControl::Tempo, Input::Value(0))), "a fader keeps its value");
    }

    #[test]
    fn the_zeros_fine_tempo_fader_sends_where_it_is() {
        let controls: HashMap<_, _> = midi_profiles::deck_controls("ZeRO MkII:ZeRO MkII MIDI 2", 1)
            .into_iter()
            .map(|(kind, key, c)| ((kind, key), c))
            .collect();
        assert_eq!(decode(&[0xB0, 18, 90], &controls, false), Some((DeckControl::TempoFine, Input::Value(90))));
        assert_eq!(decode(&[0xB0, 18, 0], &controls, false), Some((DeckControl::TempoFine, Input::Value(0))), "not a release");
    }

    #[test]
    fn an_endless_tempo_knob_moves_the_tempo_from_wherever_it_is() {
        let mut deck = click_deck();
        let mut state = State::default();
        deck.set_tempo(3.0);
        let (at, range) = deck.tempo_fader();
        let step = 2.0 * range.percent() / 127.0;
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(1));
        assert!((deck.tempo_fader().0 - at - step).abs() < 1e-9, "a click right: a fader's step up, from 3%");
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(127));
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(127));
        assert!((deck.tempo_fader().0 - at + step).abs() < 1e-9, "two left: one below where it was");
    }

    #[test]
    fn one_button_steps_through_the_pad_modes_and_held_turns_the_page() {
        let mut deck = Deck::new(48_000);
        let mut state = State::default();
        let press = |state: &mut State, deck: &mut Deck| {
            state.act(deck, DeckControl::NextPadMode, Input::Down);
            state.act(deck, DeckControl::NextPadMode, Input::Up);
            deck.pad_mode
        };
        assert_eq!(press(&mut state, &mut deck), PadMode::AutoLoop);
        assert_eq!(press(&mut state, &mut deck), PadMode::Roll);
        assert_eq!(press(&mut state, &mut deck), PadMode::BeatJump);
        assert_eq!(press(&mut state, &mut deck), PadMode::Sampler);
        state.act(&mut deck, DeckControl::NextPadMode, Input::Down);
        state.next_mode_down = Some(Instant::now() - std::time::Duration::from_millis(600));
        state.act(&mut deck, DeckControl::NextPadMode, Input::Up);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::Sampler, 1), "held: the second page");
        assert_eq!((press(&mut state, &mut deck), deck.pad_page), (PadMode::HotCue, 0), "and round again");
        state.act(&mut deck, DeckControl::NextPadMode, Input::Up);
        assert_eq!(deck.pad_mode, PadMode::HotCue, "a release alone does nothing");
    }

    #[test]
    fn mode_pads_show_their_mode_in_its_colour() {
        use odj_core::smc_pad::colour::*;
        let mut deck = Deck::new(48_000);
        let snap = deck.snapshot();
        assert_eq!(mode_pad_value(1, 0, &snap, None), dim(BLUE), "hot cues, none stored");
        deck.pad_mode = PadMode::Sampler;
        let snap = deck.snapshot();
        let pads = "o-*-oooo--------";
        assert_eq!(mode_pad_value(1, 0, &snap, Some(pads)), dim(CYAN), "a sample there");
        assert_eq!(mode_pad_value(1, 1, &snap, Some(pads)), OFF, "nothing there");
        assert_eq!(mode_pad_value(1, 2, &snap, Some(pads)), bright(CYAN), "playing");
        assert_eq!(mode_pad_value(2, 0, &snap, Some(pads)), dim(CYAN), "deck 2's are sampler pads 5-8");
        assert_eq!(mode_pad_value(1, 0, &snap, None), OFF, "odj-sampler not running");
        deck.pad_mode = PadMode::BeatJump;
        assert_eq!(mode_pad_value(1, 0, &deck.snapshot(), None), dim(PURPLE));
    }

    #[test]
    fn a_plain_tempo_fader_runs_from_slowest_to_fastest_and_picks_up_too() {
        let mut deck = Deck::new(48_000);
        let mut state = State::default();
        let fader = |state: &mut State, deck: &mut Deck, value: u8| {
            state.act(deck, DeckControl::Tempo, Input::Value(value));
            deck.tempo_fader().0
        };
        // Far from 0% at first: not picked up.
        assert_eq!(fader(&mut state, &mut deck, 127), 0.0);
        assert!(fader(&mut state, &mut deck, 64).abs() < 0.2, "near the middle: picked up");
        assert!((fader(&mut state, &mut deck, 127) - 10.0).abs() < 1e-9, "127 is fastest");
        assert!((fader(&mut state, &mut deck, 0) + 10.0).abs() < 1e-9, "0 is slowest");
    }

    #[test]
    fn loop_halve_and_double_buttons_resize_the_loop() {
        let mut deck = Deck::new(48_000);
        let mut state = State::default();
        let size = deck.loop_size;
        state.act(&mut deck, DeckControl::LoopDouble, Input::Down);
        assert_eq!(deck.loop_size, size * 2.0);
        state.act(&mut deck, DeckControl::LoopHalve, Input::Down);
        state.act(&mut deck, DeckControl::LoopHalve, Input::Down);
        assert_eq!(deck.loop_size, size / 2.0);
    }

    #[test]
    fn the_jog_steps_a_paused_deck_and_bends_a_playing_one() {
        let mut deck = Deck::new(48_000);
        let mut state = State::default();
        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        assert_eq!(state.jog.lock().unwrap().ticks, 0.0, "paused: no bend, the playhead steps instead");

        let mut jog = Jog { ticks: 5.0, ..Jog::default() };
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(jog.read().0 > 0.0, "turned clockwise: faster");
        jog.ticks = -50.0;
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(jog.read().0 < 0.0, "anticlockwise: slower");
        for _ in 0..20 {
            jog.read();
        }
        assert_eq!(jog.read(), (0.0, 0.0), "and back to normal once it stops");

        state.act(&mut deck, DeckControl::JogSearch, Input::Value(127));
        std::thread::sleep(std::time::Duration::from_millis(20));
        let (bend, search) = state.jog.lock().unwrap().read();
        assert_eq!(bend, 0.0);
        assert!(search < 0.0, "Shift+jog anticlockwise searches back: {search}");
    }

    #[test]
    fn loop_in_and_out_loop_and_leave_the_loop_as_l_and_p_do() {
        let samples = odj_core::track::test_util::click_track(120.0, 20.0, 48_000);
        let track = odj_core::track::Track::from_samples("t".into(), "t".into(), None, 48_000, samples);
        let mut deck = Deck::new(48_000);
        deck.load(Arc::new(track), &Default::default(), false);
        let one = controls(1);
        let mut state = State::default();
        let mut press = |deck: &mut Deck, note| {
            let (control, input) = decode(&[0x91, note, 127], &one, false).unwrap();
            state.act(deck, control, input);
        };
        let looping = |deck: &Deck| deck.snapshot().looping;

        press(&mut deck, 9); // Loop In
        assert!(looping(&deck), "a beat loop, straight away");
        assert_eq!(deck.loop_beats(), Some(deck.loop_size));
        press(&mut deck, 10); // Loop Out
        assert!(!looping(&deck), "out of it");
        press(&mut deck, 10);
        assert!(looping(&deck), "and back in");
        press(&mut deck, 9);
        assert!(!looping(&deck), "Loop In during a loop leaves it too, as L does");
    }

    #[test]
    fn the_jog_moves_the_loop_out_point_while_adjusting_it() {
        let samples = odj_core::track::test_util::click_track(120.0, 20.0, 48_000);
        let track = odj_core::track::Track::from_samples("t".into(), "t".into(), None, 48_000, samples);
        let mut deck = Deck::new(48_000);
        deck.load(Arc::new(track), &Default::default(), false);
        deck.auto_loop(4.0);
        let mut state = State::default();
        let out = |deck: &Deck| deck.snapshot().loop_out.unwrap();
        let before = out(&deck);

        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        assert_eq!(out(&deck), before, "not adjusting: the jog leaves the loop alone");

        deck.loop_out(); // while looping: adjust the out point
        assert!(deck.is_adjusting_loop());
        let frame = 48_000.0 / 75.0;
        state.act(&mut deck, DeckControl::Jog, Input::Value(2));
        assert!((out(&deck) - (before + frame)).abs() < 1e-6, "two ticks: one CD frame later");
        state.act(&mut deck, DeckControl::JogSearch, Input::Value(127));
        assert!((out(&deck) - (before - 4.0 * frame)).abs() < 1e-6, "Shift: ten times as far");
        assert_eq!(state.jog.lock().unwrap().read(), (0.0, 0.0), "no bend, no search");
    }

    #[test]
    fn shift_loop_in_then_the_jog_moves_the_loop_in_point() {
        let samples = odj_core::track::test_util::click_track(120.0, 20.0, 48_000);
        let track = odj_core::track::Track::from_samples("t".into(), "t".into(), None, 48_000, samples);
        let mut deck = Deck::new(48_000);
        deck.load(Arc::new(track), &Default::default(), false);
        deck.auto_loop(4.0);
        let one = controls(1);
        let mut state = State::default();
        let points = |deck: &Deck| {
            let s = deck.snapshot();
            (s.loop_in.unwrap(), s.loop_out.unwrap())
        };
        let (start, end) = points(&deck);
        // Shift+Loop In down and up, the jog, then Shift+jog.
        for msg in [[0x94, 9, 127], [0x94, 9, 0], [0xB1, 10, 2], [0xB4, 10, 2]] {
            let (control, input) = decode(&msg, &one, false).unwrap();
            state.act(&mut deck, control, input);
        }
        assert_eq!(deck.loop_adjusting(), Some(crate::engine::LoopEdge::In));
        let (new_start, new_end) = points(&deck);
        assert_eq!(new_end, end, "the end stays");
        assert!(new_start > start, "the start moved");
    }

    #[test]
    fn buttons_say_what_they_did() {
        let mut deck = Deck::new(48_000);
        let (tx, rx) = mpsc::channel();
        let mut state = State { tx, ..State::default() };
        state.act(&mut deck, DeckControl::Slip, Input::Down);
        state.act(&mut deck, DeckControl::Slip, Input::Up);
        state.act(&mut deck, DeckControl::LoopSize, Input::Value(127));
        state.act(&mut deck, DeckControl::Browse, Input::Value(126));
        state.act(&mut deck, DeckControl::Load, Input::Down);
        state.act(&mut deck, DeckControl::Load, Input::Up);
        state.act(&mut deck, DeckControl::BeatJump(-4), Input::Down);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [
                Event::Status("Slip on"),
                Event::SizesChanged,
                Event::Browse(Browse::Scroll(-2)),
                Event::Browse(Browse::Load),
                Event::Status("Beatjump needs a beat grid (tap the BPM with A)"),
            ]
        );
    }

    #[test]
    fn decode_reads_the_pad_modes() {
        let two = controls(2);
        assert_eq!(decode(&[0x97, 16 + 3, 127], &two, false), Some((DeckControl::Roll(3), Input::Down)));
        assert_eq!(decode(&[0x97, 16 + 3, 0], &two, false), Some((DeckControl::Roll(3), Input::Up)));
        assert_eq!(decode(&[0x97, 33, 127], &two, false), Some((DeckControl::BeatJump(1), Input::Down)));
        assert_eq!(decode(&[0x97, 8, 127], &two, false), Some((DeckControl::DeleteMemory(0), Input::Down)));
        assert_eq!(decode(&[0x96, 8, 127], &two, false), None, "deck 1's pads");
    }

    const ZERO: &str = "ZeRO MkII:ZeRO MkII MIDI 2";

    fn zero(deck: u8) -> HashMap<(MessageKind, MidiKey), DeckControl> {
        midi_profiles::deck_controls(ZERO, deck).into_iter().map(|(kind, key, c)| ((kind, key), c)).collect()
    }

    fn click_deck() -> Deck {
        let samples = odj_core::track::test_util::click_track(120.0, 20.0, 48_000);
        let track = odj_core::track::Track::from_samples("t".into(), "t".into(), None, 48_000, samples);
        let mut deck = Deck::new(48_000);
        deck.load(Arc::new(track), &Default::default(), false);
        deck
    }

    #[test]
    fn the_zeros_encoders_send_sign_and_size() {
        let two = zero(2);
        assert_eq!(decode(&[0xB0, 60, 1], &two, true), Some((DeckControl::Jog, Input::Value(1))), "deck 2's jog, a step clockwise");
        assert_eq!(decode(&[0xB0, 60, 65], &two, true), Some((DeckControl::Jog, Input::Value(127))), "a step anticlockwise");
        assert_eq!(decode(&[0xB0, 63, 67], &two, true), Some((DeckControl::BrowseOrOpen, Input::Value(125))), "three steps up");
        assert_eq!(decode(&[0xB0, 61, 65], &two, true), Some((DeckControl::LoopSize, Input::Value(127))));
        assert_eq!(decode(&[0xB0, 33 + 4, 1], &two, true), Some((DeckControl::Play, Input::Down)), "buttons aren't touched");
        assert_eq!(decode(&[0xB0, 21, 65], &two, true), Some((DeckControl::Tempo, Input::Value(65))), "nor faders");
        assert_eq!(decode(&[0xB0, 56, 1], &two, true), None, "deck 1's jog");
    }

    #[test]
    fn the_top_buttons_pick_the_pad_mode_and_the_pads_follow_it() {
        let one = zero(1);
        let mut deck = click_deck();
        let mut state = State::default();
        let mut send = |deck: &mut Deck, msg: [u8; 3]| {
            if let Some((control, input)) = decode(&msg, &one, true) {
                state.act(deck, control, input);
            }
        };
        assert_eq!(deck.pad_mode, PadMode::HotCue);
        send(&mut deck, [0x90, 36, 100]);
        assert!(!deck.is_looping(), "Hot Cue pads are midi.rs's memory pads");

        send(&mut deck, [0xB0, 25, 1]);
        send(&mut deck, [0xB0, 25, 0]);
        assert_eq!(deck.pad_mode, PadMode::AutoLoop, "the second top button");
        send(&mut deck, [0x90, 38, 100]);
        send(&mut deck, [0x80, 38, 64]);
        assert!(deck.is_looping());
        assert!((deck.loop_beats().unwrap() - 4.0).abs() < 1e-6, "pad 3: four beats");
        send(&mut deck, [0x90, 36, 100]);
        assert!((deck.loop_beats().unwrap() - 1.0).abs() < 1e-6, "pad 1 while looping: a one-beat loop instead");
        send(&mut deck, [0x90, 36, 100]);
        assert!(!deck.is_looping(), "the same pad again leaves it");

        send(&mut deck, [0xB0, 26, 1]);
        assert_eq!(deck.pad_mode, PadMode::Roll);
        deck.play_pause(); // rolls only while playing
        send(&mut deck, [0x90, 37, 100]);
        assert_eq!(deck.snapshot().roll, Some(0.5), "pad 2: a half-beat roll, while held");
        send(&mut deck, [0x80, 37, 64]);
        assert_eq!(deck.snapshot().roll, None);
        deck.play_pause();

        send(&mut deck, [0xB0, 27, 1]);
        assert_eq!(deck.pad_mode, PadMode::BeatJump);
        let before = deck.snapshot().pos;
        send(&mut deck, [0x90, 39, 100]);
        let beat = 48_000.0 / 2.0;
        assert!((deck.snapshot().pos - (before + 4.0 * beat)).abs() < beat * 0.1, "pad 4: four beats on");

        assert!(lit(DeckLight::PadMode(PadMode::BeatJump), &deck.snapshot(), None));
        assert!(!lit(DeckLight::PadMode(PadMode::HotCue), &deck.snapshot(), None));
    }

    #[test]
    fn loop_on_off_starts_a_loop_then_leaves_and_reenters_it() {
        let mut deck = click_deck();
        let mut state = State::default();
        state.act(&mut deck, DeckControl::LoopToggle, Input::Down);
        assert!(deck.is_looping(), "no loop yet: a beat loop of the loop size");
        state.act(&mut deck, DeckControl::LoopToggle, Input::Down);
        assert!(!deck.is_looping());
        state.act(&mut deck, DeckControl::LoopToggle, Input::Down);
        assert!(deck.is_looping(), "back into it");
    }

    #[test]
    fn the_display_shows_the_pad_mode_over_its_buttons_and_the_deck_below() {
        let mut deck = click_deck();
        deck.pad_mode = PadMode::Roll;
        deck.auto_loop(0.5);
        let view = deck_view(1, &deck.snapshot(), None, None);
        assert_eq!(view.idle[0], " HOT CUE  AUTOLOOP>ROLL     BEATJUMP");
        assert!(view.idle[1].starts_with("D1 || "), "{}", view.idle[1]);
        assert!(view.idle[1].contains(" -0:"), "time left: {}", view.idle[1]);
        assert!(view.idle[1].contains(" L1/2 "), "looping half a beat: {}", view.idle[1]);
        assert!(view.idle[1].ends_with(" /4 /2 1 2"), "what the Roll pads hold: {}", view.idle[1]);
        assert!(view.idle[1].len() <= odj_core::display::HALF);
        assert!(view.cells.contains(&Cell { row: Row::Encoders, column: 1, label: "LOOP".into(), value: "1/2 bt".into() }));

        let mut state = State::default();
        state.act(&mut deck, DeckControl::Tempo, Input::Value(64));
        assert_eq!(state.touched.lock().unwrap().map(|(row, _)| row), Some(Row::Faders), "the tempo fader's row");
        assert_eq!(deck_view(2, &Deck::new(48_000).snapshot(), None, None).idle[1], "D2 --  no track");

        deck.pad_mode = PadMode::HotCue;
        deck.store_memory_here();
        let line = deck_view(1, &deck.snapshot(), None, None).idle[1].clone();
        assert_eq!(line.len(), odj_core::display::HALF);
        assert!(line.ends_with(" [1---]"), "memory 1 on pad 1: {line}");
        deck.set_tempo(1.5);
        deck.claim_master(odj_core::link::now());
        let line = deck_view(1, &deck.snapshot(), None, None).idle[1].clone();
        assert!(line.ends_with(" [1---]") && line.len() == odj_core::display::HALF, "{line}");
        assert!(!line.contains('%') && line.contains(" L1/2"), "no room for the tempo, but the loop stays: {line}");
    }

    #[test]
    fn the_rings_show_how_far_through_the_track_and_the_loop_size() {
        let mut deck = click_deck();
        assert_eq!(ring_value(Ring::Progress, &deck.snapshot()), 1, "at the start");
        deck.beat_jump_by(20.0); // 10 s into 20
        assert_eq!(ring_value(Ring::Progress, &deck.snapshot()), 6, "halfway");
        assert_eq!(ring_value(Ring::Progress, &Deck::new(48_000).snapshot()), 0, "no track: dark");
        assert_eq!(ring_value(Ring::LoopSize, &deck.snapshot()), 7, "4 beats: the 7th light");
        deck.auto_loop(0.0625);
        assert_eq!(ring_value(Ring::LoopSize, &deck.snapshot()), 1, "1/16 beat: the first");
    }

    #[test]
    fn a_fast_spun_jog_searches_on_a_controller_without_shift() {
        let mut deck = click_deck();
        deck.play_pause();
        let mut state = State { fast_jog_search: true, ..State::default() };
        state.act(&mut deck, DeckControl::Jog, Input::Value(6));
        let ticks = |state: &State| {
            let jog = state.jog.lock().unwrap();
            (jog.ticks, jog.search_ticks)
        };
        assert_eq!(ticks(&state), (6.0, 0.0), "a normal turn bends");
        state.act(&mut deck, DeckControl::Jog, Input::Value(128 - 12));
        state.act(&mut deck, DeckControl::Jog, Input::Value(128 - 4));
        assert_eq!(ticks(&state), (6.0, -16.0), "a spin back searches, the smaller step in it too");
        state.searching_until = Some(Instant::now());
        state.act(&mut deck, DeckControl::Jog, Input::Value(2));
        assert_eq!(ticks(&state), (8.0, -16.0), "once it's over, bending again");

        let mut inpulse = State::default();
        inpulse.act(&mut deck, DeckControl::Jog, Input::Value(20));
        assert_eq!(ticks(&inpulse), (20.0, 0.0), "with a Shift to search with, never");
    }

    #[test]
    fn stop_and_play_stop_and_start_every_deck_and_the_browse_encoders_say_whose_turn() {
        let (one, two) = (zero(1), zero(2));
        let mut deck = click_deck();
        let (tx, rx) = mpsc::channel();
        let mut state = State { tx, ..State::default() };
        let mut send = |deck: &mut Deck, controls: &HashMap<_, _>, msg: [u8; 3]| {
            if let Some((control, input)) = decode(&msg, controls, true) {
                state.act(deck, control, input);
            }
        };
        send(&mut deck, &two, [0xB0, 75, 1]);
        assert!(deck.is_playing(), "Play, heard by deck 2");
        send(&mut deck, &two, [0xB0, 75, 1]);
        assert!(deck.is_playing(), "again: still playing, not paused");
        send(&mut deck, &one, [0xB0, 74, 1]);
        assert!(!deck.is_playing(), "Stop");
        send(&mut deck, &one, [0xB0, 74, 1]);
        assert!(!deck.is_playing());

        send(&mut deck, &one, [0xB0, 59, 66]);
        send(&mut deck, &one, [0xB0, 63, 1]);
        send(&mut deck, &one, [0xB0, 72, 1]);
        assert_eq!(
            rx.try_iter().collect::<Vec<_>>(),
            [Event::Browse(Browse::Turn(-2)), Event::Browse(Browse::OtherLoad), Event::Browse(Browse::Back)],
            "its own encoder two steps up, deck 2's, then Rewind"
        );
    }

    #[test]
    fn loop_takes_the_deck_out_of_its_loop_or_roll() {
        let mut deck = click_deck();
        let mut state = State::default();
        deck.auto_loop(4.0);
        state.act(&mut deck, DeckControl::ExitLoop, Input::Down);
        assert!(!deck.is_looping());
        state.act(&mut deck, DeckControl::ExitLoop, Input::Down);
        assert!(!deck.is_looping(), "not back in: it only ever leaves");

        deck.play_pause();
        state.act(&mut deck, DeckControl::Roll(3), Input::Down);
        assert!(deck.snapshot().roll.is_some());
        state.act(&mut deck, DeckControl::ExitLoop, Input::Down);
        assert_eq!(deck.snapshot().roll, None);
        assert!(!deck.is_looping(), "nor in whatever loop the roll was over");
    }

    #[test]
    fn the_display_says_what_each_pad_does_in_its_mode() {
        let mut deck = click_deck();
        deck.pad_mode = PadMode::AutoLoop;
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" 1 2 4 8"), "nothing playing");
        deck.auto_loop(4.0);
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" 1 2[4]8"));
        deck.auto_loop(1.0);
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" [1]2 4 8"));
        deck.reloop_exit();

        deck.pad_mode = PadMode::Roll;
        deck.play_pause();
        deck.roll_down(0.25);
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" [/4]/2 1 2"), "{}", deck_view(1, &deck.snapshot(), None, None).idle[1]);
        deck.roll_up();
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" /4 /2 1 2"));

        deck.pad_mode = PadMode::BeatJump;
        let line = deck_view(1, &deck.snapshot(), None, None).idle[1].clone();
        assert!(line.ends_with(" -4-1+1+4") && line.len() == odj_core::display::HALF, "{line}");
    }

    #[test]
    fn loop_switches_the_browsers_tab_while_a_deck_browses() {
        let mut deck = click_deck();
        deck.auto_loop(4.0);
        let (tx, rx) = mpsc::channel();
        let mut state = State { tx, any_browsing: || true, ..State::default() };
        state.act(&mut deck, DeckControl::ExitLoop, Input::Down);
        assert!(deck.is_looping(), "the loop plays on");
        assert_eq!(rx.try_iter().collect::<Vec<_>>(), [Event::Browse(Browse::ShiftScroll(1))], "the next tab");
    }

    #[test]
    fn sync_held_makes_the_deck_master_and_pressed_turns_sync_on_and_off() {
        let mut deck = click_deck();
        let (tx, rx) = mpsc::channel();
        let mut state = State { tx, ..State::default() };
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Down);
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Up);
        assert!(deck.snapshot().sync.synced, "a press: sync on");
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Down);
        state.sync_down = Some(Instant::now() - std::time::Duration::from_millis(600));
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Up);
        assert!(deck.snapshot().sync.master, "held: master");
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Up);
        let said: Vec<_> = rx.try_iter().collect();
        assert_eq!(said.len(), 2, "a release without its press does nothing: {said:?}");
        assert_eq!(said[1], Event::Status("Master: synced decks follow this one"));
        assert!(lit(DeckLight::SyncOrMaster, &deck.snapshot(), None));
    }

    #[test]
    fn holding_hot_cue_makes_the_pads_delete() {
        let mut deck = click_deck();
        deck.store_memory_here();
        let mut state = State::default();
        state.act(&mut deck, DeckControl::PadMode(PadMode::AutoLoop), Input::Down);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        assert!(!deck.pad_delete, "from another mode, it just picks Hot Cue");
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Up);
        state.act(&mut deck, DeckControl::Pad(0), Input::Down);
        assert_eq!(deck.memory_count(), 1, "a plain press is midi.rs's: calls it");
        state.mode_pressed = None; // a while later: not a double press
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        assert!(deck.pad_delete, "already in Hot Cue: held, the pads delete");
        state.act(&mut deck, DeckControl::Pad(0), Input::Down);
        assert_eq!(deck.memory_count(), 0);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Up);
        assert!(!deck.pad_delete);
    }

    #[test]
    fn play_from_cue_held_goes_back_to_the_start_instead() {
        let mut deck = click_deck();
        let mut state = State::default();
        deck.beat_jump_by(8.0);
        state.act(&mut deck, DeckControl::StutterOrStart, Input::Down);
        assert!(deck.is_playing(), "pressed: plays from the cue at once");
        state.stutter_down = Some(Instant::now() - std::time::Duration::from_millis(600));
        deck.beat_jump_by(8.0);
        state.act(&mut deck, DeckControl::StutterOrStart, Input::Up);
        assert!(deck.is_playing());
        assert!(deck.snapshot().pos < 48_000.0, "held: from the start");
    }

    #[test]
    fn a_loop_point_moves_further_the_faster_the_jog_turns() {
        assert_eq!(accelerated(1.0), 1.0);
        assert_eq!(accelerated(-2.0), -2.0, "slowly: as it is");
        assert_eq!(accelerated(6.0), 18.0);
        assert_eq!(accelerated(-18.0), -162.0, "fastest: 9 times");

        let mut deck = click_deck();
        deck.auto_loop(4.0);
        crate::actions::loop_out(&mut deck);
        assert!(deck.is_adjusting_loop());
        let before = deck.snapshot().loop_out.unwrap();
        let mut state = State { fast_jog_search: true, ..State::default() };
        state.act(&mut deck, DeckControl::Jog, Input::Value(10));
        let moved = deck.snapshot().loop_out.unwrap() - before;
        let frames = 10.0 * 5.0 * JOG_PAUSED_FRAMES * 48_000.0 / 75.0;
        assert!((moved - frames).abs() < 1.0, "10 steps at once: 50 steps' worth ({moved} vs {frames})");
    }

    #[test]
    fn the_fine_fader_tunes_a_sixteenth_of_the_range_either_way() {
        assert_eq!(tempo_position(64, 64), 64.0 / 127.0, "in the middle: nothing");
        assert!((tempo_position(64, 0) - (64.0 / 127.0 - 1.0 / 32.0)).abs() < 1e-12, "down: 1/16 of the range");
        assert_eq!(tempo_position(0, 0), 0.0);
        assert!((fine_percent(0, 10.0) + 0.625).abs() < 1e-12, "±0.625% at ±10%");
        assert_eq!(fine_percent(64, 10.0), 0.0);

        let mut deck = click_deck();
        let mut state = State::default();
        state.act(&mut deck, DeckControl::Tempo, Input::Value(64));
        let at = deck.snapshot().tempo;
        state.act(&mut deck, DeckControl::TempoFine, Input::Value(127));
        let (_, range) = deck.tempo_fader();
        let max = range.percent();
        let up = deck.snapshot().tempo - at;
        assert!((up - fine_percent(127, max)).abs() < 1e-9, "all the way up: {up}");
        state.act(&mut deck, DeckControl::TempoFine, Input::Value(126));
        let one = deck.snapshot().tempo - at - up;
        assert!((one + FINE_SPAN * max / 64.0).abs() < 1e-9, "a step down, not rounded to the range's: {one}");
        let step = 2.0 * max / 127.0;
        assert!(FINE_SPAN * max / 64.0 < step / 15.0, "far finer than the tempo fader's steps");
        let before = deck.snapshot().tempo;
        state.act(&mut deck, DeckControl::Tempo, Input::Value(65));
        assert!((deck.snapshot().tempo - before - step).abs() < 1e-9, "the tempo fader keeps the fine fader's part");
        assert_eq!(state.fine_shown.load(Ordering::Relaxed), 126, "for the display");

        // Fine-tuning a deck whose tempo fader hasn't moved yet: from
        // where the tempo is.
        let mut deck = click_deck();
        let mut state = State::default();
        state.act(&mut deck, DeckControl::TempoFine, Input::Value(96));
        assert!((deck.snapshot().tempo - fine_percent(96, max)).abs() < 1e-9, "{}", deck.snapshot().tempo);
        state.act(&mut deck, DeckControl::TempoFine, Input::Value(64));
        assert!(deck.snapshot().tempo.abs() < 1e-9, "back to the middle, back to where it was");

        // After something else moved the tempo (the keys, sync), still
        // from there: no picking up.
        state.act(&mut deck, DeckControl::Tempo, Input::Value(64));
        deck.set_tempo(3.0);
        let moved = deck.snapshot().tempo;
        state.act(&mut deck, DeckControl::TempoFine, Input::Value(96));
        assert!((deck.snapshot().tempo - moved - fine_percent(96, max)).abs() < 1e-9, "{}", deck.snapshot().tempo);
    }

    #[test]
    fn the_beat_lights_count_the_bar() {
        let mut snap = click_deck().snapshot();
        let grid = snap.grid.expect("a click track has a grid");
        let rate = 48_000.0;
        // The bar's first beat, wherever the grid puts it.
        let downbeat = (0..4).map(f64::from).find(|&b| grid.bar_beat(grid.beat_pos(b + 0.5, rate), rate).1 == 1).unwrap();
        let mut at = |beat: f64, playing: bool| {
            snap.pos = grid.beat_pos(downbeat + beat, rate);
            snap.playing = playing;
            beat_lit(&snap)
        };
        assert!(at(0.5, false), "paused on the bar's first beat");
        assert!(!at(1.5, false), "paused on another");
        assert!(at(0.1, true) && at(0.5, true), "playing, the bar's first beat: a long flash");
        assert!(at(2.1, true), "another beat: a short one");
        assert!(!at(2.5, true), "later in it: dark");
        snap.grid = None;
        assert!(!beat_lit(&snap), "no grid: dark");
    }

    #[test]
    fn the_guide_says_which_way_to_go() {
        let snap = Deck::new(48_000).snapshot();
        assert_eq!(guide(&snap, None), None, "nothing to match");
        assert_eq!(guide(&snap, Some(1.01)), Some("FASTER"));
        assert_eq!(guide(&snap, Some(0.99)), Some("SLOWER"));
        assert_eq!(guide(&snap, Some(1.0)), Some("LOCKED"));
        let mut snap = snap;
        snap.sync.phase = Some((2, -0.1));
        assert_eq!(guide(&snap, Some(1.0)), Some("BEHIND"));
        snap.sync.synced = true;
        assert_eq!(guide(&snap, Some(1.0)), None, "synced: nothing to do");
    }

    #[test]
    fn pressing_the_pad_mode_twice_turns_to_its_second_page() {
        let mut deck = click_deck();
        let mut state = State::default();
        let press = |state: &mut State, deck: &mut Deck, mode| {
            state.act(deck, DeckControl::PadMode(mode), Input::Down);
            state.act(deck, DeckControl::PadMode(mode), Input::Up);
        };
        press(&mut state, &mut deck, PadMode::BeatJump);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::BeatJump, 0));
        press(&mut state, &mut deck, PadMode::BeatJump);
        assert_eq!(deck.pad_page, 1, "twice quickly: the second page");
        let before = deck.snapshot().pos;
        state.act(&mut deck, DeckControl::Pad(3), Input::Down);
        let beat = 48_000.0 / 2.0;
        assert!((deck.snapshot().pos - (before + 8.0 * beat)).abs() < beat * 0.1, "pad 4 on page 2: eight beats");
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" -8-2+2+8"));
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[0].ends_with("*BEATJUMP"));

        state.mode_pressed = None; // a while later
        press(&mut state, &mut deck, PadMode::BeatJump);
        assert_eq!(deck.pad_page, 1, "once: stays");
        press(&mut state, &mut deck, PadMode::BeatJump);
        assert_eq!(deck.pad_page, 0, "twice again: back");

        press(&mut state, &mut deck, PadMode::HotCue);
        state.mode_pressed = None;
        press(&mut state, &mut deck, PadMode::HotCue);
        press(&mut state, &mut deck, PadMode::HotCue);
        assert_eq!((deck.pad_mode, deck.pad_page, deck.pad_delete), (PadMode::HotCue, 1, false), "memories 5-8");
        press(&mut state, &mut deck, PadMode::Roll);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::Roll, 0), "another mode starts on its first page");
    }

    #[test]
    fn slip_tapped_is_slip_and_held_is_quantize() {
        let mut deck = click_deck();
        let mut state = State::default();
        let (slip, quantize) = (deck.snapshot().slip, deck.snapshot().quantize);
        state.act(&mut deck, DeckControl::SlipOrQuantize, Input::Down);
        assert_eq!(deck.snapshot().slip, slip, "nothing until let go");
        state.act(&mut deck, DeckControl::SlipOrQuantize, Input::Up);
        assert_eq!((deck.snapshot().slip, deck.snapshot().quantize), (!slip, quantize), "tapped: slip");
        state.act(&mut deck, DeckControl::SlipOrQuantize, Input::Down);
        state.slip_down = Some(Instant::now() - std::time::Duration::from_secs(1)); // held a while
        state.act(&mut deck, DeckControl::SlipOrQuantize, Input::Up);
        assert_eq!((deck.snapshot().slip, deck.snapshot().quantize), (!slip, !quantize), "held: quantize");
    }

    #[test]
    fn play_with_sync_held_stutters_and_sync_does_nothing_let_go() {
        let mut deck = click_deck();
        let mut state = State::default();
        let cue = deck.snapshot().cue;
        deck.step_paused(75.0 * 5.0);
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Down);
        state.act(&mut deck, DeckControl::PlayOrStart, Input::Down);
        state.act(&mut deck, DeckControl::PlayOrStart, Input::Up);
        let snap = deck.snapshot();
        assert!(snap.playing || snap.sync.waiting, "playing");
        assert!((snap.pos - cue).abs() < 48_000.0 * 0.5, "from the cue point: {} vs {cue}", snap.pos);
        state.act(&mut deck, DeckControl::SyncOrMaster, Input::Up);
        let snap = deck.snapshot();
        assert!(!snap.sync.synced && !snap.sync.master, "Sync let go: no sync, no master");
        assert!(!state.sync_used, "the next press of Sync is Sync again");
    }

    #[test]
    fn play_with_cue_held_plays_from_the_start() {
        let mut deck = click_deck();
        let mut state = State::default();
        deck.step_paused(75.0 * 5.0);
        state.act(&mut deck, DeckControl::Cue, Input::Down);
        state.act(&mut deck, DeckControl::PlayOrStart, Input::Down);
        state.act(&mut deck, DeckControl::PlayOrStart, Input::Up);
        state.act(&mut deck, DeckControl::Cue, Input::Up);
        let snap = deck.snapshot();
        assert!(snap.playing || snap.sync.waiting, "playing, Cue let go and all");
        assert!(snap.pos < 48_000.0, "from the start: {}", snap.pos);
        state.act(&mut deck, DeckControl::PlayOrStart, Input::Down);
        assert!(!deck.is_playing(), "Cue not held: play / pause");
    }

    #[test]
    fn an_endless_tempo_knob_spun_takes_bigger_steps() {
        let mut deck = click_deck();
        let mut state = State { clicks: Some(Default::default()), ..State::default() };
        let (start, range) = deck.tempo_fader();
        let step = 2.0 * range.percent() / 127.0;
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(1));
        assert!((deck.tempo_fader().0 - start - step).abs() < 1e-9, "a click, slowly");
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(1));
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(1));
        let before = deck.tempo_fader().0;
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(1));
        assert!((deck.tempo_fader().0 - before - FAST_TEMPO_STEPS * step).abs() < 1e-9, "spun: bigger steps");
        // Its own clicks: the jog's don't count.
        let mut state = State { clicks: Some(Default::default()), ..State::default() };
        for _ in 0..3 {
            state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        }
        let before = deck.tempo_fader().0;
        state.act(&mut deck, DeckControl::TempoStep, Input::Value(127));
        assert!((deck.tempo_fader().0 - before + step).abs() < 1e-9);
    }

    #[test]
    fn the_sync_pad_shows_the_beatmatch_guide_while_not_synced() {
        use odj_core::smc_pad::colour::{BLUE, CYAN, GREEN, RED, bright, dim};
        let mut snap = click_deck().snapshot();
        assert_eq!(sync_guide_value(&snap, None, true), dim(BLUE), "nothing to match: a Sync pad");
        assert_eq!(sync_guide_value(&snap, Some(1.02), true), bright(RED), "slower: speed up");
        assert_eq!(sync_guide_value(&snap, Some(0.98), true), bright(CYAN), "faster: slow down");
        snap.sync.phase = Some((2, 0.0));
        assert_eq!(sync_guide_value(&snap, Some(1.0), false), bright(GREEN), "matched, in phase: steady");
        snap.sync.phase = Some((2, 0.25));
        assert_eq!(sync_guide_value(&snap, Some(1.0), true), bright(GREEN), "beats apart: blinking");
        assert_eq!(sync_guide_value(&snap, Some(1.0), false), dim(GREEN));
        snap.sync.synced = true;
        assert_eq!(sync_guide_value(&snap, Some(1.02), true), bright(BLUE), "synced: sync does it");
        snap.sync.master = true;
        assert_eq!(sync_guide_value(&snap, None, false), dim(BLUE), "master: blinking");
    }

    #[test]
    fn the_cue_pad_flashes_the_other_decks_beats_while_matching() {
        use odj_core::smc_pad::colour::{ORANGE, bright, dim};
        let mut snap = click_deck().snapshot();
        let beat = 48_000.0 / 2.0;
        let first = snap.grid.as_ref().map(|g| g.anchor).unwrap_or(0.0);
        snap.playing = true;
        snap.pos = first + 2.0 * beat + 0.3 * beat;
        assert_eq!(cue_beat_value(&snap, None), dim(ORANGE), "nothing to match: a Cue pad, off while playing");
        // This deck a quarter of a beat ahead: the other's beat just came.
        snap.sync.phase = Some((2, 0.25));
        assert_eq!(cue_beat_value(&snap, Some(1.0)), bright(ORANGE), "the other deck's beat");
        assert_eq!(play_beat_value(&snap), odj_core::smc_pad::colour::bright(odj_core::smc_pad::colour::GREEN), "not this one's");
        snap.sync.phase = Some((2, -0.4));
        assert_eq!(cue_beat_value(&snap, Some(1.0)), dim(ORANGE), "between the other's beats");
        snap.sync.phase = Some((2, 0.0));
        snap.pos = first + 2.0 * beat + 0.05 * beat;
        assert_eq!(cue_beat_value(&snap, Some(1.0)), bright(ORANGE), "in phase: with Play's");
        assert_eq!(play_beat_value(&snap), odj_core::smc_pad::colour::bright(odj_core::smc_pad::colour::WHITE));
        snap.playing = false;
        assert_eq!(cue_beat_value(&snap, Some(1.0)), dim(ORANGE), "paused off the cue: a Cue pad");
    }

    #[test]
    fn the_play_pad_flashes_white_on_the_beat() {
        use odj_core::smc_pad::colour::{GREEN, WHITE, bright, dim};
        let mut deck = click_deck();
        assert_eq!(play_beat_value(&deck.snapshot()), dim(GREEN), "paused");
        deck.play_pause();
        let mut snap = deck.snapshot();
        snap.playing = true;
        let beat = 48_000.0 / 2.0;
        let first = snap.grid.as_ref().map(|g| g.anchor).unwrap_or(0.0);
        snap.pos = first + 2.0 * beat + 0.05 * beat;
        assert_eq!(play_beat_value(&snap), bright(WHITE), "just on a beat");
        snap.pos = first + 2.0 * beat + 0.5 * beat;
        assert_eq!(play_beat_value(&snap), bright(GREEN), "between beats");
        snap.grid = None;
        snap.pos = first + 2.0 * beat + 0.05 * beat;
        assert_eq!(play_beat_value(&snap), bright(GREEN), "no beat grid: steady");
    }

    #[test]
    fn a_click_at_a_time_jog_adjusts_a_loop_ten_times_as_far_spun() {
        let mut deck = click_deck();
        let mut state = State { fast_jog_search: true, clicks: Some(Default::default()), ..State::default() };
        assert!(deck.auto_loop(4.0));
        state.act(&mut deck, DeckControl::LoopOut, Input::Down);
        let snap = deck.snapshot();
        assert_eq!(snap.loop_adjust, Some(LoopEdge::Out));
        let end = |deck: &Deck| deck.snapshot().loop_out.unwrap();
        // A click of half a CD frame: 48000 / 150 samples.
        let click = 48_000.0 / 150.0;
        let before = end(&deck);
        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        assert!((end(&deck) - before - click).abs() < 1e-6, "one click, slowly");
        // The clicks come quickly now: the fourth within 120 ms is ×10.
        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        let before = end(&deck);
        state.act(&mut deck, DeckControl::Jog, Input::Value(1));
        assert!((end(&deck) - before - 10.0 * click).abs() < 1e-6, "spun: ×10");
        let before = end(&deck);
        state.act(&mut deck, DeckControl::Jog, Input::Value(127));
        assert!((end(&deck) + 10.0 * click - before).abs() < 1e-6, "back, still spinning");

        // The pad of the end adjusted blinks; the other's steady.
        let snap = deck.snapshot();
        assert!(lit(DeckLight::LoopIn, &snap, None) && lit(DeckLight::LoopOut, &snap, None), "lit while looping");
        deck.reloop_exit();
        assert!(!lit(DeckLight::LoopOut, &deck.snapshot(), None));
    }

    #[test]
    fn a_click_at_a_time_encoder_searches_when_the_clicks_come_quickly() {
        let mut state = State { fast_jog_search: true, clicks: Some(Default::default()), ..State::default() };
        let start = Instant::now();
        let ms = |n: u64| start + std::time::Duration::from_millis(n);
        // Turned slowly, a click every 50 ms: bends.
        assert!((0..6).all(|i| !state.fast_jog_at(1.0, ms(i * 50))), "slowly: bends");
        // Spun: the fourth click within 120 ms searches, and on.
        let spin = ms(1000);
        assert!(!state.fast_jog_at(1.0, spin));
        assert!(!state.fast_jog_at(1.0, spin + std::time::Duration::from_millis(20)));
        assert!(!state.fast_jog_at(1.0, spin + std::time::Duration::from_millis(40)));
        assert!(state.fast_jog_at(1.0, spin + std::time::Duration::from_millis(60)), "fast: searches");
        assert!(state.fast_jog_at(-1.0, spin + std::time::Duration::from_millis(200)), "still, just after");
        assert!(!state.fast_jog_at(1.0, spin + std::time::Duration::from_millis(700)), "slow again: bends");
        // One click of a size the Zero sends spun is still one click here.
        let mut state = State { fast_jog_search: true, clicks: Some(Default::default()), ..State::default() };
        assert!(!state.fast_jog_at(20.0, ms(0)));
        let mut zero = State { fast_jog_search: true, ..State::default() };
        assert!(zero.fast_jog_at(20.0, ms(0)), "the Zero: by size");
    }

    #[test]
    fn play_all_pauses_every_deck_while_any_plays_and_plays_them_while_none_does() {
        let mut deck = click_deck();
        let mut state = State::default();
        let press = |state: &mut State, deck: &mut Deck| {
            state.act(deck, DeckControl::PlayPauseAll, Input::Down);
            state.act(deck, DeckControl::PlayPauseAll, Input::Up);
        };
        press(&mut state, &mut deck);
        assert!(deck.is_playing(), "none playing: play");
        press(&mut state, &mut deck);
        assert!(!deck.is_playing(), "this one playing: pause");

        state.any_playing = || true;
        press(&mut state, &mut deck);
        assert!(!deck.is_playing(), "another deck playing: stays paused, to pause them all");
        state.any_playing = || false;
        press(&mut state, &mut deck);
        assert!(deck.is_playing());
        state.any_playing = || true;
        press(&mut state, &mut deck);
        assert!(!deck.is_playing(), "playing with others: pauses with them");

        let mut empty = Deck::new(48_000);
        state.any_playing = || false;
        press(&mut state, &mut empty);
        assert!(!empty.is_playing(), "no track: nothing to play");
    }

    #[test]
    fn without_the_sampler_pair_hot_cue_and_beatjump_are_only_modes() {
        let mut deck = click_deck();
        let mut state = State { sampler_pair: false, ..State::default() };
        let press = |state: &mut State, deck: &mut Deck, mode| {
            state.act(deck, DeckControl::PadMode(mode), Input::Down);
            state.act(deck, DeckControl::PadMode(mode), Input::Up);
        };
        press(&mut state, &mut deck, PadMode::BeatJump);
        press(&mut state, &mut deck, PadMode::BeatJump);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::BeatJump, 1), "twice: the second page still");
        state.mode_pressed = None;
        state.act(&mut deck, DeckControl::PadMode(PadMode::BeatJump), Input::Down);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        assert_eq!((deck.pad_mode, deck.pad_page, deck.pad_delete), (PadMode::HotCue, 0, false), "the pair: the last one's mode");
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Up);
        state.act(&mut deck, DeckControl::PadMode(PadMode::BeatJump), Input::Up);
        state.mode_pressed = None; // a while later
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        assert!(deck.pad_delete, "held in Hot Cue: the pads still delete");
    }

    #[test]
    fn hot_cue_and_beatjump_together_give_the_pads_to_the_sampler() {
        let mut deck = click_deck();
        let mut state = State::default();
        state.act(&mut deck, DeckControl::PadMode(PadMode::BeatJump), Input::Down);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        assert_eq!(deck.pad_mode, PadMode::Sampler);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Up);
        state.act(&mut deck, DeckControl::PadMode(PadMode::BeatJump), Input::Up);
        let snap = deck.snapshot();
        assert!(lit(DeckLight::PadMode(PadMode::HotCue), &snap, None) && lit(DeckLight::PadMode(PadMode::BeatJump), &snap, None));
        assert!(!lit(DeckLight::PadMode(PadMode::Roll), &snap, None));
        let view = deck_view(1, &snap, None, None);
        assert!(view.idle[0].starts_with(">SAMPLER") && view.idle[0].trim_end().ends_with(">SAMPLER"), "{:?}", view.idle[0]);
        assert!(view.idle[1].ends_with(" SMP 1-4"));
        let before = deck.snapshot().pos;
        state.act(&mut deck, DeckControl::Pad(3), Input::Down);
        assert_eq!(deck.snapshot().pos, before, "the pads are odj-sampler's");

        state.act(&mut deck, DeckControl::PadMode(PadMode::Roll), Input::Down);
        assert_eq!(deck.pad_mode, PadMode::Roll, "either button alone: back to a mode");
        state.act(&mut deck, DeckControl::PadMode(PadMode::Roll), Input::Up);
        state.act(&mut deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
        state.act(&mut deck, DeckControl::PadMode(PadMode::Roll), Input::Down);
        assert_eq!(deck.pad_mode, PadMode::Roll, "only Hot Cue and Beatjump together");
    }

    #[test]
    fn the_display_shows_what_is_on_the_samplers_pads() {
        let mut deck = click_deck();
        deck.pad_mode = PadMode::Sampler;
        let pads = "oo-*----o-------";
        let line = |deck_n, deck: &Deck| deck_view_with(deck_n, &deck.snapshot(), None, None, 64, Some(pads)).idle[1].clone();
        assert!(line(1, &deck).ends_with(" S1[oo-*]"), "{:?}", line(1, &deck));
        assert!(line(2, &deck).ends_with(" S5[----]"));
        deck.pad_page = 1;
        assert!(line(1, &deck).ends_with(" S9[o---]"));
        assert!(line(2, &deck).ends_with(" S13[----]"));
    }

    #[test]
    fn the_pair_again_turns_the_samplers_page() {
        let mut deck = click_deck();
        let mut state = State::default();
        let pair = |state: &mut State, deck: &mut Deck| {
            state.act(deck, DeckControl::PadMode(PadMode::HotCue), Input::Down);
            state.act(deck, DeckControl::PadMode(PadMode::BeatJump), Input::Down);
            state.act(deck, DeckControl::PadMode(PadMode::HotCue), Input::Up);
            state.act(deck, DeckControl::PadMode(PadMode::BeatJump), Input::Up);
        };
        pair(&mut state, &mut deck);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::Sampler, 0));
        pair(&mut state, &mut deck);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::Sampler, 1), "together again: the second page");
        let view = deck_view(2, &deck.snapshot(), None, None);
        assert!(view.idle[0].starts_with("*SAMPLER"));
        assert!(view.idle[1].ends_with(" SMP 13-16"), "{:?}", view.idle[1]);
        assert!(deck_view(1, &deck.snapshot(), None, None).idle[1].ends_with(" SMP 9-12"));
        pair(&mut state, &mut deck);
        assert_eq!(deck.pad_page, 0, "and back");
        state.act(&mut deck, DeckControl::PadMode(PadMode::Roll), Input::Down);
        state.act(&mut deck, DeckControl::PadMode(PadMode::Roll), Input::Up);
        pair(&mut state, &mut deck);
        assert_eq!((deck.pad_mode, deck.pad_page), (PadMode::Sampler, 0), "from another mode: the first page");
    }

    #[test]
    fn lights_follow_the_deck() {
        let snap = Deck::new(48_000).snapshot();
        assert!(!lit(DeckLight::Play, &snap, None));
        assert!(!lit(DeckLight::Cue, &snap, None), "nothing loaded");
        assert!(!lit(DeckLight::Memory(0), &snap, None));
        assert!(lit(DeckLight::SpeedUp, &snap, Some(1.01)), "slower than the other deck");
        assert!(!lit(DeckLight::SlowDown, &snap, Some(1.01)));
        assert!(!lit(DeckLight::SpeedUp, &snap, Some(1.0005)), "close enough");
        assert!(!lit(DeckLight::SpeedUp, &snap, None), "nothing to match");

        let mut snap = snap;
        snap.sync.phase = Some((2, 0.1));
        assert!(lit(DeckLight::PhaseAhead, &snap, Some(1.0)), "tempo matched, beats ahead");
        assert!(!lit(DeckLight::PhaseAhead, &snap, Some(1.05)), "not while the tempo's off");
        snap.roll = Some(0.25);
        assert!(lit(DeckLight::Roll(1), &snap, None), "a quarter-beat roll is the second pad's");
        assert!(!lit(DeckLight::Roll(0), &snap, None));
    }
}
