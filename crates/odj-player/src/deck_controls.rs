//! Deck controls learned on any MIDI controller: Play, Cue, Sync, the
//! loop buttons, the tempo fader, the jog wheel, the browser and so on —
//! what a known controller (`odj_core::midi_profiles`) has built in,
//! mapped by hand on one odj doesn't know. Settings' MIDI tab opens
//! [`Screen`] with `D` on a device: every control listed, `Enter` to learn
//! one by pressing, turning or moving it, `X` to clear it.
//!
//! Learned controls are kept per deck, then per device
//! (`Settings.player_midi_deck_controls`), so each deck learns its own
//! half of a two-deck controller, and `transport.rs` acts on them along
//! with any built-in ones, a learned one taking the place of a built-in
//! one that sends the same.

use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEventKind, KeyModifiers};
use ratatui::layout::{Alignment, Rect};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph};
use ratatui::{DefaultTerminal, Frame};

use odj_core::memory::{LearnedControl, load_settings, save_settings};
use odj_core::midi::MidiKey;
use odj_core::midi_profiles::{DeckControl, MessageKind};
use odj_core::tui::{AMBER, centered};

const DIM: Color = Color::DarkGray;

/// After capturing a control, learning waits this long and drops whatever
/// else it sends — a fader or wheel moved sends a stream of values, a
/// button its release.
const SETTLE: Duration = Duration::from_millis(300);

/// One control that can be learned: its id in the settings file (never
/// renamed, or what's saved under it is lost), what it's called, and
/// what it does.
pub struct Learnable {
    pub id: &'static str,
    pub label: &'static str,
    pub control: DeckControl,
}

/// Every control that can be learned, in the order Settings lists them.
pub const LEARNABLE: &[Learnable] = &[
    Learnable { id: "play", label: "Play / pause", control: DeckControl::Play },
    Learnable { id: "cue", label: "Cue", control: DeckControl::Cue },
    Learnable { id: "stutter", label: "Play from the cue", control: DeckControl::Stutter },
    Learnable { id: "sync", label: "Sync", control: DeckControl::Sync },
    Learnable { id: "sync_master", label: "Sync master", control: DeckControl::SyncMaster },
    Learnable { id: "tempo", label: "Tempo fader", control: DeckControl::Tempo },
    Learnable { id: "tempo_fine", label: "Fine tempo fader", control: DeckControl::TempoFine },
    Learnable { id: "jog", label: "Jog wheel", control: DeckControl::Jog },
    Learnable { id: "jog_search", label: "Search (jog wheel with Shift)", control: DeckControl::JogSearch },
    Learnable { id: "loop", label: "Loop on / off", control: DeckControl::BeatLoop },
    Learnable { id: "reloop", label: "Reloop / exit", control: DeckControl::Reloop },
    Learnable { id: "loop_in", label: "Loop in", control: DeckControl::LoopIn },
    Learnable { id: "loop_out", label: "Loop out", control: DeckControl::LoopOut },
    Learnable { id: "loop_halve", label: "Loop ½", control: DeckControl::LoopHalve },
    Learnable { id: "loop_double", label: "Loop ×2", control: DeckControl::LoopDouble },
    Learnable { id: "loop_size", label: "Loop size encoder", control: DeckControl::LoopSize },
    Learnable { id: "jump_back", label: "Beatjump back", control: DeckControl::JumpBack },
    Learnable { id: "jump_forward", label: "Beatjump forward", control: DeckControl::JumpForward },
    Learnable { id: "slip", label: "Slip", control: DeckControl::Slip },
    Learnable { id: "quantize", label: "Quantize", control: DeckControl::Quantize },
    Learnable { id: "load", label: "Load (open the browser)", control: DeckControl::Load },
    Learnable { id: "browse", label: "Browse encoder", control: DeckControl::Browse },
    Learnable { id: "browse_push", label: "Browse encoder push", control: DeckControl::BrowsePush },
];

/// What `device` has learned for deck `deck`, by control id.
pub fn load(deck: u8, device: &str) -> HashMap<String, LearnedControl> {
    load_settings().player_midi_deck_controls.remove(&deck).and_then(|mut d| d.remove(device)).unwrap_or_default()
}

