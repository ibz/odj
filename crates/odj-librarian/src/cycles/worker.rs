//! The Model:Cycles' side, on its own thread: watches for one being
//! plugged in, lists where it's asked to, and copies presets and
//! projects between it and its mirror on disk.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use super::device::{self, Device, Item};
use super::library::{self, Outcome, Place};
use crate::device::OpenError;
use crate::elektron::{self as el, Project, RawEntry};

const RESCAN: Duration = Duration::from_secs(1);
const RETRY: Duration = Duration::from_millis(500);

/// What to download.
#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Item(Item),
    /// Every preset in this folder and the folders in it.
    Folder(String),
    /// Every project.
    Projects,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    /// List what's at this place.
    List(Place),
    /// Download these to the mirror; with `replace`, in place of files
    /// there that hold something else.
    Download { targets: Vec<Target>, replace: bool },
    /// Write the package `path` to the Cycles: a preset into the folder
    /// `Place::Presets`, a project into `slot`. What it replaces is kept
    /// on disk first.
    Upload { path: PathBuf, place: Place, slot: Option<u32> },
    /// Delete this from the Cycles — a preset, a project, or a preset
    /// folder and all in it — each kept on disk first.
    Delete(Target),
    /// Try an unusable one again.
    Retry,
}

/// What's at a place on the Cycles.
#[derive(Debug, Clone, PartialEq)]
pub enum Listing {
    Top,
    Presets(Vec<RawEntry>),
    Projects(Vec<Project>),
}

#[derive(Debug, Clone, PartialEq)]
pub enum Event {
    Absent,
    Waiting,
    Unusable(String),
    Connected { firmware: String },
    Listed(Place, Listing),
    /// Downloading: `done` of `total`, now `name`. `total` is 0 while
    /// folders are still being looked through.
    Downloading { name: String, done: usize, total: usize },
    Downloaded(Tally),
    /// The Cycles went away mid-download: it carries on once it's back,
    /// from where it was.
    Paused,
    Uploading { name: String },
    /// Written; `kept` what it replaced, on disk at that path — `true`
    /// if newly; and whether reading it back gave what was written.
    Uploaded { name: String, kept: Option<(PathBuf, bool)>, verified: bool },
    /// What the upload would write is on the Cycles already.
    AlreadyThere { name: String },
    Deleting { name: String },
    /// Deleted from the Cycles; `kept` presets and projects saved to
    /// disk first, that weren't there already.
    Deleted { name: String, kept: usize },
    Error(String),
}

/// How a download went.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Tally {
    pub new: usize,
    pub replaced: usize,
    pub unchanged: usize,
    /// Files on disk holding something else, left alone.
    pub kept: usize,
    pub cancelled: bool,
}

pub struct Worker {
    pub commands: Sender<Command>,
    pub events: Receiver<Event>,
    pub cancel: Arc<AtomicBool>,
}

impl Worker {
    pub fn start(base: PathBuf) -> Worker {
        let (commands, command_rx) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let flag = cancel.clone();
        thread::spawn(move || run(&base, &command_rx, &event_tx, &flag));
        Worker { commands, events, cancel }
    }
}

fn run(base: &Path, commands: &Receiver<Command>, events: &Sender<Event>, cancel: &AtomicBool) {
    let mut said: Option<Event> = None;
    let say_once = |said: &mut Option<Event>, event: Event| {
        if said.as_ref() != Some(&event) {
            *said = Some(event.clone());
            let _ = events.send(event);
        }
    };
    let mut gave_up = false;
    // A download cut off by the Cycles going away, to carry on with.
    let mut pending: Option<Download> = None;
    loop {
        // Esc while it's away: stop there.
        if cancel.load(Ordering::Relaxed)
            && let Some(mut download) = pending.take()
        {
            download.tally.cancelled = true;
            let _ = events.send(Event::Downloaded(download.tally));
        }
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
                if !serve(&mut device, base, commands, events, cancel, &mut pending) {
                    return;
                }
                drop(device);
                wait = Duration::ZERO;
            }
        }
        match commands.recv_timeout(wait) {
            Err(RecvTimeoutError::Disconnected) => return,
            Ok(Command::Retry) => gave_up = false,
            Ok(_) | Err(RecvTimeoutError::Timeout) => {}
        }
    }
}

