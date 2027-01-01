//! Which player deck an M-VAVE SMC-PAD's pads are controlling (see
//! `crate::smc_pad`): one at a time, the pad's `<` and `>` moving them to
//! the deck before or after. odj-sampler isn't one of them: it has the
//! pads on Pad Bank's bank B, whichever deck has bank A's, and never
//! holds a marker here. The apps are separate
//! processes, so they agree through `crate::control`'s markers, which go
//! away with the process holding them, crash included:
//!
//! - `smc-pad-<pad>~<target>`: this app ([`Target`]) is listening to the
//!   pad and can take it.
//! - `smc-pad-<pad>.<target>`: the pad is that app's. Its own process
//!   holds it; on `<` or `>`, the app holding the pad holds one naming
//!   the next app instead, which then holds its own, after which the one
//!   naming it on its behalf is let go.
//!
//! A marker naming an app that isn't listening counts for nothing. A pad
//! nobody holds goes to the first deck listening that no other pad is
//! controlling; the same two at once keep the first.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crate::control::{self, Control};

/// An app an SMC-PAD can control: a deck through this module, the
/// sampler on bank B without it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Target {
    /// Player deck n (1–4).
    Deck(u8),
    Sampler,
}

impl Target {
    fn name(self) -> String {
        match self {
            Self::Deck(n) => format!("deck-{n}"),
            Self::Sampler => "sampler".to_string(),
        }
    }

    fn parse(name: &str) -> Option<Self> {
        match name {
            "sampler" => Some(Self::Sampler),
            _ => name.strip_prefix("deck-")?.parse().ok().map(Self::Deck),
        }
    }
}

/// The two decks whose knobs are live while `holder` holds the pad:
/// the pair it's in (decks 1 and 2, 3 and 4, …), and decks 1 and 2 while
/// nobody holds it.
pub fn knob_decks(holder: Option<Target>) -> [u8; 2] {
    match holder {
        Some(Target::Deck(n)) if n > 0 => {
            let first = (n - 1) / 2 * 2 + 1;
            [first, first + 1]
        }
        _ => [1, 2],
    }
}

/// What this process is, as far as an SMC-PAD goes: `None` (odj-mixer)
/// follows the pads without ever taking one.
static ME: Mutex<Option<Target>> = Mutex::new(None);

/// Says what this process is (see [`Target`]), once it knows.
pub fn set_target(target: Option<Target>) {
    *ME.lock().unwrap_or_else(|e| e.into_inner()) = target;
}

/// What this process is, if it can take a pad.
pub fn target() -> Option<Target> {
    *ME.lock().unwrap_or_else(|e| e.into_inner())
}

const PREFIX: &str = "smc-pad-";

fn listening_role(pad: usize, target: Target) -> String {
    format!("{PREFIX}{pad}~{}", target.name())
}

fn holding_role(pad: usize, target: Target) -> String {
    format!("{PREFIX}{pad}.{}", target.name())
}

/// The markers there are, as one look at them.
#[derive(Debug, Default)]
struct Seen {
    /// `(pad, target)`, for each app listening to each pad.
    listening: Vec<(usize, Target)>,
    /// `(pad, target, pid)`: who holds a marker giving a pad to a target.
    holding: Vec<(usize, Target, u32)>,
}

impl Seen {
    fn look(dir: &Path) -> Self {
        let mut seen = Self::default();
        for (role, pid) in control::running_in(dir, PREFIX) {
            let Some(rest) = role.strip_prefix(PREFIX) else { continue };
            if let Some((pad, target)) = rest.split_once('~')
                && let (Ok(pad), Some(target)) = (pad.parse(), Target::parse(target))
            {
                seen.listening.push((pad, target));
            } else if let Some((pad, target)) = rest.split_once('.')
                && let (Ok(pad), Some(target)) = (pad.parse(), Target::parse(target))
            {
                seen.holding.push((pad, target, pid));
            }
        }
        seen
    }

    fn listens(&self, pad: usize, target: Target) -> bool {
        self.listening.contains(&(pad, target))
    }

