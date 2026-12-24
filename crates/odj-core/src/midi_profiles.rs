//! Built-in mappings for known MIDI controllers: a controller recognized
//! by name gets its knobs and pads mapped without learning anything.
//! Each app turns these into its own mappings — odj-mixer seeds a deck's
//! Volume/EQ from [`mixer_knobs`], odj-player seeds a deck's memory pads
//! from [`deck_pads`] — and from then on they're ordinary saved mappings,
//! editable and forgettable like any learned one. A controller that's
//! also a sound card names its master out too ([`audio_output`]). Its
//! deck sections' other
//! controls ([`deck_controls`]), and its lights and meters
//! ([`deck_lights`], [`sampler_lights`], [`meters`]), are fixed: they're
//! the apps' own, not mappings to learn.
//!
//! Numbers come from the controller's own MIDI implementation (for the
//! Hercules DJControl Inpulse 500, the community Mixxx mapping, checked
//! against what the device itself reports).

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

/// How much of the built-in mixer mappings there is: raised whenever a
/// profile's mixer side gains something, so a controller already set up
/// gets what's new — and only that — the next time odj-mixer sees it.
/// 1: Volume and EQ. 2: Trim, Filter and the crossfader.
pub const MIXER_PROFILE_VERSION: u32 = 2;

/// A deck control on a controller, for odj-player to act on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeckControl {
    Play,
    Cue,
    Sync,
    /// Make this deck the one synced decks follow.
    SyncMaster,
    /// A beat loop of the loop size from the playhead, or out of the loop
    /// while looping: odj-player's `L`.
    BeatLoop,
    /// Leave the loop, or go back into it: odj-player's `P`.
    Reloop,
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
    /// A relative jog wheel: 1 (clockwise) or 127 (anticlockwise) per tick.
    Jog,
    /// The jog wheel with Shift held: searches through the track.
    JogSearch,
    /// Back to the start of the track, and play.
    StartPlay,
    /// Back to the cue point, and play.
    Stutter,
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
}

impl DeckControl {
    /// Whether it's a button (pressed and released) rather than a fader,
    /// knob, encoder or wheel sending values. A button that sends Control
    /// Change rather than notes, as many controllers' do, is pressed by a
    /// value above 0 and released by 0.
    pub fn is_button(self) -> bool {
        use DeckControl::*;
        !matches!(self, LoopSize | PitchCoarse | PitchFine | Tempo | Jog | JogSearch | Browse | BrowseShift)
    }
}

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
    Cue,
    Sync,
    SyncMaster,
    Slip,
    Quantize,
    /// A loop is playing.
    Loop,
    /// Memory point n (0-based) exists.
    Memory(u8),
    /// A loop roll of [`ROLL_BEATS`]`[n]` beats is held.
    Roll(u8),
    /// A Beatjump pad: always shown, so the mode reads at a glance.
    BeatJump(u8),
    /// The beatmatch guide: this deck is slower than the deck it's matched
    /// against, and should speed up…
    SpeedUp,
    /// …or faster, and should slow down.
    SlowDown,
    /// Tempos match, but this deck's beats are behind…
    PhaseBehind,
    /// …or ahead.
    PhaseAhead,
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
}

fn profile(name: &str) -> Option<Profile> {
    name.contains("DJControl Inpulse 500").then_some(Profile::Inpulse500)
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
        None => Vec::new(),
    }
}

/// `name`'s crossfader, if it has one.
pub fn crossfader(name: &str) -> Option<MidiKey> {
    match profile(name)? {
        // CC 0 on the mixer's own channel 1 (status 0xB0).
        Profile::Inpulse500 => Some(MidiKey::from_message(0xB0, 0)),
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
        None => Vec::new(),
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
        _ => Vec::new(),
    }
}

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

/// `name`'s headphone cue (PFL) buttons, by deck: each sends a Note On
/// when pressed.
pub fn cue_buttons(name: &str) -> Vec<(u8, MidiKey)> {
    match profile(name) {
        // Note 0x0C on each deck's own channel, as in the Mixxx mapping.
        Some(Profile::Inpulse500) => [1, 2].into_iter().map(|deck| (deck, MidiKey::from_message(0x90 | deck, 0x0C))).collect(),
        None => Vec::new(),
    }
}

/// `name`'s headphone cue lights, by deck: lit while the deck is cued.
pub fn cue_lights(name: &str) -> Vec<(u8, Light)> {
    match profile(name) {
        // On the buttons' own notes.
        Some(Profile::Inpulse500) => {
            [1, 2].into_iter().map(|deck| (deck, Light { status: 0x90 | deck, number: 0x0C, on: 0x7F, off: 0 })).collect()
        }
        None => Vec::new(),
    }
}

/// Whether sound card `card_name` is a known controller's own (see
/// [`audio_output`]). Its input isn't mixed in by odj-mixer on its own:
/// the Inpulse 500 already mixes its mic and aux sockets into its master
/// out itself, so they'd be heard twice.
pub fn is_controller_card(card_name: &str) -> bool {
    [Profile::Inpulse500].into_iter().any(|p| match p {
        Profile::Inpulse500 => card_name.contains("DJControl Inpulse 500"),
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
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const INPULSE: &str = "DJControl Inpulse 500:DJControl Inpulse 500 MIDI 1";

    #[test]
    fn unknown_controllers_get_nothing() {
        assert!(!is_known("SINCO:SINCO SMC-PAD-Master"));
        assert!(mixer_knobs("SINCO:SINCO SMC-PAD-Master").is_empty());
        assert_eq!(deck_pads("SINCO:SINCO SMC-PAD-Master", 1), None);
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
        assert_eq!(crossfader("SINCO:SINCO SMC-PAD-Master"), None);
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
        assert!(deck_controls("SINCO:SINCO SMC-PAD-Master", 1).is_empty());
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
        assert_eq!(audio_output("SINCO:SINCO SMC-PAD-Master"), None);
    }

    #[test]
    fn inpulse_cues_on_its_headphones_from_each_decks_pfl_button() {
        assert_eq!(headphones("DJControl Inpulse 500 Analog Surround 4.0"), Some(Route::Stereo(2, 3)));
        assert_eq!(headphones("UMC404HD 192k"), None);
        assert_eq!(cue_buttons(INPULSE), [(1, MidiKey { channel: Some(1), number: 0x0C }), (2, MidiKey { channel: Some(2), number: 0x0C })]);
        assert_eq!(cue_lights(INPULSE)[1], (2, Light { status: 0x92, number: 0x0C, on: 0x7F, off: 0 }));
        assert!(cue_buttons("SINCO:SINCO SMC-PAD-Master").is_empty());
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
