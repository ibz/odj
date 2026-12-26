//! Keeping a controller that has to be told it's online (see
//! `crate::midi_profiles::hello`) talking to odj: says hello when opened,
//! and again whenever it says it's gone offline, writing its display
//! each time (it shows its own text otherwise) — the Novation Zero SL
//! MkII hands itself back to Novation's own Automap software now and
//! then. Every odj app reading from it keeps its own: saying hello twice
//! does no harm, and nobody ever says goodbye, so one app quitting
//! doesn't cut the others off.

use crate::midi_profiles;

pub struct Online {
    conn: crate::midi_out::Output,
    hello: &'static [u8],
    offline: &'static [u8],
    /// What its display shows meanwhile (`midi_profiles::idle_display`).
    display: Vec<Vec<u8>>,
}

impl Online {
    /// Says hello to controller `name` (its stable name), if it needs one
    /// and is plugged in.
    pub fn open(name: &str) -> Option<Self> {
        let (hello, offline) = midi_profiles::hello(name)?;
        let conn = crate::midi_out::Output::open(name, "odj-online")?;
        let mut online = Self { conn, hello, offline, display: midi_profiles::idle_display(name) };
        online.say_hello();
        Some(online)
    }

    fn say_hello(&mut self) {
        let _ = self.conn.send(self.hello);
        for msg in &self.display {
            let _ = self.conn.send(msg);
        }
    }

    /// Call with every message heard from the controller: says hello
    /// again if it's just said it's offline.
    pub fn heard(&mut self, message: &[u8]) {
        if message == self.offline {
            self.say_hello();
        }
    }
}
