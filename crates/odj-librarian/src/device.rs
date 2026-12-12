//! Talking to a MicroFreak over MIDI, request by request.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

use crate::microfreak::{self as mf, Header, Identity, Preset};

/// How long to wait for a reply.
const TIMEOUT: Duration = Duration::from_secs(2);
const IDENTITY_TIMEOUT: Duration = Duration::from_millis(800);
/// Rests between requests, and after a whole preset — as Elektroid
/// does: the MicroFreak drops requests that come too quickly.
const REST: Duration = Duration::from_millis(5);
const REST_LONG: Duration = Duration::from_millis(30);

/// Whether a MIDI port is a MicroFreak's.
fn is_microfreak(name: &str) -> bool {
    name.contains("MicroFreak")
}

/// Whether a MicroFreak's MIDI port is there right now.
pub fn present() -> bool {
    odj_core::midi::list_ports().iter().any(|(_, name)| is_microfreak(name))
}

/// Why a MicroFreak that's plugged in couldn't be opened.
#[derive(Debug)]
pub enum OpenError {
    /// It doesn't answer (yet): still booting, most likely. Worth trying
    /// again shortly.
    NotReady,
    /// It answered, but can't be used — why.
    Unusable(String),
}

pub struct Device {
    out: MidiOutputConnection,
    _input: MidiInputConnection<()>,
    rx: Receiver<Vec<u8>>,
    seq: u8,
    pub firmware: String,
}

