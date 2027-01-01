//! Talking to a Model:Cycles over MIDI, request by request.

use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Result, anyhow, bail};
use midir::{Ignore, MidiInput, MidiInputConnection, MidiOutput, MidiOutputConnection};

use crate::device::OpenError;
use crate::elektron::{self as el, Kind, Project, RawEntry};

/// How long to wait for a reply. Elektroid waits 5 s; the Cycles
/// answers within 1 (at most ~0.8 s, reading a project's blocks; ~0.1 s
/// writing them), and a shorter wait means a shorter stall when it drops
/// off USB mid-request.
const TIMEOUT: Duration = Duration::from_secs(2);
/// How long to wait for the first ping's.
const PING_TIMEOUT: Duration = Duration::from_secs(1);
/// How long to wait for a ping asking whether it's still there: it
/// answers one within milliseconds.
const STILL_THERE_TIMEOUT: Duration = Duration::from_millis(500);
/// Rests between blocks — Elektroid's.
const REST: Duration = Duration::from_millis(50);

/// Whether a MIDI port is a Model:Cycles' — however ALSA spells it.
pub fn is_cycles(name: &str) -> bool {
    let plain: String = name.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_lowercase();
    plain.contains("modelcycles")
}

/// Whether a Model:Cycles' MIDI port is there right now.
pub fn present() -> bool {
    odj_core::midi::list_ports().iter().any(|(_, name)| is_cycles(name))
}

pub struct Device {
    out: MidiOutputConnection,
    _input: MidiInputConnection<()>,
    rx: Receiver<Vec<u8>>,
    seq: u16,
    /// The ALSA id of the port it was opened on (`24:0`): gone when the
    /// Cycles goes away, and a new one when it comes back.
    port_id: String,
    pub firmware: String,
}

impl Device {
    /// Opens the Model:Cycles, if one's plugged in, and checks it is one.
    pub fn open() -> Result<Option<Device>, OpenError> {
        let mut input = MidiInput::new("odj-librarian").map_err(|_| OpenError::NotReady)?;
        input.ignore(Ignore::ActiveSense | Ignore::Time);
        let output = MidiOutput::new("odj-librarian").map_err(|_| OpenError::NotReady)?;
        let Some(in_port) = input.ports().into_iter().find(|p| input.port_name(p).is_ok_and(|n| is_cycles(&n))) else {
            return Ok(None);
        };
        let out_port =
            output.ports().into_iter().find(|p| output.port_name(p).is_ok_and(|n| is_cycles(&n))).ok_or(OpenError::NotReady)?;
        let port_id = in_port.id();
        let (tx, rx) = mpsc::channel();
        let input = input
            .connect(
                &in_port,
                "odj-librarian-cycles-in",
                move |_, msg, _| {
                    if msg.starts_with(&el::HEADER) {
                        let _ = tx.send(msg.to_vec());
                    }
                },
                (),
            )
            .map_err(|_| OpenError::NotReady)?;
        let out = output.connect(&out_port, "odj-librarian-cycles-out").map_err(|_| OpenError::NotReady)?;
        let mut device = Device { out, _input: input, rx, seq: 0, port_id, firmware: String::new() };
        device.firmware = device.handshake()?;
        Ok(Some(device))
    }

    /// Pings it, checks it's a Cycles, and asks for its firmware version.
    fn handshake(&mut self) -> Result<String, OpenError> {
        let reply = self.ask_within(&[el::PING], PING_TIMEOUT).map_err(|_| OpenError::NotReady)?;
        let (id, name) = el::parse_ping(&reply).ok_or(OpenError::NotReady)?;
        if id != el::MODEL_CYCLES_ID {
            return Err(OpenError::Unusable(format!("it says it's {name} (product {id}), not a Model:Cycles")));
        }
        thread::sleep(REST);
        let reply = self.ask(&[el::SOFTWARE_VERSION]).map_err(|_| OpenError::NotReady)?;
        thread::sleep(REST);
        Ok(el::parse_version(&reply))
    }

    /// Whether it's still there, after a request failed: quickly — its
    /// port gone says no at once; otherwise a ping with a short wait
    /// (it may have gone and come back on the same port).
    pub fn still_there(&mut self) -> bool {
        let port = odj_core::midi::list_ports().into_iter().any(|(id, name)| id == self.port_id && is_cycles(&name));
        port && self.ask_within(&[el::PING], STILL_THERE_TIMEOUT).is_ok()
    }

    fn drain(&mut self) {
        while self.rx.try_recv().is_ok() {}
    }

    fn ask(&mut self, command: &[u8]) -> Result<Vec<u8>> {
        self.ask_within(command, TIMEOUT)
    }