/// Saves `learned` as what `device` has learned for deck `deck`, leaving
/// everything else in the settings file as it was.
fn save(deck: u8, device: &str, learned: &HashMap<String, LearnedControl>) -> std::io::Result<()> {
    let mut settings = load_settings();
    let decks = settings.player_midi_deck_controls.entry(deck).or_default();
    if learned.is_empty() {
        decks.remove(device);
    } else {
        decks.insert(device.to_string(), learned.clone());
    }
    if decks.is_empty() {
        settings.player_midi_deck_controls.remove(&deck);
    }
    save_settings(&settings)
}

/// `device`'s learned controls for deck `deck`, as `transport::open` takes them.
pub fn learned(deck: u8, device: &str) -> Vec<(MessageKind, MidiKey, DeckControl)> {
    to_controls(&load(deck, device))
}

fn to_controls(learned: &HashMap<String, LearnedControl>) -> Vec<(MessageKind, MidiKey, DeckControl)> {
    LEARNABLE.iter().filter_map(|l| learned.get(l.id).map(|c| (c.kind, c.key, l.control))).collect()
}

/// The devices with controls learned for deck `deck`, by name.
pub fn devices(deck: u8) -> Vec<String> {
    let mut names: Vec<String> =
        load_settings().player_midi_deck_controls.remove(&deck).unwrap_or_default().into_keys().collect();
    names.sort();
    names
}

/// A control to learn, for the main loop to run (it owns the terminal).
pub struct LearnRequest {
    pub device: String,
    pub port_id: String,
    pub index: usize,
}

/// Settings' list of one device's deck controls.
pub struct Screen {
    pub device: String,
    deck: u8,
    pub selected: usize,
    learned: HashMap<String, LearnedControl>,
}

impl Screen {
    pub fn open(deck: u8, device: String) -> Self {
        let learned = load(deck, &device);
        Self { device, deck, selected: 0, learned }
    }

    /// Handles a key; `Err` with a message to show if it couldn't do
    /// what was asked. `Ok(Some(_))` asks for a control to be learned.
    pub fn key(&mut self, code: KeyCode) -> Result<Option<LearnRequest>, String> {
        match code {
            KeyCode::Up => self.selected = self.selected.saturating_sub(1),
            KeyCode::Down => self.selected = (self.selected + 1).min(LEARNABLE.len() - 1),
            KeyCode::Enter => {
                let port_id = odj_core::midi::port_id_for(&self.device)
                    .ok_or_else(|| format!("MIDI device {} is not connected", self.device))?;
                return Ok(Some(LearnRequest { device: self.device.clone(), port_id, index: self.selected }));
            }
            KeyCode::Char('x' | 'X') | KeyCode::Delete | KeyCode::Backspace => {
                self.set(self.selected, None).map_err(|e| format!("Could not save: {e}"))?;
            }
            _ => {}
        }
        Ok(None)
    }

    /// Sets (or with `None` clears) control `index`, and saves. What it
    /// sends is taken off any other control that had it: one message
    /// only ever does one thing.
    pub fn set(&mut self, index: usize, control: Option<LearnedControl>) -> std::io::Result<()> {
        let id = LEARNABLE[index].id;
        match control {
            Some(c) => {
                self.learned.retain(|_, other| *other != c);
                self.learned.insert(id.to_string(), c);
            }
            None => {
                self.learned.remove(id);
            }
        }
        save(self.deck, &self.device, &self.learned)
    }

    /// What control `index` sends, if it's learned.
    pub fn get(&self, index: usize) -> Option<LearnedControl> {
        self.learned.get(LEARNABLE[index].id).copied()
    }

    pub fn draw(&self, f: &mut Frame, area: Rect) {
        let mut items = vec![ListItem::new(Line::styled(format!("{} · deck {}", self.device, self.deck), Style::new().fg(AMBER).bold()))];
        items.extend(LEARNABLE.iter().enumerate().map(|(i, l)| {
            let sends = match self.get(i) {
                Some(c) => Span::raw(describe(c)),
                None => Span::styled("—", Style::new().fg(DIM)),
            };
            ListItem::new(Line::from(vec![Span::raw(format!("{:<32}", l.label)), sends]))
        }));
        let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
        let mut state = ListState::default().with_selected(Some(self.selected + 1));
        f.render_stateful_widget(list, area, &mut state);
    }
}

/// `note 7 ch2`, `CC 20 ch1`.
pub fn describe(c: LearnedControl) -> String {
    match c.kind {
        MessageKind::Note => format!("note {}", c.key),
        MessageKind::Cc => format!("CC {}", c.key),
    }
}

