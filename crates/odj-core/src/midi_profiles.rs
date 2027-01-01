//! Built-in mappings for known MIDI controllers: a controller recognized
//! by name gets its knobs and pads mapped without learning anything.
//! Each app turns these into its own mappings — odj-mixer maps a deck's
//! Volume/EQ from [`mixer_knobs`], odj-player a deck's memory pads from
//! [`deck_pads`] — editable like any learned one, with only what the
//! user changes saved on top: the built-in ones themselves never are. A controller that's
//! also a sound card names its master out too ([`audio_output`]). Its
//! deck sections' other
//! controls ([`deck_controls`]), and its lights and meters
//! ([`deck_lights`], [`sampler_lights`], [`meters`]), are fixed: they're
//! the apps' own, not mappings to learn.
//!
//! Numbers come from the controller's own MIDI implementation (for the
//! Hercules DJControl Inpulse 500, the community Mixxx mapping, checked
//! against what the device itself reports; for the Novation Zero SL MkII
//! in Automap mode, Ableton's RemoteSL script, checked the same way).

use crate::audio::Route;
use crate::midi::MidiKey;
use crate::pad_midi::PadNotes;

/// The odj-mixer parameter a profile knob drives on a deck's channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MixerControl {
    Volume,
    Low,
    Mid,
    High,
    /// The trim before the EQ (often labelled Gain on the controller).
    Trim,
    /// One knob: low-pass turned left, high-pass turned right.
    Filter,
}

/// How many versions of the built-in mixer mappings there have been.
/// odj-mixer used to save them into the settings, version by version,
/// and now takes those saved copies back out (see [`mixer_knobs_moved`]
/// for where knobs were before). 1: Volume and EQ. 2: Trim, Filter and the crossfader. 3: the
/// sampler's volume and the master volume. 4: the Zero's EQ pots as Low,
/// Mid, High (see [`mixer_knobs_moved`]). 5: the SMC-PAD's knobs a
/// column per deck.
pub const MIXER_PROFILE_VERSION: u32 = 5;

/// The built-in mixer knobs `name` had before [`MIXER_PROFILE_VERSION`]
/// `version`, that moved then: `(deck, control, where it was)`. A saved
/// mapping still where it was moves along.
pub fn mixer_knobs_moved(name: &str, version: u32) -> Vec<(u8, MixerControl, MidiKey)> {
    match profile(name) {
        // Version 4: the pots were High, Mid, Low.
        Some(Profile::ZeroSlMk2) if version == 4 => [1, 2]
            .into_iter()
            .flat_map(|deck| {
                let c = zero::column(deck);
                let cc = |n| MidiKey::from_message(0xB0, n);
                [(deck, MixerControl::High, cc(zero::POTS + c)), (deck, MixerControl::Low, cc(zero::POTS + c + 2))]
            })
            .collect(),
        // Version 5: deck 1 had knobs 1–4 and deck 2 knobs 5–8, bank A
        // High, Mid, Low, Filter and bank B Volume, Trim.
        Some(Profile::SmcPad) if version == 5 => [1, 2]
            .into_iter()
            .flat_map(|deck| {
                let cc = |n| MidiKey::from_message(0xB0, crate::smc_pad::KNOB_CC + (deck - 1) * 4 + n);
                [
                    (deck, MixerControl::High, cc(0)),
                    (deck, MixerControl::Mid, cc(1)),
                    (deck, MixerControl::Low, cc(2)),
                    (deck, MixerControl::Filter, cc(3)),
                    (deck, MixerControl::Volume, cc(8)),
                    (deck, MixerControl::Trim, cc(9)),
                ]
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// A deck control on a controller, for odj-player to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckControl {
    Play,
    /// Play / pause; while Cue's held down, play from the start of the
    /// track instead, and while Sync ([`DeckControl::SyncOrMaster`]) is,
    /// a stutter: from the cue point.
    PlayOrStart,
    /// Slip on or off, tapped; held [`SYNC_HOLD_SECS`], quantize on or off
    /// instead. Acts on being let go.
    SlipOrQuantize,
    Cue,
    Sync,
    /// Make this deck the one synced decks follow.
    SyncMaster,
    /// Sync on a controller without Shift: pressed, sync on or off; held
    /// for [`SYNC_HOLD_SECS`], this deck the master instead.
    SyncOrMaster,
    /// A beat loop of the loop size from the playhead, or out of the loop
    /// while looping: odj-player's `L`.
    BeatLoop,
    /// Leave the loop, or go back into it: odj-player's `P`.
    Reloop,
    /// Leave the loop, or go back into the last one — or with no loop
    /// yet, a beat loop of the loop size.
    LoopToggle,
    /// odj-player's `I`: a loop's in point, or while looping, adjusting it.
    LoopIn,
    /// odj-player's `O`: a loop's out point, or while looping, adjusting it.
    LoopOut,
    /// A relative encoder: turned left halves the loop, right doubles it.
    LoopSize,
    /// A button halving the loop (or the loop size, not looping).
    LoopHalve,
    /// A button doubling the loop (or the loop size, not looping).
    LoopDouble,
    Slip,
    Quantize,
    /// The tempo fader's coarse 7 bits (its 14-bit value's high half).
    PitchCoarse,
    /// The tempo fader's fine 7 bits (the low half).
    PitchFine,
    /// A plain 7-bit tempo fader or knob: 0 slowest, 127 fastest.
    Tempo,
    /// A second fader fine-tuning [`Tempo`](Self::Tempo)'s: from one of its
    /// steps down (0) to one up (127), nothing in the middle (64).
    TempoFine,
    /// A knob turned endlessly, moving the tempo from wherever it is:
    /// two's complement steps, each one 1/127 of the tempo range's whole
    /// span (as a 7-bit tempo fader's step).
    TempoStep,
    /// A relative jog wheel: 1 (clockwise) or 127 (anticlockwise) per tick.
    Jog,
    /// The jog wheel with Shift held: searches through the track.
    JogSearch,
    /// Back to the start of the track, and play.
    StartPlay,
    /// Back to the cue point, and play.
    Stutter,
    /// [`Stutter`](Self::Stutter) when pressed; held for
    /// [`SYNC_HOLD_SECS`] and let go, back to the start of the track and
    /// play instead — on a controller without Shift.
    StutterOrStart,
    /// A pad held for a loop roll of [`ROLL_BEATS`]`[n]` beats.
    Roll(u8),
    /// A pad jumping this many beats (negative: back).
    BeatJump(i8),
    /// Beatjump back by the deck's beatjump size, as the keys do.
    JumpBack,
    /// Beatjump forward by the deck's beatjump size.
    JumpForward,
    /// Deletes memory point n (0-based).
    DeleteMemory(u8),
    /// This deck's Load button.
    Load,
    /// Another deck's Load button: that deck is browsing now, so this
    /// one stops.
    OtherLoad,
    /// The shared browse encoder: relative, like [`Jog`](Self::Jog).
    Browse,
    /// The browse encoder turned with Shift held: relative, like
    /// [`Browse`](Self::Browse).
    BrowseShift,
    /// The browse encoder pushed.
    BrowsePush,
    /// The browse encoder pushed with Shift held.
    BrowseShiftPush,
    /// A button stepping the browser by this many rows (negative: up).
    BrowseStep(i8),
    /// This deck's own browse encoder: opens the browser, then moves
    /// through it. Relative, like [`Browse`](Self::Browse).
    BrowseOrOpen,
    /// Another deck's own browse encoder: that deck is browsing now, so
    /// this one stops.
    OtherBrowse,
    /// Back out of the browser, as Esc does.
    BrowseBack,
    /// Pause, if playing: a Stop button every deck hears.
    Stop,
    /// Out of any loop or roll — or while a deck's browsing, its
    /// browser's next tab instead: a button every deck hears.
    ExitLoop,
    /// Play, if paused with a track: a Play button every deck hears.
    Start,
    /// A Play button every deck hears that toggles them all: while any
    /// deck plays (`crate::control`'s `playing` markers), pause; while
    /// none does, play, if with a track.
    PlayPauseAll,
    /// Pad n (0-based) of a controller whose pads send the same notes in
    /// every mode: what it does is the deck's [`PadMode`]'s.
    Pad(u8),
    /// A button putting the deck's pads in this mode; pressed twice
    /// quickly ([`DOUBLE_PRESS_SECS`]) while they're in it, their other
    /// page of four.
    PadMode(PadMode),
    /// A button stepping the deck's pads through the modes, from Hot Cue
    /// to Sampler and round again; held for [`SYNC_HOLD_SECS`] and let
    /// go, their other page of four instead — on a controller with one
    /// button for all of them.
    NextPadMode,
}

/// What a deck's pads do, on a controller whose pads don't change what
/// they send by mode themselves (see [`DeckControl::Pad`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PadMode {
    /// Call memory point n, or store one on an empty pad.
    #[default]
    HotCue,
    /// A lasting loop of [`AUTO_LOOP_BEATS`]`[n]` beats; the same pad
    /// again leaves it.
    AutoLoop,
    /// Held: a loop roll of [`PAD_ROLL_BEATS`]`[n]` beats.
    Roll,
    /// Jump [`PAD_JUMP_BEATS`]`[n]` beats.
    BeatJump,
    /// odj-sampler's: the deck's pads play its pads (see
    /// [`sampler_pad_deck`]). On the Zero, Hot Cue's and Beatjump's
    /// buttons pressed together; together again, its second page.
    Sampler,
}

/// The pad modes whose buttons, held together, put a deck's pads in
/// [`PadMode::Sampler`].
pub const SAMPLER_MODE_PAIR: [PadMode; 2] = [PadMode::HotCue, PadMode::BeatJump];

/// The `control` role deck `deck`'s player holds while its pads are in
/// [`PadMode::Sampler`], on page `page` (0 or 1) — odj-sampler plays
/// them only then, the second page's as sampler pads 8 on (see
/// [`sampler_pad_deck`]).
pub fn sampler_pads_role(deck: u8, page: u8) -> String {
    if page == 0 { format!("sampler-pads-{deck}") } else { format!("sampler-page2-{deck}") }
}

/// How many sampler pads further on a deck's pads are on their second
/// page in [`PadMode::Sampler`]: deck 1's are pads 9–12 then, and deck
/// 2's 13–16.
pub const SAMPLER_PAGE_PADS: usize = 8;

/// On a controller whose pads are a deck's or odj-sampler's by the
/// deck's pad mode, the deck sampler pad `pad` belongs to: odj-sampler
/// plays it only while that deck's in [`PadMode::Sampler`]. `None` for
/// pads that are always the sampler's.
pub fn sampler_pad_deck(name: &str, pad: usize) -> Option<u8> {
    match profile(name)? {
        Profile::ZeroSlMk2 if pad < 8 => Some(pad as u8 / 4 + 1),
        _ => None,
    }
}

/// The loops a pad makes in [`PadMode::AutoLoop`], pad 1 first, on each
/// of the two pages of pads (see [`DeckControl::PadMode`]): the second
/// page's are the shorter and the longer ones.
pub const AUTO_LOOP_BEATS: [[f64; 4]; 2] = [[1.0, 2.0, 4.0, 8.0], [0.25, 0.5, 16.0, 32.0]];
/// The rolls a pad holds in [`PadMode::Roll`], as [`ROLL_BEATS`] indices:
/// between the two pages, all eight.
pub const PAD_ROLL_BEATS: [[u8; 4]; 2] = [[1, 2, 3, 4], [0, 5, 6, 7]];
/// The jumps a pad makes in [`PadMode::BeatJump`]: between the two
/// pages, back and forward by 1, 2, 4 and 8.
pub const PAD_JUMP_BEATS: [[i8; 4]; 2] = [[-4, -1, 1, 4], [-8, -2, 2, 8]];
/// Which page of four pad `i` (0-based) of a deck's mode pads is on, and
/// which of that page's it is, with the deck's pads on page `page`: on a
/// controller with eight of them, pads 5–8 are always the second page's.
pub fn pad_on_page(i: usize, page: u8) -> (usize, usize) {
    if i >= 4 { (1, i - 4) } else { (usize::from(page.min(1)), i) }
}

/// How quickly a pad mode button pressed twice turns its mode's page of
/// pads, in seconds.
pub const DOUBLE_PRESS_SECS: f64 = 0.4;

impl DeckControl {
    /// Whether it's a button (pressed and released) rather than a fader,
    /// knob, encoder or wheel sending values. A button that sends Control
    /// Change rather than notes, as many controllers' do, is pressed by a
    /// value above 0 and released by 0.
    pub fn is_button(self) -> bool {
        use DeckControl::*;
        !matches!(
            self,
            LoopSize
                | PitchCoarse
                | PitchFine
                | Tempo
                | TempoFine
                | TempoStep
                | Jog
                | JogSearch
                | Browse
                | BrowseShift
                | BrowseOrOpen
                | OtherBrowse
        )
    }

    /// Whether it's an encoder or wheel sending steps rather than where
    /// it is.
    pub fn is_relative(self) -> bool {
        use DeckControl::*;
        matches!(self, LoopSize | TempoStep | Jog | JogSearch | Browse | BrowseShift | BrowseOrOpen | OtherBrowse)
    }
}

/// How long [`DeckControl::SyncOrMaster`] is held to make the deck
/// master, in seconds.
pub const SYNC_HOLD_SECS: f64 = 0.5;

/// The loop roll sizes a controller's Roll pads hold, in beats, pad 1 first.
pub const ROLL_BEATS: [f64; 8] = [0.125, 0.25, 0.5, 1.0, 2.0, 4.0, 8.0, 16.0];

/// Whether a control sends Note On/Off (a button) or Control Change (a
/// fader, knob or wheel) — the same number can mean different controls
/// in each.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
pub enum MessageKind {
    Note,
    Cc,
}

/// One light on a controller: lit by sending `number` with `on` as its
/// value on `status` (a Note On or a Control Change, with its channel),
/// and unlit with `off`. On a pad with coloured lights the value is the
/// colour, and `off` is often a dim one rather than dark.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Light {
    pub status: u8,
    pub number: u8,
    pub on: u8,
    pub off: u8,
}

/// What a deck's light shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckLight {
    Play,
    /// [`DeckLight::Cue`] on a pad lighting in colour, flashing instead on
    /// the beats of the deck this one's beatmatched against while the
    /// beatmatch guide's showing (see [`DeckLight::SyncGuide`]), beside a
    /// [`DeckLight::PlayBeat`] flashing this deck's. Its light's `on` and
    /// `off` aren't used.
    CueBeat,
    /// [`DeckLight::Play`] on a pad lighting in colour, flashing on each
    /// beat while playing (as [`DeckLight::Beat`] does) to show the tempo.
    /// Its light's `on` and `off` aren't used.
    PlayBeat,
    Cue,
    Sync,
    SyncMaster,
    /// Steady while synced, blinking while master: one light for both,
    /// on a controller without a master light.
    SyncOrMaster,
    /// [`DeckLight::SyncOrMaster`] on a pad lighting in colour, showing
    /// the beatmatch guide while the deck isn't synced or master (see
    /// [`DeckLight::SpeedUp`]): red while it should speed up, cyan while
    /// it should slow down, green once the tempos match, blinking while
    /// the beats are apart. Its light's `on` and `off` aren't used.
    SyncGuide,
    Slip,
    Quantize,
    /// A loop is playing.
    Loop,
    /// A loop is playing: steady, or blinking while its start is being
    /// adjusted (see [`DeckControl::LoopIn`]).
    LoopIn,
    /// The same for its end ([`DeckControl::LoopOut`]).
    LoopOut,
    /// Memory point n (0-based) exists.
    Memory(u8),
    /// A loop roll of [`ROLL_BEATS`]`[n]` beats is held.
    Roll(u8),
    /// A Beatjump pad: always shown, so the mode reads at a glance.
    BeatJump(u8),
    /// The deck's pads are in this mode: steady on their first page,
    /// blinking on their second.
    PadMode(PadMode),
    /// The beatmatch guide: this deck is slower than the deck it's matched
    /// against, and should speed up…
    SpeedUp,
    /// …or faster, and should slow down.
    SlowDown,
    /// Tempos match, but this deck's beats are behind…
    PhaseBehind,
    /// …or ahead.
    PhaseAhead,
    /// odj-mixer has the deck on the headphones (see
    /// `crate::control::cued_role`), on a controller whose headphone cue
    /// button the deck lights rather than odj-mixer.
    HeadphoneCue,
    /// A light following the beat: flashing at the start of each beat
    /// while playing, for longer on the bar's first; while paused, lit
    /// while on the bar's first beat.
    Beat,
    /// Pad n (0-based, see [`DeckControl::Pad`]) on a controller whose
    /// pads light in colour: what it shows is the deck's pad mode's, in
    /// the mode's colour (see [`mode_pad_colour`]). Its light's `on` and
    /// `off` aren't used.
    ModePad(u8),
}

