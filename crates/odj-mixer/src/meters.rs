//! A DJ controller's level meters, driven from the mix: the master's,
//! and each deck channel's, for a controller with built-in meters
//! (`odj_core::midi_profiles::meters`), its headphone cue lights, and its
//! encoder rings showing each deck's trim and level, and lights showing
//! the master level. The
//! one picked is the mixer's own controller if it has meters, else the
//! first plugged-in one that has.

use std::time::{Duration, Instant};

use odj_core::audio::{self, Route};
use odj_core::lights::Lights;
use odj_core::midi_profiles::{self, Light, Meter, Ring, RingLight};

use crate::routing::{Param, Routing};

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
    /// Its encoder rings showing a deck's trim, or its level.
    trims: Vec<(u8, RingLight)>,
    levels: Vec<(u8, RingLight)>,
    /// Its light showing the mix is being recorded.
    record: Option<Light>,
    /// Its lights showing the master clipping (see
    /// `midi_profiles::clip_lights`), and until when they stay lit.
    clip: Vec<Light>,
    clipped_until: Option<Instant>,
}

/// How long the master's clip light stays lit after a clip, so a brief
/// one is seen.
const CLIP_HOLD: Duration = Duration::from_secs(1);

impl Meters {
    /// Whether there's a controller to show levels on, so the screen
    /// can refresh often enough for meters to move smoothly.
    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    /// Shows the mix's levels on the controller — call once a frame.
    /// `controller` is the one the mixer's knobs are on, if any;
    /// `recording`, whether the mix is being recorded.
    pub fn update(&mut self, controller: Option<&str>, routing: &Routing, recording: bool) {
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
                    let rings = |which| {
                        midi_profiles::rings(&name)
                            .into_iter()
                            .filter(|&(ring, _, _)| ring == which)
                            .map(|(_, deck, out)| (deck, out))
                            .collect()
                    };
                    let (trims, levels) = (rings(Ring::Trim), rings(Ring::Level));
                    let record = midi_profiles::record_light(&name);
                    let clip = midi_profiles::clip_lights(&name);
                    Some(Open { name, port, lights, meters, cues, trims, levels, record, clip, clipped_until: None })
                });
            }
        }
        let Some(Open { lights, meters, cues, trims, levels, record, clip, clipped_until, .. }) = &mut self.open else {
            return;
        };
        if !clip.is_empty() {
            let now = Instant::now();
            if routing.master_level() >= midi_profiles::CLIP_LEVEL {
                *clipped_until = Some(now + CLIP_HOLD);
            }
            let on = clipped_until.is_some_and(|until| now < until);
            for &light in clip.iter() {
                lights.show(light, on);
            }
        }
        for &(deck, ring) in levels.iter() {
            let level = routing.input_level(&(audio::deck_sink_name(deck), Route::Stereo(0, 1)));
            lights.set(ring.status, ring.style_cc, ring.style_value());
            lights.set(ring.status, ring.value_cc, level_ring(level));
        }
        if let Some(light) = record {
            lights.show(*light, recording);
        }
        for &(deck, ring) in trims.iter() {
            let trim = routing.get_param(&(audio::deck_sink_name(deck), Route::Stereo(0, 1)), Param::Trim);
            lights.set(ring.status, ring.style_cc, ring.style_value());
            lights.set(ring.status, ring.value_cc, trim.map_or(0, trim_ring));
        }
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

/// A level ring's value for a peak `level`: on the controller meters'
/// scale (see `midi_profiles::meter_value`), dark for silence.
fn level_ring(level: f32) -> u8 {
    let t = f64::from(midi_profiles::meter_value(level).saturating_sub(5)) / 122.0;
    if t <= 0.0 { 0 } else { RingLight::value(t) }
}

/// A Trim ring's value for a trim of `db`: the middle light at 0 dB.
fn trim_ring(db: f32) -> u8 {
    let (min, _, max) = Param::Trim.range();
    RingLight::value(f64::from((db - min) / (max - min)))
}

/// The controller to show levels on: `controller` if it has meters (or
/// headphone cue lights) and is plugged in, else the first plugged-in one
/// with them.
fn pick(controller: Option<&str>) -> Option<String> {
    let names: Vec<String> =
        odj_core::midi::list_ports().iter().map(|(id, label)| odj_core::midi::stable_name(id, label)).collect();
    let has_meters = |name: &str| {
        !midi_profiles::meters(name).is_empty()
            || !midi_profiles::cue_lights(name).is_empty()
            || !midi_profiles::rings(name).is_empty()
            || midi_profiles::record_light(name).is_some()
            || !midi_profiles::clip_lights(name).is_empty()
    };
    controller
        .filter(|c| has_meters(c) && names.iter().any(|n| n == c))
        .map(str::to_string)
        .or_else(|| names.into_iter().find(|n| has_meters(n)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_trim_ring_lights_from_the_middle() {
        assert_eq!(trim_ring(0.0), 6);
        assert_eq!(trim_ring(-12.0), 1);
        assert_eq!(trim_ring(12.0), 11);
    }

    #[test]
    fn the_level_ring_is_dark_in_silence_and_full_at_0_db() {
        assert_eq!(level_ring(0.0), 0);
        assert_eq!(level_ring(1.0), 11);
        assert_eq!(level_ring(10f32.powf(-21.0 / 20.0)), 6, "-21 dB: halfway");
    }
}