/// What a message is, for learning: a Note On pressed, or any Control
/// Change. A Note On at 0 (a release) isn't.
fn captured(message: &[u8]) -> Option<LearnedControl> {
    let &[status, number, value, ..] = message else { return None };
    let kind = match status & 0xF0 {
        0x90 if value > 0 => MessageKind::Note,
        0xB0 => MessageKind::Cc,
        _ => return None,
    };
    Some(LearnedControl { kind, key: MidiKey::from_message(status, number) })
}

/// Waits for control `label` to be pressed, turned or moved on `port_id`,
/// and returns what it sends. `Ok(None)` if `Esc`/`Ctrl+C` cancels or the
/// port can't be opened.
pub fn learn(terminal: &mut DefaultTerminal, port_id: &str, label: &str) -> Result<Option<LearnedControl>> {
    let Some(mut input) = midir::MidiInput::new("odj").ok() else { return Ok(None) };
    // A controller whose messages are turned into its fixed layout first
    // (see `odj_core::smc_pad`) is learned in that layout.
    let translator = odj_core::midi::device_slot(port_id).and_then(|(name, _)| odj_core::smc_pad::translator(&name));
    input.ignore(midir::Ignore::ActiveSense | midir::Ignore::Time | midir::Ignore::Sysex);
    let Some(port) = input.find_port_by_id(port_id) else { return Ok(None) };
    let (tx, rx) = mpsc::channel();
    let Ok(_conn) = input.connect(
        &port,
        "odj-deck-learn",
        move |_stamp, message, &mut ()| {
            odj_core::smc_pad::each(&translator, message, |message| {
                if let Some(c) = captured(message) {
                    let _ = tx.send(c);
                }
            });
        },
        (),
    ) else {
        return Ok(None);
    };
    loop {
        terminal.draw(|f| draw_learn(f, label))?;
        if event::poll(Duration::ZERO)?
            && let Event::Key(key) = event::read()?
            && key.kind != KeyEventKind::Release
            && (key.code == KeyCode::Esc || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL)))
        {
            return Ok(None);
        }
        match rx.recv_timeout(Duration::from_millis(30)) {
            Ok(c) => {
                std::thread::sleep(SETTLE);
                while rx.try_recv().is_ok() {}
                return Ok(Some(c));
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return Ok(None),
        }
    }
}

fn draw_learn(f: &mut Frame, label: &str) {
    let area = centered(f.area(), 60, 30);
    f.render_widget(Clear, area);
    let block = Block::bordered()
        .title(" Learn a deck control ")
        .title_bottom(" Esc cancel ")
        .border_style(Style::new().fg(AMBER));
    let text = format!("\n{label}\n\npress, turn or move it on the controller");
    f.render_widget(Paragraph::new(text).alignment(Alignment::Center).style(Style::new().fg(AMBER)).block(block), area);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_learnable_control_has_its_own_id() {
        let mut ids: Vec<&str> = LEARNABLE.iter().map(|l| l.id).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), LEARNABLE.len());
    }

    #[test]
    fn learning_takes_a_note_pressed_or_any_control_change_but_not_a_release() {
        let note = captured(&[0x91, 7, 127]).unwrap();
        assert_eq!((note.kind, note.key), (MessageKind::Note, MidiKey::from_message(0x91, 7)));
        let cc = captured(&[0xB0, 20, 0]).unwrap();
        assert_eq!((cc.kind, cc.key), (MessageKind::Cc, MidiKey::from_message(0xB0, 20)));
        assert!(captured(&[0x91, 7, 0]).is_none(), "a Note On at 0 is a release");
        assert!(captured(&[0x81, 7, 0]).is_none());
        assert!(captured(&[0xE0, 0, 64]).is_none(), "pitch bend isn't learnable");
    }

    #[test]
    fn learned_controls_turn_into_deck_controls() {
        let play = LearnedControl { kind: MessageKind::Note, key: MidiKey::from_message(0x90, 1) };
        let tempo = LearnedControl { kind: MessageKind::Cc, key: MidiKey::from_message(0xB0, 2) };
        let learned = HashMap::from([("play".to_string(), play), ("tempo".to_string(), tempo), ("gone".to_string(), play)]);
        let mut controls = to_controls(&learned);
        controls.sort_by_key(|(_, key, _)| key.number);
        assert_eq!(controls, [(MessageKind::Note, play.key, DeckControl::Play), (MessageKind::Cc, tempo.key, DeckControl::Tempo)]);
    }
}