/// A level meter on a controller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meter {
    Master,
    /// Deck n's channel.
    Deck(u8),
}

/// A controller this module knows, by what its stable MIDI name
/// (`crate::midi::stable_name`) contains.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Profile {
    /// Hercules DJControl Inpulse 500: two decks, each with its own MIDI
    /// channel for the mixer strip and another for its 8 pads, the same
    /// numbers on both.
    Inpulse500,
    /// Novation Zero SL MkII in Automap mode, on its second port (its
    /// first, the template port, only sends the crossfader then): eight
    /// columns of controls, 1–4 for deck 1 and 5–8 for deck 2, all on
    /// channel 1. It has to be told it's online first (see [`hello`]).
    ZeroSlMk2,
    /// M-VAVE SMC-PAD: 16 pads, eight knobs in two banks and five
    /// transport buttons, read in the fixed layout `crate::smc_pad` turns
    /// whatever its preset sends into. On Pad Bank's bank A its pads
    /// control one deck at a time (`crate::smc_hold`), on bank B
    /// odj-sampler; Play, Stop and Rec are global. Its knobs are
    /// a column for each of two decks: 1 and 2, or 3 and 4 while one of
    /// those holds the pads.
    SmcPad,
}

fn profile(name: &str) -> Option<Profile> {
    if name.contains("DJControl Inpulse 500") {
        Some(Profile::Inpulse500)
    } else if name.contains("ZeRO MkII MIDI 2") {
        Some(Profile::ZeroSlMk2)
    } else if name.contains(crate::smc_pad::PORT) {
        Some(Profile::SmcPad)
    } else {
        None
    }
}

/// The Zero SL MkII's Automap messages: what puts it online (taking it
/// over from Novation's own Automap software) and what it says when it
/// goes back offline, which it can do on its own.
const ZERO_ONLINE: [u8; 13] = [0xF0, 0x00, 0x20, 0x29, 0x03, 0x03, 0x12, 0x00, 0x04, 0x00, 0x01, 0x01, 0xF7];
const ZERO_OFFLINE: [u8; 13] = [0xF0, 0x00, 0x20, 0x29, 0x03, 0x03, 0x12, 0x00, 0x04, 0x00, 0x01, 0x00, 0xF7];

/// What controller `name` has to be sent before it sends anything, if
/// anything, and what it sends when it stops — to be answered with the
/// same hello again. See `crate::online`.
pub fn hello(name: &str) -> Option<(&'static [u8], &'static [u8])> {
    match profile(name)? {
        Profile::Inpulse500 => None,
        Profile::ZeroSlMk2 => Some((&ZERO_ONLINE, &ZERO_OFFLINE)),
        Profile::SmcPad => None,
    }
}

/// What controller `name`'s display shows while odj has it, as the
/// messages writing it: its own text (the Zero SL MkII's says Automap is
/// offline) stays up otherwise. Sent after every [`hello`].
pub fn idle_display(name: &str) -> Vec<Vec<u8>> {
    match profile(name) {
        // Its top line is over the top buttons: what each picks for its
        // deck's pads. The bottom one names the decks.
        Some(Profile::ZeroSlMk2) => {
            let modes = ["HOT CUE", "AUTOLOOP", "ROLL", "BEATJUMP"];
            let top: String = modes.iter().chain(&modes).map(|m| format!("{m:<9}")).collect();
            let bottom = format!("{:<36}{:<36}", "odj  Deck 1", "Deck 2");
            let mut messages = vec![zero_clear(4), zero_clear(5)];
            messages.extend(zero_lines(&top, &bottom));
            messages
        }
        _ => Vec::new(),
    }
}

/// What an encoder's ring of lights shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ring {
    /// How far through its track the deck is.
    Progress,
    /// The loop size, or the loop's length while looping.
    LoopSize,
    /// The channel's trim, from the middle out.
    Trim,
    /// The channel's level, as a meter.
    Level,
}

/// How a ring lights: filling from the left, or out from the middle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RingStyle {
    Fill,
    Centre,
}

/// One encoder's ring: its position is a Control Change on `value_cc`,
/// 0 dark and then 1 to [`RING_STEPS`], and its style one on `style_cc`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RingLight {
    pub status: u8,
    pub value_cc: u8,
    pub style_cc: u8,
    pub style: RingStyle,
}

/// The positions a ring has, its lights.
pub const RING_STEPS: u8 = 11;

impl RingLight {
    /// The style's value to send on `style_cc`.
    pub fn style_value(self) -> u8 {
        match self.style {
            RingStyle::Fill => 0,
            RingStyle::Centre => 32,
        }
    }

    /// The value showing `t` (`0.0..=1.0`) on the ring.
    pub fn value(t: f64) -> u8 {
        1 + (t.clamp(0.0, 1.0) * f64::from(RING_STEPS - 1)).round() as u8
    }
}

