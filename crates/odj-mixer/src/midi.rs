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
/// key → knob: a controller's deck n strip drives odj-player deck n's
/// channel, and its crossfader the crossfader. On a controller whose
/// knobs are two decks' at a time (an SMC-PAD), only the pair holding
/// its pads now: see [`holder`]. Empty for a controller with no built-in
/// mapping.
pub fn built_in_knobs(name: &str) -> HashMap<String, MidiKey> {
    let decks = midi_profiles::follows_holder(name).then(|| odj_core::smc_hold::knob_decks(holder(name)));
    let mut knobs: HashMap<String, MidiKey> = midi_profiles::mixer_knobs(name)
        .into_iter()
        .filter(|(deck, ..)| decks.is_none_or(|d| d.contains(deck)))
        .map(|(deck, control, key)| (deck_target(deck, control), key))
        .collect();
    if let Some(key) = midi_profiles::crossfader(name) {
        knobs.insert(CROSSFADER.to_string(), key);
    }
    if let Some(key) = midi_profiles::sampler_volume(name) {
        let input = (odj_core::audio::sampler_sink_name().to_string(), Route::Stereo(0, 1));
        knobs.insert(target_key(&Target { input, param: Param::Volume }), key);
    }
    if let Some(key) = midi_profiles::master_volume(name) {
        knobs.insert(MASTER.to_string(), key);
    }
    knobs
}

/// Which app holds `name`'s pads, on a controller whose knobs go by it
/// (see `midi_profiles::follows_holder`).
pub fn holder(name: &str) -> Option<odj_core::smc_hold::Target> {
    let _ = name; // One SMC-PAD at a time, for now: the first.
    odj_core::smc_hold::holder(0)
}

/// What `name`'s knobs drive, as target key → knob: its built-in knobs
/// ([`built_in_knobs`]), less those the user cleared
/// (`settings.mixer_midi_cleared`), with what the user mapped
/// (`settings.mixer_midi_controllers`) over them — a knob mapped to
/// something else no longer drives its built-in target.
pub fn knobs(settings: &Settings, name: &str) -> HashMap<String, MidiKey> {
    let mut knobs = built_in_knobs(name);
    if let Some(cleared) = settings.mixer_midi_cleared.get(name) {
        knobs.retain(|target, _| !cleared.contains(target));
    }
    for (target, &key) in settings.mixer_midi_controllers.get(name).into_iter().flatten() {
        knobs.retain(|_, k| *k != key);
        knobs.insert(target.clone(), key);
    }
    knobs
}

/// Whether `name` has knobs to drive anything: built in, or mapped.
pub fn has_knobs(settings: &Settings, name: &str) -> bool {
    !knobs(settings, name).is_empty()
}

/// Saves knob `key` as driving `target` on controller `name` — only as
/// a change to its built-in mapping, if it has one: what's built in
/// isn't saved. The knob stops driving anything else, as
/// `Targets::bind` does live.
pub fn save_bind(settings: &mut Settings, name: &str, key: MidiKey, target: String) {
    let built_in = built_in_knobs(name).get(&target) == Some(&key);
    let saved = settings.mixer_midi_controllers.entry(name.to_string()).or_default();
    saved.retain(|_, k| *k != key);
    if built_in {
        saved.remove(&target);
    } else {
        saved.insert(target.clone(), key);
    }
    if let Some(cleared) = settings.mixer_midi_cleared.get_mut(name) {
        cleared.remove(&target);
    }
    tidy(settings, name);
}

/// Saves `target` as driven by no knob on controller `name`.
pub fn save_unbind(settings: &mut Settings, name: &str, target: &str) {
    if let Some(saved) = settings.mixer_midi_controllers.get_mut(name) {
        saved.remove(target);
    }
    if built_in_knobs(name).contains_key(target) {
        settings.mixer_midi_cleared.entry(name.to_string()).or_default().insert(target.to_string());
    }
    tidy(settings, name);
}