    /// Sends `command` and waits for its reply: the decoded message.
    fn ask_within(&mut self, command: &[u8], timeout: Duration) -> Result<Vec<u8>> {
        self.drain();
        let seq = self.seq;
        self.seq = self.seq.wrapping_add(1);
        self.out.send(&el::frame(seq, command)).map_err(|e| anyhow!("sending to the Model:Cycles: {e}"))?;
        let deadline = Instant::now() + timeout;
        loop {
            let left = deadline.checked_duration_since(Instant::now()).unwrap_or_default();
            let sysex = match self.rx.recv_timeout(left) {
                Ok(sysex) => sysex,
                Err(RecvTimeoutError::Timeout) => bail!("the Model:Cycles didn't answer"),
                Err(RecvTimeoutError::Disconnected) => bail!("the Model:Cycles went away"),
            };
            let Some(msg) = el::unframe(&sysex) else { continue };
            if el::reply_seq(&msg) != seq {
                continue;
            }
            if msg[4] != command[0] | 0x80 {
                bail!("the Model:Cycles answered {:#04x} to {:#04x}", msg[4], command[0]);
            }
            return Ok(msg);
        }
    }

    /// [`Self::ask`], failing unless the reply says it went well.
    fn ask_ok(&mut self, command: &[u8], what: &str) -> Result<Vec<u8>> {
        let msg = self.ask(command)?;
        if !el::ok(&msg) {
            let why = el::error_text(&msg);
            bail!("{what}: the Model:Cycles refused{}", if why.is_empty() { String::new() } else { format!(" ({why})") });
        }
        Ok(msg)
    }

    /// What's in the preset folder `path` (`/` the top).
    pub fn list_dir(&mut self, path: &str) -> Result<Vec<RawEntry>> {
        let msg = self.ask(&el::with_path(el::RAW_READ_DIR, path))?;
        thread::sleep(REST);
        Ok(el::parse_raw_dir(&msg))
    }

    /// Makes the preset folder `path`, and those it's in; one that's
    /// there already is fine.
    pub fn make_dirs(&mut self, path: &str) -> Result<()> {
        let mut at = String::new();
        for part in path.split('/').filter(|p| !p.is_empty()) {
            at.push('/');
            at.push_str(part);
            let _ = self.ask(&el::with_path(el::RAW_CREATE_DIR, &at))?;
            thread::sleep(REST);
        }
        Ok(())
    }

    /// The preset at `path` (without its `.mc-snd`), as the Cycles keeps
    /// it.
    pub fn read_preset(&mut self, path: &str) -> Result<Vec<u8>> {
        let file = format!("{path}{}", el::SOUND_EXT);
        let msg = self.ask_ok(&el::with_path(el::RAW_OPEN_READER, &file), &format!("opening {path}"))?;
        let id = el::u32_at(&msg, 6).ok_or_else(|| anyhow!("a short reply"))?;
        let size = el::u32_at(&msg, 10).ok_or_else(|| anyhow!("a short reply"))? as usize;
        let mut data = Vec::with_capacity(size);
        let result = (|| -> Result<()> {
            while data.len() < size {
                let want = (size - data.len()).min(el::BLOCK);
                let msg = self.ask(&el::raw_read(id, data.len() as u32, want as u32))?;
                let got = msg
                    .get(el::RAW_READ_START..el::RAW_READ_START + want)
                    .ok_or_else(|| anyhow!("reading {path}: a short reply"))?;
                data.extend_from_slice(got);
                thread::sleep(REST);
            }
            Ok(())
        })();
        let _ = self.ask(&el::raw_close_reader(id));
        thread::sleep(REST);
        result.map(|()| data)
    }

    /// Writes `data` as the preset at `path` (without its `.mc-snd`),
    /// replacing any there.
    pub fn write_preset(&mut self, path: &str, data: &[u8]) -> Result<()> {
        let file = format!("{path}{}", el::SOUND_EXT);
        let msg = self.ask_ok(&el::raw_open_writer(&file, data.len() as u32), &format!("writing {path}"))?;
        let id = el::u32_at(&msg, 6).ok_or_else(|| anyhow!("a short reply"))?;
        thread::sleep(REST);
        for (i, block) in data.chunks(el::WRITE_BLOCK).enumerate() {
            self.ask_ok(&el::raw_write(id, (i * el::WRITE_BLOCK) as u32, block), &format!("writing {path}"))?;
            thread::sleep(REST);
        }
        self.ask_ok(&el::raw_close_writer(id, data.len() as u32), &format!("writing {path}"))?;
        thread::sleep(REST);
        Ok(())
    }

