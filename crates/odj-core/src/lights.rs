//! A controller's lights and meters: a MIDI output connection to it that
//! sends a light's value only when it changes, so an app can say what
//! every light should show on each frame without flooding the controller.
//! Whatever was lit goes dark again when the connection is dropped, so
//! quitting an app doesn't leave its lights on.

use std::collections::HashMap;

use crate::midi_profiles::Light;

pub struct Lights {
    conn: midir::MidiOutputConnection,
    /// What each `(status, number)` was last sent.
    sent: HashMap<(u8, u8), u8>,
}

impl Lights {
    /// Opens the MIDI output of controller `name` (its stable name, as
    /// `crate::midi::stable_name` gives it — the same as its input's), if
    /// it's plugged in.
    pub fn open(name: &str) -> Option<Self> {
        let output = midir::MidiOutput::new("odj").ok()?;
        let port = output.ports().into_iter().find(|p| {
            output.port_name(p).is_ok_and(|label| crate::midi::stable_name(&p.id(), &label) == name)
        })?;
        let conn = output.connect(&port, "odj-lights").ok()?;
        Some(Self { conn, sent: HashMap::new() })
    }

    /// Sends `value` for `number` on `status`, unless that's what it was
    /// last sent.
    pub fn set(&mut self, status: u8, number: u8, value: u8) {
        if self.sent.get(&(status, number)) == Some(&value) {
            return;
        }
        if self.conn.send(&[status, number, value & 0x7F]).is_ok() {
            self.sent.insert((status, number), value);
        }
    }

    /// Lights `light`, or unlights it.
    pub fn show(&mut self, light: Light, on: bool) {
        self.set(light.status, light.number, if on { light.on } else { light.off });
    }
}

impl Drop for Lights {
    fn drop(&mut self) {
        for (&(status, number), &value) in &self.sent {
            if value != 0 {
                let _ = self.conn.send(&[status, number, 0]);
            }
        }
    }
}