/// Carries on with `pending`, then does what's asked, until the Cycles
/// goes away or stops answering (`true`) or the app does (`false`).
fn serve(
    device: &mut Device,
    base: &Path,
    commands: &Receiver<Command>,
    events: &Sender<Event>,
    cancel: &AtomicBool,
    pending: &mut Option<Download>,
) -> bool {
    loop {
        let mut uploading = false;
        let mut deleting = false;
        let result = if let Some(download) = pending.as_mut() {
            let result = download.run(device, base, events, cancel);
            if result.is_ok() {
                *pending = None;
            }
            result
        } else {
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
            match command {
                Command::List(place) => list(device, &place).map(|listing| {
                    let _ = events.send(Event::Listed(place, listing));
                }),
                Command::Download { targets, replace } => {
                    cancel.store(false, Ordering::Relaxed);
                    *pending = Some(Download::new(targets, replace));
                    continue;
                }
                Command::Upload { path, place, slot } => {
                    uploading = true;
                    upload(device, base, &path, &place, slot, events)
                }
                Command::Delete(target) => {
                    deleting = true;
                    delete(device, base, &target, events)
                }
                Command::Retry => Ok(()),
            }
        };
        if let Err(e) = result {
            // Gone? Then a download waits for it to come back.
            let gone = !device.still_there();
            if gone && pending.is_some() {
                let _ = events.send(Event::Paused);
                return true;
            }
            *pending = None;
            if !gone {
                // Still there: it refused this.
                let _ = events.send(Event::Error(format!("{e:#}")));
                continue;
            }
            // Gone: reconnecting lists again, and says it's back. Only a
            // cut-off upload needs saying.
            if uploading {
                let why = format!("The Model:Cycles went away during the upload — it may not have finished: check it once it's back ({e:#})");
                let _ = events.send(Event::Error(why));
            }
            if deleting {
                let why = format!("The Model:Cycles went away during the delete — some may be left: what's gone is on disk ({e:#})");
                let _ = events.send(Event::Error(why));
            }
            return true;
        }
    }
}

fn list(device: &mut Device, place: &Place) -> anyhow::Result<Listing> {
    Ok(match place {
        Place::Top => Listing::Top,
        Place::Presets(path) => Listing::Presets(device.list_dir(path)?),
        Place::Projects => Listing::Projects(device.list_projects()?),
    })
}

/// What a download needs from the Cycles — so it can be tried on a fake.
pub trait Source {
    fn list_dir(&mut self, path: &str) -> anyhow::Result<Vec<RawEntry>>;
    fn list_projects(&mut self) -> anyhow::Result<Vec<Project>>;
    fn read(&mut self, item: &Item) -> anyhow::Result<Vec<u8>>;
    fn firmware(&self) -> String;
    fn delete(&mut self, item: &Item) -> anyhow::Result<()>;
    /// Deletes an empty preset folder.
    fn delete_dir(&mut self, path: &str) -> anyhow::Result<()>;
}

impl Source for Device {
    fn list_dir(&mut self, path: &str) -> anyhow::Result<Vec<RawEntry>> {
        Device::list_dir(self, path)
    }
    fn list_projects(&mut self) -> anyhow::Result<Vec<Project>> {
        Device::list_projects(self)
    }
    fn read(&mut self, item: &Item) -> anyhow::Result<Vec<u8>> {
        Device::read(self, item)
    }
    fn firmware(&self) -> String {
        self.firmware.clone()
    }
    fn delete(&mut self, item: &Item) -> anyhow::Result<()> {
        Device::delete(self, item)
    }
    fn delete_dir(&mut self, path: &str) -> anyhow::Result<()> {
        Device::delete_dir(self, path)
    }
}

