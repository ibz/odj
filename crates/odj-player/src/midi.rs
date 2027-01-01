//! Optional MIDI pads: each pad calls the memory point with its own number
//! (pad 1 → memory 1, in track order), straight there from wherever the
//! playhead is — the same jump `J`/`K` make, minus the stepping. A pad
//! with no memory behind it stores one, as a hot cue pad does: the loop
//! playing, or the playhead. Devices,
//! learning and Settings' MIDI tab are shared with odj-sampler in
//! `odj_core::pad_midi`; this is just odj-player's own part: where its
//! config lives in the shared settings file and what a pad press does.
//!
//! Several decks can run at once, so the device in use is remembered per
//! deck (`Settings.player_midi_last`), and restoring never falls back to
//! "the one known device that's plugged in" — that would hand one
//! controller to every deck. The exception is a controller with built-in
//! pads per deck (`odj_core::midi_profiles`, e.g. a two-deck DJ
//! controller): each deck takes its own pads on it, unasked. Learned pad
//! notes are per deck too (`Settings.player_midi_deck_controllers`) — on
//! a two-deck controller, deck 1's pads aren't deck 2's.

use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use odj_core::memory::{MAX_MEMORIES, load_settings, save_settings};
use odj_core::midi_profiles::{self, PadMode};
use odj_core::pad_midi::{PadConfig, PadHandler, PadMidi};

use crate::engine::Deck;

/// Deck `deck`'s slice of the shared settings file. A deck with no
/// learned pads of its own yet starts from the notes every deck shared
/// before they were per deck — except a controller's with built-in pads,
/// which are per deck by nature (deck 1's would be wrong for deck 2).
pub fn load(deck: u8) -> PadConfig {
    let mut settings = load_settings();
    let controllers = settings.player_midi_deck_controllers.remove(&deck).unwrap_or_else(|| {
        settings.player_midi_controllers.into_iter().filter(|(name, _)| !midi_profiles::is_known(name)).collect()
    });
    let cleared = settings.player_midi_deck_cleared.remove(&deck).unwrap_or_default();
    PadConfig { last: settings.player_midi_last.get(&deck).cloned(), controllers, cleared }
}

/// Saves deck `deck`'s device and learned notes back, leaving every
/// other deck's (and every other app's fields) as they were.
pub fn save(deck: u8, config: &PadConfig) -> std::io::Result<()> {
    let mut settings = load_settings();
    match &config.last {
        Some(name) => settings.player_midi_last.insert(deck, name.clone()),
        None => settings.player_midi_last.remove(&deck),
    };
    settings.player_midi_deck_controllers.insert(deck, config.controllers.clone());
    settings.player_midi_deck_cleared.insert(deck, config.cleared.clone());
    save_settings(&settings)
}

/// What a pad press did, for the app: what to say, and whether it
/// stored a memory (for the app to save the track's memory).
pub struct PadNews {
    pub message: String,
    pub stored: bool,
}

/// A pad press calls its memory point, or with none behind it stores
/// one; the outcome goes down `news` for the app (this runs on the MIDI
/// thread, not the app's).
fn handler(deck: Arc<Mutex<Deck>>, news: Sender<PadNews>) -> PadHandler {
    let news = Mutex::new(news);
    Arc::new(move |pad, down| {
        if !down {
            return;
        }
        // On a controller whose pads change with odj's pad mode, they're
        // memory pads only in Hot Cue mode (the others are `transport.rs`'s).
        // While the Hot Cue button's held, they delete (`transport.rs`).
        let deck_now = deck.lock().unwrap_or_else(|e| e.into_inner());
        if deck_now.pad_mode != PadMode::HotCue || deck_now.pad_delete {
            return;
        }
        // On the second page of pads, pad n is memory n+4 (and on a
        // controller with eight, pads 5–8 are always that page's).
        let (page, i) = midi_profiles::pad_on_page(pad, deck_now.pad_page);
        let pad = i + 4 * page;
        drop(deck_now);
        let news_of = |deck: &mut Deck| {
            if pad < deck.memory_count() {
                let called = deck.call_memory_number(pad);
                return PadNews { message: called.map(|n| format!("Memory {n} called")).unwrap_or_default(), stored: false };
            }
            if !deck.has_track() {
                return PadNews { message: "No track loaded".into(), stored: false };
            }
            let looping = deck.is_looping();
            match deck.store_memory_here() {
                Some(n) if looping => PadNews { message: format!("Loop stored as memory {n}"), stored: true },
                Some(n) => PadNews { message: format!("Memory {n} stored"), stored: true },
                None if deck.memory_count() >= MAX_MEMORIES => {
                    PadNews { message: format!("No room for another memory ({MAX_MEMORIES} at most)"), stored: false }
                }
                None => PadNews { message: "Already in memory".into(), stored: false },
            }
        };
        let news_of = news_of(&mut deck.lock().unwrap_or_else(|e| e.into_inner()));
        if !news_of.message.is_empty() {
            let _ = news.lock().unwrap_or_else(|e| e.into_inner()).send(news_of);
        }
    })
}

