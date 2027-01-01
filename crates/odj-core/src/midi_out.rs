//! A MIDI output to a controller, found by its stable name: what its
//! lights, its display and its hello are sent on. The M-VAVE SMC-PAD's
//! pads only light by its own protocol: a Note On to one of its pads
//! (see `crate::smc_pad::PAD_NOTE`) sets that pad's colour there instead.

use std::sync::Arc;

pub enum Output {
    Midi(midir::MidiOutputConnection),
    SmcPad(Arc<crate::smc_pad::Device>),
}

impl Output {
    /// Opens the MIDI output of controller `name` (its stable name, as
    /// `crate::midi::stable_name` gives it — the same as its input's), as
    /// connection `label`, if it's plugged in.
    pub fn open(name: &str, label: &str) -> Option<Self> {
        if let Some(device) = crate::smc_pad::Device::for_port(name) {
            return Some(Self::SmcPad(device));
        }
        let output = midir::MidiOutput::new("odj").ok()?;
        let port = output.ports().into_iter().find(|p| {
            output.port_name(p).is_ok_and(|port_label| crate::midi::stable_name(&p.id(), &port_label) == name)
        })?;
        let conn = output.connect(&port, label).ok()?;
        Some(Self::Midi(conn))
    }

    pub fn send(&mut self, message: &[u8]) -> Result<(), midir::SendError> {
        match self {
            Self::Midi(conn) => conn.send(message),
            Self::SmcPad(device) => {
                use crate::smc_pad::{PAD_NOTE, PAD_STATUS, PADS};
                if let &[status, note, value] = message
                    && status & 0xEF == PAD_STATUS & 0xEF
                    && (PAD_NOTE..PAD_NOTE + PADS as u8).contains(&note)
                {
                    let value = if status & 0xF0 == 0x80 { 0 } else { value };
                    device.set_colour(usize::from(note - PAD_NOTE), value);
                }
                Ok(())
            }
        }
    }
}