/// Every preset in the folder `dir` and those in it.
fn presets_in(source: &mut dyn Source, dir: &str, cancel: &AtomicBool) -> anyhow::Result<Vec<Item>> {
    let mut items = Vec::new();
    for entry in source.list_dir(dir)? {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let path = library::join(dir, &entry.name);
        if entry.dir {
            items.extend(presets_in(source, &path, cancel)?);
        } else {
            items.push(Item::Preset(path));
        }
    }
    Ok(items)
}

/// A download, as far as it's got: run again after failing, it carries
/// on from the item it failed on.
pub struct Download {
    targets: Vec<Target>,
    replace: bool,
    /// What's left, once the targets are looked through.
    left: Option<Vec<Item>>,
    total: usize,
    pub tally: Tally,
}

impl Download {
    pub fn new(targets: Vec<Target>, replace: bool) -> Download {
        Download { targets, replace, left: None, total: 0, tally: Tally::default() }
    }

    /// Downloads what's left, sending how it goes, and at the end how it
    /// went.
    pub fn run(&mut self, source: &mut dyn Source, base: &Path, events: &Sender<Event>, cancel: &AtomicBool) -> anyhow::Result<()> {
        if self.left.is_none() {
            let mut items = Vec::new();
            for target in &self.targets {
                match target {
                    Target::Item(item) => items.push(item.clone()),
                    Target::Folder(dir) => {
                        let name = format!("Presets{}", if dir == "/" { "" } else { dir });
                        let _ = events.send(Event::Downloading { name, done: 0, total: 0 });
                        items.extend(presets_in(source, dir, cancel)?);
                    }
                    Target::Projects => {
                        let _ = events.send(Event::Downloading { name: "Projects".into(), done: 0, total: 0 });
                        items.extend(source.list_projects()?.into_iter().map(|p| Item::Project(p.slot, p.name)));
                    }
                }
            }
            self.total = items.len();
            self.left = Some(items);
        }
        let left = self.left.as_mut().expect("looked through");
        while let Some(item) = left.first() {
            if cancel.load(Ordering::Relaxed) {
                self.tally.cancelled = true;
                break;
            }
            let done = self.total - left.len();
            let _ = events.send(Event::Downloading { name: describe(item), done, total: self.total });
            let data = source.read(item)?;
            match library::save(base, item, &source.firmware(), &data, self.replace)? {
                (_, Outcome::New) => self.tally.new += 1,
                (_, Outcome::Replaced(_)) => self.tally.replaced += 1,
                (_, Outcome::Unchanged) => self.tally.unchanged += 1,
                (_, Outcome::Kept) => self.tally.kept += 1,
            }
            left.remove(0);
        }
        self.tally.cancelled |= cancel.load(Ordering::Relaxed);
        let _ = events.send(Event::Downloaded(self.tally.clone()));
        Ok(())
    }
}

/// Whether the Cycles has the preset folder `dir`: looked for in each
/// folder above it in turn.
fn folder_exists(device: &mut Device, dir: &str) -> anyhow::Result<bool> {
    let mut at = String::from("/");
    for part in dir.split('/').filter(|p| !p.is_empty()) {
        if !device.list_dir(&at)?.iter().any(|e| e.dir && e.name == part) {
            return Ok(false);
        }
        at = library::join(&at, part);
    }
    Ok(true)
}

/// How an item's named in messages.
pub fn describe(item: &Item) -> String {
    match item {
        Item::Preset(path) => path.trim_start_matches('/').to_string(),
        Item::Project(slot, name) => format!("project {} {name}", library::slot_label(*slot)),
    }
}

/// Deletes `target` from the Cycles, keeping each preset and project on
/// disk first: a folder, everything in it, then it.
pub fn delete(source: &mut dyn Source, base: &Path, target: &Target, events: &Sender<Event>) -> anyhow::Result<()> {
    let name = match target {
        Target::Item(item) => describe(item),
        Target::Folder(dir) => format!("the folder {}", dir.trim_start_matches('/')),
        Target::Projects => {
            let _ = events.send(Event::Error("Delete projects one at a time".into()));
            return Ok(());
        }
    };
    let _ = events.send(Event::Deleting { name: name.clone() });
    let mut kept = 0;
    match target {
        Target::Item(item) => kept += delete_item(source, base, item)?,
        Target::Folder(dir) if dir != "/" => kept += delete_folder(source, base, dir)?,
        _ => {
            let _ = events.send(Event::Error("The top preset folder can't be deleted".into()));
            return Ok(());
        }
    }
    let _ = events.send(Event::Deleted { name, kept });
    Ok(())
}