/// Deck `deck`'s pad controller, starting from `config`, plus where its
/// pad presses report to. `deck` is `None` before the deck number is
/// known (or in tests): nothing is saved then, and no controller's
/// built-in pads apply (they're per deck).
pub fn pad_midi(deck_handle: Arc<Mutex<Deck>>, deck: Option<u8>, config: PadConfig) -> (PadMidi, Receiver<PadNews>) {
    let (tx, rx) = mpsc::channel();
    let save = Box::new(move |c: &PadConfig| match deck {
        Some(n) => save(n, c),
        None => Ok(()),
    });
    let mut midi = PadMidi::new(config, handler(deck_handle, tx), save);
    if let Some(n) = deck {
        midi = midi.with_built_in(Box::new(move |name| midi_profiles::deck_pads(name, n)));
    }
    (midi, rx)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_empty_pad_stores_a_memory_and_a_full_one_calls_it() {
        use odj_core::memory::TrackMemory;
        use odj_core::track::Track;
        let deck = Arc::new(Mutex::new(Deck::new(48_000)));
        let (tx, rx) = mpsc::channel();
        let press = handler(deck.clone(), tx);
        press(0, true);
        assert_eq!(rx.try_recv().unwrap().message, "No track loaded");
        let track = Track::from_samples("t".into(), "t".into(), None, 48_000, vec![0.0; 48_000 * 4]);
        deck.lock().unwrap().load(Arc::new(track), &TrackMemory::default(), false);

        press(3, true);
        let news = rx.try_recv().unwrap();
        assert_eq!((news.message.as_str(), news.stored), ("Memory 1 stored", true), "any empty pad: the next memory");
        press(3, false);
        assert!(rx.try_recv().is_err(), "a release does nothing");
        press(0, true);
        let news = rx.try_recv().unwrap();
        assert_eq!((news.message.as_str(), news.stored), ("Memory 1 called", false));
        press(1, true);
        assert_eq!(rx.try_recv().unwrap().message, "Already in memory", "the playhead's where memory 1 is");
    }

    #[test]
    fn each_deck_keeps_its_own_device_and_its_own_learned_notes() {
        // Same shared test settings dir as `app.rs`'s own tests (which
        // never unset these either, since tests run concurrently) — deck
        // numbers and device names nothing else uses keep this apart.
        let dir = std::env::temp_dir().join(format!("odj-test-{}", std::process::id()));
        // SAFETY: test-only, same pattern as `app.rs`'s `app()`.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", &dir);
            std::env::set_var("XDG_CONFIG_HOME", &dir);
        }
        let pad = |channel: u8| [Some(odj_core::midi::MidiKey::from_message(0x90 | channel, 36)); odj_core::pad_midi::PADS];
        let mut one = load(201);
        one.last = Some("zzz Pad A".into());
        one.set_pad_notes_for("zzz Pad A".into(), pad(0));
        save(201, &one).unwrap();
        let mut two = load(202);
        assert_eq!(two.last, None, "deck 202 didn't pick a device");
        assert!(!two.controllers.contains_key("zzz Pad A"), "nor sees what deck 201 learned");
        two.last = Some("zzz Pad A".into());
        two.set_pad_notes_for("zzz Pad A".into(), pad(1));
        save(202, &two).unwrap();
        assert_eq!(load(201).pad_notes_for("zzz Pad A"), Some(pad(0)), "same device, each deck its own pads");
        assert_eq!(load(202).pad_notes_for("zzz Pad A"), Some(pad(1)));
        assert_eq!(load(201).last.as_deref(), Some("zzz Pad A"));
    }

    #[test]
    fn a_deck_without_its_own_pads_starts_from_the_old_shared_ones_but_never_a_built_in_controllers() {
        let dir = std::env::temp_dir().join(format!("odj-test-{}", std::process::id()));
        // SAFETY: test-only, same pattern as `app.rs`'s `app()`.
        unsafe {
            std::env::set_var("XDG_DATA_HOME", &dir);
            std::env::set_var("XDG_CONFIG_HOME", &dir);
        }
        let note = odj_core::midi::MidiKey::any_channel(36);
        let mut settings = load_settings();
        settings.player_midi_controllers.insert("zzz Legacy Pad".into(), [(0, note)].into());
        settings.player_midi_controllers.insert("DJControl Inpulse 500:zzz".into(), [(0, note)].into());
        save_settings(&settings).unwrap();
        let config = load(203);
        assert_eq!(config.pad_notes_for("zzz Legacy Pad").map(|n| n[0]), Some(Some(note)));
        assert!(!config.controllers.contains_key("DJControl Inpulse 500:zzz"), "built-in pads are per deck: not seeded");
    }
}
