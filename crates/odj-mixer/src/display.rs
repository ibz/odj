//! A controller's display (see `odj_core::display`), written by
//! odj-mixer: each deck's half from what that odj-player deck sends, with
//! the mixer's own controls on that deck's channel — EQ, Filter, Volume
//! and Trim — merged in. The controller is the mixer's own if it has a
//! display, else the first plugged-in one that has.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use odj_core::audio::{self, Route};
use odj_core::display::{Cell, DeckView, Receiver, Row};
use odj_core::midi_profiles;

use crate::routing::{Param, Routing};

/// How often to look again for a controller with a display.
const RESCAN: Duration = Duration::from_secs(2);
/// A deck not heard from for this long, in seconds, is gone from the
/// display.
const DECK_TIMEOUT: f64 = 1.0;
/// How often the display's written even if nothing changed: the
/// controller may have put its own text up meanwhile (the Zero SL MkII
/// does whenever it hands itself back to Automap).
const REFRESH: Duration = Duration::from_secs(1);

/// Page button presses not yet acted on, back negative (see
/// `crate::dispatch`): set on the MIDI thread, read by the next frame.
pub static PAGE_STEPS: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(0);

/// How long a page's name shows when it's turned to.
const PAGE_NAME_SECS: f64 = 1.5;

/// What the display shows while nothing's been touched.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Page {
    /// Each deck: its pad mode over the top buttons, and how it's playing.
    #[default]
    Decks,
    /// Each deck's artist and title.
    Tracks,
    /// Each deck's channel: EQ and Filter, Volume, Trim and cue.
    Mixer,
}

impl Page {
    const ALL: [Page; 3] = [Page::Decks, Page::Tracks, Page::Mixer];

    fn name(self) -> &'static str {
        match self {
            Page::Decks => "DECKS",
            Page::Tracks => "TRACKS",
            Page::Mixer => "MIXER",
        }
    }

    /// `steps` pages on, going round.
    fn step(self, steps: i32) -> Page {
        let i = Self::ALL.iter().position(|&p| p == self).unwrap_or(0) as i32;
        Self::ALL[(i + steps).rem_euclid(Self::ALL.len() as i32) as usize]
    }
}

#[derive(Default)]
pub struct Display {
    page: Page,
    /// When the page was last turned, on the `odj_core::link::now` clock.
    paged_at: Option<f64>,
    receiver: Option<Receiver>,
    views: HashMap<u8, (DeckView, f64)>,
    open: Option<Open>,
    scanned_at: Option<Instant>,
}

struct Open {
    name: String,
    port: Option<String>,
    conn: odj_core::midi_out::Output,
    sent: Vec<Vec<u8>>,
    sent_at: Instant,
}

impl Display {
    pub fn new() -> Self {
        Self { receiver: Receiver::open().ok(), ..Self::default() }
    }

    /// Writes the display — call once a frame. `controller` is the one
    /// the mixer's knobs are on, if any; `recording`, how long the mix
    /// has been recorded for, if it is.
    pub fn update(&mut self, controller: Option<&str>, routing: &Routing, recording: Option<Duration>) {
        let now = odj_core::link::now();
        if let Some(receiver) = &self.receiver {
            while let Some(view) = receiver.recv() {
                self.views.insert(view.deck, (view, now));
            }
        }
        self.views.retain(|_, (_, at)| now - *at < DECK_TIMEOUT);
        if self.scanned_at.is_none_or(|at| at.elapsed() >= RESCAN) {
            self.scanned_at = Some(Instant::now());
            let wanted = pick(controller).map(|name| {
                let port = odj_core::midi::port_id_for(&name);
                (name, port)
            });
            if wanted.as_ref().map(|(n, p)| (n.as_str(), p)) != self.open.as_ref().map(|o| (o.name.as_str(), &o.port)) {
                self.open = wanted.and_then(|(name, port)| Some(Open { conn: connect(&name)?, name, port, sent: Vec::new(), sent_at: Instant::now() }));
            }
        }
        let steps = PAGE_STEPS.swap(0, std::sync::atomic::Ordering::Relaxed);
        if steps != 0 {
            self.page = self.page.step(steps);
            self.paged_at = Some(now);
        }
        let Some(open) = &mut self.open else { return };
        let page = self.page;
        let halves = [1, 2].map(|deck| {
            let (mine, touch) = mixer_cells(deck, routing);
            let view = self.views.get(&deck).map(|(v, _)| v);
            match page {
                Page::Decks => odj_core::display::half(deck, view, &mine, touch, now),
                page => odj_core::display::touched_half(view, &mine, touch, now)
                    .unwrap_or_else(|| page_half(page, deck, view, &mine, routing)),
            }
        });
        let mut lines = [halves[0][0].clone() + &halves[1][0], halves[0][1].clone() + &halves[1][1]];
        if self.paged_at.is_some_and(|at| now - at < PAGE_NAME_SECS) {
            let names: Vec<String> = Page::ALL
                .iter()
                .map(|&p| if p == page { format!("[{}]", p.name()) } else { p.name().to_string() })
                .collect();
            lines[0] = odj_core::display::fit(&format!("PAGE  {}", names.join("  ")), 2 * odj_core::display::HALF);
        }
        if let Some(elapsed) = recording {
            lines[0] = with_recording(&lines[0], elapsed);
        }
        let messages = midi_profiles::display_lines(&open.name, &lines);
        if messages != open.sent || open.sent_at.elapsed() >= REFRESH {
            for msg in &messages {
                let _ = open.conn.send(msg);
            }
            open.sent = messages;
            open.sent_at = Instant::now();
        }
    }
}