/// Keeps `item` on disk, then deletes it: 1 if it made a new file.
fn delete_item(source: &mut dyn Source, base: &Path, item: &Item) -> anyhow::Result<usize> {
    let data = source.read(item)?;
    let (_, new) = library::keep(base, item, &source.firmware(), &data)?;
    source.delete(item)?;
    Ok(usize::from(new))
}

fn delete_folder(source: &mut dyn Source, base: &Path, dir: &str) -> anyhow::Result<usize> {
    let mut kept = 0;
    for entry in source.list_dir(dir)? {
        let path = library::join(dir, &entry.name);
        kept += if entry.dir { delete_folder(source, base, &path)? } else { delete_item(source, base, &Item::Preset(path))? };
    }
    source.delete_dir(dir)?;
    Ok(kept)
}

fn upload(device: &mut Device, base: &Path, path: &Path, place: &Place, slot: Option<u32>, events: &Sender<Event>) -> anyhow::Result<()> {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let (name, payload) = match std::fs::read(path).map_err(anyhow::Error::from).and_then(|b| el::unpack(&b)) {
        Ok(package) => package,
        Err(e) => {
            let _ = events.send(Event::Error(format!("{file}: {e:#}")));
            return Ok(());
        }
    };
    let (item, exists) = match (place, slot) {
        (Place::Presets(dir), _) => {
            if name.contains('/') || name.is_empty() {
                let _ = events.send(Event::Error(format!("{file}: the Cycles can't name a preset {name:?}")));
                return Ok(());
            }
            // A folder it hasn't isn't asked for: it leaves that unanswered.
            let exists = folder_exists(device, dir)? && device.list_dir(dir)?.iter().any(|e| !e.dir && e.name == name);
            (Item::Preset(library::join(dir, &name)), exists)
        }
        (Place::Projects, Some(slot)) => {
            let old = device.list_projects()?.into_iter().find(|p| p.slot == slot);
            // What's kept is named as it was on the Cycles.
            let item = Item::Project(slot, old.as_ref().map_or(name.clone(), |p| p.name.clone()));
            (item, old.is_some())
        }
        _ => {
            let _ = events.send(Event::Error("Pick a preset folder, or a project slot, to upload into".into()));
            return Ok(());
        }
    };
    let _ = events.send(Event::Uploading { name: name.clone() });
    let kept = if exists {
        let old = device.read(&item)?;
        let same = match item {
            Item::Preset(_) => old == payload,
            Item::Project(..) => el::same_project(&old, &payload),
        };
        if same {
            let _ = events.send(Event::AlreadyThere { name });
            return Ok(());
        }
        // Never overwrite what isn't kept somewhere.
        Some(library::keep(base, &item, &device.firmware, &old)?)
    } else {
        None
    };
    let verified = match &item {
        Item::Preset(target) => {
            if let Place::Presets(dir) = place {
                device.make_dirs(dir)?;
            }
            device.write_preset(target, &payload)?;
            device.read_preset(target)? == payload
        }
        Item::Project(slot, _) => {
            device.write_project(*slot, &payload)?;
            el::same_project(&device.read_project(*slot)?, &payload)
        }
    };
    let _ = events.send(Event::Uploaded { name, kept, verified });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A Cycles with two presets (one in a folder) and a project, that
    /// goes away after `reads_left` reads.
    struct Fake {
        reads_left: usize,
        reads: Vec<Item>,
        deleted: Vec<String>,
    }

    fn with_reads(reads_left: usize) -> Fake {
        Fake { reads_left, reads: Vec::new(), deleted: Vec::new() }
    }

    impl Source for Fake {
        fn list_dir(&mut self, path: &str) -> anyhow::Result<Vec<RawEntry>> {
            Ok(match path {
                "/" => vec![RawEntry { name: "Drums".into(), size: 0, dir: true }, RawEntry { name: "ACID".into(), size: 3, dir: false }],
                "/Drums" => vec![RawEntry { name: "KICK".into(), size: 3, dir: false }],
                _ => vec![],
            })
        }
        fn list_projects(&mut self) -> anyhow::Result<Vec<Project>> {
            Ok(vec![Project { slot: 1, name: "SONG".into(), size: 3 }])
        }
        fn read(&mut self, item: &Item) -> anyhow::Result<Vec<u8>> {
            if self.reads_left == 0 {
                anyhow::bail!("the Model:Cycles went away");
            }
            self.reads_left -= 1;
            self.reads.push(item.clone());
            Ok(item.name().as_bytes().to_vec())
        }
        fn firmware(&self) -> String {
            "1.13".into()
        }
        fn delete(&mut self, item: &Item) -> anyhow::Result<()> {
            self.deleted.push(describe(item));
            Ok(())
        }
        fn delete_dir(&mut self, path: &str) -> anyhow::Result<()> {
            self.deleted.push(format!("{path}/"));
            Ok(())
        }
    }

    #[test]
    fn a_download_cut_off_carries_on_from_where_it_was() {
        let base = std::env::temp_dir().join(format!("odj-librarian-test-cycles-resume-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(false);
        let mut download = Download::new(vec![Target::Folder("/".into()), Target::Projects], false);

        let mut fake = with_reads(1);
        assert!(download.run(&mut fake, &base, &tx, &cancel).is_err(), "gone after one");
        assert!(library::mirror_path(&base, &Item::Preset("/Drums/KICK".into())).exists(), "the first kept");

        // Back, with a fresh connection: the rest, and nothing twice.
        let mut fake = with_reads(10);
        download.run(&mut fake, &base, &tx, &cancel).unwrap();
        assert_eq!(fake.reads, vec![Item::Preset("/ACID".into()), Item::Project(1, "SONG".into())]);
        let events: Vec<Event> = rx.try_iter().collect();
        assert!(events.contains(&Event::Downloading { name: "ACID".into(), done: 1, total: 3 }), "{events:?}");
        assert_eq!(events.last(), Some(&Event::Downloaded(Tally { new: 3, ..Tally::default() })));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn stopping_a_download_keeps_what_came_and_says_so() {
        let base = std::env::temp_dir().join(format!("odj-librarian-test-cycles-stop-{}", std::process::id()));
        let (tx, rx) = mpsc::channel();
        let cancel = AtomicBool::new(true);
        let mut download = Download::new(vec![Target::Item(Item::Preset("/ACID".into()))], false);
        download.run(&mut with_reads(10), &base, &tx, &cancel).unwrap();
        assert_eq!(rx.try_iter().last(), Some(Event::Downloaded(Tally { cancelled: true, ..Tally::default() })));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn deleting_keeps_each_on_disk_first_and_a_folder_goes_last() {
        let base = std::env::temp_dir().join(format!("odj-librarian-test-cycles-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (tx, rx) = mpsc::channel();

        let mut cycles = with_reads(10);
        delete(&mut cycles, &base, &Target::Folder("/Drums".into()), &tx).unwrap();
        assert_eq!(cycles.deleted, vec!["Drums/KICK".to_string(), "/Drums/".into()]);
        assert!(library::mirror_path(&base, &Item::Preset("/Drums/KICK".into())).exists());
        assert_eq!(rx.try_iter().last(), Some(Event::Deleted { name: "the folder Drums".into(), kept: 1 }));

        // On disk already, just so: nothing new kept.
        let mut cycles = with_reads(10);
        delete(&mut cycles, &base, &Target::Item(Item::Preset("/Drums/KICK".into())), &tx).unwrap();
        assert_eq!(rx.try_iter().last(), Some(Event::Deleted { name: "Drums/KICK".into(), kept: 0 }));

        // Not read, not deleted.
        let mut cycles = with_reads(0);
        assert!(delete(&mut cycles, &base, &Target::Item(Item::Project(1, "SONG".into())), &tx).is_err());
        assert!(cycles.deleted.is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