/// Controller `name`'s encoder rings, and the deck each shows.
pub fn rings(name: &str) -> Vec<(Ring, u8, RingLight)> {
    match profile(name) {
        // Each encoder's ring position is on CC 112 up, its style on 120 up.
        Some(Profile::ZeroSlMk2) => [1, 2]
            .into_iter()
            .flat_map(|deck| {
                let c = zero::column(deck);
                let ring = |column: u8, style| RingLight { status: 0xB0, value_cc: 112 + c + column, style_cc: 120 + c + column, style };
                [
                    (Ring::Progress, deck, ring(0, RingStyle::Fill)),
                    (Ring::LoopSize, deck, ring(1, RingStyle::Fill)),
                    (Ring::Trim, deck, ring(2, RingStyle::Centre)),
                    (Ring::Level, deck, ring(3, RingStyle::Fill)),
                ]
            })
            .collect(),
        _ => Vec::new(),
    }
}

/// Whether controller `name` has a display for odj to write (see
/// `crate::display`).
pub fn has_display(name: &str) -> bool {
    profile(name) == Some(Profile::ZeroSlMk2)
}

/// The messages writing `lines` (each [`crate::display::HALF`] × 2
/// characters) on controller `name`'s display, top line first. Empty
/// for one without a display.
pub fn display_lines(name: &str, lines: &[String; 2]) -> Vec<Vec<u8>> {
    match profile(name) {
        Some(Profile::ZeroSlMk2) => zero_lines(&lines[0], &lines[1]),
        _ => Vec::new(),
    }
}

/// The Zero SL MkII's messages writing `top` and `bottom` on its
/// display. It keeps two pairs of lines and shows the one for the side
/// last touched: rows 1 and 3 after a control on the left (the top
/// buttons, the encoders, button row B, the pots), rows 2 and 4 after one
/// on the right (the faders, button rows C and D) — so both get the same.
/// Written to only one pair, the display goes blank when a control on the
/// other side is touched.
fn zero_lines(top: &str, bottom: &str) -> Vec<Vec<u8>> {
    vec![zero_line(1, top), zero_line(2, top), zero_line(3, bottom), zero_line(4, bottom)]
}

/// The Zero SL MkII's message writing display line `row` (1 and 2 are
/// the top line, 3 and 4 the bottom one: see [`zero_lines`]) from its
/// left end, 72 characters at most.
fn zero_line(row: u8, text: &str) -> Vec<u8> {
    let mut msg = vec![0xF0, 0x00, 0x20, 0x29, 0x03, 0x03, 0x12, 0x00, 0x04, 0x00, 0x02, 0x01, 0x00, row, 0x04];
    msg.extend(text.chars().take(72).map(|c| if c.is_ascii() && !c.is_ascii_control() { c as u8 } else { b'?' }));
    msg.push(0xF7);
    msg
}

/// The Zero SL MkII's message clearing half `side` (4 left, 5 right) of
/// its display.
fn zero_clear(side: u8) -> Vec<u8> {
    vec![0xF0, 0x00, 0x20, 0x29, 0x03, 0x03, 0x12, 0x00, 0x04, 0x00, 0x02, 0x02, side, 0xF7]
}

/// The other port of controller `name` that some of its controls are
/// on, by stable name, if there is one: the Zero SL MkII's crossfader
/// stays on its template port in Automap mode.
pub fn companion_port(name: &str) -> Option<String> {
    match profile(name)? {
        Profile::Inpulse500 => None,
        Profile::ZeroSlMk2 => Some(name.replace("ZeRO MkII MIDI 2", "ZeRO MkII MIDI 1")),
        Profile::SmcPad => None,
    }
}

/// Whether controller `name`'s encoders send sign and size (1 up to 63
/// clockwise, 65 up to 127 anticlockwise) rather than two's complement
/// (1 up, 127 down), which is what odj expects.
pub fn sign_bit_encoders(name: &str) -> bool {
    profile(name) == Some(Profile::ZeroSlMk2)
}

/// Whether controller `name`'s encoders send one message a click, a
/// step at a time however fast they turn (an SMC-PAD's knobs, made so:
/// `crate::smc_pad`), so a fast turn shows only as clicks coming
/// quickly.
pub fn click_encoders(name: &str) -> bool {
    profile(name) == Some(Profile::SmcPad)
}

/// A sign-and-size encoder value (see [`sign_bit_encoders`]) as two's
/// complement: 65 (one step anticlockwise) is 127.
pub fn sign_bit_to_twos_complement(v: u8) -> u8 {
    match v {
        65..=127 => 128 - (v - 64),
        64 => 0,
        v => v,
    }
}

/// The first CC of each of the Zero SL MkII's rows of eight in Automap
/// mode, column 1's; column n's is n-1 more.
mod zero {
    pub const POTS: u8 = 8;
    pub const FADERS: u8 = 16;
    pub const BUTTONS_A: u8 = 24;
    pub const BUTTONS_B: u8 = 32;
    pub const BUTTONS_C: u8 = 40;
    /// The row below that.
    pub const BUTTONS_D: u8 = 48;
    pub const ENCODERS: u8 = 56;
    pub const PADS: u8 = 36;
    pub const REWIND: u8 = 72;
    pub const FORWARD: u8 = 73;
    pub const STOP: u8 = 74;
    pub const PLAY: u8 = 75;
    pub const RECORD: u8 = 76;
    /// The row LEDs (lit by 1), top to bottom: five down the left side,
    /// by the top buttons, the encoders, button row B, the pots and the
    /// pads; three down the right, by the faders and button rows C and
    /// D. Only the side touched last shows (see `zero_lines`), so the
    /// same lights go on both.
    pub const ROW_LEDS_LEFT: [u8; 5] = [81, 83, 84, 80, 82];
    pub const ROW_LEDS_RIGHT: [u8; 3] = [85, 86, 87];
    pub const LOOP: u8 = 77;
    /// The crossfader, on the template port.
    pub const CROSSFADER: u8 = 66;

    /// Deck `deck`'s first column, 0-based.
    pub fn column(deck: u8) -> u8 {
        (deck - 1) * 4
    }
}

/// Where the SMC-PAD's controls are, in `crate::smc_pad`'s layout.
mod smc {
    use crate::smc_pad::{BUTTON_CC, KNOB_CC, PAD_NOTE};

    /// The note of the pad in `row` (0 the bottom one) and `column` (0
    /// the left one). The pads are numbered from the bottom left, row by
    /// row.
    pub fn pad(row: u8, column: u8) -> u8 {
        PAD_NOTE + row * 4 + column
    }

    /// odj-sampler's pad `i` (0–15): its screen's order, rows from the
    /// top, so pad 1 is the top left one.
    pub fn sampler_pad(i: u8) -> u8 {
        pad(3 - i / 4, i % 4)
    }

    /// The headphone cue pad: the second row's last.
    pub const HEADPHONE_CUE: u8 = PAD_NOTE + 7;

    /// Pad `i` (0–3) of those the pad mode decides: the third row, left
    /// to right (and 4–7 the second's, which the Zero's pages are on).
    pub fn mode_pad(i: u8) -> u8 {
        pad(2 - i / 4, i % 4)
    }

    /// The CC of the knob in `row` (0–3, 0 the top one) and `column` (0
    /// the left one) in bank `bank` (0 A, 1 B). The knobs are two
    /// columns, numbered row by row from the bottom left (knob 7 is the
    /// top left one).
    pub fn knob(bank: u8, row: u8, column: u8) -> u8 {
        KNOB_CC + bank * 8 + (3 - row) * 2 + column
    }

    /// Deck `deck`'s column of knobs: odd decks the left one, even
    /// decks the right one (which pair's they are goes by who holds the
    /// pads: `crate::smc_hold::knob_decks`).
    pub fn column(deck: u8) -> Option<u8> {
        (1..=crate::link::MAX_DECKS).contains(&deck).then(|| (deck - 1) % 2)
    }

    /// The knobs' rows, top first: bank A's (odj-mixer's) and bank B's
    /// (the volume odj-mixer's, the rest the deck's).
    pub const HIGH: u8 = 0;
    pub const MID: u8 = 1;
    pub const LOW: u8 = 2;
    pub const FILTER: u8 = 3;
    pub const VOLUME: u8 = 0;
    pub const SEEK: u8 = 1;
    pub const TEMPO: u8 = 2;
    pub const LOOP_SIZE: u8 = 3;

    /// The transport buttons after `<` and `>` (which are
    /// `crate::smc_hold`'s).
    pub const PLAY: u8 = BUTTON_CC + 2;
    pub const STOP: u8 = BUTTON_CC + 3;
    pub const RECORD: u8 = BUTTON_CC + 4;
}

/// The base colour (see `crate::smc_pad::colour`) of a pad mode's pads.
pub fn mode_pad_colour(mode: PadMode) -> u8 {
    use crate::smc_pad::colour::*;
    match mode {
        PadMode::HotCue => BLUE,
        PadMode::AutoLoop => GREEN,
        PadMode::Roll => ORANGE,
        PadMode::BeatJump => PURPLE,
        PadMode::Sampler => CYAN,
    }
}

/// Whether `name`'s knobs are two decks' at a time, the pair holding
/// its pads is in (`crate::smc_hold::knob_decks`): of its
/// [`mixer_knobs`], only those decks' are live.
pub fn follows_holder(name: &str) -> bool {
    profile(name) == Some(Profile::SmcPad)
}

/// Whether `name`'s pad mode buttons put the pads in
/// [`PadMode::Sampler`] when [`SAMPLER_MODE_PAIR`] is pressed together.
/// Not on the SMC-PAD: its pads are odj-sampler's on Pad Bank's bank B.
pub fn sampler_mode_pair(name: &str) -> bool {
    profile(name) != Some(Profile::SmcPad)
}

/// What a light that's dark is sent as on `name`: 0, but on the SMC-PAD
/// (where 0 is the pad's own colour) unlit.
pub fn dark(name: &str) -> u8 {
    match profile(name) {
        Some(Profile::SmcPad) => crate::smc_pad::colour::OFF,
        _ => 0,
    }
}

/// Whether `name` is a controller with a built-in profile.
pub fn is_known(name: &str) -> bool {
    profile(name).is_some()
}