    /// Which deck controls pad `pad`, if any.
    fn holder(&self, pad: usize) -> Option<Target> {
        self.holding
            .iter()
            .filter(|&&(p, t, _)| p == pad && t != Target::Sampler && self.listens(p, t))
            .map(|&(_, t, _)| t)
            .min()
    }

    /// The decks listening to pad `pad` that no other pad controls, in
    /// order.
    fn free(&self, pad: usize) -> Vec<Target> {
        let mut pads: Vec<usize> = self.holding.iter().map(|&(p, ..)| p).collect();
        pads.dedup();
        let taken: Vec<Target> = pads.into_iter().filter(|&p| p != pad).filter_map(|p| self.holder(p)).collect();
        let mut free: Vec<Target> =
            self.listening
                .iter()
                .filter(|&&(p, t)| p == pad && t != Target::Sampler && !taken.contains(&t))
                .map(|&(_, t)| t)
                .collect();
        free.sort();
        free.dedup();
        free
    }
}

/// Who controls pad `pad` (0 the first SMC-PAD plugged in), if anyone.
pub fn holder(pad: usize) -> Option<Target> {
    Seen::look(&control::default_dir()).holder(pad)
}

/// This process's markers for one pad: see the module's doc.
pub struct Hold {
    /// Where the markers are.
    dir: PathBuf,
    pad: usize,
    listening: Option<(Target, Control)>,
    holding: HashMap<Target, Control>,
}

impl Hold {
    pub fn new(pad: usize) -> Self {
        Self::new_in(control::default_dir(), pad)
    }

    fn new_in(dir: PathBuf, pad: usize) -> Self {
        Self { dir, pad, listening: None, holding: HashMap::new() }
    }

    fn mark(&self, role: &str) -> Option<Control> {
        Control::open_in(&self.dir, role).ok()
    }

    /// Brings this process's markers up to date with the others', and
    /// says whether the pad is this process's now.
    pub fn tick(&mut self) -> bool {
        // odj-sampler takes no part: see the module's doc.
        let me = target().filter(|&t| t != Target::Sampler);
        if self.listening.as_ref().map(|(t, _)| *t) != me {
            self.listening = me.and_then(|t| Some((t, self.mark(&listening_role(self.pad, t))?)));
        }
        let Some(me) = me else {
            self.holding.clear();
            return false;
        };
        let seen = Seen::look(&self.dir);
        let pid = std::process::id();
        // Those this process handed the pad to: let go once they hold it
        // themselves, or aren't listening.
        self.holding.retain(|&t, _| {
            t == me
                || (seen.listens(self.pad, t)
                    && !seen.holding.iter().any(|&(p, held, by)| p == self.pad && held == t && by != pid))
        });
        let holder = seen.holder(self.pad).or_else(|| seen.free(self.pad).first().copied());
        if holder == Some(me) {
            if !self.holding.contains_key(&me)
                && let Some(marker) = self.mark(&holding_role(self.pad, me))
            {
                self.holding.insert(me, marker);
            }
            true
        } else {
            self.holding.remove(&me);
            false
        }
    }

    /// Hands the pad to the app before this one (`forward` false) or
    /// after it, skipping those another pad controls — if this process
    /// has it, and there's another to hand it to. Returns who has it now.
    pub fn step(&mut self, forward: bool) -> Option<Target> {
        let me = target().filter(|&t| t != Target::Sampler)?;
        if !self.holding.contains_key(&me) {
            return None;
        }
        let mut order = Seen::look(&self.dir).free(self.pad);
        if !order.contains(&me) {
            order.push(me);
            order.sort();
        }
        let at = order.iter().position(|&t| t == me)?;
        let next = order[(at + if forward { 1 } else { order.len() - 1 }) % order.len()];
        if next != me {
            let marker = self.mark(&holding_role(self.pad, next))?;
            self.holding.insert(next, marker);
            self.holding.remove(&me);
        }
        Some(next)
    }

    /// Which app holds the pad, as the markers say.
    pub fn holder(&self) -> Option<Target> {
        Seen::look(&self.dir).holder(self.pad)
    }

    /// Whether a deck other than this app is listening to the pad, to
    /// take it once this one lets go.
    pub fn others_listening(&self) -> bool {
        let me = target();
        Seen::look(&self.dir).listening.iter().any(|&(p, t)| p == self.pad && Some(t) != me)
    }

