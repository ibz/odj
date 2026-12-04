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

use odj_core::midi::MidiKey;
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
    }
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
        _ => return None,
    };
    Some(Target { input: parse_device_key(device_part)?, param })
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

/// Opens `port_id`, calling `dispatch(target, value)` (`value` is
/// `0.0..=1.0`, the Control Change's absolute position) for every CC
/// bound in `targets` — except while [`learn`] is pending, when the next
/// CC is captured for it instead.
pub fn connect(
    port_id: &str,
    targets: Arc<Targets>,
    learning: Arc<Learning>,
    dispatch: impl Fn(&str, f32) + Send + 'static,
) -> Option<midir::MidiInputConnection<()>> {
    let mut input = midir::MidiInput::new("odj").ok()?;
    input.ignore(midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex);
    let port = input.find_port_by_id(port_id)?;
    input
        .connect(
            &port,
            "odj-mixer-in",
            move |_stamp, message, &mut ()| {
                let &[status, cc, value, ..] = message else { return };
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
    fn parse_target_rejects_garbage() {
        assert!(parse_target("nonsense").is_none());
        assert!(parse_target("input:card#s0-1:not-a-param").is_none());
        assert!(parse_target("input:no-route-tag").is_none());
        assert!(parse_target("input:card#x9:volume").is_none());
    }
}