/// `name`'s built-in mixer knobs, as `(deck number, control, key)`, for
/// every deck the controller has a strip for. Empty for an unknown
/// controller.
pub fn mixer_knobs(name: &str) -> Vec<(u8, MixerControl, MidiKey)> {
    match profile(name) {
        // Deck n's strip is on channel n+1 (status 0xB1/0xB2): volume
        // fader CC 0, filter CC 1, EQ Low/Mid/High CC 2/3/4, the gain (trim) knob CC 5.
        // Each sends its fine 14-bit half on CC+32 too, which just stays
        // unmapped.
        Some(Profile::Inpulse500) => [1, 2]
            .into_iter()
            .flat_map(|deck| {
                let cc = move |n| MidiKey::from_message(0xB0 | deck, n);
                [
                    (deck, MixerControl::Volume, cc(0)),
                    (deck, MixerControl::Low, cc(2)),
                    (deck, MixerControl::Mid, cc(3)),
                    (deck, MixerControl::High, cc(4)),
                    (deck, MixerControl::Trim, cc(5)),
                    (deck, MixerControl::Filter, cc(1)),
                ]
            })
            .collect(),
        // Per deck: the pots are Low, Mid, High and Filter, the first
        // fader Volume, the third encoder Trim (see [`relative_knobs`]).
        Some(Profile::ZeroSlMk2) => [1, 2]
            .into_iter()
            .flat_map(|deck| {
                let c = zero::column(deck);
                let cc = |n| MidiKey::from_message(0xB0, n);
                [
                    (deck, MixerControl::Low, cc(zero::POTS + c)),
                    (deck, MixerControl::Mid, cc(zero::POTS + c + 1)),
                    (deck, MixerControl::High, cc(zero::POTS + c + 2)),
                    (deck, MixerControl::Filter, cc(zero::POTS + c + 3)),
                    (deck, MixerControl::Volume, cc(zero::FADERS + c)),
                    (deck, MixerControl::Trim, cc(zero::ENCODERS + c + 2)),
                ]
            })
            .collect(),
        // A column per deck (odd decks the left one): bank A top down
        // High, Mid, Low and Filter, bank B's top knob Volume. Two decks'
        // at a time, by who holds the pads: see [`follows_holder`].
        Some(Profile::SmcPad) => (1..=crate::link::MAX_DECKS)
            .flat_map(|deck| {
                use smc::*;
                let column = column(deck).unwrap_or(0);
                [(MixerControl::High, 0, HIGH), (MixerControl::Mid, 0, MID), (MixerControl::Low, 0, LOW)]
                    .into_iter()
                    .chain([(MixerControl::Filter, 0, FILTER), (MixerControl::Volume, 1, VOLUME)])
                    .map(move |(control, bank, row)| (deck, control, MidiKey::from_message(0xB0, knob(bank, row, column))))
            })
            .collect(),
        None => Vec::new(),
    }
}

/// `name`'s knobs that are endless encoders sending steps rather than
/// where they are (sign and size where [`sign_bit_encoders`], two's
/// complement otherwise). On the SMC-PAD, all of them: `crate::smc_pad`
/// makes them relative.
pub fn relative_knobs(name: &str) -> Vec<MidiKey> {
    match profile(name) {
        Some(Profile::ZeroSlMk2) => {
            [1, 2].into_iter().map(|deck| MidiKey::from_message(0xB0, zero::ENCODERS + zero::column(deck) + 2)).collect()
        }
        Some(Profile::SmcPad) => (0..16).map(|n| MidiKey::from_message(0xB0, crate::smc_pad::KNOB_CC + n)).collect(),
        _ => Vec::new(),
    }
}

/// `name`'s crossfader, if it has one.
pub fn crossfader(name: &str) -> Option<MidiKey> {
    match profile(name)? {
        // CC 0 on the mixer's own channel 1 (status 0xB0).
        Profile::Inpulse500 => Some(MidiKey::from_message(0xB0, 0)),
        // On its template port (see [`companion_port`]).
        Profile::ZeroSlMk2 => Some(MidiKey::from_message(0xB0, zero::CROSSFADER)),
        Profile::SmcPad => None,
    }
}

/// `name`'s level meters, and where each is sent: a Control Change whose
/// value is [`meter_value`].
pub fn meters(name: &str) -> Vec<(Meter, u8, u8)> {
    match profile(name) {
        // CC 0x40 (and 0x41 for the master's right side) on the mixer's
        // channel for the master, on each deck's own for its channel.
        Some(Profile::Inpulse500) => vec![
            (Meter::Master, 0xB0, 0x40),
            (Meter::Master, 0xB0, 0x41),
            (Meter::Deck(1), 0xB1, 0x40),
            (Meter::Deck(2), 0xB2, 0x40),
        ],
        _ => Vec::new(),
    }
}

/// A meter's value for a peak `level` (1.0 full scale): -42 dB and below
/// reads as nothing, 0 dB as full, in between by decibels — what the ear
/// hears, rather than the amplitude, which would leave a quiet passage
/// showing almost nothing. Starting at 5, as the Mixxx mapping does: the
/// meter's lowest values light nothing.
pub fn meter_value(level: f32) -> u8 {
    const FLOOR_DB: f32 = -42.0;
    let db = 20.0 * level.max(1e-6).log10();
    let t = ((db - FLOOR_DB) / -FLOOR_DB).clamp(0.0, 1.0);
    (t * 122.0).round() as u8 + 5
}

/// `name`'s built-in deck controls for odj-player deck `deck`, empty for
/// an unknown controller or a deck it has no controls for.
pub fn deck_controls(name: &str, deck: u8) -> Vec<(MessageKind, MidiKey, DeckControl)> {
    match profile(name) {
        // Deck n's buttons and faders are on channel n+1 (status
        // 0x91/0xB1 for deck 1), with Shift held on channel n+4, and its
        // pads on channel n+6. The browser is on the mixer's channel 1,
        // and on channel 4 with Shift held.
        Some(Profile::Inpulse500) if (1..=2).contains(&deck) => {
            use DeckControl::*;
            use MessageKind::*;
            let on = |channel: u8| move |kind, n, control| (kind, MidiKey { channel: Some(channel), number: n }, control);
            let (main, shift, pads, browser, browser_shift) = (on(deck), on(deck + 3), on(deck + 5), on(0), on(3));
            let mut controls = vec![
                main(Note, 7, Play),
                main(Note, 6, Cue),
                main(Note, 5, Sync),
                // Loop In and Loop Out as the Mixxx mapping uses them: a
                // beat loop on, and out of it (or back in) — not a loop's
                // start and end points, which are the keyboard's `I`/`O`.
                main(Note, 9, BeatLoop),
                main(Note, 10, Reloop),
                main(Note, 44, Reloop),
                main(Note, 1, Slip),
                main(Note, 2, Quantize),
                main(Cc, 8, PitchCoarse),
                main(Cc, 40, PitchFine),
                main(Cc, 9, Jog),
                main(Cc, 10, Jog),
                main(Cc, 14, LoopSize),
                main(Note, 13, Load),
                on(3 - deck)(Note, 13, OtherLoad),
                shift(Note, 5, SyncMaster),
                shift(Note, 6, StartPlay),
                shift(Note, 7, Stutter),
                // With Shift held, they're a loop's own start and end
                // points, as `I`/`O` are; the loop encoder halves and
                // doubles.
                shift(Note, 9, LoopIn),
                shift(Note, 10, LoopOut),
                shift(Cc, 9, JogSearch),
                shift(Cc, 10, JogSearch),
                browser(Cc, 1, Browse),
                browser(Note, 0, BrowsePush),
                // Not in the Mixxx mapping: Shift+turn assumed on the
                // same number on the Shift channel, as every other
                // control with Shift held is.
                browser_shift(Cc, 1, BrowseShift),
                browser_shift(Note, 0, BrowseShiftPush),
            ];
            for pad in 0..8u8 {
                // Hot Cue mode's pads are notes 0–7 — the memory pads
                // (`deck_pads`); with Shift held, 8–15.
                controls.push(pads(Note, 8 + pad, DeleteMemory(pad)));
                // Roll mode: 16–23.
                controls.push(pads(Note, 16 + pad, Roll(pad)));
                // Slicer mode, used as beatjump pads as Mixxx does: 32–39,
                // back and forward by 1, 2, 4 and 8 beats.
                controls.push(pads(Note, 32 + pad, BeatJump(beat_jump(pad))));
            }
            controls
        }
        // Per deck, four columns: the top buttons pick the pad mode; the
        // encoders are the jog, loop size and browse (the third is the
        // mixer's Trim); the buttons below them Cue, Play and Sync (the
        // fourth is the mixer's PFL); the next row loop in, loop out, loop
        // on/off and Slip; the row below that beatjump back and forward,
        // play from the cue point and Quantize; the second fader tempo. Four
        // pads each. Turning a deck's browse encoder opens its browser, and
        // closes the other deck's. The transport buttons are shared:
        // Rewind backs out of the browser, Forward opens or loads, Loop
        // switches the browser's tab, or with no browser open takes both
        // decks out of their loops, Stop and Play stop and start both
        // decks.
        Some(Profile::ZeroSlMk2) if (1..=2).contains(&deck) => {
            use DeckControl::*;
            use MessageKind::*;
            let c = zero::column(deck);
            let cc = |n, control| (Cc, MidiKey::from_message(0xB0, n), control);
            let other = zero::column(3 - deck);
            let mut controls = vec![
                cc(zero::BUTTONS_A + c, PadMode(self::PadMode::HotCue)),
                cc(zero::BUTTONS_A + c + 1, PadMode(self::PadMode::AutoLoop)),
                cc(zero::BUTTONS_A + c + 2, PadMode(self::PadMode::Roll)),
                cc(zero::BUTTONS_A + c + 3, PadMode(self::PadMode::BeatJump)),
                cc(zero::ENCODERS + c, Jog),
                cc(zero::ENCODERS + c + 1, LoopSize),
                cc(zero::ENCODERS + c + 3, BrowseOrOpen),
                cc(zero::ENCODERS + other + 3, OtherBrowse),
                cc(zero::BUTTONS_B + c, Cue),
                cc(zero::BUTTONS_B + c + 1, Play),
                cc(zero::BUTTONS_B + c + 2, SyncOrMaster),
                cc(zero::BUTTONS_C + c, LoopIn),
                cc(zero::BUTTONS_C + c + 1, LoopOut),
                cc(zero::BUTTONS_C + c + 2, LoopToggle),
                cc(zero::BUTTONS_C + c + 3, Slip),
                cc(zero::BUTTONS_D + c, JumpBack),
                cc(zero::BUTTONS_D + c + 1, JumpForward),
                cc(zero::BUTTONS_D + c + 2, StutterOrStart),
                cc(zero::BUTTONS_D + c + 3, Quantize),
                cc(zero::FADERS + c + 1, Tempo),
                cc(zero::FADERS + c + 2, TempoFine),
                cc(zero::REWIND, BrowseBack),
                cc(zero::FORWARD, BrowsePush),
                cc(zero::LOOP, ExitLoop),
                cc(zero::STOP, Stop),
                cc(zero::PLAY, Start),
            ];
            for pad in 0..4 {
                controls.push((Note, MidiKey::from_message(0x90, zero::PADS + c + pad), Pad(pad)));
            }
            controls
        }
        // While the deck holds the pads (`crate::smc_hold`): the bottom
        // row Cue, Play, Sync and loop on/off, the second Loop In, Loop
        // Out and Slip (its fourth, headphone cue, is odj-mixer's: see
        // `cue_buttons`), the third the pad mode's, a page at a time, the
        // top row the pad modes; Play and Stop. While it or the
        // other deck of its pair does (decks 1 and 2, 3 and 4): a column
        // of knobs, odd decks the left one, bank B's lower three its seek,
        // tempo and loop size (the rest odj-mixer's).
        Some(Profile::SmcPad) if (1..=crate::link::MAX_DECKS).contains(&deck) => {
            use DeckControl::*;
            use MessageKind::*;
            let pad = |n, control| (Note, MidiKey::from_message(crate::smc_pad::PAD_STATUS, n), control);
            let cc = |n, control| (Cc, MidiKey::from_message(0xB0, n), control);
            let mut controls = vec![
                pad(smc::pad(0, 0), Cue),
                pad(smc::pad(0, 1), PlayOrStart),
                pad(smc::pad(0, 2), SyncOrMaster),
                pad(smc::pad(0, 3), LoopToggle),
                pad(smc::pad(3, 0), PadMode(self::PadMode::HotCue)),
                pad(smc::pad(3, 1), PadMode(self::PadMode::AutoLoop)),
                pad(smc::pad(3, 2), PadMode(self::PadMode::Roll)),
                pad(smc::pad(3, 3), PadMode(self::PadMode::BeatJump)),
                cc(smc::PLAY, PlayPauseAll),
                cc(smc::STOP, Stop),
            ];
            for i in 0..4 {
                controls.push(pad(smc::mode_pad(i), Pad(i)));
            }
            controls.extend([
                pad(smc::pad(1, 0), LoopIn),
                pad(smc::pad(1, 1), LoopOut),
                pad(smc::pad(1, 2), SlipOrQuantize),
            ]);
            if let Some(column) = smc::column(deck) {
                for (row, control) in [(smc::SEEK, Jog), (smc::TEMPO, TempoStep), (smc::LOOP_SIZE, LoopSize)] {
                    controls.push(cc(smc::knob(1, row, column), control));
                }
            }
            controls
        }
        _ => Vec::new(),
    }
}

