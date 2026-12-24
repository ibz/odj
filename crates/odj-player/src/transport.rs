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
use std::sync::{Arc, Mutex};
use std::time::Instant;

use odj_core::lights::Lights;
use odj_core::midi::MidiKey;
use odj_core::midi_profiles::{self, DeckControl, DeckLight, Light, MessageKind, ROLL_BEATS};

use crate::engine::{Deck, Snapshot};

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
    _conn: midir::MidiInputConnection<()>,
}

impl Transport {
    /// Shows `snap` on the controller's lights, with the beatmatch guide's
    /// tempo (see `Deck::tempo_guide`). Call once a frame: only what
    /// changed is sent.
    pub fn show(&mut self, snap: &Snapshot, tempo_guide: Option<f64>) {
        let Some((lights, map)) = &mut self.lights else { return };
        for &(light, out) in map.iter() {
            lights.show(out, lit(light, snap, tempo_guide));
        }
    }
}

/// Whether `light` is lit for a deck in state `snap`.
fn lit(light: DeckLight, snap: &Snapshot, tempo_guide: Option<f64>) -> bool {
    use DeckLight::*;
    // The phase only once the tempo matches: until then it drifts anyway.
    let phase = tempo_guide.filter(|g| (g - 1.0).abs() <= GUIDE_TEMPO).and(snap.sync.phase).map(|(_, beats)| beats);
    match light {
        Play => snap.playing || snap.sync.waiting,
        // Paused on the cue point, ready to go from there, or previewing it.
        Cue => snap.track.is_some() && (snap.cue_preview || (!snap.playing && (snap.pos - snap.cue).abs() < 1.0)),
        Sync => snap.sync.synced,
        SyncMaster => snap.sync.master,
        Slip => snap.slip,
        Quantize => snap.quantize,
        Loop => snap.looping,
        Memory(i) => snap.memories.len() > usize::from(i),
        Roll(i) => snap.roll.is_some_and(|beats| (beats - ROLL_BEATS[usize::from(i)]).abs() < 1e-9),
        BeatJump(_) => false,
        SpeedUp => tempo_guide.is_some_and(|g| g > 1.0 + GUIDE_TEMPO),
        SlowDown => tempo_guide.is_some_and(|g| g < 1.0 - GUIDE_TEMPO),
        PhaseBehind => phase.is_some_and(|p| p < -GUIDE_PHASE),
        PhaseAhead => phase.is_some_and(|p| p > GUIDE_PHASE),
    }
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
    input.ignore(midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex);
    let port = input.find_port_by_id(&port_id)?;
    let (tx, events) = mpsc::channel();
    let jog = Arc::new(Mutex::new(Jog::default()));
    let mut state = State { jog: jog.clone(), tx, ..State::default() };
    let deck_lights = midi_profiles::deck_lights(device, deck_n);
    let lights = (!deck_lights.is_empty()).then(|| Lights::open(device)).flatten().map(|l| (l, deck_lights));
    let conn = input
        .connect(
            &port,
            "odj-deck-in",
            move |_stamp, message, &mut ()| {
                let Some((control, input)) = decode(message, &controls) else { return };
                let mut deck = deck.lock().unwrap_or_else(|e| e.into_inner());
                state.act(&mut deck, control, input);
            },
            (),
        )
        .ok()?;
    Some(Transport { jog, events, lights, _conn: conn })
}

/// A relative control's value (a jog wheel, an encoder) as signed steps:
/// 1 up to 63 clockwise, 127 down to 64 anticlockwise.
fn relative(v: u8) -> f64 {
    if v < 64 { f64::from(v) } else { f64::from(v) - 128.0 }
}

/// A decoded message: a button going down or up, or a fader/wheel value.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Input {
    Down,
    Up,
    Value(u8),
}

fn decode(message: &[u8], controls: &HashMap<(MessageKind, MidiKey), DeckControl>) -> Option<(DeckControl, Input)> {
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
        input => input,
    };
    Some((control, input))
}

/// What's kept between messages.
struct State {
    /// The tempo fader's 14-bit halves as last sent.
    pitch_coarse: u8,
    pitch_fine: u8,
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
}

impl Default for State {
    fn default() -> Self {
        Self {
            pitch_coarse: 64,
            pitch_fine: 0,
            pitch_last: None,
            pitch_set: None,
            jog: Arc::default(),
            tx: mpsc::channel().0,
            rolling: None,
        }
    }
}

