//! odj-mixer's MIDI: one persistent connection, dispatching each knob's
//! Control Change to whichever target it's bound to — one Mixer
//! parameter of a routed input (a hardware source or an odj-player
//! deck's virtual sink alike) — looked up from a live, editable map
//! rather than a fixed set learned once at startup, since odj-mixer's
//! set of targets grows and shrinks as inputs and decks come and go.

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::Alignment;
use ratatui::style::Style;
use ratatui::widgets::{Block, Clear, Paragraph};

use odj_core::audio::Route;
use odj_core::memory::Settings;
use odj_core::midi::MidiKey;
use odj_core::midi_profiles::{self, MIXER_PROFILE_VERSION, MixerControl};
use odj_core::tui::{AMBER, centered};

use crate::devices::{DeviceKey, device_key_string, parse_device_key};
use crate::routing::Param;

/// What a target key (see [`Targets`]) names: one Mixer parameter of a
/// routed input, by its stable [`DeviceKey`] (not its display label,
/// which can change).
#[derive(Debug, Clone, PartialEq)]
pub struct Target {
    pub input: DeviceKey,
    pub param: Param,
}

/// `target`'s key is `"input:<device key>:<param>"` — see
/// [`device_key_string`] for the `<device key>` part; splitting back
/// off the param in [`parse_target`] is unambiguous since that part
/// never contains `:` itself.
pub fn target_key(target: &Target) -> String {
    format!("input:{}:{}", device_key_string(&target.input), param_name(target.param))
}

fn param_name(p: Param) -> &'static str {
    match p {
        Param::Volume => "volume",
        Param::Low => "low",
        Param::Mid => "mid",
        Param::High => "high",
        // Saved as "gain", what it was first called: mappings saved
        // then keep working.
        Param::Trim => "gain",
        Param::Filter => "filter",
    }
}

/// The crossfader's target key — a target that isn't an input's.
pub const CROSSFADER: &str = "crossfader";
/// The master volume's, likewise.
pub const MASTER: &str = "master";

/// What a controller's headphone cue button for deck `deck` dispatches:
/// cue that deck, or stop.
pub fn cue_target(deck: u8) -> String {
    format!("cue:{deck}")
}

/// The deck a [`cue_target`] is for.
pub fn parse_cue_target(target: &str) -> Option<u8> {
    target.strip_prefix("cue:")?.parse().ok()
}

/// The inverse of [`target_key`].
pub fn parse_target(s: &str) -> Option<Target> {
    let rest = s.strip_prefix("input:")?;
    let (device_part, param_str) = rest.rsplit_once(':')?;
    let param = match param_str {
        "volume" => Param::Volume,
        "low" => Param::Low,
        "mid" => Param::Mid,
        "high" => Param::High,
        "gain" => Param::Trim,
        "filter" => Param::Filter,
        _ => return None,
    };
    Some(Target { input: parse_device_key(device_part)?, param })
}

/// `name`'s built-in knobs (see `odj_core::midi_profiles`), as target
/// key → knob, with the [`MIXER_PROFILE_VERSION`] each came in: a
/// controller's deck n strip drives odj-player deck n's channel, and its
/// crossfader the crossfader. Empty for a controller with no built-in
/// mapping.
pub fn built_in_knobs(name: &str) -> HashMap<String, (MidiKey, u32)> {
    let mut knobs: HashMap<String, (MidiKey, u32)> = midi_profiles::mixer_knobs(name)
        .into_iter()
        .map(|(deck, control, key)| {
            let version = match control {
                MixerControl::Volume | MixerControl::Low | MixerControl::Mid | MixerControl::High => 1,
                MixerControl::Trim | MixerControl::Filter => 2,
            };
            (deck_target(deck, control), (key, version))
        })
        .collect();
    if let Some(key) = midi_profiles::crossfader(name) {
        knobs.insert(CROSSFADER.to_string(), (key, 2));
    }
    if let Some(key) = midi_profiles::sampler_volume(name) {
        let input = (odj_core::audio::sampler_sink_name().to_string(), Route::Stereo(0, 1));
        knobs.insert(target_key(&Target { input, param: Param::Volume }), (key, 3));
    }
    if let Some(key) = midi_profiles::master_volume(name) {
        knobs.insert(MASTER.to_string(), (key, 3));
    }
    knobs
}