    /// The projects, in their slots.
    pub fn list_projects(&mut self) -> Result<Vec<Project>> {
        let msg = self.ask(&el::data_list(el::PROJECTS))?;
        thread::sleep(REST);
        el::parse_projects(&msg).ok_or_else(|| anyhow!("the Model:Cycles wouldn't list its projects"))
    }

    /// The project in `slot` (1-based), as the Cycles gives it.
    pub fn read_project(&mut self, slot: u32) -> Result<Vec<u8>> {
        let path = format!("{}/{slot}", el::PROJECTS);
        let what = format!("reading project {slot}");
        let msg = self.ask_ok(&el::data_read_open(&path), &what)?;
        let job = el::u32_at(&msg, 6).ok_or_else(|| anyhow!("a short reply"))?;
        thread::sleep(REST);
        let mut data = Vec::new();
        let result = (|| -> Result<()> {
            for seq in 0.. {
                let msg = self.ask_ok(&el::data_read_partial(job, seq), &what)?;
                let (last, bytes) = el::parse_data_read(&msg).ok_or_else(|| anyhow!("{what}: a short reply"))?;
                data.extend_from_slice(bytes);
                thread::sleep(REST);
                if last {
                    break;
                }
            }
            Ok(())
        })();
        let _ = self.ask(&el::data_read_close(job));
        thread::sleep(REST);
        result.map(|()| data)
    }

    /// Writes `data` as the project in `slot` (1-based), replacing any
    /// there.
    pub fn write_project(&mut self, slot: u32, data: &[u8]) -> Result<()> {
        let path = format!("{}/{slot}", el::PROJECTS);
        let what = format!("writing project {slot}");
        let msg = self.ask_ok(&el::data_write_open(&path, data.len() as u32), &what)?;
        let job = el::u32_at(&msg, 6).ok_or_else(|| anyhow!("a short reply"))?;
        thread::sleep(REST);
        for (seq, block) in data.chunks(el::WRITE_BLOCK).enumerate() {
            self.ask_ok(&el::data_write_partial(job, seq as u32, block), &what)?;
            thread::sleep(REST);
        }
        let msg = self.ask_ok(&el::data_write_close(job, data.len() as u32), &what)?;
        if el::u32_at(&msg, 10).is_some_and(|got| got as usize != data.len()) {
            bail!("{what}: the Model:Cycles took a different size");
        }
        thread::sleep(REST);
        Ok(())
    }

    /// Deletes the preset at `path` (without its `.mc-snd`).
    pub fn delete_preset(&mut self, path: &str) -> Result<()> {
        let file = format!("{path}{}", el::SOUND_EXT);
        self.ask_ok(&el::with_path(el::RAW_DELETE_FILE, &file), &format!("deleting {path}"))?;
        thread::sleep(REST);
        Ok(())
    }

    /// Deletes the preset folder `path`, which must be empty.
    pub fn delete_dir(&mut self, path: &str) -> Result<()> {
        self.ask_ok(&el::with_path(el::RAW_DELETE_DIR, path), &format!("deleting the folder {path}"))?;
        thread::sleep(REST);
        Ok(())
    }

    /// Empties project `slot` (1-based).
    pub fn clear_project(&mut self, slot: u32) -> Result<()> {
        let path = format!("{}/{slot}", el::PROJECTS);
        self.ask_ok(&el::with_path(el::DATA_CLEAR, &path), &format!("deleting project {slot}"))?;
        thread::sleep(REST);
        Ok(())
    }

    /// Deletes what's at `item`.
    pub fn delete(&mut self, item: &Item) -> Result<()> {
        match item {
            Item::Preset(path) => self.delete_preset(path),
            Item::Project(slot, _) => self.clear_project(*slot),
        }
    }

    /// Reads what's at `item`.
    pub fn read(&mut self, item: &Item) -> Result<Vec<u8>> {
        match item {
            Item::Preset(path) => self.read_preset(path),
            Item::Project(slot, _) => self.read_project(*slot),
        }
    }
}

/// Something on the Cycles that's kept as a package on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// A preset, by its path (`/Drums/KICK`, without `.mc-snd`).
    Preset(String),
    /// A project, by its slot (1-based) and name.
    Project(u32, String),
}

impl Item {
    pub fn kind(&self) -> Kind {
        match self {
            Item::Preset(_) => Kind::Preset,
            Item::Project(..) => Kind::Project,
        }
    }

