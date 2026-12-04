//! MIDI input port listing and picking, shared by odj-player and
//! odj-sampler — each app wires the actual messages (note pads, CC knobs)
//! itself; this just lists what's available and lets the user pick one, or
//! skip.
//!
//! A port id (e.g. an ALSA client:port number) is just a connection-order
//! number that can change across a replug, so anything an app wants to
//! remember about a *device* (not just a session) should key off its
//! stable name instead — see [`device_slot`].

use std::fmt;

use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::style::{Color, Style};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState};

use crate::tui::{AMBER, centered};

/// One control on a controller: the note or CC number it sends, and the
/// MIDI channel it sends it on (`0..=15`, the status byte's low nibble).
/// Many controllers reuse the same numbers on a different channel per
/// deck (a Hercules Inpulse sends both decks' volume faders as CC 0, on
/// channels 2 and 3), so the number alone isn't enough to tell them apart.
///
/// `channel: None` matches the number on any channel: that's what every
/// mapping saved before channels were recorded means (they were stored
/// as a bare number), and it keeps meaning exactly that until relearned.
/// Anything learned now records its channel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(from = "MidiKeyRepr", into = "MidiKeyRepr")]
pub struct MidiKey {
    pub channel: Option<u8>,
    pub number: u8,
}

impl MidiKey {
    /// The key for an incoming message: `number` on the channel in
    /// `status`'s low nibble.
    pub fn from_message(status: u8, number: u8) -> Self {
        Self { channel: Some(status & 0x0F), number }
    }

    /// `number` on any channel — a legacy, pre-channel mapping.
    pub fn any_channel(number: u8) -> Self {
        Self { channel: None, number }
    }

    /// The keys a map should try, most specific first, for an incoming
    /// message keyed `self` (see [`Self::from_message`]): its own exact
    /// channel, then the same number on any channel. Looking up both
    /// keeps a legacy mapping working while a channel-specific one, if
    /// also there, wins.
    pub fn lookups(self) -> [MidiKey; 2] {
        [self, Self::any_channel(self.number)]
    }
}

/// `4` for a legacy any-channel key, `4 ch2` otherwise — channels shown
/// 1-based, as controller manuals (and MIDI itself, by convention) number
/// them, not as the 0-based nibble stored.
impl fmt::Display for MidiKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.channel {
            Some(ch) => write!(f, "{} ch{}", self.number, ch + 1),
            None => write!(f, "{}", self.number),
        }
    }
}

/// How a [`MidiKey`] is saved: a bare number for an any-channel key (the
/// shape every mapping had before channels were recorded, so old settings
/// files still read, and a legacy key round-trips unchanged), an object
/// with its channel otherwise.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(untagged)]
enum MidiKeyRepr {
    Legacy(u8),
    Full { channel: u8, number: u8 },
}

impl From<MidiKeyRepr> for MidiKey {
    fn from(repr: MidiKeyRepr) -> Self {
        match repr {
            MidiKeyRepr::Legacy(number) => Self::any_channel(number),
            MidiKeyRepr::Full { channel, number } => Self { channel: Some(channel & 0x0F), number },
        }
    }
}

impl From<MidiKey> for MidiKeyRepr {
    fn from(key: MidiKey) -> Self {
        match key.channel {
            Some(channel) => Self::Full { channel, number: key.number },
            None => Self::Legacy(key.number),
        }
    }
}

/// Available MIDI input ports as `(id, display name)` — the id is what a
/// connection and [`device_slot`] use; it stays valid across runs
/// (backend-dependent), unlike a plain index into this list.
pub fn list_ports() -> Vec<(String, String)> {
    let Ok(input) = midir::MidiInput::new("odj") else { return Vec::new() };
    input.ports().iter().filter_map(|p| input.port_name(p).ok().map(|name| (p.id(), name))).collect()
}

/// `port_id`'s stable name, with its connection-order suffix removed —
/// confirmed by reading midir's ALSA backend source, `list_ports`'s display
/// name always ends in literally " {id}" (it's appended deliberately, to
/// keep same-named devices visually distinct in a list), so a straight
/// `strip_suffix` recovers the name as the device itself reports it, with
/// nothing connection-order-dependent left in it.
pub fn stable_name(id: &str, name: &str) -> String {
    name.strip_suffix(&format!(" {id}")).unwrap_or(name).to_string()
}

/// The current port id of the first currently-connected port named
/// `name` (its own stable name, ignoring any connection-order suffix)
/// — the inverse of [`stable_name`], for restoring a remembered
/// device by name rather than its own (replug-unstable) id. `None` if
/// nothing currently connected has that name.
pub fn port_id_for(name: &str) -> Option<String> {
    list_ports().into_iter().find(|(id, n)| stable_name(id, n) == name).map(|(id, _)| id)
}

/// `port_id`'s stable name, and its slot: how many *other* currently
/// connected ports share that same stable name and sort before it. Two
/// identical controllers plugged in together get slots 0 and 1 under their
/// shared name, so each keeps its own entry in whatever an app remembers
/// per device; a single controller keeps slot 0 across replugs even though
/// its port id (and the raw display name's suffix) changes. `None` if
/// `port_id` isn't currently connected.
pub fn device_slot(port_id: &str) -> Option<(String, usize)> {
    let ports = list_ports();
    let name = stable_name(port_id, &ports.iter().find(|(id, _)| id == port_id)?.1);
    let slot = ports
        .iter()
        .take_while(|(id, _)| id != port_id)
        .filter(|(id, n)| stable_name(id, n) == name)
        .count();
    Some((name, slot))
}