/// The target of deck `deck`'s channel's `control`.
fn deck_target(deck: u8, control: MixerControl) -> String {
    let param = match control {
        MixerControl::Volume => Param::Volume,
        MixerControl::Low => Param::Low,
        MixerControl::Mid => Param::Mid,
        MixerControl::High => Param::High,
        MixerControl::Trim => Param::Trim,
        MixerControl::Filter => Param::Filter,
    };
    let input = (odj_core::audio::deck_sink_name(deck), Route::Stereo(0, 1));
    target_key(&Target { input, param })
}

/// Gives controller `name` what's built in for it (see
/// `odj_core::midi_profiles`) and it hasn't been given yet — by
/// `settings.mixer_midi_profile_versions` — from then on they're
/// ordinary saved mappings, remapped or cleared like learned ones (and
/// a forgotten controller gets them back the next time it's used).
/// Never over a mapping of the user's own: a knob already mapped to
/// something else, or a target already mapped to some knob, stays as it
/// is. Returns whether anything changed, i.e. whether `settings` needs
/// saving.
pub fn seed_built_in(settings: &mut Settings, name: &str) -> bool {
    if !midi_profiles::is_known(name) {
        return false;
    }
    let saved = settings.mixer_midi_controllers.get(name).filter(|m| !m.is_empty());
    // A controller set up before versions were recorded has version 1.
    let done = settings.mixer_midi_profile_versions.get(name).copied().unwrap_or(if saved.is_some() { 1 } else { 0 });
    if done >= MIXER_PROFILE_VERSION {
        return false;
    }
    let mappings = settings.mixer_midi_controllers.entry(name.to_string()).or_default();
    let built_in = built_in_knobs(name);
    // A built-in knob that moved since: moved along, unless the user has
    // mapped it elsewhere.
    for version in done + 1..=MIXER_PROFILE_VERSION {
        for (deck, control, was) in midi_profiles::mixer_knobs_moved(name, version) {
            let target = deck_target(deck, control);
            if mappings.get(&target) == Some(&was)
                && let Some(&(now, _)) = built_in.get(&target)
            {
                mappings.insert(target, now);
            }
        }
    }
    for (target, (key, version)) in built_in {
        if version > done && !mappings.contains_key(&target) && !mappings.values().any(|&k| k == key) {
            mappings.insert(target, key);
        }
    }
    settings.mixer_midi_profile_versions.insert(name.to_string(), MIXER_PROFILE_VERSION);
    true
}

/// The live knob→target map, shared with the MIDI callback — each knob
/// keyed by its CC number and channel ([`MidiKey`]), `target` is a
/// stable string key (`"input:<name>"` or `"player:<name>:<param>"`),
/// looked up by whatever applies the change; see `ui::run`'s dispatch.
#[derive(Default)]
pub struct Targets(Mutex<HashMap<MidiKey, String>>);

impl Targets {
    pub fn new(map: HashMap<MidiKey, String>) -> Self {
        Self(Mutex::new(map))
    }

    /// The target an incoming CC (keyed by [`MidiKey::from_message`])
    /// drives: one bound on its exact channel, else one saved before
    /// channels were recorded (any channel).
    fn get(&self, cc: MidiKey) -> Option<String> {
        let map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        cc.lookups().iter().find_map(|key| map.get(key).cloned())
    }

    /// Binds `cc` to `target`, replacing whatever `target` (not `cc`) was
    /// bound to before — each target has at most one knob.
    pub fn bind(&self, cc: MidiKey, target: String) {
        let mut map = self.0.lock().unwrap_or_else(|e| e.into_inner());
        map.retain(|_, t| *t != target);
        map.insert(cc, target);
    }