/// The beats Beatjump pad `pad` jumps: pairs of back and forward, by 1,
/// 2, 4 and 8.
fn beat_jump(pad: u8) -> i8 {
    let beats = 1 << (pad / 2);
    if pad.is_multiple_of(2) { -beats } else { beats }
}

/// `name`'s lights for odj-player deck `deck`, empty for an unknown
/// controller or a deck it has none for.
pub fn deck_lights(name: &str, deck: u8) -> Vec<(DeckLight, Light)> {
    match profile(name) {
        // Buttons light white at 0x7F on their own note. Pads take a
        // colour: these are the Mixxx mapping's, each pad's own colour
        // lit, and dimmer while there's nothing on it.
        Some(Profile::Inpulse500) if (1..=2).contains(&deck) => {
            use DeckLight::*;
            let button = |channel: u8, number| Light { status: 0x90 | channel, number, on: 0x7F, off: 0 };
            let pad = |number, on, off| Light { status: 0x95 + deck, number, on, off };
            let mut lights = vec![
                (Play, button(deck, 7)),
                (Play, button(deck, 0x30)),
                (Cue, button(deck, 6)),
                (Sync, button(deck, 5)),
                (SyncMaster, button(deck + 3, 5)),
                (Slip, button(deck, 1)),
                (Quantize, button(deck, 2)),
                (Loop, button(deck, 9)),
                (Loop, button(deck, 10)),
                // The beatmatch guide's arrows: by Hercules' own MIDI
                // layout for the Inpulse series, the tempo arrows by the
                // tempo fader and the phase arrows by the jog wheel.
                (SpeedUp, button(deck, 0x1E)),
                (SlowDown, button(deck, 0x1F)),
                (PhaseBehind, button(deck, 0x1D)),
                (PhaseAhead, button(deck, 0x1C)),
            ];
            const MEMORY: [(u8, u8); 8] =
                [(0x60, 0x40), (0x1C, 0x10), (0x1F, 0x12), (0x7C, 0x50), (0x03, 0x02), (0x63, 0x42), (0x73, 0x7B), (0x7F, 0x52)];
            const JUMP: [(u8, u8); 4] = [(0x0F, 0x07), (0x64, 0x44), (0x2F, 0x27), (0x6C, 0x4C)];
            for (i, &(on, off)) in MEMORY.iter().enumerate() {
                let i = i as u8;
                // Hot Cue mode, and the same pads with Shift held.
                lights.push((Memory(i), pad(i, on, off)));
                lights.push((Memory(i), pad(8 + i, on, off)));
                lights.push((Roll(i), pad(16 + i, 0x1C, 0x08)));
                let (on, off) = JUMP[i as usize / 2];
                lights.push((BeatJump(i), pad(32 + i, on, off)));
            }
            lights
        }
        // Each button's light is on its own CC, lit by 1.
        Some(Profile::ZeroSlMk2) if (1..=2).contains(&deck) => {
            use DeckLight::*;
            let c = zero::column(deck);
            let button = |number| Light { status: 0xB0, number, on: 1, off: 0 };
            vec![
                (PadMode(self::PadMode::HotCue), button(zero::BUTTONS_A + c)),
                (PadMode(self::PadMode::AutoLoop), button(zero::BUTTONS_A + c + 1)),
                (PadMode(self::PadMode::Roll), button(zero::BUTTONS_A + c + 2)),
                (PadMode(self::PadMode::BeatJump), button(zero::BUTTONS_A + c + 3)),
                (Cue, button(zero::BUTTONS_B + c)),
                (Play, button(zero::BUTTONS_B + c + 1)),
                (SyncOrMaster, button(zero::BUTTONS_B + c + 2)),
                (Loop, button(zero::BUTTONS_C + c + 2)),
                (Slip, button(zero::BUTTONS_C + c + 3)),
                (Quantize, button(zero::BUTTONS_D + c + 3)),
                // The beat, on the row LEDs: the top one on each side
                // deck 1's, the second deck 2's.
                (Beat, button(zero::ROW_LEDS_LEFT[usize::from(deck - 1)])),
                (Beat, button(zero::ROW_LEDS_RIGHT[usize::from(deck - 1)])),
            ]
        }
        // Pads in colour (see `crate::smc_pad::colour`), dim while what
        // they show is off.
        Some(Profile::SmcPad) if (1..=crate::link::MAX_DECKS).contains(&deck) => {
            use crate::smc_pad::colour::*;
            use DeckLight::*;
            let pad = |number, c| Light { status: crate::smc_pad::PAD_STATUS, number, on: bright(c), off: dim(c) };
            let mut lights = vec![
                (CueBeat, pad(smc::pad(0, 0), ORANGE)),
                (PlayBeat, pad(smc::pad(0, 1), GREEN)),
                (SyncGuide, pad(smc::pad(0, 2), BLUE)),
                (Loop, pad(smc::pad(0, 3), YELLOW)),
            ];
            let modes = [self::PadMode::HotCue, self::PadMode::AutoLoop, self::PadMode::Roll, self::PadMode::BeatJump];
            for (column, mode) in (0..).zip(modes) {
                lights.push((PadMode(mode), pad(smc::pad(3, column), mode_pad_colour(mode))));
            }
            for i in 0..4 {
                lights.push((ModePad(i), pad(smc::mode_pad(i), WHITE)));
            }
            lights.extend([
                (LoopIn, pad(smc::pad(1, 0), YELLOW)),
                (LoopOut, pad(smc::pad(1, 1), YELLOW)),
                (Slip, pad(smc::pad(1, 2), RED)),
                (HeadphoneCue, pad(smc::HEADPHONE_CUE, WHITE)),
            ]);
            lights
        }
        _ => Vec::new(),
    }
}

/// `name`'s lights showing the master output clipping (at −0.2 dB and
/// up, held a moment so a brief clip is seen): on the Zero, the third
/// row LED on each side.
pub fn clip_lights(name: &str) -> Vec<Light> {
    match profile(name) {
        Some(Profile::ZeroSlMk2) => [zero::ROW_LEDS_LEFT[2], zero::ROW_LEDS_RIGHT[2]]
            .map(|number| Light { status: 0xB0, number, on: 1, off: 0 })
            .to_vec(),
        _ => Vec::new(),
    }
}

/// The master level from which [`clip_lights`] light, 1.0 being full
/// scale: −0.2 dB.
pub const CLIP_LEVEL: f32 = 0.977_237_2;

/// The sound card built into controller `name`, if it has one, and the
/// channels its master output is on: `(text its card's name contains,
/// route)`. For a controller that's also an audio interface, its master
/// out is where a mix is meant to go.
pub fn audio_output(name: &str) -> Option<(&'static str, Route)> {
    match profile(name)? {
        // A 4-channel output: master on 1–2, headphones on 3–4. Its card
        // reads "DJControl Inpulse 500" over ALSA and "DJControl Inpulse
        // 500 Analog Surround 4.0" through PipeWire.
        Profile::Inpulse500 => Some(("DJControl Inpulse 500", Route::Stereo(0, 1))),
        Profile::ZeroSlMk2 => None,
        Profile::SmcPad => None,
    }
}

/// The channels of sound card `card_name` its headphones are on, if
/// it's a known controller's own (see [`audio_output`]): where a
/// headphone cue goes, while the master plays on the same card.
pub fn headphones(card_name: &str) -> Option<Route> {
    // The Inpulse 500's headphones are on 3–4; its cue/mix knob blends
    // the master in, on the controller itself.
    card_name.contains("DJControl Inpulse 500").then_some(Route::Stereo(2, 3))
}

/// `name`'s headphone cue (PFL) buttons, by deck: each sends a Note On,
/// or a Control Change above 0, when pressed.
pub fn cue_buttons(name: &str) -> Vec<(u8, MessageKind, MidiKey)> {
    match profile(name) {
        // Note 0x0C on each deck's own channel, as in the Mixxx mapping.
        Some(Profile::Inpulse500) => {
            [1, 2].into_iter().map(|deck| (deck, MessageKind::Note, MidiKey::from_message(0x90 | deck, 0x0C))).collect()
        }
        // The fourth button below each deck's encoders.
        Some(Profile::ZeroSlMk2) => [1, 2]
            .into_iter()
            .map(|deck| (deck, MessageKind::Cc, MidiKey::from_message(0xB0, zero::BUTTONS_B + zero::column(deck) + 3)))
            .collect(),
        // The second row's last pad, for whichever deck holds the pads
        // (`crate::smc_hold`): each deck's, the one holding it hearing it.
        Some(Profile::SmcPad) => (1..=crate::link::MAX_DECKS)
            .map(|deck| (deck, MessageKind::Note, MidiKey::from_message(crate::smc_pad::PAD_STATUS, smc::HEADPHONE_CUE)))
            .collect(),
        None => Vec::new(),
    }
}

/// `name`'s buttons paging its display back and forward, if it has
/// them: each sends a Control Change of 0 when let go (and nothing when
/// pressed).
pub fn page_buttons(name: &str) -> Option<(MidiKey, MidiKey)> {
    match profile(name)? {
        Profile::Inpulse500 => None,
        // Page up and page down, by Ableton's script.
        Profile::ZeroSlMk2 => Some((MidiKey::from_message(0xB0, 88), MidiKey::from_message(0xB0, 89))),
        Profile::SmcPad => None,
    }
}

