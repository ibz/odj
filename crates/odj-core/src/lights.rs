//! A controller's lights and meters: a MIDI output connection to it that
//! sends a light's value only when it changes (and once a second anyway,
//! see `RESEND`), so an app can say what every light should show on each
//! frame without flooding the controller.
//! Whatever was lit goes dark again when the connection is dropped, so
//! quitting an app doesn't leave its lights on.

use std::collections::HashMap;

use std::time::{Duration, Instant};

use crate::midi_profiles::Light;

pub struct Lights {
    conn: crate::midi_out::Output,
    /// What each `(status, number)` was last sent, and when.
    sent: HashMap<(u8, u8), (u8, Instant)>,
}

/// How often a light is sent again, changed or not: another app (another
/// deck's odj-player, odj-mixer) can make the controller clear them all —
/// the Zero SL does when one of them tells it it's online — and this
/// one's would otherwise stay dark until they next change.
const RESEND: Duration = Duration::from_secs(1);

impl Lights {
    /// Opens the MIDI output of controller `name` (its stable name, as
    /// `crate::midi::stable_name` gives it — the same as its input's), if
    /// it's plugged in.
    pub fn open(name: &str) -> Option<Self> {
        let conn = crate::midi_out::Output::open(name, "odj-lights")?;
        Some(Self { conn, sent: HashMap::new() })
    }

    /// Sends `value` for `number` on `status`, unless that's what it was
    /// last sent, less than [`RESEND`] ago.
    pub fn set(&mut self, status: u8, number: u8, value: u8) {
        let now = Instant::now();
        if self.sent.get(&(status, number)).is_some_and(|&(v, at)| v == value && now.duration_since(at) < RESEND) {
            return;
        }
        if self.conn.send(&[status, number, value & 0x7F]).is_ok() {
            self.sent.insert((status, number), (value, now));
        }
    }

    /// Lights `light`, or unlights it.
    pub fn show(&mut self, light: Light, on: bool) {
        self.set(light.status, light.number, if on { light.on } else { light.off });
    }
}

impl Drop for Lights {
    fn drop(&mut self) {
        for (&(status, number), &(value, _)) in &self.sent {
            if value != 0 {
                let _ = self.conn.send(&[status, number, 0]);
            }
        }
    }
}
