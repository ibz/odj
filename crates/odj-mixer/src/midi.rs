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

/// The crossfader's target key — the one target that isn't an input's.
pub const CROSSFADER: &str = "crossfader";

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
            let (param, version) = match control {
                MixerControl::Volume => (Param::Volume, 1),
                MixerControl::Low => (Param::Low, 1),
                MixerControl::Mid => (Param::Mid, 1),
                MixerControl::High => (Param::High, 1),
                MixerControl::Trim => (Param::Trim, 2),
                MixerControl::Filter => (Param::Filter, 2),
            };
            let input = (odj_core::audio::deck_sink_name(deck), Route::Stereo(0, 1));
            (target_key(&Target { input, param }), (key, version))
        })
        .collect();
    if let Some(key) = midi_profiles::crossfader(name) {
        knobs.insert(CROSSFADER.to_string(), (key, 2));
    }
    knobs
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
    for (target, (key, version)) in built_in_knobs(name) {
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

/// Opens `port_id` — controller `name`'s — calling `dispatch(target,
/// value)` (`value` is `0.0..=1.0`, the Control Change's absolute
/// position) for every CC bound in `targets`, except while [`learn`] is
/// pending, when the next CC is captured for it instead; and
/// `dispatch(cue_target(deck), 1.0)` for each press of one of its
/// headphone cue buttons (`odj_core::midi_profiles::cue_buttons`).
pub fn connect(
    port_id: &str,
    name: &str,
    targets: Arc<Targets>,
    learning: Arc<Learning>,
    dispatch: impl Fn(&str, f32) + Send + 'static,
) -> Option<midir::MidiInputConnection<()>> {
    let mut input = midir::MidiInput::new("odj").ok()?;
    input.ignore(midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex);
    let port = input.find_port_by_id(port_id)?;
    let cues = odj_core::midi_profiles::cue_buttons(name);
    input
        .connect(
            &port,
            "odj-mixer-in",
            move |_stamp, message, &mut ()| {
                let &[status, cc, value, ..] = message else { return };
                if status & 0xF0 == 0x90 && value > 0 {
                    let key = MidiKey::from_message(status, cc);
                    if let Some(&(deck, _)) = cues.iter().find(|(_, k)| *k == key) {
                        dispatch(&cue_target(deck), 1.0);
                    }
                    return;
                }
                if status & 0xF0 != 0xB0 {
                    return;
                }
                let cc = MidiKey::from_message(status, cc);
                if let Some(tx) = learning.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = tx.send(cc);
                    return;
                }
                if let Some(target) = targets.get(cc) {
                    dispatch(&target, value as f32 / 127.0);
                }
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