    /// The CC currently bound to `target`, if any — the reverse of
    /// `get`, for showing current mappings back to the user (the
    /// Settings screen).
    pub fn cc_for(&self, target: &str) -> Option<MidiKey> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(_, t)| *t == target).map(|(&cc, _)| cc)
    }

    /// Clears whatever knob is bound to `target`, if any.
    pub fn unbind(&self, target: &str) {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, t| t != target);
    }

    /// Wholesale replaces every binding — for switching to a different
    /// MIDI controller mid-session (Settings' own MIDI tab), where
    /// everything the old one had mapped is simply wrong for the new
    /// one. The live MIDI connection itself is a separate thing the
    /// caller tears down and reopens on the new port; this just means
    /// the same `Targets` (and so the same dispatch closure) can be
    /// reused across that swap rather than rebuilding it too.
    pub fn replace(&self, map: HashMap<MidiKey, String>) {
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = map;
    }

    /// Every distinct device at least one currently-bound knob targets
    /// — for Settings to still list a channel whose device isn't
    /// currently detected, as long as it has a mapping worth seeing
    /// (and clearing) there.
    pub fn mapped_inputs(&self) -> HashSet<DeviceKey> {
        self.0
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .values()
            .filter_map(|t| parse_target(t))
            .map(|t| t.input)
            .collect()
    }
}

/// Set by [`learn`] while it's waiting for a knob; [`connect`]'s callback
/// sends the very next CC down it instead of dispatching that one.
pub type Learning = Mutex<Option<mpsc::Sender<MidiKey>>>;

/// The target a controller's Record button dispatches: start or stop
/// recording the mix.
pub const RECORD: &str = "record";
/// The targets its display's page buttons dispatch.
pub const PAGE_BACK: &str = "page:back";
pub const PAGE_FORWARD: &str = "page:forward";

/// How far one step of an endless encoder (see
/// `odj_core::midi_profiles::relative_knobs`) moves its knob.
const ENCODER_STEP: f32 = 1.0 / 127.0;

/// What a knob or button does, shared by a controller's ports.
type Dispatch = Arc<dyn Fn(&str, f32) + Send + Sync>;
/// Where a target's knob is now, `0.0..=1.0`, if it's anywhere.
type Current = Arc<dyn Fn(&str) -> Option<f32> + Send + Sync>;

/// A controller's live connection: its own port, and the other port some
/// of its controls are on, if it has one
/// (`odj_core::midi_profiles::companion_port`).
pub struct Connection {
    _main: midir::MidiInputConnection<()>,
    _companion: Option<midir::MidiInputConnection<()>>,
}

/// Opens `port_id` — controller `name`'s — calling `dispatch(target,
/// value)` (`value` is `0.0..=1.0`, the Control Change's absolute
/// position) for every CC bound in `targets`, except while [`learn`] is
/// pending, when the next CC is captured for it instead;
/// `dispatch(cue_target(deck), 1.0)` for each press of one of its
/// headphone cue buttons (`odj_core::midi_profiles::cue_buttons`), and
/// `dispatch(RECORD, 1.0)` for its Record button. Its other port, if
/// some of its controls are there, is opened alongside it, and so is
/// whatever it needs to stay online (`odj_core::online`). An endless
/// encoder's turn moves its knob on from `current(target)`.
pub fn connect(
    port_id: &str,
    name: &str,
    targets: Arc<Targets>,
    learning: Arc<Learning>,
    dispatch: impl Fn(&str, f32) + Send + Sync + 'static,
    current: impl Fn(&str) -> Option<f32> + Send + Sync + 'static,
) -> Option<Connection> {
    let dispatch: Dispatch = Arc::new(dispatch);
    let current: Current = Arc::new(current);
    let main = listen(port_id, name, targets.clone(), learning.clone(), dispatch.clone(), current.clone())?;
    let companion = odj_core::midi_profiles::companion_port(name).and_then(|other| {
        let id = odj_core::midi::port_id_for(&other)?;
        listen(&id, &other, targets, learning, dispatch, current)
    });
    Some(Connection { _main: main, _companion: companion })
}