impl Device {
    /// Opens the MicroFreak, if one's plugged in, and checks it is one,
    /// with firmware 5.
    pub fn open() -> Result<Option<Device>, OpenError> {
        // Its ports appear one by one, and its MIDI only answers once it's
        // booted: until then, not ready.
        let mut input = MidiInput::new("odj-librarian").map_err(|_| OpenError::NotReady)?;
        input.ignore(Ignore::ActiveSense | Ignore::Time);
        let output = MidiOutput::new("odj-librarian").map_err(|_| OpenError::NotReady)?;
        let Some(in_port) = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| is_microfreak(&n))) else {
            return Ok(None);
        };
        let out_port = output
            .ports()
            .into_iter()
            .find(|p| output.port_name(p).is_ok_and(|n| is_microfreak(&n)))
            .ok_or(OpenError::NotReady)?;
        let (tx, rx) = mpsc::channel();
        let input = input
            .connect(
                &in_port,
                "odj-librarian-in",
                move |_, msg, _| {
                    if msg.first() == Some(&0xf0) {
                        let _ = tx.send(msg.to_vec());
                    }
                },
                (),
            )
            .map_err(|_| OpenError::NotReady)?;
        let out = output.connect(&out_port, "odj-librarian-out").map_err(|_| OpenError::NotReady)?;
        let mut device = Device { out, _input: input, rx, seq: 0, firmware: String::new() };
        device.firmware = device.handshake()?;
        Ok(Some(device))
    }

    /// Checks what's connected, returning its firmware version. Just after
    /// booting, a MicroFreak only answers once asked for a preset first.
    fn handshake(&mut self) -> Result<String, OpenError> {
        let id = match self.identity() {
            Some(id) if id.is_microfreak() => id,
            _ => {
                let _ = self.exchange_within(mf::OP_PRESET, &mf::preset_payload(0, 0), IDENTITY_TIMEOUT);
                thread::sleep(REST_LONG);
                self.identity().ok_or(OpenError::NotReady)?
            }
        };
        if !id.is_microfreak() {
            return Err(OpenError::Unusable("this isn't a MicroFreak".into()));
        }
        if id.version[0] != 5 {
            return Err(OpenError::Unusable(format!("firmware {} — odj-librarian needs firmware 5", id.firmware())));
        }
        Ok(id.firmware())
    }

    fn identity(&mut self) -> Option<Identity> {
        self.drain();
        self.out.send(&mf::IDENTITY_REQUEST).ok()?;
        let deadline = Instant::now() + IDENTITY_TIMEOUT;
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match self.rx.recv_timeout(left) {
                Ok(msg) => {
                    if let Some(id) = Identity::parse(&msg) {
                        return Some(id);
                    }
                }
                Err(_) => return None,
            }
        }
        None
    }

    /// Drops whatever arrived unasked.
    fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }

    /// Sends `op` and waits for the reply, which must be `expect` with a
    /// payload `len` long.
    fn ask(&mut self, op: u8, payload: &[u8], expect: &[u8], len: usize) -> Result<Vec<u8>> {
        let (got, data) = self.exchange(op, payload)?;
        if !expect.contains(&got) || data.len() != len {
            bail!("the MicroFreak answered {got:#04x} with {} bytes, not {:#04x} with {len}", data.len(), expect[0]);
        }
        Ok(data)
    }

    /// Sends `op` and waits for whatever reply.
    fn exchange(&mut self, op: u8, payload: &[u8]) -> Result<(u8, Vec<u8>)> {
        self.exchange_within(op, payload, TIMEOUT)
    }

    fn exchange_within(&mut self, op: u8, payload: &[u8], timeout: Duration) -> Result<(u8, Vec<u8>)> {
        self.drain();
        let msg = mf::request(self.seq, op, payload);
        self.seq = (self.seq + 1) % 0x80;
        self.out.send(&msg).map_err(|e| anyhow!("sending to the MicroFreak: {e}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_default();
            let msg = match self.rx.recv_timeout(left) {
                Ok(msg) => msg,
                Err(RecvTimeoutError::Timeout) => bail!("the MicroFreak didn't answer"),
                Err(RecvTimeoutError::Disconnected) => bail!("the MicroFreak went away"),
            };
            let Some((got, data)) = mf::reply(&msg) else { continue };
            return Ok((got, data.to_vec()));
        }
    }

    /// Preset `slot`'s header (0-based).
    pub fn header(&mut self, slot: u16) -> Result<Header> {
        let data = self.ask(mf::OP_PRESET, &mf::preset_payload(slot, 0), &[mf::OP_HEADER], mf::HEADER_LEN)?;
        thread::sleep(REST);
        Header::parse(&data).context("a short header")
    }

    /// Preset `slot` whole (0-based). An Init one has no data to read.
    pub fn preset(&mut self, slot: u16) -> Result<Preset> {
        self.preset_with(slot, &mut |_| {})
    }

    /// [`Self::preset`], calling `progress` with how many of its parts
    /// have come so far after each.
    pub fn preset_with(&mut self, slot: u16, progress: &mut dyn FnMut(usize)) -> Result<Preset> {
        let header = self.header(slot)?;
        let mut data = Vec::new();
        if !header.is_init() {
            self.ask(mf::OP_PRESET, &mf::preset_payload(slot, 1), &[mf::OP_DATA_READY], 0)?;
            thread::sleep(REST);
            data.reserve(mf::PARTS * mf::PART_LEN);
            for i in 0..mf::PARTS {
                let expect = if i == mf::PARTS - 1 { mf::OP_LAST_PART } else { mf::OP_PART };
                data.extend(self.ask(mf::OP_NEXT_PART, &[0], &[expect], mf::PART_LEN)?);
                progress(i + 1);
                thread::sleep(REST);
            }
        }
        thread::sleep(REST_LONG);
        Ok(Preset { header, data })
    }

    /// Writes `preset` into `slot` (0-based), replacing what's there,
    /// calling `progress` with how many of its parts have gone so far
    /// after each.
    pub fn upload(&mut self, slot: u16, preset: &Preset, progress: &mut dyn FnMut(usize)) -> Result<()> {
        let ack = [mf::OP_NEXT_PART];
        self.ask(mf::OP_HEADER, &preset.header.for_slot(slot), &ack, 0)?;
        thread::sleep(REST);
        self.ask(mf::OP_HEADER, &mf::preset_payload(slot, 1), &ack, 0)?;
        thread::sleep(REST);
        self.ask(mf::OP_DATA_READY, &[], &ack, 0)?;
        thread::sleep(REST);
        let parts = preset.data.chunks(mf::PART_LEN).count();
        for (i, part) in preset.data.chunks(mf::PART_LEN).enumerate() {
            let op = if i == parts - 1 { mf::OP_LAST_PART } else { mf::OP_PART };
            // Elektroid doesn't look at what these are answered with.
            self.exchange(op, part)?;
            progress(i + 1);
            thread::sleep(REST);
        }
        thread::sleep(REST_LONG);
        Ok(())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::sync::{Arc, Mutex};

    /// What the fake remembers: presets written to it, and the transfer
    /// under way.
    #[derive(Default)]
    pub struct Fake {
        /// Still booting: answers nothing.
        pub asleep: bool,
        written: std::collections::HashMap<usize, ([u8; mf::HEADER_LEN], Vec<u8>)>,
        /// Reading: the preset being read, and the next part.
        reading: (usize, usize),
        /// Writing: the slot, its header, and the data so far.
        writing: Option<(usize, [u8; mf::HEADER_LEN], Vec<u8>)>,
        parts_read: usize,
    }

    impl Fake {
        /// Preset `slot`: as written, or else preset 2 an Init one and every
        /// other named after its slot, its data counting up.
        fn preset(&self, slot: usize) -> ([u8; mf::HEADER_LEN], Vec<u8>) {
            if let Some(p) = self.written.get(&slot) {
                return p.clone();
            }
            let name = format!("Slot {slot}");
            let mut h = [0u8; mf::HEADER_LEN];
            h[3] = if slot == 2 { 0x08 } else { 0 };
            h[10] = 3;
            h[12..12 + name.len()].copy_from_slice(name.as_bytes());
            let data = if slot == 2 { Vec::new() } else { (0..mf::PARTS * mf::PART_LEN).map(|i| (i / mf::PART_LEN % 128) as u8).collect() };
            (h, data)
        }

        /// The answer to `msg`, if any: op and payload.
        fn answer(&mut self, msg: &[u8]) -> Option<(u8, Vec<u8>)> {
            let (op, payload) = mf::reply(msg)?;
            let slot_of = |bank: u8, n: u8| (usize::from(bank) << 7) | usize::from(n);
            let ack = Some((mf::OP_NEXT_PART, Vec::new()));
            match (op, payload) {
                (mf::OP_PRESET, &[bank, n, 0]) => Some((mf::OP_HEADER, self.preset(slot_of(bank, n)).0.to_vec())),
                (mf::OP_PRESET, &[bank, n, 1]) => {
                    self.reading = (slot_of(bank, n), 0);
                    Some((mf::OP_DATA_READY, Vec::new()))
                }
                (mf::OP_NEXT_PART, _) => {
                    let (slot, i) = self.reading;
                    self.reading.1 += 1;
                    self.parts_read += 1;
                    let data = self.preset(slot).1;
                    let op = if i == mf::PARTS - 1 { mf::OP_LAST_PART } else { mf::OP_PART };
                    Some((op, data.get(i * mf::PART_LEN..(i + 1) * mf::PART_LEN)?.to_vec()))
                }
                (mf::OP_HEADER, header) if header.len() == mf::HEADER_LEN => {
                    self.writing = Some((slot_of(header[0], header[1]), header.try_into().ok()?, Vec::new()));
                    ack
                }
                (mf::OP_HEADER, &[_, _, 1]) | (mf::OP_DATA_READY, _) => ack,
                (mf::OP_PART | mf::OP_LAST_PART, part) => {
                    let (slot, header, mut data) = self.writing.take()?;
                    data.extend_from_slice(part);
                    if op == mf::OP_LAST_PART {
                        self.written.insert(slot, (header, data));
                    } else {
                        self.writing = Some((slot, header, data));
                    }
                    ack
                }
                _ => None,
            }
        }
    }

    /// Answers like a MicroFreak on firmware 5, on virtual ports named
    /// "Fake MicroFreak" — see [`Fake`].
    pub fn fake_microfreak() -> (MidiInputConnection<()>, Arc<Mutex<Fake>>) {
        use midir::os::unix::{VirtualInput, VirtualOutput};
        let out = Mutex::new(MidiOutput::new("Fake MicroFreak").unwrap().create_virtual("Fake MicroFreak").unwrap());
        let fake = Arc::new(Mutex::new(Fake::default()));
        let state = fake.clone();
        let input = MidiInput::new("Fake MicroFreak")
            .unwrap()
            .create_virtual(
                "Fake MicroFreak",
                move |_, msg, _| {
                    if state.lock().unwrap().asleep {
                        return;
                    }
                    let mut out = out.lock().unwrap();
                    if msg == mf::IDENTITY_REQUEST {
                        let _ = out.send(&[0xf0, 0x7e, 0x7f, 0x06, 0x02, 0x00, 0x20, 0x6b, 0x06, 0x00, 0x06, 0x01, 5, 0, 1, 2, 0xf7]);
                        return;
                    }
                    let Some((op, payload)) = state.lock().unwrap().answer(msg) else { return };
                    let mut r = vec![0xf0, 0x00, 0x20, 0x6b, 0x07, 0x01, msg[6], payload.len() as u8, op];
                    r.extend_from_slice(&payload);
                    r.push(0xf7);
                    let _ = out.send(&r);
                },
                (),
            )
            .unwrap();
        (input, fake)
    }

    #[test]
    #[ignore = "needs a real ALSA sequencer; talks to a fake MicroFreak on virtual ports"]
    fn reads_and_writes_a_fake_microfreaks_presets() {
        let (_fake, fake) = fake_microfreak();
        thread::sleep(Duration::from_millis(100));
        assert!(present());
        fake.lock().unwrap().asleep = true;
        assert!(matches!(Device::open(), Err(OpenError::NotReady)), "booting");
        fake.lock().unwrap().asleep = false;
        let mut device = Device::open().ok().flatten().expect("the fake is found");
        assert_eq!(device.firmware, "5.0.1.2");

        let h = device.header(300).unwrap();
        assert_eq!((h.name().as_str(), h.category(), h.is_init()), ("Slot 300", 3, false));

        let p = device.preset(5).unwrap();
        assert_eq!(p.name(), "Slot 5");
        assert_eq!(p.data.len(), mf::PARTS * mf::PART_LEN);
        assert_eq!(p.data[mf::PART_LEN * 7], 7, "part 7 is where it belongs");
        assert_eq!(fake.lock().unwrap().parts_read, mf::PARTS);

        let init = device.preset(2).unwrap();
        assert!(init.header.is_init() && init.data.is_empty(), "an Init preset has no data to read");

        let mut new = p.clone();
        new.header = mf::Header::new("Written", 7, false, 1);
        new.data.iter_mut().enumerate().for_each(|(i, b)| *b = (i % 100) as u8);
        let mut sent = 0;
        device.upload(300, &new, &mut |n| sent = n).unwrap();
        assert_eq!(sent, mf::PARTS);
        let back = device.preset(300).unwrap();
        assert_eq!((back.name(), back.header.category(), &back.data), ("Written".to_string(), 7, &new.data));
        assert_eq!(fake.lock().unwrap().written.len(), 1);
        assert_eq!(device.header(301).unwrap().name(), "Slot 301", "nothing else changed");
    }
}
