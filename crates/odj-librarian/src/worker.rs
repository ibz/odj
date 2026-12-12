//! The MicroFreak's side, on its own thread: watches for one being
//! plugged in, lists its presets, and dumps them to disk when asked.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use crate::device::{self, Device, OpenError};
use crate::library;
use crate::microfreak::{self as mf, Header, PRESETS};

/// How often to look for a MicroFreak, and check it's still there.
const RESCAN: Duration = Duration::from_secs(1);
/// How soon to ask a MicroFreak that didn't answer again: asking itself
/// takes a couple of seconds.
const RETRY: Duration = Duration::from_millis(200);

pub enum Command {
    /// Dump these presets (0-based slots) to disk; with `replace`, each in
    /// place of the files on disk of presets with its name.
    Dump { slots: Vec<u16>, replace: bool },
    /// Write the preset file `path` into `slot` (0-based), saving the
    /// preset there to disk first.
    Upload { slot: u16, path: PathBuf },
    /// Read every preset's header again.
    Relist,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    /// No MicroFreak is plugged in.
    Absent,
    /// One was found and answered: listing starts.
    Connected { firmware: String },
    /// One's there, but doesn't answer yet: still booting.
    Waiting,
    /// One's there but can't be used.
    Unusable(String),
    Header(u16, Header),
    Listed,
    /// Dumping: `done` of `total`, now on `slot`.
    Dumping { slot: u16, done: usize, total: usize },
    Saved { slot: u16, path: PathBuf, new: bool },
    /// A file replaced by a download, gone.
    Removed(PathBuf),
    Dumped { saved: usize, replaced: usize, already: usize, init: usize, cancelled: bool },
    Uploading { slot: u16, name: String },
    /// How far the upload under way has got: `done` of `total` parts —
    /// reading the preset it replaces, writing, then reading it back.
    UploadProgress { done: usize, total: usize },
    /// Written into `slot`; `replaced` the preset that was there (unless
    /// it was empty), saved to disk at that path — `true` if newly; and
    /// whether reading it back gave what was written.
    Uploaded { slot: u16, name: String, replaced: Option<(String, PathBuf, bool)>, verified: bool },
    Error(String),
}

pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
}