fn listen(
    port_id: &str,
    name: &str,
    targets: Arc<Targets>,
    learning: Arc<Learning>,
    dispatch: Dispatch,
    current: Current,
) -> Option<midir::MidiInputConnection<()>> {
    use odj_core::midi_profiles::{self, MessageKind};
    let mut input = midir::MidiInput::new("odj").ok()?;
    let mut online = odj_core::online::Online::open(name);
    input.ignore(if online.is_some() {
        midir::Ignore::ActiveSense | midir::Ignore::Time
    } else {
        midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex
    });
    let port = input.find_port_by_id(port_id)?;
    let cues = midi_profiles::cue_buttons(name);
    let record = midi_profiles::record_button(name);
    let pages = midi_profiles::page_buttons(name);
    let encoders: HashSet<MidiKey> = midi_profiles::relative_knobs(name).into_iter().collect();
    input
        .connect(
            &port,
            "odj-mixer-in",
            move |_stamp, message, &mut ()| {
                if let Some(online) = &mut online {
                    online.heard(message);
                }
                let &[status, cc, value, ..] = message else { return };
                let key = MidiKey::from_message(status, cc);
                let kind = match status & 0xF0 {
                    0x90 => MessageKind::Note,
                    0xB0 => MessageKind::Cc,
                    _ => return,
                };
                if let Some(&(deck, _, _)) = cues.iter().find(|&&(_, k, c)| k == kind && c == key) {
                    if value > 0 {
                        dispatch(&cue_target(deck), 1.0);
                    }
                    return;
                }
                if kind == MessageKind::Cc && record == Some(key) {
                    if value > 0 {
                        dispatch(RECORD, 1.0);
                    }
                    return;
                }
                if kind != MessageKind::Cc {
                    return;
                }
                if let Some((back, forward)) = pages
                    && (key == back || key == forward)
                {
                    if value == 0 {
                        dispatch(if key == back { PAGE_BACK } else { PAGE_FORWARD }, 1.0);
                    }
                    return;
                }
                if let Some(tx) = learning.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(key);
                    return;
                }
                let Some(target) = targets.get(key) else { return };
                let t = if encoders.contains(&key) {
                    let Some(at) = current(&target) else { return };
                    let v = f32::from(midi_profiles::sign_bit_to_twos_complement(value));
                    let steps = if v < 64.0 { v } else { v - 128.0 };
                    (at + steps * ENCODER_STEP).clamp(0.0, 1.0)
                } else {
                    value as f32 / 127.0
                };
                dispatch(&target, t);
            },
            (),
        )
        .ok()
}

/// Waits for the next knob turned on this connection — Esc/Ctrl+C cancels
/// (`Ok(None)`). `label` names what's being mapped, shown while waiting.
///
/// A knob being turned sends a whole burst of CCs, not just one; only the
/// very first reaches us (`connect`'s callback hands it over via
/// `take()`, so every CC after that falls through to plain dispatch
/// instead of being offered here again). But if the caller re-arms this
/// for the *next* knob while that burst is still trailing off, the next
/// CC in it — still the same physical knob — would get offered here too
/// and wrongly captured as if it were a new one. This doesn't try to
/// filter that out itself (there's no way to tell "still the old knob"
/// from "a new one" by looking at one CC in isolation); see
/// `ui::learn_unmapped`, which calls this in a loop and rejects whatever
/// it's already captured earlier in the same walkthrough instead.
pub fn learn(terminal: &mut DefaultTerminal, learning: &Arc<Learning>, label: &str) -> Result<Option<MidiKey>> {
    let (tx, rx) = mpsc::channel();
    *learning.lock().unwrap_or_else(|e| e.into_inner()) = Some(tx);
    let result = loop {
        terminal.draw(|f| draw_learn_screen(f, label))?;
        if event::poll(Duration::ZERO)?
            && let Event::Key(key) = event::read()?
            && key.kind != KeyEventKind::Release
            && (key.code == KeyCode::Esc
                || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            break None;
        }
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(cc) => break Some(cc),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break None,
        }
    };
    *learning.lock().unwrap_or_else(|e| e.into_inner()) = None;
    Ok(result)
}