/// `name`'s light showing odj-mixer's recording the mix, if it has one:
/// the [`record_button`]'s own.
pub fn record_light(name: &str) -> Option<Light> {
    match profile(name)? {
        Profile::Inpulse500 => None,
        Profile::ZeroSlMk2 => Some(Light { status: 0xB0, number: zero::RECORD, on: 1, off: 0 }),
        Profile::SmcPad => None,
    }
}

/// `name`'s button starting and stopping odj-mixer's recording of the
/// mix, if it has one: a Control Change above 0 when pressed.
pub fn record_button(name: &str) -> Option<MidiKey> {
    match profile(name)? {
        Profile::Inpulse500 => None,
        Profile::ZeroSlMk2 => Some(MidiKey::from_message(0xB0, zero::RECORD)),
        Profile::SmcPad => Some(MidiKey::from_message(0xB0, smc::RECORD)),
    }
}

/// `name`'s headphone cue lights, by deck: lit while the deck is cued.
pub fn cue_lights(name: &str) -> Vec<(u8, Light)> {
    match profile(name) {
        // On the buttons' own notes.
        Some(Profile::Inpulse500) => {
            [1, 2].into_iter().map(|deck| (deck, Light { status: 0x90 | deck, number: 0x0C, on: 0x7F, off: 0 })).collect()
        }
        Some(Profile::ZeroSlMk2) => [1, 2]
            .into_iter()
            .map(|deck| (deck, Light { status: 0xB0, number: zero::BUTTONS_B + zero::column(deck) + 3, on: 1, off: 0 }))
            .collect(),
        Some(Profile::SmcPad) | None => Vec::new(),
    }
}

/// Whether sound card `card_name` is a known controller's own (see
/// [`audio_output`]). Its input isn't mixed in by odj-mixer on its own:
/// the Inpulse 500 already mixes its mic and aux sockets into its master
/// out itself, so they'd be heard twice.
pub fn is_controller_card(card_name: &str) -> bool {
    [Profile::Inpulse500].into_iter().any(|p| match p {
        Profile::Inpulse500 => card_name.contains("DJControl Inpulse 500"),
        Profile::ZeroSlMk2 => false,
        Profile::SmcPad => false,
    })
}

/// `name`'s built-in pads for odj-player deck `deck` (pad n → memory n),
/// `None` for an unknown controller or a deck it has no pads for.
pub fn deck_pads(name: &str, deck: u8) -> Option<PadNotes> {
    match profile(name)? {
        // Deck n's pads in Hot Cue mode: notes 0–7 on channel n+6
        // (status 0x96/0x97). The other pad modes are `deck_controls`'
        // and `sampler_pads`'.
        Profile::Inpulse500 if (1..=2).contains(&deck) => {
            Some(std::array::from_fn(|pad| (pad < 8).then(|| MidiKey::from_message(0x95 + deck, pad as u8))))
        }
        Profile::Inpulse500 => None,
        // Four pads per deck, notes 36–39 and 40–43: pad n is memory n in
        // Hot Cue mode (see [`PadMode`]).
        Profile::ZeroSlMk2 if (1..=2).contains(&deck) => {
            let first = zero::PADS + zero::column(deck);
            Some(std::array::from_fn(|pad| (pad < 4).then(|| MidiKey::from_message(0x90, first + pad as u8))))
        }
        Profile::ZeroSlMk2 => None,
        // The four its pad mode decides, a page at a time: pad n is
        // memory n in Hot Cue mode, n+4 on the second page.
        Profile::SmcPad if (1..=crate::link::MAX_DECKS).contains(&deck) => Some(std::array::from_fn(|pad| {
            (pad < 4).then(|| MidiKey::from_message(crate::smc_pad::PAD_STATUS, smc::mode_pad(pad as u8)))
        })),
        Profile::SmcPad => None,
    }
}

/// `name`'s fader for odj-sampler's volume in odj-mixer, if it has one:
/// on the Zero, deck 1's last fader.
pub fn sampler_volume(name: &str) -> Option<MidiKey> {
    match profile(name)? {
        Profile::ZeroSlMk2 => Some(MidiKey::from_message(0xB0, zero::FADERS + 3)),
        Profile::Inpulse500 => None,
        Profile::SmcPad => None,
    }
}

/// `name`'s master volume fader for odj-mixer, if it has one — the
/// Inpulse's master knob is its own sound card's. On the Zero, deck 2's
/// last fader.
pub fn master_volume(name: &str) -> Option<MidiKey> {
    match profile(name)? {
        Profile::ZeroSlMk2 => Some(MidiKey::from_message(0xB0, zero::FADERS + 7)),
        Profile::Inpulse500 => None,
        Profile::SmcPad => None,
    }
}

/// `name`'s built-in pads for odj-sampler, `None` for an unknown
/// controller.
pub fn sampler_pads(name: &str) -> Option<PadNotes> {
    match profile(name)? {
        // Sampler mode: notes 48–55 on each deck's pad channel, the left
        // deck's pads as sampler pads 1–8 and the right deck's as 9–16.
        Profile::Inpulse500 => Some(std::array::from_fn(|pad| {
            let deck = pad as u8 / 8 + 1;
            Some(MidiKey::from_message(0x95 + deck, 48 + pad as u8 % 8))
        })),
        // The decks' own pads, deck 1's as sampler pads 1–4 and deck 2's
        // as 5–8, while the deck's in Sampler mode (see
        // [`sampler_pad_deck`]).
        Profile::ZeroSlMk2 => {
            Some(std::array::from_fn(|pad| (pad < 8).then(|| MidiKey::from_message(0x90, zero::PADS + pad as u8))))
        }
        // All 16, on bank B, as odj-sampler's screen has them.
        Profile::SmcPad => {
            Some(std::array::from_fn(|pad| Some(MidiKey::from_message(crate::smc_pad::PAD_STATUS, smc::sampler_pad(pad as u8)))))
        }
    }
}