/// Drops `name`'s entries once there's nothing left in them.
fn tidy(settings: &mut Settings, name: &str) {
    if settings.mixer_midi_controllers.get(name).is_some_and(HashMap::is_empty) {
        settings.mixer_midi_controllers.remove(name);
    }
    if settings.mixer_midi_cleared.get(name).is_some_and(HashSet::is_empty) {
        settings.mixer_midi_cleared.remove(name);
    }
}

/// Takes out of `settings` the copies of built-in mappings odj-mixer
/// used to save (see `Settings.mixer_midi_profile_versions`): a saved
/// knob where it's built in now, or where it was built in once, is
/// dropped — what's left is the user's own. Returns whether anything
/// changed, i.e. whether `settings` needs saving.
pub fn drop_saved_built_in(settings: &mut Settings) -> bool {
    let versions = std::mem::take(&mut settings.mixer_midi_profile_versions);
    for name in versions.keys() {
        let built_in = built_in_knobs(name);
        let was: HashSet<(String, MidiKey)> = (1..=MIXER_PROFILE_VERSION)
            .flat_map(|version| midi_profiles::mixer_knobs_moved(name, version))
            .map(|(deck, control, key)| (deck_target(deck, control), key))
            .collect();
        if let Some(saved) = settings.mixer_midi_controllers.get_mut(name) {
            saved.retain(|target, key| built_in.get(target) != Some(key) && !was.contains(&(target.clone(), *key)));
        }
        tidy(settings, name);
    }
    !versions.is_empty()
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

/// What a knob bound to `target` does instead while the headphone cue
/// button is held, on a controller with one for whichever deck holds its
/// pads (an SMC-PAD's): a deck's Volume its Trim, and the left column's
/// Filter (an odd deck's) the crossfader. `None` for the rest.
fn held_cue_target(target: &str) -> Option<String> {
    let t = parse_target(target)?;
    match t.param {
        Param::Volume => Some(target_key(&Target { input: t.input, param: Param::Trim })),
        Param::Filter if odj_core::audio::deck_number(&t.input.0).is_some_and(|n| n % 2 == 1) => Some(CROSSFADER.to_string()),
        _ => None,
    }
}

/// Where an endless encoder's knob for `target`, at `at`, goes turned
/// `steps`: on by [`ENCODER_STEP`] each, but out of the dead zone round
/// the middle (`Param::in_dead_zone`) in one turn, or it would land back
/// on the middle every time and never leave it.
fn encoder_turn(target: &str, at: f32, steps: f32) -> f32 {
    let t = (at + steps * ENCODER_STEP).clamp(0.0, 1.0);
    match parse_target(target) {
        Some(target) if steps != 0.0 && target.param.in_dead_zone(at) && target.param.in_dead_zone(t) => {
            (64.0 + 2.0 * steps.signum()) / 127.0
        }
        _ => t,
    }
}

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
    // One whose messages are turned into its fixed layout first (see
    // `odj_core::smc_pad`).
    let translator = odj_core::smc_pad::translator(name);
    input.ignore(if online.is_some() {
        midir::Ignore::ActiveSense | midir::Ignore::Time
    } else {
        midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex
    });
    let port = input.find_port_by_id(port_id)?;
    let cues = midi_profiles::cue_buttons(name);
    // One headphone cue button for whichever deck holds the pads (an
    // SMC-PAD's): looked up as it's pressed.
    let cue_follows_holder = midi_profiles::follows_holder(name);
    let holder_name = name.to_string();
    let record = midi_profiles::record_button(name);
    let pages = midi_profiles::page_buttons(name);
    let encoders: HashSet<MidiKey> = midi_profiles::relative_knobs(name).into_iter().collect();
    let sign_bit = midi_profiles::sign_bit_encoders(name);
    // On such a controller, the headphone cue button held: which deck's,
    // and whether a knob's been turned since (see [`held_cue_target`]).
    let mut cue_held: Option<(u8, bool)> = None;
    input
        .connect(
            &port,
            "odj-mixer-in",
            move |_stamp, message, &mut ()| {
                if let Some(online) = &mut online {
                    online.heard(message);
                }
                odj_core::smc_pad::each(&translator, message, |message| {
                    let &[status, cc, value, ..] = message else { return };
                    let key = MidiKey::from_message(status, cc);
                    let (kind, value) = match status & 0xF0 {
                        0x90 => (MessageKind::Note, value),
                        0x80 => (MessageKind::Note, 0),
                        0xB0 => (MessageKind::Cc, value),
                        _ => return,
                    };
                    let holding = |deck: u8| {
                        !cue_follows_holder || holder(&holder_name) == Some(odj_core::smc_hold::Target::Deck(deck))
                    };
                    let mut pressed = cues.iter().filter(|&&(_, k, c)| k == kind && c == key).peekable();
                    if pressed.peek().is_some() {
                        if value == 0 {
                            // Let go: a tap cues, a hold that turned a knob doesn't.
                            if let Some((deck, false)) = cue_held.take() {
                                dispatch(&cue_target(deck), 1.0);
                            }
                        } else if let Some(&(deck, _, _)) = pressed.find(|&&(deck, _, _)| holding(deck)) {
                            if cue_follows_holder {
                                cue_held = Some((deck, false));
                            } else {
                                dispatch(&cue_target(deck), 1.0);
                            }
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
                    let Some(mut target) = targets.get(key) else { return };
                    if let Some((_, turned)) = &mut cue_held
                        && let Some(other) = held_cue_target(&target)
                    {
                        target = other;
                        *turned = true;
                    }
                    let t = if encoders.contains(&key) {
                        let Some(at) = current(&target) else { return };
                        let v = f32::from(if sign_bit { midi_profiles::sign_bit_to_twos_complement(value) } else { value });
                        let steps = if v < 64.0 { v } else { v - 128.0 };
                        encoder_turn(&target, at, steps)
                    } else {
                        value as f32 / 127.0
                    };
                    dispatch(&target, t);
                });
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
    const ZERO: &str = "ZeRO MkII:ZeRO MkII MIDI 2";

    #[test]
    fn a_built_in_controller_has_its_knobs_with_nothing_saved() {
        let settings = Settings::default();
        assert!(knobs(&settings, "nanoKONTROL2:nanoKONTROL2 MIDI 1").is_empty(), "no built-in mapping");
        assert!(!has_knobs(&settings, "nanoKONTROL2:nanoKONTROL2 MIDI 1"));
        let smc = knobs(&settings, "SINCO:SINCO SMC-PAD-Master");
        // Whichever pair of decks holds the pads (decks 1 and 2 with none).
        let [left, right] = odj_core::smc_hold::knob_decks(holder("SINCO:SINCO SMC-PAD-Master"));
        assert_eq!(smc.len(), 10, "a column for each of two decks");
        assert_eq!(smc[&format!("input:odj-deck-{left}#s0-1:high")], cc(36), "knob 7, top left");
        assert_eq!(smc[&format!("input:odj-deck-{right}#s0-1:filter")], cc(31), "knob 2, bottom right");
        assert_eq!(smc[&format!("input:odj-deck-{right}#s0-1:volume")], cc(45), "bank B's top right");
        let inpulse = knobs(&settings, INPULSE);
        assert_eq!(inpulse.len(), 13, "6 knobs on each of 2 decks, and the crossfader");
        assert_eq!(inpulse["input:odj-deck-1#s0-1:volume"], MidiKey::from_message(0xB1, 0));
        assert_eq!(inpulse["input:odj-deck-2#s0-1:high"], MidiKey::from_message(0xB2, 4));
        assert_eq!(inpulse["input:odj-deck-1#s0-1:filter"], MidiKey::from_message(0xB1, 1));
        assert_eq!(inpulse[CROSSFADER], MidiKey::from_message(0xB0, 0));
        let zero = knobs(&settings, ZERO);
        assert_eq!(zero.len(), 15, "6 per deck, the crossfader, the sampler and the master");
        assert_eq!(zero["input:odj-deck-1#s0-1:gain"], cc(58), "the third encoder");
        assert_eq!(zero["input:odj-sampler#s0-1:volume"], cc(19), "deck 1's last fader");
        assert_eq!(zero[MASTER], cc(23), "deck 2's");
    }

    #[test]
    fn only_what_the_user_changes_on_a_built_in_controller_is_saved() {
        let mut settings = Settings::default();
        let volume = "input:odj-deck-1#s0-1:volume";
        let built_in = MidiKey::from_message(0xB1, 0);
        let mine = MidiKey::from_message(0xB1, 77);
        save_bind(&mut settings, INPULSE, built_in, volume.to_string());
        assert!(settings.mixer_midi_controllers.is_empty(), "where it's built in: nothing to save");

        save_bind(&mut settings, INPULSE, mine, volume.to_string());
        assert_eq!(settings.mixer_midi_controllers[INPULSE].len(), 1);
        assert_eq!(knobs(&settings, INPULSE)[volume], mine);

        // Deck 2's high knob mapped to the mic: no longer deck 2's high.
        let high = MidiKey::from_message(0xB2, 4);
        save_bind(&mut settings, INPULSE, high, "input:Mic#s0-1:volume".to_string());
        let now = knobs(&settings, INPULSE);
        assert_eq!(now["input:Mic#s0-1:volume"], high);
        assert!(!now.contains_key("input:odj-deck-2#s0-1:high"));

        save_unbind(&mut settings, INPULSE, CROSSFADER);
        assert!(!knobs(&settings, INPULSE).contains_key(CROSSFADER), "cleared stays cleared");
        save_bind(&mut settings, INPULSE, MidiKey::from_message(0xB0, 0), CROSSFADER.to_string());
        assert!(knobs(&settings, INPULSE).contains_key(CROSSFADER), "and comes back mapped");
        assert!(!settings.mixer_midi_cleared.contains_key(INPULSE), "with nothing left of it");

        save_bind(&mut settings, INPULSE, built_in, volume.to_string());
        save_unbind(&mut settings, INPULSE, "input:Mic#s0-1:volume");
        assert!(settings.mixer_midi_controllers.is_empty(), "all back as built in");
        assert_eq!(knobs(&settings, INPULSE), built_in_knobs(INPULSE));
    }

    #[test]
    fn built_in_mappings_saved_before_come_out_and_the_users_own_stay() {
        let smc = "SINCO:SINCO SMC-PAD-Master";
        let deck = |d: u8, p: &str| format!("input:odj-deck-{d}#s0-1:{p}");
        let mut settings = Settings::default();
        // The SMC-PAD's first layout, deck 1 on knobs 1–4.
        let old = [(1, "high", 30), (1, "mid", 31), (1, "low", 32), (1, "filter", 33), (2, "high", 34), (2, "mid", 35)]
            .into_iter()
            .chain([(2, "low", 36), (2, "filter", 37), (1, "volume", 38), (1, "gain", 39), (2, "volume", 42), (2, "gain", 43)]);
        settings.mixer_midi_controllers.insert(smc.to_string(), old.map(|(d, p, n)| (deck(d, p), cc(n))).collect());
        settings.mixer_midi_profile_versions.insert(smc.to_string(), 5);
        // The Zero's: deck 2's EQ as it was saved before version 4, and
        // the user's own.
        settings.mixer_midi_controllers.insert(
            ZERO.to_string(),
            HashMap::from([
                (deck(2, "high"), cc(12)),
                (deck(2, "volume"), cc(20)),
                (deck(1, "high"), cc(99)),
                ("input:Mic#s0-1:volume".to_string(), cc(19)),
            ]),
        );
        settings.mixer_midi_profile_versions.insert(ZERO.to_string(), 3);
        // Learned by hand, never given a built-in mapping: left alone.
        settings.mixer_midi_controllers.insert("nanoKONTROL2:nanoKONTROL2 MIDI 1".to_string(), HashMap::from([(deck(1, "volume"), cc(0))]));

        assert!(drop_saved_built_in(&mut settings));
        assert!(!settings.mixer_midi_controllers.contains_key(smc), "nothing of its own");
        let zero = &settings.mixer_midi_controllers[ZERO];
        assert_eq!(zero.len(), 2, "deck 1's high and the mic, the user's: {zero:?}");
        assert_eq!(knobs(&settings, ZERO)[&deck(1, "high")], cc(99));
        assert!(!knobs(&settings, ZERO).contains_key("input:odj-sampler#s0-1:volume"), "its fader is the mic's");
        assert_eq!(settings.mixer_midi_controllers["nanoKONTROL2:nanoKONTROL2 MIDI 1"].len(), 1);
        assert!(settings.mixer_midi_profile_versions.is_empty());
        assert!(!drop_saved_built_in(&mut settings), "once");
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
    fn the_headphone_cue_held_makes_volume_trim_and_the_left_filter_the_crossfader() {
        let deck = |n: u8, param| {
            target_key(&Target { input: (odj_core::audio::deck_sink_name(n), odj_core::audio::Route::Stereo(0, 1)), param })
        };
        assert_eq!(held_cue_target(&deck(1, Param::Volume)), Some(deck(1, Param::Trim)));
        assert_eq!(held_cue_target(&deck(4, Param::Volume)), Some(deck(4, Param::Trim)), "either column's");
        assert_eq!(held_cue_target(&deck(1, Param::Filter)).as_deref(), Some(CROSSFADER), "the left column's");
        assert_eq!(held_cue_target(&deck(3, Param::Filter)).as_deref(), Some(CROSSFADER));
        assert_eq!(held_cue_target(&deck(2, Param::Filter)), None, "the right column's stays the filter");
        assert_eq!(held_cue_target(&deck(1, Param::High)), None);
        assert_eq!(held_cue_target(CROSSFADER), None);
    }

    #[test]
    fn an_endless_encoder_leaves_the_middle_of_a_knob_with_one() {
        use crate::routing::Param;
        let low = "input:card#s0-1:low";
        let volume = "input:card#s0-1:volume";
        assert_eq!(parse_target(low).map(|t| t.param), Some(Param::Low));
        // As dispatch and current go round: each turn from where the
        // value's knob is now.
        let turn = |target: &str, at: f32, steps: f32| {
            let param = parse_target(target).unwrap().param;
            param.knob_position(param.knob_value(encoder_turn(target, at, steps)))
        };
        let flat = Param::Low.knob_position(Param::Low.knob_value(0.5));
        let up = turn(low, flat, 1.0);
        assert!(up > flat, "one click off flat: {up}");
        assert_ne!(Param::Low.knob_value(up), Param::Low.knob_value(flat));
        assert!(turn(low, flat, -1.0) < flat, "and the other way");
        assert_eq!(turn(low, up, -1.0), flat, "back to flat");
        let mut at = flat;
        for _ in 0..200 {
            at = turn(low, at, 1.0);
        }
        assert_eq!(at, 1.0, "all the way");
        let v = 64.0 / 127.0;
        assert!((turn(volume, v, 1.0) - 65.0 / 127.0).abs() < 1e-5, "volume: no dead zone to skip");
    }

    #[test]
    fn parse_target_rejects_garbage() {
        assert!(parse_target("nonsense").is_none());
        assert!(parse_target("input:card#s0-1:not-a-param").is_none());
        assert!(parse_target("input:no-route-tag").is_none());
        assert!(parse_target("input:card#x9:volume").is_none());
    }
}