impl Worker {
    /// Starts watching, saving dumps into `dir`. Stops once dropped.
    pub fn start(dir: PathBuf) -> Worker {
        let (commands, command_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        thread::spawn(move || run(&dir, &command_rx, &event_tx, &flag));
        Worker { commands, events, cancel }
    }
}

fn run(dir: &std::path::Path, commands: &Receiver<Command>, events: &Sender<Event>, cancel: &AtomicBool) {
    // The last state said, so looking again every second doesn't repeat it.
    let mut said: Option<Event> = None;
    let say_once = |said: &mut Option<Event>, event: Event| {
        if said.as_ref() != Some(&event) {
            *said = Some(event.clone());
            let _ = events.send(event);
        }
    };
    // Set once one turned out unusable: not asked again until it's
    // unplugged.
    let mut gave_up = false;
    loop {
        let present = device::present();
        gave_up &= present;
        let mut wait = RESCAN;
        match (present && !gave_up).then(Device::open) {
            None if gave_up => {}
            None | Some(Ok(None)) => say_once(&mut said, Event::Absent),
            Some(Err(OpenError::NotReady)) => {
                say_once(&mut said, Event::Waiting);
                wait = RETRY;
            }
            Some(Err(OpenError::Unusable(why))) => {
                gave_up = true;
                say_once(&mut said, Event::Unusable(why));
            }
            Some(Ok(Some(mut device))) => {
                said = None;
                if events.send(Event::Connected { firmware: device.firmware.clone() }).is_err() {
                    return;
                }
                if !serve(&mut device, dir, commands, events, cancel) {
                    return;
                }
                // Gone, or stopped answering: the next look says which.
                drop(device);
                wait = Duration::ZERO;
            }
        }
        match commands.recv_timeout(wait) {
            Err(RecvTimeoutError::Disconnected) => return,
            // Try an unusable one again.
            Ok(Command::Relist) => gave_up = false,
            // Nothing to dump.
            Ok(Command::Dump { .. } | Command::Upload { .. }) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Lists the presets, then does what's asked until the MicroFreak goes
/// away or stops answering (`true`: [`run`] looks again, and says which)
/// or the app goes away (`false`).
fn serve(device: &mut Device, dir: &std::path::Path, commands: &Receiver<Command>, events: &Sender<Event>, cancel: &AtomicBool) -> bool {
    if !list(device, events) {
        return true;
    }
    loop {
        let command = match commands.recv_timeout(RESCAN) {
            Ok(command) => command,
            Err(RecvTimeoutError::Timeout) => {
                if !device::present() {
                    return true;
                }
                continue;
            }
            Err(RecvTimeoutError::Disconnected) => return false,
        };
        let ok = match command {
            Command::Relist => list(device, events),
            Command::Dump { slots, replace } => {
                cancel.store(false, Ordering::Relaxed);
                dump(device, dir, &slots, replace, events, cancel)
            }
            Command::Upload { slot, path } => upload(device, dir, slot, &path, events),
        };
        if !ok {
            return true;
        }
    }
}

/// Reads every header, sending each as it comes. `false` if it failed.
fn list(device: &mut Device, events: &Sender<Event>) -> bool {
    for slot in 0..PRESETS {
        match device.header(slot) {
            Ok(header) => {
                let _ = events.send(Event::Header(slot, header));
            }
            Err(e) => {
                let _ = events.send(Event::Error(format!("reading preset {}: {e}", slot + 1)));
                return false;
            }
        }
    }
    let _ = events.send(Event::Listed);
    true
}

fn dump(device: &mut Device, dir: &std::path::Path, slots: &[u16], replace: bool, events: &Sender<Event>, cancel: &AtomicBool) -> bool {
    let (mut saved, mut replaced, mut already, mut init) = (0, 0, 0, 0);
    // Replacing: what's on disk by preset name, taken as each is replaced
    // — so a second preset of the same name on the MicroFreak is added
    // as a copy rather than replacing the first.
    let mut on_disk = if replace { library::by_name(dir) } else { Default::default() };
    let mut written = std::collections::HashSet::new();
    for (done, &slot) in slots.iter().enumerate() {
        if cancel.load(Ordering::Relaxed) {
            let _ = events.send(Event::Dumped { saved, replaced, already, init, cancelled: true });
            return true;
        }
        let _ = events.send(Event::Dumping { slot, done, total: slots.len() });
        let preset = match device.preset(slot) {
            Ok(preset) => preset,
            Err(e) => {
                let _ = events.send(Event::Error(format!("reading preset {}: {e}", slot + 1)));
                return false;
            }
        };
        // What's in the slot now, should it have changed since listing.
        let _ = events.send(Event::Header(slot, preset.header.clone()));
        if preset.header.is_init() {
            init += 1;
            continue;
        }
        let name = preset.name();
        let result = if replace && written.insert(name.clone()) {
            let existing = on_disk.remove(&name).unwrap_or_default();
            library::replace(dir, &preset, &existing).map(|(path, what)| match what {
                library::Outcome::New => (path, true, false),
                library::Outcome::Unchanged => (path, false, false),
                library::Outcome::Replaced(removed) => {
                    for old in removed {
                        let _ = events.send(Event::Removed(old));
                    }
                    (path, true, true)
                }
            })
        } else {
            library::save(dir, &preset).map(|(path, new)| (path, new, false))
        };
        match result {
            Ok((path, new, was_replaced)) => {
                match (new, was_replaced) {
                    (_, true) => replaced += 1,
                    (true, false) => saved += 1,
                    (false, false) => already += 1,
                }
                let _ = events.send(Event::Saved { slot, path, new });
            }
            Err(e) => {
                let _ = events.send(Event::Error(format!("saving preset {}: {e:#}", slot + 1)));
                return true;
            }
        }
    }
    let _ = events.send(Event::Dumped { saved, replaced, already, init, cancelled: false });
    true
}

/// Writes the preset file `path` into `slot`: the preset there saved to
/// disk first, and read back after. `false` if the MicroFreak failed.
fn upload(device: &mut Device, dir: &std::path::Path, slot: u16, path: &std::path::Path, events: &Sender<Event>) -> bool {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let preset = match mf::read_text(path).and_then(|t| mf::parse_preset(&t)) {
        Ok(preset) => preset,
        Err(e) => {
            let _ = events.send(Event::Error(format!("{file}: {e:#}")));
            return true;
        }
    };
    let name = preset.name();
    let _ = events.send(Event::Uploading { slot, name: name.clone() });
    let result = (|| -> Result<Event, (bool, String)> {
        let failed = |e: anyhow::Error| (false, format!("preset {}: {e:#}", slot + 1));
        // Three stages of up to PARTS parts each.
        let total = 3 * mf::PARTS;
        let progress = |done: usize| {
            let _ = events.send(Event::UploadProgress { done, total });
        };
        let old = device.preset_with(slot, &mut |n| progress(n)).map_err(failed)?;
        progress(mf::PARTS);
        let replaced = if old.header.is_init() {
            None
        } else {
            // Never overwrite what isn't kept somewhere.
            let (path, new) = library::save(dir, &old).map_err(|e| (true, format!("not uploaded — saving the preset it replaces: {e:#}")))?;
            Some((old.name(), path, new))
        };
        device.upload(slot, &preset, &mut |n| progress(mf::PARTS + n)).map_err(failed)?;
        progress(2 * mf::PARTS);
        let back = device.preset_with(slot, &mut |n| progress(2 * mf::PARTS + n)).map_err(failed)?;
        let verified = back.name() == name && back.header.category() == preset.header.category() && back.data == preset.data;
        let _ = events.send(Event::Header(slot, back.header));
        Ok(Event::Uploaded { slot, name, replaced, verified })
    })();
    match result {
        Ok(event) => {
            let _ = events.send(event);
            true
        }
        Err((ok, e)) => {
            let _ = events.send(Event::Error(e));
            ok
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::device::tests::fake_microfreak;
    use std::time::Instant;

    /// The next event that isn't a header, within `secs`.
    fn next(worker: &Worker, secs: u64) -> Option<Event> {
        let deadline = Instant::now() + Duration::from_secs(secs);
        while let Some(left) = deadline.checked_duration_since(Instant::now()) {
            match worker.events.recv_timeout(left) {
                Ok(Event::Header(..)) => {}
                Ok(event) => return Some(event),
                Err(_) => return None,
            }
        }
        None
    }

    #[test]
    #[ignore = "needs a real ALSA sequencer; talks to a fake MicroFreak on virtual ports"]
    fn a_booting_microfreak_is_waited_for_then_listed() {
        let (_fake, fake) = fake_microfreak();
        fake.lock().unwrap().asleep = true;
        thread::sleep(Duration::from_millis(100));
        let worker = Worker::start(std::env::temp_dir().join("odj-librarian-test-worker"));
        assert_eq!(next(&worker, 10), Some(Event::Waiting));
        fake.lock().unwrap().asleep = false;
        assert_eq!(next(&worker, 10), Some(Event::Connected { firmware: "5.0.1.2".into() }), "asked again until it answers");
        assert_eq!(next(&worker, 30), Some(Event::Listed));
    }

    #[test]
    #[ignore = "needs a real ALSA sequencer; talks to a fake MicroFreak on virtual ports"]
    fn unplugging_a_microfreak_while_its_listed_is_noticed() {
        let (fake, _) = fake_microfreak();
        thread::sleep(Duration::from_millis(100));
        let worker = Worker::start(std::env::temp_dir().join("odj-librarian-test-worker-unplug"));
        assert!(matches!(next(&worker, 10), Some(Event::Connected { .. })));
        // Partway through its 512 headers.
        while !matches!(worker.events.recv_timeout(Duration::from_secs(5)), Ok(Event::Header(20, _))) {}
        drop(fake);
        let mut seen = Vec::new();
        while let Some(event) = next(&worker, 10) {
            seen.push(event.clone());
            if event == Event::Absent {
                break;
            }
        }
        assert_eq!(seen.last(), Some(&Event::Absent), "{seen:?}");
    }
}