/// `name`'s lights for odj-sampler's pads, by pad: `on` while the pad
/// plays, `off` while it holds a sample but doesn't, dark while empty.
pub fn sampler_lights(name: &str) -> Vec<(usize, Light)> {
    match profile(name) {
        // The Mixxx mapping's colours: blue for each deck's top row,
        // cyan for its bottom one.
        Some(Profile::Inpulse500) => (0..16)
            .map(|pad: usize| {
                let (on, off) = if pad % 8 < 4 { (0x03, 0x02) } else { (0x1F, 0x12) };
                (pad, Light { status: 0x96 + (pad / 8) as u8, number: 48 + (pad % 8) as u8, on, off })
            })
            .collect(),
        // Cyan, the one colour bank A (a deck's) has no use for.
        Some(Profile::SmcPad) => {
            use crate::smc_pad::colour::*;
            (0..16)
                .map(|pad: usize| {
                    (pad, Light { status: crate::smc_pad::PAD_STATUS, number: smc::sampler_pad(pad as u8), on: bright(CYAN), off: dim(CYAN) })
                })
                .collect()
        }
        _ => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPULSE: &str = "DJControl Inpulse 500:DJControl Inpulse 500 MIDI 1";

    const SMC: &str = "SINCO:SINCO SMC-PAD-Master";

    #[test]
    fn the_smc_pad_is_one_decks_on_bank_a() {
        use crate::smc_pad::PAD_STATUS;
        let pad = |n: u8| MidiKey::from_message(PAD_STATUS, 36 + n);
        let cc = |n: u8| MidiKey::from_message(0xB0, n);
        let find = |deck, control| {
            deck_controls(SMC, deck).into_iter().filter(|&(_, _, c)| c == control).map(|(_, key, _)| key).collect::<Vec<_>>()
        };
        // Pads numbered from the bottom left: 1–4 the bottom row.
        assert_eq!(find(1, DeckControl::Cue), [pad(0)], "pad 1");
        assert_eq!(find(3, DeckControl::Cue), [pad(0)], "any deck's the same");
        assert_eq!(find(1, DeckControl::PlayOrStart), [pad(1)], "pad 2");
        assert_eq!(find(2, DeckControl::SyncOrMaster), [pad(2)], "pad 3");
        assert_eq!(find(2, DeckControl::LoopToggle), [pad(3)], "pad 4");
        assert_eq!(find(1, DeckControl::Pad(0)), [pad(8)], "pad 9, the third row's left one");
        assert_eq!(find(1, DeckControl::Pad(3)), [pad(11)], "pad 12");
        assert!(find(1, DeckControl::Pad(4)).is_empty(), "the second row isn't the pad mode's: a page at a time");
        assert_eq!(find(1, DeckControl::LoopIn), [pad(4)], "pad 5");
        assert_eq!(find(2, DeckControl::LoopOut), [pad(5)], "pad 6");
        assert_eq!(find(3, DeckControl::SlipOrQuantize), [pad(6)], "pad 7");
        let cues = cue_buttons(SMC);
        assert_eq!(cues.len(), usize::from(crate::link::MAX_DECKS), "pad 8: whichever deck holds the pads");
        assert!(cues.iter().all(|&(_, kind, key)| kind == MessageKind::Note && key == pad(7)));
        assert_eq!(find(1, DeckControl::PadMode(PadMode::HotCue)), [pad(12)], "pad 13, top left");
        assert_eq!(find(1, DeckControl::PadMode(PadMode::BeatJump)), [pad(15)], "pad 16");
        // Knobs in two columns, numbered row by row from the bottom left;
        // bank B: knobs 9–16. A column per deck, bank B's lower three the deck's.
        assert_eq!(find(1, DeckControl::Jog), [cc(42)], "bank B's knob 5, left: bends, searches turned fast");
        assert!(click_encoders(SMC) && !click_encoders(INPULSE) && !sign_bit_encoders(SMC));
        assert_eq!(find(2, DeckControl::TempoStep), [cc(41)], "bank B's knob 4, right");
        assert_eq!(find(2, DeckControl::LoopSize), [cc(39)], "bank B's knob 2, bottom right");
        assert_eq!(find(3, DeckControl::TempoStep), [cc(40)], "deck 3: deck 1's column, while it's 3 and 4's");
        assert_eq!(relative_knobs(SMC).len(), 16, "every knob, both banks: made relative");
        assert!(DeckControl::TempoStep.is_relative() && !DeckControl::TempoStep.is_button());
        assert!(find(1, DeckControl::NextPadMode).is_empty(), "< and > move the pads between apps");
        assert_eq!(record_button(SMC), Some(cc(24)));
        let knobs = mixer_knobs(SMC);
        assert!(knobs.contains(&(1, MixerControl::High, cc(36))), "knob 7, top left");
        assert!(knobs.contains(&(1, MixerControl::Mid, cc(34))), "knob 5");
        assert!(knobs.contains(&(1, MixerControl::Low, cc(32))), "knob 3");
        assert!(knobs.contains(&(1, MixerControl::Filter, cc(30))), "knob 1, bottom left");
        assert!(knobs.contains(&(2, MixerControl::High, cc(37))), "knob 8, top right");
        assert!(knobs.contains(&(2, MixerControl::Filter, cc(31))), "knob 2, bottom right");
        assert!(knobs.contains(&(1, MixerControl::Volume, cc(44))), "bank B's knob 7");
        assert!(knobs.contains(&(2, MixerControl::Volume, cc(45))), "bank B's knob 8");
        assert!(knobs.contains(&(4, MixerControl::High, cc(37))), "deck 4: deck 2's column");
        assert_eq!(knobs.len(), 4 * 5);
        assert!(follows_holder(SMC) && !follows_holder(INPULSE));
        assert!(!sampler_mode_pair(SMC) && sampler_mode_pair(INPULSE), "the sampler's on bank B");
        assert_eq!((sampler_volume(SMC), master_volume(SMC)), (None, None), "no knob left for them");
        assert_eq!(deck_pads(SMC, 2).unwrap()[..5], [Some(pad(8)), Some(pad(9)), Some(pad(10)), Some(pad(11)), None]);
        let sampler = sampler_pads(SMC).unwrap();
        // The sampler's pad 1 top left, as on its screen; the SMC's pad 1
        // (note 36) bottom left.
        assert_eq!(sampler[..4], [12, 13, 14, 15].map(|n| Some(pad(n))), "its top row the pad's top row");
        assert_eq!(sampler[12..], [0, 1, 2, 3].map(|n| Some(pad(n))));
        assert_eq!(sampler_pad_deck(SMC, 5), None, "always the sampler's on bank B");
        let lights = sampler_lights(SMC);
        assert_eq!(lights.len(), 16);
        assert!(lights.iter().all(|&(i, light)| Some(MidiKey::from_message(light.status, light.number)) == sampler[i]));
        let lights = deck_lights(SMC, 2);
        assert!(lights.iter().any(|&(l, light)| l == DeckLight::ModePad(3) && light.number == 36 + 11));
        assert!(!lights.iter().any(|&(l, _)| l == DeckLight::ModePad(4)));
        assert!(lights.iter().any(|&(l, light)| l == DeckLight::Slip && light.number == 36 + 6));
        assert!(lights.iter().any(|&(l, light)| l == DeckLight::HeadphoneCue && light.number == 36 + 7));
        assert!(lights.iter().any(|&(l, light)| l == DeckLight::PadMode(PadMode::Roll) && light.number == 36 + 14));
        assert_eq!(pad_on_page(5, 0), (1, 1), "pad 6 of 8: the second page's second");
        assert_eq!(pad_on_page(2, 1), (1, 2), "pad 3 of 4, turned to the second page");
        assert_eq!(dark(SMC), crate::smc_pad::colour::OFF);
        assert_eq!(dark(INPULSE), 0);
    }

    #[test]
    fn the_zeros_row_leds_follow_the_beat_and_the_master() {
        let beat = |deck| {
            deck_lights(ZERO, deck).into_iter().filter(|(l, _)| *l == DeckLight::Beat).map(|(_, l)| l.number).collect::<Vec<_>>()
        };
        assert_eq!(beat(1), [81, 85], "the top one on each side");
        assert_eq!(beat(2), [83, 86], "the second one");
        let clip: Vec<u8> = clip_lights(ZERO).iter().map(|l| l.number).collect();
        assert_eq!(clip, [84, 87], "the third one");
        assert!(clip_lights(INPULSE).is_empty());
        assert!((20.0 * CLIP_LEVEL.log10() + 0.2).abs() < 1e-4, "−0.2 dB");
    }

    #[test]
    fn the_zeros_pads_are_the_samplers_by_deck() {
        let zero = ZERO;
        let pads = sampler_pads(zero).unwrap();
        assert_eq!(pads[0], Some(MidiKey::from_message(0x90, 36)));
        assert_eq!(pads[7], Some(MidiKey::from_message(0x90, 43)));
        assert_eq!(pads[8], None);
        assert_eq!((sampler_pad_deck(zero, 3), sampler_pad_deck(zero, 4)), (Some(1), Some(2)));
        assert_eq!(sampler_pad_deck(INPULSE, 0), None, "the Inpulse's sampler pads are always the sampler's");
    }

    #[test]
    fn unknown_controllers_get_nothing() {
        assert!(!is_known("nanoKONTROL2:nanoKONTROL2 MIDI 1"));
        assert!(mixer_knobs("nanoKONTROL2:nanoKONTROL2 MIDI 1").is_empty());
        assert_eq!(deck_pads("nanoKONTROL2:nanoKONTROL2 MIDI 1", 1), None);
    }

    #[test]
    fn inpulse_maps_each_decks_strip_on_its_own_channel() {
        assert!(is_known(INPULSE));
        let knobs = mixer_knobs(INPULSE);
        assert_eq!(knobs.len(), 12, "Volume/Low/Mid/High/Trim/Filter for 2 decks");
        assert!(knobs.contains(&(1, MixerControl::Volume, MidiKey { channel: Some(1), number: 0 })));
        assert!(knobs.contains(&(2, MixerControl::Volume, MidiKey { channel: Some(2), number: 0 })));
        assert!(knobs.contains(&(1, MixerControl::High, MidiKey { channel: Some(1), number: 4 })));
        assert!(knobs.contains(&(2, MixerControl::Low, MidiKey { channel: Some(2), number: 2 })));
        assert!(knobs.contains(&(1, MixerControl::Filter, MidiKey { channel: Some(1), number: 1 })));
        assert!(knobs.contains(&(2, MixerControl::Trim, MidiKey { channel: Some(2), number: 5 })));
        assert_eq!(crossfader(INPULSE), Some(MidiKey { channel: Some(0), number: 0 }));
        assert_eq!(crossfader("nanoKONTROL2:nanoKONTROL2 MIDI 1"), None);
    }

    #[test]
    fn inpulse_pad_modes_and_the_browser() {
        let one = deck_controls(INPULSE, 1);
        let two = deck_controls(INPULSE, 2);
        let at = |controls: &[(MessageKind, MidiKey, DeckControl)], kind, status: u8, n| {
            controls.iter().find(|&&(k, key, _)| k == kind && key == MidiKey::from_message(status, n)).map(|&(_, _, c)| c)
        };
        assert_eq!(at(&one, MessageKind::Note, 0x96, 16), Some(DeckControl::Roll(0)), "Roll pad 1: 1/8 beat");
        assert_eq!(at(&two, MessageKind::Note, 0x97, 23), Some(DeckControl::Roll(7)), "Roll pad 8: 16 beats");
        assert_eq!(at(&one, MessageKind::Note, 0x96, 32), Some(DeckControl::BeatJump(-1)));
        assert_eq!(at(&one, MessageKind::Note, 0x96, 39), Some(DeckControl::BeatJump(8)));
        assert_eq!(at(&one, MessageKind::Note, 0x96, 9), Some(DeckControl::DeleteMemory(1)), "Shift+pad 2");
        assert_eq!(at(&one, MessageKind::Note, 0x96, 0), None, "Hot Cue pads are deck_pads'");
        assert_eq!(at(&one, MessageKind::Note, 0x96, 48), None, "Sampler pads are odj-sampler's");
        assert_eq!(at(&one, MessageKind::Note, 0x94, 6), Some(DeckControl::StartPlay), "Shift+Cue");
        assert_eq!(at(&two, MessageKind::Cc, 0xB5, 10), Some(DeckControl::JogSearch), "Shift+jog");
        assert_eq!(at(&two, MessageKind::Note, 0x92, 13), Some(DeckControl::Load));
        assert_eq!(at(&two, MessageKind::Note, 0x91, 13), Some(DeckControl::OtherLoad), "deck 1's Load, heard by deck 2");
        assert_eq!(at(&one, MessageKind::Note, 0x92, 13), Some(DeckControl::OtherLoad));
        for controls in [&one, &two] {
            assert_eq!(at(controls, MessageKind::Cc, 0xB0, 1), Some(DeckControl::Browse), "both decks hear the browser");
            assert_eq!(at(controls, MessageKind::Note, 0x93, 0), Some(DeckControl::BrowseShiftPush));
            assert_eq!(at(controls, MessageKind::Cc, 0xB3, 1), Some(DeckControl::BrowseShift));
        }
    }

    #[test]
    fn inpulse_lights() {
        let one = deck_lights(INPULSE, 1);
        let find = |light| one.iter().filter(|(l, _)| *l == light).map(|&(_, out)| out).collect::<Vec<_>>();
        assert_eq!(find(DeckLight::Sync), [Light { status: 0x91, number: 5, on: 0x7F, off: 0 }]);
        assert_eq!(find(DeckLight::SyncMaster), [Light { status: 0x94, number: 5, on: 0x7F, off: 0 }]);
        assert_eq!(find(DeckLight::Memory(0)).len(), 2, "the pad, and the pad with Shift held");
        assert_eq!(find(DeckLight::Memory(0))[0], Light { status: 0x96, number: 0, on: 0x60, off: 0x40 });
        assert_eq!(deck_lights(INPULSE, 2).iter().find(|(l, _)| *l == DeckLight::Roll(7)).unwrap().1.status, 0x97);
        assert!(deck_lights(INPULSE, 3).is_empty());

        let sampler = sampler_lights(INPULSE);
        assert_eq!(sampler.len(), 16);
        assert_eq!(sampler[9].1, Light { status: 0x97, number: 49, on: 0x03, off: 0x02 });
        let pads = sampler_pads(INPULSE).unwrap();
        assert_eq!(pads[0], Some(MidiKey::from_message(0x96, 48)));
        assert_eq!(pads[15], Some(MidiKey::from_message(0x97, 55)));
    }

    const ZERO: &str = "ZeRO MkII:ZeRO MkII MIDI 2";

    #[test]
    fn the_zero_is_known_on_its_automap_port_only() {
        assert!(is_known(ZERO));
        assert!(!is_known("ZeRO MkII:ZeRO MkII MIDI 1"), "the template port");
        assert_eq!(hello(ZERO).unwrap().0, ZERO_ONLINE);
        assert_eq!(hello(INPULSE), None);
        assert_eq!(companion_port(ZERO).as_deref(), Some("ZeRO MkII:ZeRO MkII MIDI 1"));
        assert_eq!(crossfader(ZERO), Some(MidiKey::from_message(0xB0, 66)), "heard on that port");
        assert!(sign_bit_encoders(ZERO) && !sign_bit_encoders(INPULSE));
        assert_eq!(sign_bit_to_twos_complement(1), 1);
        assert_eq!(sign_bit_to_twos_complement(65), 127);
        assert_eq!(sign_bit_to_twos_complement(70), 122);
    }

    #[test]
    fn the_zeros_display_shows_the_pad_modes_over_the_top_buttons() {
        let display = idle_display(ZERO);
        assert_eq!(display.len(), 6, "both halves cleared, then two lines, each for both sides");
        let top = &display[2];
        assert_eq!(top[..15], [0xF0, 0x00, 0x20, 0x29, 0x03, 0x03, 0x12, 0x00, 0x04, 0x00, 0x02, 0x01, 0x00, 1, 0x04]);
        assert_eq!(top.len(), 15 + 72 + 1);
        assert_eq!(&top[15 + 9..15 + 18], b"AUTOLOOP ", "column 2");
        assert_eq!(*top.last().unwrap(), 0xF7);
        assert!(idle_display(INPULSE).is_empty());
    }

    #[test]
    fn the_zeros_lines_are_written_for_both_sides() {
        let lines = ["top".to_string(), "bottom".to_string()];
        let rows: Vec<(u8, u8)> = display_lines(ZERO, &lines).iter().map(|m| (m[13], m[15])).collect();
        assert_eq!(rows, [(1, b't'), (2, b't'), (3, b'b'), (4, b'b')], "touching the faders shows rows 2 and 4");
        assert!(display_lines(INPULSE, &lines).is_empty());
    }

    #[test]
    fn the_zeros_columns_1_to_4_are_deck_1_and_5_to_8_deck_2() {
        let at = |controls: &[(MessageKind, MidiKey, DeckControl)], kind, n| {
            controls.iter().find(|&&(k, key, _)| k == kind && key == MidiKey::from_message(0xB0, n)).map(|&(_, _, c)| c)
        };
        let (one, two) = (deck_controls(ZERO, 1), deck_controls(ZERO, 2));
        assert_eq!(at(&one, MessageKind::Cc, 24), Some(DeckControl::PadMode(PadMode::HotCue)));
        assert_eq!(at(&two, MessageKind::Cc, 31), Some(DeckControl::PadMode(PadMode::BeatJump)));
        assert_eq!(at(&one, MessageKind::Cc, 33), Some(DeckControl::Play));
        assert_eq!(at(&two, MessageKind::Cc, 36), Some(DeckControl::Cue));
        assert_eq!(at(&one, MessageKind::Cc, 35), None, "the PFL is the mixer's");
        assert_eq!(at(&one, MessageKind::Cc, 58), None, "and so's the Trim");
        assert_eq!(at(&two, MessageKind::Cc, 46), Some(DeckControl::LoopToggle));
        assert_eq!(at(&one, MessageKind::Cc, 48), Some(DeckControl::JumpBack), "the 4th row");
        assert_eq!(at(&two, MessageKind::Cc, 54), Some(DeckControl::StutterOrStart));
        assert_eq!(at(&two, MessageKind::Cc, 21), Some(DeckControl::Tempo));
        assert_eq!(at(&two, MessageKind::Cc, 22), Some(DeckControl::TempoFine), "the fader by it");
        assert_eq!(at(&two, MessageKind::Cc, 55), Some(DeckControl::Quantize));
        assert_eq!(at(&two, MessageKind::Cc, 21), Some(DeckControl::Tempo));
        assert_eq!(at(&one, MessageKind::Cc, 74), Some(DeckControl::Stop), "Stop stops both decks");
        assert_eq!(at(&two, MessageKind::Cc, 74), Some(DeckControl::Stop));
        assert_eq!(at(&two, MessageKind::Cc, 75), Some(DeckControl::Start), "Play plays both");
        assert_eq!(at(&two, MessageKind::Cc, 72), Some(DeckControl::BrowseBack));
        assert_eq!(at(&one, MessageKind::Cc, 77), Some(DeckControl::ExitLoop), "Loop, heard by both decks");
        assert_eq!(at(&two, MessageKind::Cc, 77), Some(DeckControl::ExitLoop));
        assert_eq!(at(&one, MessageKind::Cc, 59), Some(DeckControl::BrowseOrOpen), "its own browse encoder");
        assert_eq!(at(&one, MessageKind::Cc, 63), Some(DeckControl::OtherBrowse), "deck 2's");
        assert_eq!(at(&one, MessageKind::Cc, 37), None, "deck 2's Play, though deck 1's pad 2 is note 37");
        let pad = one.iter().find(|&&(k, key, _)| k == MessageKind::Note && key == MidiKey::from_message(0x90, 37));
        assert_eq!(pad.map(|p| p.2), Some(DeckControl::Pad(1)));
        assert!(deck_controls(ZERO, 3).is_empty());

        assert_eq!(deck_pads(ZERO, 2).unwrap()[0], Some(MidiKey::from_message(0x90, 40)));
        assert!(deck_pads(ZERO, 2).unwrap()[4..].iter().all(Option::is_none), "four pads a deck");
        let lights = deck_lights(ZERO, 2);
        assert!(lights.contains(&(DeckLight::PadMode(PadMode::Roll), Light { status: 0xB0, number: 30, on: 1, off: 0 })));
    }

    #[test]
    fn the_zeros_rings_are_over_each_decks_first_three_encoders() {
        let rings = rings(ZERO);
        assert_eq!(rings.len(), 8);
        assert!(rings.contains(&(Ring::Level, 1, RingLight { status: 0xB0, value_cc: 115, style_cc: 123, style: RingStyle::Fill })));
        assert!(rings.contains(&(Ring::LoopSize, 2, RingLight { status: 0xB0, value_cc: 117, style_cc: 125, style: RingStyle::Fill })));
        let trim = rings.iter().find(|r| r.0 == Ring::Trim && r.1 == 1).unwrap().2;
        assert_eq!((trim.value_cc, trim.style_value()), (114, 32));
        assert_eq!(RingLight::value(0.0), 1);
        assert_eq!(RingLight::value(0.5), 6, "the middle light");
        assert_eq!(RingLight::value(1.0), 11);
    }

    #[test]
    fn the_zeros_mixer_side() {
        let knobs = mixer_knobs(ZERO);
        assert_eq!(knobs.len(), 12);
        assert!(knobs.contains(&(1, MixerControl::Low, MidiKey::from_message(0xB0, 8))), "Low, Mid, High, left to right");
        assert!(knobs.contains(&(1, MixerControl::High, MidiKey::from_message(0xB0, 10))));
        assert_eq!(mixer_knobs_moved(ZERO, 4).len(), 4, "from High, Mid, Low");
        assert!(knobs.contains(&(2, MixerControl::Filter, MidiKey::from_message(0xB0, 15))));
        assert!(knobs.contains(&(2, MixerControl::Volume, MidiKey::from_message(0xB0, 20))));
        assert!(knobs.contains(&(1, MixerControl::Trim, MidiKey::from_message(0xB0, 58))));
        assert_eq!(relative_knobs(ZERO), [MidiKey::from_message(0xB0, 58), MidiKey::from_message(0xB0, 62)]);
        assert_eq!(cue_buttons(ZERO)[1], (2, MessageKind::Cc, MidiKey::from_message(0xB0, 39)));
        assert_eq!(record_button(ZERO), Some(MidiKey::from_message(0xB0, 76)));
        assert_eq!(record_button(INPULSE), None);
        assert_eq!(record_light(ZERO), Some(Light { status: 0xB0, number: 76, on: 1, off: 0 }));
    }

    #[test]
    fn meters_read_in_decibels() {
        assert_eq!(meter_value(0.0), 5, "silence lights nothing");
        assert_eq!(meter_value(1.0), 127);
        assert_eq!(meter_value(2.0), 127, "clipping stays at the top");
        let half = meter_value(10f32.powf(-21.0 / 20.0));
        assert!((65..=67).contains(&half), "-21 dB is halfway: {half}");
        assert_eq!(meters(INPULSE).len(), 4);
    }

    #[test]
    fn inpulse_deck_controls_are_on_each_decks_own_channels() {
        let one = deck_controls(INPULSE, 1);
        let two = deck_controls(INPULSE, 2);
        let find = |controls: &[(MessageKind, MidiKey, DeckControl)], control| {
            controls.iter().filter(|(_, _, c)| *c == control).map(|&(kind, key, _)| (kind, key)).collect::<Vec<_>>()
        };
        let note = |ch, n| (MessageKind::Note, MidiKey { channel: Some(ch), number: n });
        let cc = |ch, n| (MessageKind::Cc, MidiKey { channel: Some(ch), number: n });
        assert_eq!(find(&one, DeckControl::Play), [note(1, 7)]);
        assert_eq!(find(&two, DeckControl::Play), [note(2, 7)]);
        assert_eq!(find(&one, DeckControl::SyncMaster), [note(4, 5)], "Shift+Sync, on deck 1's shift channel");
        assert_eq!(find(&two, DeckControl::Jog), [cc(2, 9), cc(2, 10)], "the jog's edge and its top");
        assert_eq!(find(&one, DeckControl::PitchFine), [cc(1, 40)]);
        assert!(deck_controls(INPULSE, 3).is_empty());
        assert!(deck_controls("nanoKONTROL2:nanoKONTROL2 MIDI 1", 1).is_empty());
    }

    #[test]
    fn controller_cards_are_recognised_by_name() {
        assert!(is_controller_card("DJControl Inpulse 500 Analog Stereo"));
        assert!(is_controller_card("DJControl Inpulse 500"));
        assert!(!is_controller_card("UMC404HD 192k"));
    }

    #[test]
    fn inpulse_plays_on_its_own_master_out() {
        assert_eq!(audio_output(INPULSE), Some(("DJControl Inpulse 500", Route::Stereo(0, 1))));
        assert_eq!(audio_output("nanoKONTROL2:nanoKONTROL2 MIDI 1"), None);
    }

    #[test]
    fn inpulse_cues_on_its_headphones_from_each_decks_pfl_button() {
        assert_eq!(headphones("DJControl Inpulse 500 Analog Surround 4.0"), Some(Route::Stereo(2, 3)));
        assert_eq!(headphones("UMC404HD 192k"), None);
        assert_eq!(
            cue_buttons(INPULSE),
            [
                (1, MessageKind::Note, MidiKey { channel: Some(1), number: 0x0C }),
                (2, MessageKind::Note, MidiKey { channel: Some(2), number: 0x0C })
            ]
        );
        assert_eq!(cue_lights(INPULSE)[1], (2, Light { status: 0x92, number: 0x0C, on: 0x7F, off: 0 }));
        assert!(cue_buttons("nanoKONTROL2:nanoKONTROL2 MIDI 1").is_empty());
    }

    #[test]
    fn inpulse_pads_are_per_deck_hot_cue_notes() {
        let one = deck_pads(INPULSE, 1).unwrap();
        let two = deck_pads(INPULSE, 2).unwrap();
        assert_eq!(one[0], Some(MidiKey { channel: Some(6), number: 0 }), "pad 1 is note 0, deck 1 on channel 7");
        assert_eq!(two[7], Some(MidiKey { channel: Some(7), number: 7 }), "pad 8, deck 2 on channel 8");
        assert!(one[8..].iter().all(Option::is_none), "only 8 pads per deck");
        assert_eq!(deck_pads(INPULSE, 3), None, "no third deck on this controller");
    }
}