impl State {
    fn say(&self, event: Event) {
        let _ = self.tx.send(event);
    }

    fn act(&mut self, deck: &mut Deck, control: DeckControl, input: Input) {
        use DeckControl::*;
        match (control, input) {
            (Play, Input::Down) => deck.play_pause(),
            // A controller's button always reports its release, so Cue can
            // always be held to preview.
            (Cue, Input::Down) => deck.cue_down(true),
            (Cue, Input::Up) => deck.cue_up(),
            (Sync, Input::Down) => self.say(Event::Status(crate::actions::toggle_sync(deck))),
            (SyncMaster, Input::Down) => self.say(Event::Status(crate::actions::claim_master(deck))),
            (BeatLoop, Input::Down) => {
                if let Some(msg) = crate::actions::beat_loop(deck) {
                    self.say(Event::Status(msg));
                }
            }
            (Reloop, Input::Down) => deck.reloop_exit(),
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
            (PitchCoarse, Input::Value(v)) => self.pitch_coarse = v,
            // The fine half follows the coarse one: the fader's whole
            // position is known once it's in.
            (PitchFine, Input::Value(v)) => {
                self.pitch_fine = v;
                let position = (f64::from(self.pitch_coarse) * 128.0 + f64::from(self.pitch_fine)) / 16383.0;
                self.move_tempo_fader(deck, position);
            }
            (Tempo, Input::Value(v)) => self.move_tempo_fader(deck, f64::from(v) / 127.0),
            // Adjusting a loop's out point (Loop Out pressed while
            // looping), the jog moves it, as on a CDJ.
            (Jog, Input::Value(v)) if deck.is_adjusting_loop() => deck.adjust_loop(relative(v) * JOG_PAUSED_FRAMES),
            (JogSearch, Input::Value(v)) if deck.is_adjusting_loop() => {
                deck.adjust_loop(relative(v) * JOG_PAUSED_FRAMES * JOG_SHIFT_FACTOR);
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
            _ => {}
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
        if (holding || near || crossed) && deck.set_tempo(target) {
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
        assert_eq!(decode(&[0x91, 7, 127], &one), Some((DeckControl::Play, Input::Down)));
        assert_eq!(decode(&[0x91, 6, 0], &one), Some((DeckControl::Cue, Input::Up)), "Note On at 0 is a release");
        assert_eq!(decode(&[0x81, 6, 0], &one), Some((DeckControl::Cue, Input::Up)));
        assert_eq!(decode(&[0x92, 7, 127], &one), None, "deck 2's Play");
        assert_eq!(decode(&[0x94, 5, 127], &one), Some((DeckControl::SyncMaster, Input::Down)), "Shift+Sync");
        assert_eq!(decode(&[0xB1, 9, 1], &one), Some((DeckControl::Jog, Input::Value(1))));
        assert_eq!(decode(&[0xB1, 7, 1], &one), None, "CC 7 isn't a control, though note 7 is");
        assert_eq!(decode(&[0x96, 0, 127], &one), None, "the pads are midi.rs's");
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
        assert!((tempo - 2.5).abs() < 1e-9, "picked up: follows even a fast move, {tempo}");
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
        assert_eq!(decode(&[0xB0, 20, 127], &controls), Some((DeckControl::Cue, Input::Down)));
        assert_eq!(decode(&[0xB0, 20, 0], &controls), Some((DeckControl::Cue, Input::Up)));
        assert_eq!(decode(&[0xB0, 21, 0], &controls), Some((DeckControl::Tempo, Input::Value(0))), "a fader keeps its value");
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
            let (control, input) = decode(&[0x91, note, 127], &one).unwrap();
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
            let (control, input) = decode(&msg, &one).unwrap();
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
        assert_eq!(decode(&[0x97, 16 + 3, 127], &two), Some((DeckControl::Roll(3), Input::Down)));
        assert_eq!(decode(&[0x97, 16 + 3, 0], &two), Some((DeckControl::Roll(3), Input::Up)));
        assert_eq!(decode(&[0x97, 33, 127], &two), Some((DeckControl::BeatJump(1), Input::Down)));
        assert_eq!(decode(&[0x97, 8, 127], &two), Some((DeckControl::DeleteMemory(0), Input::Down)));
        assert_eq!(decode(&[0x96, 8, 127], &two), None, "deck 1's pads");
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
