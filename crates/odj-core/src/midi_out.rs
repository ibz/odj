//! A MIDI output to a controller, found by its stable name: what its
//! lights, its display and its hello are sent on.

pub struct Output {
    conn: midir::MidiOutputConnection,
}

impl Output {
    /// Opens the MIDI output of controller `name` (its stable name, as
    /// `crate::midi::stable_name` gives it — the same as its input's), as
    /// connection `label`, if it's plugged in.
    pub fn open(name: &str, label: &str) -> Option<Self> {
        let output = midir::MidiOutput::new("odj").ok()?;
        let port = output.ports().into_iter().find(|p| {
            output.port_name(p).is_ok_and(|port_label| crate::midi::stable_name(&p.id(), &port_label) == name)
        })?;
        let conn = output.connect(&port, label).ok()?;
        Some(Self { conn })
    }

    pub fn send(&mut self, message: &[u8]) -> Result<(), midir::SendError> {
        self.conn.send(message)
    }
}