    /// Its name, as its package names its payload.
    pub fn name(&self) -> &str {
        match self {
            Item::Preset(path) => path.rsplit('/').next().unwrap_or(path),
            Item::Project(_, name) => name,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cycles_port_is_told_by_its_name_however_its_spelled() {
        assert!(is_cycles("Elektron Model:Cycles:Elektron Model:Cycles MIDI 1 24:0"));
        assert!(is_cycles("Model_Cycles"));
        assert!(!is_cycles("Elektron Model:Samples"));
        assert!(!is_cycles("Arturia MicroFreak"));
    }

    #[test]
    fn an_items_name_is_the_last_part_of_its_path() {
        assert_eq!(Item::Preset("/Drums/KICK".into()).name(), "KICK");
        assert_eq!(Item::Preset("/KICK".into()).name(), "KICK");
        assert_eq!(Item::Project(3, "JAM".into()).name(), "JAM");
    }

    /// Writes to the Cycles: copies the first preset at the top into a new
    /// folder `/ODJTEST`, then reads it back. Refuses if that folder's
    /// there already.
    #[test]
    #[ignore = "needs a Model:Cycles plugged in; writes a preset into a new folder"]
    fn a_real_cycles_takes_a_preset_into_a_new_folder() {
        let mut device = Device::open().expect("it answers").expect("one's plugged in");
        let top = device.list_dir("/").unwrap();
        assert!(!top.iter().any(|e| e.dir && e.name == "ODJTEST"), "/ODJTEST is there already");
        let preset = top.iter().find(|e| !e.dir).expect("a preset at the top to copy").clone();
        let data = device.read_preset(&format!("/{}", preset.name)).unwrap();
        let target = format!("/ODJTEST/{}", preset.name);
        println!("copying /{} ({} bytes) to {target}", preset.name, data.len());
        device.make_dirs("/ODJTEST").unwrap();
        device.write_preset(&target, &data).unwrap();
        assert!(device.read_preset(&target).unwrap() == data, "read back differs");
        println!("/: {:?}", device.list_dir("/").unwrap());
        println!("/ODJTEST: {:?}", device.list_dir("/ODJTEST").unwrap());
    }

    /// Writes to the Cycles: copies project 1 into the first empty slot,
    /// then reads it back. Never touches a slot with a project in it.
    /// `cargo test -p odj-librarian -- --ignored a_real_cycles_takes`.
    #[test]
    #[ignore = "needs a Model:Cycles plugged in; writes a project into an empty slot"]
    fn a_real_cycles_takes_a_project_into_an_empty_slot() {
        let mut device = Device::open().expect("it answers").expect("one's plugged in");
        let projects = device.list_projects().unwrap();
        let source = projects.first().expect("a project to copy").clone();
        let slot = (1..=el::PROJECT_SLOTS).find(|s| projects.iter().all(|p| p.slot != *s)).expect("an empty slot");
        let data = device.read_project(source.slot).unwrap();
        println!("copying project {} {} ({} bytes) into empty slot {slot}", source.slot, source.name, data.len());
        // Still empty, just before writing.
        assert!(device.list_projects().unwrap().iter().all(|p| p.slot != slot), "slot {slot} filled meanwhile");
        device.write_project(slot, &data).unwrap();
        let back = device.read_project(slot).unwrap();
        assert!(el::same_project(&back, &data), "read back differs (but for its slot)");
        let after = device.list_projects().unwrap();
        println!("projects now: {after:?}");
        assert!(after.iter().any(|p| p.slot == slot));
    }

    /// Plug a Model:Cycles in to run: `cargo test -p odj-librarian --
    /// --ignored a_real_cycles`. Lists the top preset folder and the
    /// projects, and reads the first preset and project it finds — it
    /// writes nothing.
    #[test]
    #[ignore = "needs a Model:Cycles plugged in"]
    fn a_real_cycles_answers_lists_and_reads() {
        let mut device = Device::open().expect("it answers").expect("one's plugged in");
        println!("firmware {}", device.firmware);
        let top = device.list_dir("/").unwrap();
        println!("/: {top:?}");
        let mut dir = "/".to_string();
        let mut entries = top;
        // Down the first folders to the first preset.
        while let Some(folder) = entries.iter().find(|e| e.dir).filter(|_| !entries.iter().any(|e| !e.dir)) {
            dir = format!("{}/{}", dir.trim_end_matches('/'), folder.name);
            entries = device.list_dir(&dir).unwrap();
            println!("{dir}: {entries:?}");
        }
        if let Some(preset) = entries.iter().find(|e| !e.dir) {
            let path = format!("{}/{}", dir.trim_end_matches('/'), preset.name);
            let data = device.read_preset(&path).unwrap();
            assert_eq!(data.len(), preset.size as usize, "{path}");
            println!("{path}: {} bytes", data.len());
        }
        let projects = device.list_projects().unwrap();
        println!("projects: {projects:?}");
        if let Some(project) = projects.first() {
            let data = device.read_project(project.slot).unwrap();
            assert!(!data.is_empty());
            println!("project {} {}: {} bytes", project.slot, project.name, data.len());
        }
    }
}
