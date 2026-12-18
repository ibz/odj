//! A DJ controller's level meters, driven from the mix: the master's,
//! and each deck channel's, for a controller with built-in meters
//! (`odj_core::midi_profiles::meters`), and its headphone cue lights. The
//! one picked is the mixer's own controller if it has meters, else the
//! first plugged-in one that has.

use std::time::{Duration, Instant};

use odj_core::audio::{self, Route};
use odj_core::lights::Lights;
use odj_core::midi_profiles::{self, Light, Meter};

use crate::routing::Routing;

/// How often to look again for a controller to show levels on: one
/// plugged in, unplugged or swapped is picked up within this.
const RESCAN: Duration = Duration::from_secs(2);

#[derive(Default)]
pub struct Meters {
    open: Option<Open>,
    scanned_at: Option<Instant>,
}

/// The controller showing levels: its name and port (a replugged one
/// comes back on a new port), its lights, and its meters.
struct Open {
    name: String,
    port: Option<String>,
    lights: Lights,
    meters: Vec<(Meter, u8, u8)>,
    cues: Vec<(u8, Light)>,
}

impl Meters {
    /// Whether there's a controller to show levels on, so the screen
    /// can refresh often enough for meters to move smoothly.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Shows the mix's levels on the controller — call once a frame.
    /// `controller` is the one the mixer's knobs are on, if any.
    pub fn update(&mut self, controller: Option<&str>, routing: &Routing) {
        if self.scanned_at.is_none_or(|at| at.elapsed() >= RESCAN) {
            self.scanned_at = Some(Instant::now());
            let wanted = pick(controller).map(|name| {
                let port = odj_core::midi::port_id_for(&name);
                (name, port)
            });
            if wanted.as_ref().map(|(n, p)| (n.as_str(), p)) != self.open.as_ref().map(|o| (o.name.as_str(), &o.port)) {
                self.open = None; // dark first, should it be the same controller replugged
                self.open = wanted.and_then(|(name, port)| {
                    let lights = Lights::open(&name)?;
                    let meters = midi_profiles::meters(&name);
                    let cues = midi_profiles::cue_lights(&name);
                    Some(Open { name, port, lights, meters, cues })
                });
            }
        }
        let Some(Open { lights, meters, cues, .. }) = &mut self.open else { return };
        for &(deck, light) in cues.iter() {
            lights.show(light, routing.is_cued(&(audio::deck_sink_name(deck), Route::Stereo(0, 1))));
        }
        for &(meter, status, number) in meters.iter() {
            let level = match meter {
                Meter::Master => routing.master_level(),
                Meter::Deck(n) => routing.input_level(&(audio::deck_sink_name(n), Route::Stereo(0, 1))),
            };
            lights.set(status, number, midi_profiles::meter_value(level));
        }
    }
}

/// The controller to show levels on: `controller` if it has meters and
/// is plugged in, else the first plugged-in one with meters.
fn pick(controller: Option<&str>) -> Option<String> {
    let names: Vec<String> =
        odj_core::midi::list_ports().iter().map(|(id, label)| odj_core::midi::stable_name(id, label)).collect();
    let has_meters = |name: &str| !midi_profiles::meters(name).is_empty();
    controller
        .filter(|c| has_meters(c) && names.iter().any(|n| n == c))
        .map(str::to_string)
        .or_else(|| names.into_iter().find(|n| has_meters(n)))
}