/// Lists available MIDI inputs and lets the user pick one, or skip —
/// unlike the (mandatory) audio output picker, there's always a
/// reasonable "no MIDI" outcome, so this returns `Ok(None)` rather than
/// ending the program: no ports found, or the user backed out.
/// `selected_id` (a previously-saved port, if any) decides which row starts
/// highlighted.
pub fn pick_midi_input(terminal: &mut DefaultTerminal, selected_id: Option<&str>) -> Result<Option<String>> {
    let ports = list_ports();
    if ports.is_empty() {
        return Ok(None);
    }
    let mut selected = selected_id.and_then(|id| ports.iter().position(|(pid, _)| pid == id)).unwrap_or(0);
    loop {
        terminal.draw(|f| draw_midi_picker(f, &ports, selected))?;
        let Event::Key(key) = event::read()? else { continue };
        if key.kind == KeyEventKind::Release {
            continue;
        }
        match key.code {
            KeyCode::Up => selected = selected.saturating_sub(1),
            KeyCode::Down => selected = (selected + 1).min(ports.len() - 1),
            KeyCode::Enter => return Ok(Some(ports[selected].0.clone())),
            KeyCode::Char('c') if key.modifiers.contains(KeyModifiers::CONTROL) => return Ok(None),
            KeyCode::Esc | KeyCode::Char('q' | 'Q' | 'n' | 'N') => return Ok(None),
            _ => {}
        }
    }
}

fn draw_midi_picker(f: &mut Frame, ports: &[(String, String)], selected: usize) {
    let area = centered(f.area(), 70, 50);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" MIDI input (optional) ")
        .title_bottom(" ↑↓ select  Enter use  Esc/N skip  Ctrl+C quit ")
        .border_style(Style::new().fg(AMBER));
    let items: Vec<ListItem> = ports.iter().map(|(_, name)| ListItem::new(name.as_str())).collect();
    let list = List::new(items).block(block).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(selected));
    f.render_stateful_widget(list, area, &mut state);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn midi_key_reads_legacy_numbers_and_round_trips_both_shapes() {
        let legacy: MidiKey = serde_json::from_str("4").unwrap();
        assert_eq!(legacy, MidiKey::any_channel(4), "a pre-channel mapping matches any channel");
        assert_eq!(serde_json::to_string(&legacy).unwrap(), "4", "and is saved back unchanged");

        let learned = MidiKey::from_message(0xB2, 4);
        assert_eq!(learned, MidiKey { channel: Some(2), number: 4 });
        let json = serde_json::to_string(&learned).unwrap();
        assert_eq!(json, r#"{"channel":2,"number":4}"#);
        assert_eq!(serde_json::from_str::<MidiKey>(&json).unwrap(), learned);
    }

    #[test]
    fn midi_key_lookups_try_the_exact_channel_before_any_channel() {
        let incoming = MidiKey::from_message(0x96, 0);
        assert_eq!(incoming.lookups(), [MidiKey { channel: Some(6), number: 0 }, MidiKey::any_channel(0)]);
    }

    #[test]
    fn midi_key_displays_channels_one_based() {
        assert_eq!(MidiKey::from_message(0xB1, 0).to_string(), "0 ch2");
        assert_eq!(MidiKey::any_channel(7).to_string(), "7");
    }

    #[test]
    fn stable_name_strips_only_the_trailing_connection_order_suffix() {
        assert_eq!(stable_name("24:0", "Some Pad 24:0"), "Some Pad");
        assert_eq!(stable_name("24:0", "Some Pad"), "Some Pad", "no suffix to strip");
        assert_eq!(stable_name("24:0", "24:0 Some Pad"), "24:0 Some Pad", "only a trailing suffix counts");
    }

    #[test]
    #[ignore = "needs a real ALSA sequencer; exercises list_ports against two virtual ports"]
    fn device_slot_tells_identical_names_apart() {
        use midir::os::unix::VirtualOutput;

        // Two virtual ports sharing a name — including the client name,
        // which `port_name` folds in too — standing in for two identical
        // physical controllers plugged in at once (same make and model
        // reports the same client and port name both times).
        let _a = midir::MidiOutput::new("odj-core-test-twin").unwrap().create_virtual("odj-core-test-twin").unwrap();
        let _b = midir::MidiOutput::new("odj-core-test-twin").unwrap().create_virtual("odj-core-test-twin").unwrap();

        let ports = list_ports();
        let mut twins = ports.iter().filter(|(_, name)| name.contains("odj-core-test-twin"));
        let (id_a, _) = twins.next().expect("first virtual twin visible");
        let (id_b, _) = twins.next().expect("second virtual twin visible");

        let (name_a, slot_a) = device_slot(id_a).expect("a connected port resolves");
        let (name_b, slot_b) = device_slot(id_b).expect("a connected port resolves");
        assert_eq!(name_a, name_b, "both report the same name");
        assert_ne!(slot_a, slot_b, "but each gets its own slot under that name");
    }

    #[test]
    #[ignore = "needs a real ALSA sequencer; exercises list_ports against a virtual port"]
    fn port_id_for_finds_a_connected_ports_id_by_its_stable_name() {
        use midir::os::unix::VirtualOutput;

        let _p = midir::MidiOutput::new("odj-core-test-single").unwrap().create_virtual("odj-core-test-single").unwrap();
        let (id, name) = list_ports().into_iter().find(|(_, n)| n.contains("odj-core-test-single")).expect("virtual port visible");
        let stable = stable_name(&id, &name);
        assert_eq!(port_id_for(&stable), Some(id));
        assert_eq!(port_id_for("not a real controller"), None);
    }
}
