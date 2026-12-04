//! Deck actions shared by the keys (`app.rs`) and a DJ controller's
//! buttons (`transport.rs`): each does what its key does to the deck and
//! returns what it has to say about it, for whoever's showing statuses.

use crate::engine::{Deck, LoopEdge};
use odj_core::link;

/// `F`: sync on or off.
pub fn toggle_sync(deck: &mut Deck) -> &'static str {
    match deck.toggle_sync() {
        Some(true) => "Sync on",
        Some(false) => "Sync off, the tempo stays",
        None => "Sync needs a beat grid (tap the BPM with A)",
    }
}

/// `Shift+F`: makes this deck the one synced decks follow.
pub fn claim_master(deck: &mut Deck) -> &'static str {
    if deck.claim_master(link::now()) {
        "Master: synced decks follow this one"
    } else {
        "The master needs a beat grid (tap the BPM with A)"
    }
}

/// `Z`: slip on or off.
pub fn toggle_slip(deck: &mut Deck) -> &'static str {
    if deck.toggle_slip() { "Slip on" } else { "Slip off" }
}

/// `Q`: quantize on or off for this track — not while synced, which
/// needs it on.
pub fn toggle_quantize(deck: &mut Deck) -> &'static str {
    if deck.is_synced() {
        return "Quantize stays on while synced, so the deck stays in phase";
    }
    match deck.toggle_quantize() {
        Some(true) => "Quantize on for this track",
        Some(false) => "Quantize off for this track",
        None => "Quantize needs a beat grid (tap the BPM with A)",
    }
}

/// `L`: a beat loop of the loop size, or out of the loop — saying so if
/// there's no beat grid to make one on.
pub fn beat_loop(deck: &mut Deck) -> Option<&'static str> {
    (!deck.beat_loop()).then_some("Auto loops need a beat grid (tap the BPM with A)")
}

/// `I`: loop in — saying so if that started adjusting the in point.
pub fn loop_in(deck: &mut Deck) -> Option<&'static str> {
    deck.loop_in();
    adjusting(deck)
}

/// `O`: loop out — saying so if that started adjusting the out point.
pub fn loop_out(deck: &mut Deck) -> Option<&'static str> {
    deck.loop_out();
    adjusting(deck)
}

fn adjusting(deck: &Deck) -> Option<&'static str> {
    match deck.loop_adjusting()? {
        LoopEdge::In => Some("Loop in adjust: , / . or the jog wheel move the in point (Shift: ×10), I to finish"),
        LoopEdge::Out => Some("Loop out adjust: , / . or the jog wheel move the out point (Shift: ×10), O to finish"),
    }
}