/// Deck `deck`'s half on `page` (not [`Page::Decks`], which is the
/// deck's own), with `mine`, the mixer's controls on its channel.
fn page_half(page: Page, deck: u8, view: Option<&DeckView>, mine: &[Cell], routing: &Routing) -> [String; 2] {
    use odj_core::display::{COLUMN, HALF, ascii, fit};
    match page {
        Page::Tracks => match view.and_then(|v| v.track.as_ref()) {
            Some((artist, title)) => [fit(&ascii(artist), HALF), fit(&ascii(title), HALF)],
            None => [fit(&format!("Deck {deck}"), HALF), fit("no track", HALF)],
        },
        _ => {
            let value = |row, column| {
                mine.iter().find(|c| c.row == row && c.column == column).map_or(String::new(), |c| c.value.clone())
            };
            let cell = |text: String| fit(&text, COLUMN - 1) + " ";
            let top: String = ["L", "M", "H", "F"]
                .iter()
                .enumerate()
                .map(|(i, name)| cell(format!("{name}{}", value(Row::Pots, i as u8))))
                .collect();
            let cued = routing.is_cued(&(audio::deck_sink_name(deck), Route::Stereo(0, 1)));
            let bottom = [
                format!("V{}", value(Row::Faders, 0)),
                format!("T{}", value(Row::Encoders, 2)),
                if cued { "PFL".to_string() } else { String::new() },
                String::new(),
            ]
            .into_iter()
            .map(cell)
            .collect();
            [top, bottom]
        }
    }
}

/// `top` with how long the mix has been recorded for in its last column.
fn with_recording(top: &str, elapsed: Duration) -> String {
    let secs = elapsed.as_secs();
    let rec = odj_core::display::fit(&format!("REC {}:{:02}", secs / 60, secs % 60), odj_core::display::COLUMN);
    top.chars().take(2 * odj_core::display::HALF - odj_core::display::COLUMN).collect::<String>() + &rec
}

fn connect(name: &str) -> Option<odj_core::midi_out::Output> {
    odj_core::midi_out::Output::open(name, "odj-display")
}

/// The controller to write: `controller` if it has a display and is
/// plugged in, else the first plugged-in one with one.
fn pick(controller: Option<&str>) -> Option<String> {
    let names: Vec<String> =
        odj_core::midi::list_ports().iter().map(|(id, label)| odj_core::midi::stable_name(id, label)).collect();
    controller
        .filter(|c| midi_profiles::has_display(c) && names.iter().any(|n| n == c))
        .map(str::to_string)
        .or_else(|| names.into_iter().find(|n| midi_profiles::has_display(n)))
}

/// Where each of the mixer's controls is in a deck's half of the
/// display, as on the Zero SL MkII: the pots are High, Mid, Low and
/// Filter, the first fader Volume, the third encoder Trim.
fn place(param: Param) -> (Row, u8, &'static str) {
    match param {
        Param::High => (Row::Pots, 2, "HIGH"),
        Param::Mid => (Row::Pots, 1, "MID"),
        Param::Low => (Row::Pots, 0, "LOW"),
        Param::Filter => (Row::Pots, 3, "FILTER"),
        Param::Volume => (Row::Faders, 0, "VOLUME"),
        Param::Trim => (Row::Encoders, 2, "TRIM"),
    }
}