fn draw_learn_screen(f: &mut Frame, label: &str) {
    draw_learn_popup(f, &format!("turn the knob for\n{label}"));
}

fn draw_learn_popup(f: &mut Frame, text: &str) {
    let area = centered(f.area(), 60, 40);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" Map a MIDI knob ")
        .title_bottom(" Esc cancel ")
        .border_style(Style::new().fg(AMBER));
    let paragraph = Paragraph::new(text).alignment(Alignment::Center).style(Style::new().fg(AMBER)).block(block);
    f.render_widget(paragraph, area);
}

#[cfg(test)]
mod tests {
    use odj_core::audio::Route;

    use super::*;

    /// CC `n` as learned on channel 1.
    fn cc(n: u8) -> MidiKey {
        MidiKey::from_message(0xB0, n)
    }

    #[test]
    fn bind_replaces_the_same_targets_old_cc_not_the_new_ccs_old_target() {
        let targets = Targets::default();
        targets.bind(cc(10), "input:Mic".into());
        targets.bind(cc(11), "input:Turntable".into());
        assert_eq!(targets.get(cc(10)), Some("input:Mic".into()));
        assert_eq!(targets.get(cc(11)), Some("input:Turntable".into()));

        // Re-mapping "Mic" to a different knob drops its old CC entirely,
        // rather than leaving two knobs bound to the same target.
        targets.bind(cc(12), "input:Mic".into());
        assert_eq!(targets.get(cc(10)), None, "the old knob no longer does anything");
        assert_eq!(targets.get(cc(12)), Some("input:Mic".into()));
        assert_eq!(targets.get(cc(11)), Some("input:Turntable".into()), "unrelated bindings survive");
    }

    #[test]
    fn the_same_cc_on_another_channel_is_another_knob() {
        // A Hercules Inpulse 500 sends both decks' volume faders as CC 0,
        // deck 1's on channel 2 and deck 2's on channel 3.
        let targets = Targets::default();
        let deck1 = MidiKey::from_message(0xB1, 0);
        let deck2 = MidiKey::from_message(0xB2, 0);
        targets.bind(deck1, "input:Deck 1".into());
        targets.bind(deck2, "input:Deck 2".into());
        assert_eq!(targets.get(deck1), Some("input:Deck 1".into()));
        assert_eq!(targets.get(deck2), Some("input:Deck 2".into()));
        assert_eq!(targets.get(MidiKey::from_message(0xB0, 0)), None, "the crossfader, CC 0 on channel 1, isn't either");
    }

    #[test]
    fn a_legacy_any_channel_binding_still_matches_until_relearned() {
        let targets = Targets::default();
        targets.bind(MidiKey::any_channel(7), "input:Mic".into());
        assert_eq!(targets.get(MidiKey::from_message(0xB0, 7)), Some("input:Mic".into()));
        assert_eq!(targets.get(MidiKey::from_message(0xB5, 7)), Some("input:Mic".into()));

        // A knob learned on its own channel wins on that channel.
        targets.bind(MidiKey::from_message(0xB5, 7), "input:Turntable".into());
        assert_eq!(targets.get(MidiKey::from_message(0xB5, 7)), Some("input:Turntable".into()));
        assert_eq!(targets.get(MidiKey::from_message(0xB0, 7)), Some("input:Mic".into()));
    }

    const INPULSE: &str = "DJControl Inpulse 500:DJControl Inpulse 500 MIDI 1";