    /// Lets go of every marker: the pad's gone.
    pub fn release(&mut self) {
        self.listening = None;
        self.holding.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn seen(listening: &[(usize, Target)], holding: &[(usize, Target, u32)]) -> Seen {
        Seen { listening: listening.to_vec(), holding: holding.to_vec() }
    }

    const D1: Target = Target::Deck(1);
    const D2: Target = Target::Deck(2);
    const S: Target = Target::Sampler;

    #[test]
    fn the_knobs_are_the_holders_pair_of_decks() {
        assert_eq!(knob_decks(Some(Target::Deck(1))), [1, 2]);
        assert_eq!(knob_decks(Some(Target::Deck(2))), [1, 2]);
        assert_eq!(knob_decks(Some(Target::Deck(3))), [3, 4]);
        assert_eq!(knob_decks(Some(Target::Deck(4))), [3, 4]);
        assert_eq!(knob_decks(Some(Target::Sampler)), [1, 2]);
        assert_eq!(knob_decks(None), [1, 2]);
    }

    #[test]
    fn targets_have_names_and_decks_come_first() {
        assert_eq!(Target::parse(&D2.name()), Some(D2));
        assert_eq!(Target::parse(&S.name()), Some(S));
        assert_eq!(Target::parse("deck-x"), None);
        assert!(Target::Deck(4) < S);
    }

    #[test]
    fn a_pad_is_held_only_by_an_app_listening_to_it() {
        let s = seen(&[(0, D1), (0, D2)], &[(0, S, 7), (0, D2, 8)]);
        assert_eq!(s.holder(0), Some(D2), "the sampler isn't listening");
        assert_eq!(seen(&[(0, D1)], &[(0, D2, 8)]).holder(0), None, "deck 2 quit");
        assert_eq!(seen(&[(0, D1), (0, D2)], &[(0, D2, 8), (0, D1, 9)]).holder(0), Some(D1), "two at once: the first");
        assert_eq!(seen(&[(0, S)], &[(0, S, 7)]).holder(0), None, "the sampler's on bank B: it never holds");
    }

    #[test]
    fn another_pads_app_is_skipped() {
        let s = seen(&[(0, D1), (0, D2), (0, S), (1, D1), (1, D2)], &[(1, D1, 5)]);
        assert_eq!(s.free(0), [D2], "pad 1 has deck 1; the sampler's on bank B");
        assert_eq!(s.free(1), [D1, D2], "its own counts");
    }

    #[test]
    fn holding_and_handing_over_through_real_markers() {
        // One process, so as one app at a time; markers of its own, apart
        // from any odj running.
        let dir = std::env::temp_dir().join(format!("odj-smc-hold-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let holder = |pad| Seen::look(&dir).holder(pad);
        set_target(Some(D1));
        let mut hold = Hold::new_in(dir.clone(), 0);
        assert!(hold.tick(), "the only one listening: takes it");
        assert_eq!(holder(0), Some(D1));
        // Deck 2 isn't listening: nothing to hand to.
        assert_eq!(hold.step(true), Some(D1));
        let _deck2 = Control::open_in(&dir, &listening_role(0, D2)).unwrap();
        assert_eq!(hold.step(true), Some(D2));
        assert!(!hold.tick(), "deck 2's now");
        assert_eq!(holder(0), Some(D2));
        hold.release();
        assert_eq!(holder(0), None, "the marker made for deck 2 goes with this process");

        // odj-sampler, on bank B: never holds, nor is stepped to.
        set_target(Some(S));
        let mut sampler = Hold::new_in(dir.clone(), 0);
        assert!(!sampler.tick(), "nobody holds bank A, but it isn't the sampler's");
        assert_eq!(sampler.step(true), None);
        set_target(Some(D1));
        let mut hold = Hold::new_in(dir.clone(), 0);
        let _old_sampler = Control::open_in(&dir, &listening_role(0, S)).unwrap();
        assert!(hold.tick());
        assert_eq!(hold.step(false), Some(D2), "back from deck 1: round to the last deck, not the sampler");
        hold.release();
        set_target(None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