/// The mixer's controls on deck `deck`'s channel, and the row last
/// touched on it.
fn mixer_cells(deck: u8, routing: &Routing) -> (Vec<Cell>, Option<(Row, f64)>) {
    let key = (audio::deck_sink_name(deck), Route::Stereo(0, 1));
    let mut cells: Vec<Cell> = Param::ALL
        .into_iter()
        .map(|param| {
            let (row, column, label) = place(param);
            let value = routing.get_param(&key, param).map(|v| value_text(param, v)).unwrap_or_default();
            Cell { row, column, label: label.into(), value }
        })
        .collect();
    let mut touch = routing.midi_touched(&key).map(|(param, at)| (place(param).0, at));
    // The last fader: on the Zero, odj-sampler's volume under deck 1 and
    // the master volume under deck 2 (`midi_profiles::sampler_volume`).
    let (label, value, at) = if deck == 1 {
        let sampler = (audio::sampler_sink_name().to_string(), Route::Stereo(0, 1));
        let touched = routing.midi_touched(&sampler).filter(|&(p, _)| p == Param::Volume).map(|(_, at)| at);
        let value = routing.get_param(&sampler, Param::Volume).map(|v| value_text(Param::Volume, v)).unwrap_or_default();
        ("SAMPLER", value, touched)
    } else {
        ("MASTER", value_text(Param::Volume, routing.master()), routing.master_touched())
    };
    cells.push(Cell { row: Row::Faders, column: 3, label: label.into(), value });
    if let Some(at) = at
        && touch.is_none_or(|(_, last)| at > last)
    {
        touch = Some((Row::Faders, at));
    }
    (cells, touch)
}

/// How a parameter's value reads, in at most 8 characters.
fn value_text(param: Param, v: f32) -> String {
    match param {
        Param::Volume => format!("{:.0}%", v * 100.0),
        Param::Low | Param::Mid | Param::High | Param::Trim => {
            if v.abs() < 0.05 {
                "0dB".into()
            } else {
                format!("{v:+.1}dB")
            }
        }
        Param::Filter if v.abs() < 0.005 => "OFF".into(),
        Param::Filter => format!("{} {:.0}%", if v < 0.0 { "LP" } else { "HP" }, v.abs() * 100.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_fit_a_column() {
        assert_eq!(value_text(Param::Volume, 0.8), "80%");
        assert_eq!(value_text(Param::High, -26.0), "-26.0dB");
        assert_eq!(value_text(Param::Mid, 0.01), "0dB");
        assert_eq!(value_text(Param::Trim, 2.5), "+2.5dB");
        assert_eq!(value_text(Param::Filter, 0.0), "OFF");
        assert_eq!(value_text(Param::Filter, -0.4), "LP 40%");
        for param in Param::ALL {
            let (min, _, max) = param.range();
            assert!(value_text(param, min).len() <= 8 && value_text(param, max).len() <= 8, "{param:?}");
        }
    }

    #[test]
    fn the_page_buttons_go_round_three_pages() {
        assert_eq!(Page::Decks.step(1), Page::Tracks);
        assert_eq!(Page::Decks.step(-1), Page::Mixer);
        assert_eq!(Page::Mixer.step(1), Page::Decks);
    }

    #[test]
    fn the_tracks_and_mixer_pages() {
        let routing = Routing::default();
        let view = DeckView {
            deck: 1,
            idle: [String::new(), String::new()],
            cells: Vec::new(),
            touched: None,
            track: Some(("Röyksopp".into(), "Eple".into())),
        };
        let tracks = page_half(Page::Tracks, 1, Some(&view), &[], &routing);
        assert_eq!(tracks[0].trim_end(), "Royksopp");
        assert_eq!(tracks[1].trim_end(), "Eple");
        assert_eq!(page_half(Page::Tracks, 2, None, &[], &routing)[1].trim_end(), "no track");

        let mine = [
            Cell { row: Row::Pots, column: 0, label: "LOW".into(), value: "+2.0dB".into() },
            Cell { row: Row::Faders, column: 0, label: "VOLUME".into(), value: "80%".into() },
        ];
        let mixer = page_half(Page::Mixer, 1, Some(&view), &mine, &routing);
        assert_eq!(mixer[0], "L+2.0dB  M        H        F        ");
        assert!(mixer[1].starts_with("V80%     T"));
        assert_eq!(mixer[1].len(), odj_core::display::HALF);
    }

    #[test]
    fn a_recording_shows_in_the_top_lines_last_column() {
        let top = format!("{:72}", "x");
        let line = with_recording(&top, Duration::from_secs(754));
        assert_eq!(line.len(), 72);
        assert!(line.ends_with("REC 12:34"), "{line}");
        assert!(line.starts_with('x'));
    }

    #[test]
    fn a_knob_turned_on_a_deck_shows_its_row() {
        let routing = Routing::default();
        let (cells, touch) = mixer_cells(1, &routing);
        assert_eq!(cells.len(), 7, "the channel's 6, and the sampler's fader");
        assert_eq!(touch, None, "nothing turned yet");
        assert!(cells.iter().any(|c| c.row == Row::Encoders && c.column == 2 && c.label == "TRIM"));
        assert!(cells.iter().any(|c| c.row == Row::Faders && c.column == 3 && c.label == "SAMPLER"));
        let mut routing = routing;
        routing.set_master(0.5);
        routing.note_master_touch();
        let (cells, touch) = mixer_cells(2, &routing);
        assert!(cells.iter().any(|c| c.label == "MASTER" && c.value == "50%"));
        assert_eq!(touch.map(|(row, _)| row), Some(Row::Faders), "the master fader moved: deck 2's half shows it");
    }
}