    #[test]
    fn a_built_in_controller_is_seeded_once_and_never_over_its_own_mappings() {
        let mut settings = Settings::default();
        assert!(!seed_built_in(&mut settings, "SINCO:SINCO SMC-PAD-Master"), "no built-in mapping");
        assert!(settings.mixer_midi_controllers.is_empty());
        assert!(settings.mixer_active_inputs.is_empty());

        assert!(seed_built_in(&mut settings, INPULSE));
        let knobs = &settings.mixer_midi_controllers[INPULSE];
        assert_eq!(knobs.len(), 13, "6 knobs on each of 2 decks, and the crossfader");
        assert_eq!(knobs["input:odj-deck-1#s0-1:volume"], MidiKey::from_message(0xB1, 0));
        assert_eq!(knobs["input:odj-deck-2#s0-1:volume"], MidiKey::from_message(0xB2, 0));
        assert_eq!(knobs["input:odj-deck-2#s0-1:high"], MidiKey::from_message(0xB2, 4));
        assert_eq!(knobs["input:odj-deck-1#s0-1:filter"], MidiKey::from_message(0xB1, 1));
        assert_eq!(knobs[CROSSFADER], MidiKey::from_message(0xB0, 0));
        assert!(settings.mixer_active_inputs.is_empty(), "its input isn't added: it mixes that itself");

        settings.mixer_midi_controllers.get_mut(INPULSE).unwrap().remove("input:odj-deck-1#s0-1:volume");
        assert!(!seed_built_in(&mut settings, INPULSE), "already given everything: left alone");
        assert_eq!(settings.mixer_midi_controllers[INPULSE].len(), 12);
    }

    #[test]
    fn a_controller_set_up_before_gets_only_whats_new_and_keeps_its_own_changes() {
        let mut settings = Settings::default();
        let mine = MidiKey::from_message(0xB1, 77);
        let trim_knob = MidiKey::from_message(0xB2, 5);
        settings.mixer_midi_controllers.insert(
            INPULSE.to_string(),
            HashMap::from([
                // Moved by the user from its built-in knob…
                ("input:odj-deck-1#s0-1:volume".to_string(), mine),
                // …and deck 2's trim knob used for something else.
                ("input:card#s0-1:volume".to_string(), trim_knob),
            ]),
        );
        assert!(seed_built_in(&mut settings, INPULSE));
        let knobs = &settings.mixer_midi_controllers[INPULSE];
        assert_eq!(knobs["input:odj-deck-1#s0-1:volume"], mine, "kept");
        assert!(!knobs.contains_key("input:odj-deck-1#s0-1:high"), "from version 1, which it already had: not given again");
        assert_eq!(knobs["input:odj-deck-1#s0-1:gain"], MidiKey::from_message(0xB1, 5), "new in version 2");
        assert!(!knobs.contains_key("input:odj-deck-2#s0-1:gain"), "its knob is taken");
        assert!(knobs.contains_key(CROSSFADER));
        assert_eq!(settings.mixer_midi_profile_versions[INPULSE], MIXER_PROFILE_VERSION);
    }

    #[test]
    fn the_zero_sl_is_seeded_with_its_eq_volume_trim_and_crossfader() {
        let zero = "ZeRO MkII:ZeRO MkII MIDI 2";
        let mut settings = Settings::default();
        assert!(seed_built_in(&mut settings, zero));
        let knobs = &settings.mixer_midi_controllers[zero];
        assert_eq!(knobs.len(), 15, "6 per deck, the crossfader, the sampler and the master");
        assert_eq!(knobs["input:odj-deck-2#s0-1:volume"], cc(20));
        assert_eq!(knobs["input:odj-deck-1#s0-1:gain"], cc(58), "the third encoder");
        assert_eq!(knobs[CROSSFADER], cc(66), "on its other port");
        assert_eq!(knobs["input:odj-sampler#s0-1:volume"], cc(19), "deck 1's last fader");
        assert_eq!(knobs[MASTER], cc(23), "deck 2's");
    }

    #[test]
    fn a_zero_set_up_before_gets_its_eq_pots_as_low_mid_high() {
        let zero = "ZeRO MkII:ZeRO MkII MIDI 2";
        let (low, high) = ("input:odj-deck-2#s0-1:low", "input:odj-deck-2#s0-1:high");
        let mut settings = Settings::default();
        settings.mixer_midi_controllers.insert(
            zero.to_string(),
            HashMap::from([
                (high.to_string(), cc(12)),
                (low.to_string(), cc(14)),
                ("input:odj-deck-1#s0-1:high".to_string(), cc(99)),
                ("input:odj-deck-1#s0-1:low".to_string(), cc(10)),
            ]),
        );
        settings.mixer_midi_profile_versions.insert(zero.to_string(), 3);
        assert!(seed_built_in(&mut settings, zero));
        let knobs = &settings.mixer_midi_controllers[zero];
        assert_eq!((knobs[low], knobs[high]), (cc(12), cc(14)), "deck 2's swapped: Low on the first pot");
        assert_eq!(knobs["input:odj-deck-1#s0-1:high"], cc(99), "mapped elsewhere by hand: kept");
        assert_eq!(knobs["input:odj-deck-1#s0-1:low"], cc(8), "still where it was: moved");
        assert!(!seed_built_in(&mut settings, zero), "once");
    }

    #[test]
    fn a_zero_set_up_before_gets_the_sampler_and_master_faders_unless_taken() {
        let zero = "ZeRO MkII:ZeRO MkII MIDI 2";
        let mut settings = Settings::default();
        settings.mixer_midi_controllers.insert(zero.to_string(), HashMap::from([("input:Mic#s0-1:volume".to_string(), cc(19))]));
        settings.mixer_midi_profile_versions.insert(zero.to_string(), 2);
        assert!(seed_built_in(&mut settings, zero));
        let knobs = &settings.mixer_midi_controllers[zero];
        assert_eq!(knobs[MASTER], cc(23));
        assert!(!knobs.contains_key("input:odj-sampler#s0-1:volume"), "fader 4 was learned for the mic: kept");
        assert_eq!(knobs["input:Mic#s0-1:volume"], cc(19));
    }

    #[test]
    fn replace_discards_every_old_binding_in_favor_of_the_new_map() {
        let targets = Targets::default();
        targets.bind(cc(10), "input:Mic".into());
        targets.replace(HashMap::from([(cc(5), "input:Other".to_string())]));
        assert_eq!(targets.get(cc(10)), None, "the old controller's bindings are gone");
        assert_eq!(targets.get(cc(5)), Some("input:Other".into()));
    }

    #[test]
    fn cc_for_finds_the_knob_bound_to_a_target() {
        let targets = Targets::default();
        assert_eq!(targets.cc_for("input:Mic"), None);
        targets.bind(cc(10), "input:Mic".into());
        assert_eq!(targets.cc_for("input:Mic"), Some(cc(10)));
        assert_eq!(targets.cc_for("input:Other"), None);
    }

    #[test]
    fn unbind_clears_only_the_named_targets_knob() {
        let targets = Targets::default();
        targets.bind(cc(10), "input:Mic".into());
        targets.bind(cc(11), "input:Turntable".into());
        targets.unbind("input:Mic");
        assert_eq!(targets.get(cc(10)), None);
        assert_eq!(targets.cc_for("input:Mic"), None);
        assert_eq!(targets.get(cc(11)), Some("input:Turntable".into()), "unrelated bindings survive");
    }

    #[test]
    fn target_keys_round_trip_through_parse_target() {
        for route in [Route::Stereo(0, 1), Route::Mono(2)] {
            for param in Param::ALL {
                let target = Target { input: ("hw:CARD=Built-in".to_string(), route), param };
                let key = target_key(&target);
                assert_eq!(parse_target(&key), Some(target));
            }
        }
    }

    #[test]
    fn cue_targets_round_trip() {
        assert_eq!(parse_cue_target(&cue_target(2)), Some(2));
        assert_eq!(parse_cue_target("crossfader"), None);
        assert!(parse_target(&cue_target(1)).is_none(), "not a channel's knob");
    }

    #[test]
    fn parse_target_rejects_garbage() {
        assert!(parse_target("nonsense").is_none());
        assert!(parse_target("input:card#s0-1:not-a-param").is_none());
        assert!(parse_target("input:no-route-tag").is_none());
        assert!(parse_target("input:card#x9:volume").is_none());
    }
}
