//! What odj-librarian shows, and what its keys do.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};

use crate::library::{self, Entry};
use crate::microfreak::{Header, PRESETS};
use crate::worker::{Command, Event, Worker};

/// How far PgUp/PgDn move.
const PAGE: usize = 20;
/// How long a status message shows, as in the other apps.
const STATUS_TIME: Duration = Duration::from_secs(4);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pane {
    Disk,
    Synth,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Synth {
    Absent,
    /// Plugged in, but not answering yet: booting.
    Waiting,
    /// Found, but it can't be used — why.
    Unusable(String),
    Connected { firmware: String, listed: bool },
}

/// What `y` goes ahead with.
#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    /// The file `path` into `slot`, replacing the preset there.
    Upload { path: PathBuf, slot: u16 },
    /// These presets — every one that isn't empty, or the selected one.
    /// With files on disk of presets with these names, `y` replaces them
    /// and `n` skips their presets.
    Download { slots: Vec<u16>, same_names: usize },
    /// The file `path` from disk.
    Delete(PathBuf),
}

impl Pending {
    /// The keys that answer, and what each does — for the footer. Any
    /// other key is "no" too.
    pub fn answers(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Pending::Upload { .. } => &[("y", "replace"), ("Esc", "cancel")],
            Pending::Download { same_names: 0, .. } => &[("y", "download"), ("Esc", "cancel")],
            Pending::Download { .. } => &[("y", "replace"), ("n", "skip"), ("Esc", "cancel")],
            Pending::Delete(_) => &[("y", "delete"), ("Esc", "cancel")],
        }
    }
}

/// A dump under way: `done` of `total`, now on `slot`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Dumping {
    pub slot: u16,
    pub done: usize,
    pub total: usize,
}

pub struct App {
    pub dir: PathBuf,
    pub disk: Vec<Entry>,
    pub disk_selected: usize,
    pub synth: Synth,
    /// Each preset's header, as far as it's been read.
    pub slots: Vec<Header>,
    pub synth_selected: usize,
    pub focus: Pane,
    pub dumping: Option<Dumping>,
    /// Asked to stop the dump under way.
    pub stopping: bool,
    /// Presets left out of the dump under way, their names on disk already.
    skipped: usize,
    /// A preset being written: its slot and name.
    pub uploading: Option<(u16, String)>,
    /// How far it's got: done of total.
    pub upload_progress: (usize, usize),
    /// Something waiting for `y`, and the question.
    pub confirm: Option<(Pending, String)>,
    /// A message for the footer, and since when: shown for [`STATUS_TIME`].
    status: Option<(String, Instant)>,
    pub quit: bool,
    /// Set when one's just connected, for whoever shows this view.
    pub just_connected: bool,
    commands: Sender<Command>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl App {
    /// Watches for a MicroFreak, keeping its presets in `dir`.
    pub fn new(dir: PathBuf) -> App {
        let Worker { commands, events, cancel } = Worker::start(dir.clone());
        App::with(dir, commands, events, cancel)
    }

    pub fn with(dir: PathBuf, commands: Sender<Command>, events: Receiver<Event>, cancel: Arc<AtomicBool>) -> App {
        let disk = library::list(&dir);
        App {
            dir,
            disk,
            disk_selected: 0,
            synth: Synth::Absent,
            slots: Vec::new(),
            synth_selected: 0,
            focus: Pane::Synth,
            dumping: None,
            stopping: false,
            skipped: 0,
            uploading: None,
            upload_progress: (0, 0),
            confirm: None,
            status: None,
            quit: false,
            just_connected: false,
            commands,
            events,
            cancel,
        }
    }

    /// Takes in what the MicroFreak's side said. Call once a frame.
    pub fn tick(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.event(event);
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Absent => {
                if self.dumping.take().is_some() {
                    self.set_status("MicroFreak unplugged — download stopped");
                    self.rescan();
                }
                if let Some((slot, name)) = self.uploading.take() {
                    self.set_status(format!("MicroFreak unplugged while writing {name} to preset {} — check it", slot + 1));
                    self.rescan();
                }
                self.confirm = None;
                self.synth = Synth::Absent;
                self.slots.clear();
            }
            Event::Waiting => {
                self.synth = Synth::Waiting;
                self.slots.clear();
            }
            Event::Unusable(why) => {
                self.synth = Synth::Unusable(why);
                self.slots.clear();
            }
            Event::Connected { firmware } => {
                self.set_status(format!("MicroFreak connected (firmware {firmware})"));
                self.synth = Synth::Connected { firmware, listed: false };
                self.slots.clear();
                self.just_connected = true;
            }
            Event::Header(slot, header) => {
                let slot = usize::from(slot);
                if slot < self.slots.len() {
                    self.slots[slot] = header;
                } else if slot == self.slots.len() {
                    self.slots.push(header);
                }
            }
            Event::Listed => {
                if let Synth::Connected { listed, .. } = &mut self.synth {
                    *listed = true;
                }
            }
            Event::Dumping { slot, done, total } => self.dumping = Some(Dumping { slot, done, total }),
            Event::Saved { path, new, .. } => {
                if new {
                    self.disk.retain(|e| e.path != path);
                    let info = crate::microfreak::read_text(&path)
                        .and_then(|t| crate::microfreak::parse_info(&t))
                        .map_err(|e| e.to_string());
                    self.disk.push(Entry { path, info });
                    self.disk.sort_by_key(|e| e.file_name().to_lowercase());
                }
            }
            Event::Removed(path) => self.disk.retain(|e| e.path != path),
            Event::Dumped { saved, replaced, already, init, cancelled } => {
                self.dumping = None;
                self.stopping = false;
                let mut parts = vec![format!("{saved} saved")];
                if replaced > 0 {
                    parts.push(format!("{replaced} replaced"));
                }
                let already = already + std::mem::take(&mut self.skipped);
                if already > 0 {
                    parts.push(format!("{already} skipped, already on disk"));
                }
                if init > 0 {
                    parts.push(format!("{init} empty (Init) skipped"));
                }
                let what = if cancelled { "Download stopped" } else { "Downloaded" };
                self.set_status(format!("{what}: {}", parts.join(", ")));
                self.rescan();
            }
            Event::Uploading { slot, name } => {
                self.uploading = Some((slot, name));
                self.upload_progress = (0, 0);
            }
            Event::UploadProgress { done, total } => self.upload_progress = (done, total),
            Event::Uploaded { slot, name, replaced, verified } => {
                self.uploading = None;
                let mut status = if verified {
                    format!("Uploaded {name} to preset {:03}", slot + 1)
                } else {
                    format!("Uploaded {name} to preset {:03}, but reading it back gives something else", slot + 1)
                };
                if let Some((old, path, new)) = replaced {
                    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    let kept = if new { "saved as" } else { "already on disk as" };
                    status.push_str(&format!(" — {old}, which it replaced, {kept} {file}"));
                }
                self.set_status(status);
                self.rescan();
            }
            Event::Error(e) => {
                if self.uploading.take().is_some() {
                    self.rescan();
                }
                if self.dumping.take().is_some() {
                    self.stopping = false;
                    self.skipped = 0;
                    self.rescan();
                }
                self.set_status(e);
            }
        }
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
    }

    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.status = None;
    }

    /// The status message, while it's fresh.
    pub fn status(&self) -> Option<&str> {
        self.status.as_ref().filter(|(_, at)| at.elapsed() < STATUS_TIME).map(|(msg, _)| msg.as_str())
    }

    /// Whether a download can start: the MicroFreak's listed and nothing's
    /// under way.
    pub fn can_start(&self) -> bool {
        self.listed() && !self.busy()
    }

    /// Reads the folder again.
    fn rescan(&mut self) {
        self.disk = library::list(&self.dir);
        self.disk_selected = self.disk_selected.min(self.disk.len().saturating_sub(1));
    }

    fn listed(&self) -> bool {
        matches!(self.synth, Synth::Connected { listed: true, .. })
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        if let Some((pending, _)) = self.confirm.take() {
            let (yes, no) = (key.code == KeyCode::Char('y'), key.code == KeyCode::Char('n'));
            match pending {
                Pending::Upload { path, slot } if yes => self.send_upload(path, slot),
                Pending::Upload { .. } => self.set_status("Not uploaded"),
                Pending::Download { slots, same_names } if yes => self.start_dump(slots, same_names > 0),
                Pending::Download { slots, same_names } if no && same_names > 0 => self.skip_on_disk(slots),
                Pending::Download { .. } => self.set_status("Not downloaded"),
                Pending::Delete(path) if yes => self.delete_file(&path),
                Pending::Delete(_) => self.set_status("Not deleted"),
            }
            return;
        }
        let (selected, len) = match self.focus {
            Pane::Disk => (&mut self.disk_selected, self.disk.len()),
            Pane::Synth => (&mut self.synth_selected, self.slots.len()),
        };
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Tab | KeyCode::BackTab | KeyCode::Left | KeyCode::Right => {
                self.focus = if self.focus == Pane::Disk { Pane::Synth } else { Pane::Disk };
            }
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => *selected = (*selected + 1).min(last),
            KeyCode::PageUp => *selected = selected.saturating_sub(PAGE),
            KeyCode::PageDown => *selected = (*selected + PAGE).min(last),
            KeyCode::Home => *selected = 0,
            KeyCode::End => *selected = last,
            KeyCode::Esc if self.dumping.is_some() => {
                self.cancel.store(true, Ordering::Relaxed);
                self.stopping = true;
                self.set_status("Stopping after this preset…");
            }
            KeyCode::Char('r' | 'R') => self.refresh(),
            KeyCode::Char('d') | KeyCode::Enter if self.focus == Pane::Synth => self.dump_selected(),
            KeyCode::Char('D') if self.focus == Pane::Synth => self.dump_all(),
            KeyCode::Char('u') | KeyCode::Enter if self.focus == Pane::Disk => self.upload(),
            KeyCode::Char('x') | KeyCode::Delete if self.focus == Pane::Disk => self.delete(),
            _ => {}
        }
    }

    fn refresh(&mut self) {
        self.rescan();
        if self.busy() {
            return;
        }
        match self.synth {
            Synth::Connected { .. } => {
                self.slots.clear();
                if let Synth::Connected { listed, .. } = &mut self.synth {
                    *listed = false;
                }
                let _ = self.commands.send(Command::Relist);
            }
            Synth::Unusable(_) => {
                self.set_status("Trying the MicroFreak again…");
                let _ = self.commands.send(Command::Relist);
            }
            Synth::Absent | Synth::Waiting => {}
        }
    }

    /// Whether `x` would delete something now: for the footer.
    pub fn can_delete(&self) -> bool {
        self.focus == Pane::Disk && !self.busy() && self.disk_selected < self.disk.len()
    }

    /// x: asks, then deletes the selected file from disk.
    fn delete(&mut self) {
        if self.busy() {
            self.set_status("Wait for the MicroFreak to finish");
            return;
        }
        let Some(entry) = self.disk.get(self.disk_selected) else { return };
        // The preset's name, unless the file's says it.
        let stem = entry.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let preset = match &entry.info {
            Ok(info) if stem != crate::library::file_stem(&info.name) => format!(" (the preset {})", info.name),
            _ => String::new(),
        };
        let question = format!("Delete {}{preset} from disk?", entry.file_name());
        self.confirm = Some((Pending::Delete(entry.path.clone()), question));
    }

    fn delete_file(&mut self, path: &std::path::Path) {
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match std::fs::remove_file(path) {
            Ok(()) => self.set_status(format!("Deleted {file} from disk")),
            Err(e) => self.set_status(format!("Couldn't delete {file}: {e}")),
        }
        self.rescan();
    }

    fn busy(&self) -> bool {
        self.dumping.is_some() || self.uploading.is_some()
    }

    /// Whether a dump or an upload can start now — if not, says why.
    fn can_dump(&mut self) -> bool {
        let why = if self.dumping.is_some() {
            "Already downloading — Esc stops it"
        } else if self.uploading.is_some() {
            "Wait for the upload to finish"
        } else if !self.listed() {
            "Wait for the MicroFreak's presets to be listed"
        } else {
            return true;
        };
        self.set_status(why);
        false
    }

    fn dump_selected(&mut self) {
        if !self.can_dump() {
            return;
        }
        let Some(header) = self.slots.get(self.synth_selected) else { return };
        if header.is_init() {
            self.set_status(format!("Preset {} is empty (Init)", self.synth_selected + 1));
            return;
        }
        let (slot, name) = (self.synth_selected as u16, header.name());
        let same_names = self.on_disk(&[name.clone()].into());
        if same_names == 0 {
            self.start_dump(vec![slot], false);
            return;
        }
        let files = if same_names == 1 { "the file".to_string() } else { format!("the {same_names} files") };
        let prompt = format!("Download preset {:03} {name}: replace {files} on disk named {name}?", slot + 1);
        self.confirm = Some((Pending::Download { slots: vec![slot], same_names }, prompt));
    }

    /// How many files on disk hold presets named one of `names`.
    fn on_disk(&self, names: &std::collections::HashSet<String>) -> usize {
        self.disk.iter().filter(|e| e.info.as_ref().is_ok_and(|i| names.contains(&i.name))).count()
    }

    fn dump_all(&mut self) {
        if !self.can_dump() {
            return;
        }
        let slots: Vec<u16> = (0..PRESETS).filter(|&s| self.slots.get(usize::from(s)).is_some_and(|h| !h.is_init())).collect();
        if slots.is_empty() {
            self.set_status("Every preset is empty (Init)");
            return;
        }
        let names: std::collections::HashSet<String> = slots.iter().map(|&s| self.slots[usize::from(s)].name()).collect();
        let same_names = self.on_disk(&names);
        let minutes = slots.len().div_ceil(60);
        let prompt = if same_names > 0 {
            format!(
                "Download all {} presets (about {minutes} min). Replace the {same_names} on disk with the same names?",
                slots.len()
            )
        } else {
            format!("Download all {} presets that aren't empty? (about {minutes} min)", slots.len())
        };
        self.confirm = Some((Pending::Download { slots, same_names }, prompt));
    }

    /// Writes the selected file into the selected slot — asking first if
    /// that replaces a preset.
    fn upload(&mut self) {
        if !self.can_dump() {
            return;
        }
        let Some(entry) = self.disk.get(self.disk_selected) else { return };
        let Some(header) = self.slots.get(self.synth_selected) else { return };
        let info = match &entry.info {
            Ok(info) => info,
            Err(e) => {
                self.set_status(format!("{} can't be read: {e}", entry.file_name()));
                return;
            }
        };
        let (path, slot) = (entry.path.clone(), self.synth_selected as u16);
        if header.is_init() {
            self.send_upload(path, slot);
        } else {
            let prompt = format!(
                "Replace preset {:03} {} with {}? ({} is saved to disk first)",
                slot + 1,
                header.name(),
                info.name,
                header.name()
            );
            self.confirm = Some((Pending::Upload { path, slot }, prompt));
        }
    }

    /// With the disk side focused, the slot `Enter` uploads into: the one
    /// selected on the MicroFreak side.
    pub fn upload_target(&self) -> Option<u16> {
        let listed = matches!(self.synth, Synth::Connected { listed: true, .. });
        (self.focus == Pane::Disk && listed && self.synth_selected < self.slots.len()).then_some(self.synth_selected as u16)
    }

    /// Downloads those of `slots` whose names aren't on disk yet — `n` to
    /// replacing: the rest are left alone.
    fn skip_on_disk(&mut self, slots: Vec<u16>) {
        let names: std::collections::HashSet<String> = self
            .disk
            .iter()
            .filter_map(|e| e.info.as_ref().ok().map(|i| i.name.clone()))
            .collect();
        let total = slots.len();
        let slots: Vec<u16> =
            slots.into_iter().filter(|&s| !self.slots.get(usize::from(s)).is_some_and(|h| names.contains(&h.name()))).collect();
        self.skipped = total - slots.len();
        if slots.is_empty() {
            let what = if total == 1 { "it's on disk already" } else { "every one's name is on disk already" };
            self.set_status(format!("Nothing downloaded: {what}"));
            self.skipped = 0;
            return;
        }
        self.start_dump(slots, false);
    }

    fn send_upload(&mut self, path: PathBuf, slot: u16) {
        self.uploading = Some((slot, String::new()));
        self.upload_progress = (0, 0);
        self.status = None;
        let _ = self.commands.send(Command::Upload { slot, path });
    }

    fn start_dump(&mut self, slots: Vec<u16>, replace: bool) {
        self.cancel.store(false, Ordering::Relaxed);
        self.stopping = false;
        self.dumping = Some(Dumping { slot: slots[0], done: 0, total: slots.len() });
        self.status = None;
        let _ = self.commands.send(Command::Dump { slots, replace });
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::microfreak::tests::header;
    use std::sync::mpsc;

    pub struct Harness {
        pub app: App,
        pub commands: Receiver<Command>,
        pub events: Sender<Event>,
    }

    pub fn harness(dir: PathBuf) -> Harness {
        let (command_tx, commands) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let app = App::with(dir, command_tx, event_rx, Arc::default());
        Harness { app, commands, events }
    }

    pub fn press(app: &mut App, code: KeyCode) {
        app.key(KeyEvent::new(code, KeyModifiers::NONE));
    }

    /// A MicroFreak with these presets, listed.
    pub fn connect(h: &mut Harness, presets: &[(&str, u8, bool)]) {
        h.events.send(Event::Connected { firmware: "5.0.0.0".into() }).unwrap();
        for (slot, &(name, category, init)) in presets.iter().enumerate() {
            h.events.send(Event::Header(slot as u16, header(name, category, init))).unwrap();
        }
        h.events.send(Event::Listed).unwrap();
        h.app.tick();
    }

    fn no_dir() -> PathBuf {
        std::env::temp_dir().join("odj-librarian-test-nothing-here")
    }

    #[test]
    fn d_dumps_the_selected_preset_and_capital_d_every_one_not_empty() {
        let mut h = harness(no_dir());
        press(&mut h.app, KeyCode::Char('D'));
        assert!(h.commands.try_recv().is_err(), "nothing to dump with no MicroFreak");

        connect(&mut h, &[("Bass", 0, false), ("Init", 0, true), ("Lead", 3, false)]);
        assert_eq!(h.app.slots.len(), 3);
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Char('d'));
        assert!(h.commands.try_recv().is_err(), "an Init preset isn't dumped");
        assert_eq!(h.app.status(), Some("Preset 2 is empty (Init)"));

        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Enter);
        assert!(matches!(h.commands.try_recv(), Ok(Command::Dump { slots: s, replace: false }) if s == [2]));
        press(&mut h.app, KeyCode::Char('D'));
        assert!(h.commands.try_recv().is_err(), "one dump at a time");

        h.events.send(Event::Dumped { saved: 1, replaced: 0, already: 0, init: 0, cancelled: false }).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Downloaded: 1 saved"));
        press(&mut h.app, KeyCode::Char('D'));
        assert!(h.commands.try_recv().is_err(), "D asks first");
        assert!(h.app.confirm.as_ref().is_some_and(|(_, q)| q.starts_with("Download all 2 presets that aren't empty? (about 1 min")));
        press(&mut h.app, KeyCode::Char('n'));
        assert!(h.commands.try_recv().is_err());
        assert_eq!(h.app.status(), Some("Not downloaded"));
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Char('y'));
        assert!(matches!(h.commands.try_recv(), Ok(Command::Dump { slots: s, replace: false }) if s == [0, 2]));
        press(&mut h.app, KeyCode::Esc);
        assert!(h.app.cancel.load(Ordering::Relaxed), "Esc stops a dump");
    }

    #[test]
    fn u_uploads_the_selected_file_into_the_selected_slot_asking_before_replacing_a_preset() {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-upload-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::library::save(&dir, &crate::microfreak::tests::preset("New Lead", 3)).unwrap();
        let mut h = harness(dir.clone());
        connect(&mut h, &[("Empty", 0, true), ("Old Bass", 0, false)]);
        press(&mut h.app, KeyCode::Char('u'));
        assert!(h.commands.try_recv().is_err(), "u is for the disk side");

        press(&mut h.app, KeyCode::Tab);
        press(&mut h.app, KeyCode::Char('u'));
        let file = dir.join("New Lead.mfp");
        assert!(matches!(h.commands.try_recv(), Ok(Command::Upload { slot: 0, path }) if path == file), "an empty slot: no asking");
        press(&mut h.app, KeyCode::Char('u'));
        assert_eq!(h.app.status(), Some("Wait for the upload to finish"));
        h.events.send(Event::Uploaded { slot: 0, name: "New Lead".into(), replaced: None, verified: true }).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Uploaded New Lead to preset 001"));

        press(&mut h.app, KeyCode::Tab);
        assert!(!crate::ui::tests::screen(&h.app).contains('▶'), "no target on the MicroFreak side");
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Tab);
        h.app.clear_status();
        let footer = crate::ui::tests::footer(&h.app);
        assert!(footer.starts_with("  Enter  upload to 002"), "the footer names the target: {footer}");
        assert!(crate::ui::tests::screen(&h.app).contains("▶002  Old Bass"), "and the MicroFreak side points at it");
        press(&mut h.app, KeyCode::Enter);
        assert!(h.app.confirm.as_ref().is_some_and(|(_, q)| q.starts_with("Replace preset 002 Old Bass with New Lead?")));
        let footer = crate::ui::tests::footer(&h.app);
        assert!(footer.starts_with(" Replace preset 002 Old Bass with New Lead? (Old Bass is saved to disk first)"), "{footer}");
        assert!(footer.trim_end().ends_with(" y  replace   Esc  cancel"), "badges, not text: {footer}");
        press(&mut h.app, KeyCode::Char('n'));
        assert!(h.commands.try_recv().is_err());
        assert_eq!(h.app.status(), Some("Not uploaded"));
        press(&mut h.app, KeyCode::Enter);
        press(&mut h.app, KeyCode::Char('y'));
        assert!(matches!(h.commands.try_recv(), Ok(Command::Upload { slot: 1, .. })));
        let kept = dir.join("Old Bass.mfpz");
        h.events.send(Event::Uploaded { slot: 1, name: "New Lead".into(), replaced: Some(("Old Bass".into(), kept, true)), verified: false }).unwrap();
        h.app.tick();
        assert_eq!(
            h.app.status(),
            Some("Uploaded New Lead to preset 002, but reading it back gives something else — Old Bass, which it replaced, saved as Old Bass.mfpz")
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn download_all_asks_whether_to_replace_the_files_of_presets_with_the_same_names() {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-replace-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::library::save(&dir, &crate::microfreak::tests::preset("Bass", 0)).unwrap();
        crate::library::save(&dir, &crate::microfreak::tests::preset("Not On It", 0)).unwrap();
        let mut h = harness(dir.clone());
        connect(&mut h, &[("Bass", 0, false), ("Lead", 3, false)]);

        press(&mut h.app, KeyCode::Char('D'));
        let prompt = &h.app.confirm.as_ref().unwrap().1;
        assert!(prompt.contains("Replace the 1 on disk with the same names?"), "{prompt}");
        press(&mut h.app, KeyCode::Char('y'));
        assert!(matches!(h.commands.try_recv(), Ok(Command::Dump { replace: true, .. })));
        h.events.send(Event::Removed(dir.join("Not On It.mfp"))).unwrap();
        h.app.tick();
        assert_eq!(h.app.disk.len(), 1, "a removed file leaves the list");
        h.events.send(Event::Dumped { saved: 1, replaced: 1, already: 0, init: 0, cancelled: false }).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Downloaded: 1 saved, 1 replaced"));

        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Char('n'));
        assert!(
            matches!(h.commands.try_recv(), Ok(Command::Dump { slots: s, replace: false }) if s == [1]),
            "n skips Bass, on disk already, and downloads the rest"
        );
        h.events.send(Event::Dumped { saved: 1, replaced: 0, already: 0, init: 0, cancelled: false }).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Downloaded: 1 saved, 1 skipped, already on disk"));
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Esc);
        assert!(h.commands.try_recv().is_err());
        assert_eq!(h.app.status(), Some("Not downloaded"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn downloading_one_preset_asks_only_if_its_name_is_on_disk_already() {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-replace-one-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::library::save(&dir, &crate::microfreak::tests::preset("Bass", 0)).unwrap();
        let mut h = harness(dir.clone());
        connect(&mut h, &[("Bass", 0, false), ("Lead", 3, false)]);

        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Enter);
        assert!(matches!(h.commands.try_recv(), Ok(Command::Dump { slots: s, replace: false }) if s == [1]), "a new name: straight away");
        h.events.send(Event::Dumped { saved: 1, replaced: 0, already: 0, init: 0, cancelled: false }).unwrap();
        h.app.tick();

        press(&mut h.app, KeyCode::Up);
        press(&mut h.app, KeyCode::Enter);
        assert!(h.commands.try_recv().is_err(), "Bass is on disk: asks");
        let footer = crate::ui::tests::footer(&h.app);
        assert!(footer.starts_with(" Download preset 001 Bass: replace the file on disk named Bass?"), "{footer}");
        assert!(footer.trim_end().ends_with(" y  replace   n  skip   Esc  cancel"), "{footer}");
        press(&mut h.app, KeyCode::Char('y'));
        assert!(matches!(h.commands.try_recv(), Ok(Command::Dump { slots: s, replace: true }) if s == [0]));
        h.events.send(Event::Dumped { saved: 0, replaced: 1, already: 0, init: 0, cancelled: false }).unwrap();
        h.app.tick();

        press(&mut h.app, KeyCode::Enter);
        press(&mut h.app, KeyCode::Char('n'));
        assert!(h.commands.try_recv().is_err(), "n skips it");
        assert_eq!(h.app.status(), Some("Nothing downloaded: it's on disk already"));
        press(&mut h.app, KeyCode::Enter);
        press(&mut h.app, KeyCode::Esc);
        assert!(h.commands.try_recv().is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn unplugging_clears_the_synth_side_and_ends_a_dump() {
        let mut h = harness(no_dir());
        connect(&mut h, &[("Bass", 0, false)]);
        press(&mut h.app, KeyCode::Char('d'));
        h.events.send(Event::Absent).unwrap();
        h.app.tick();
        assert_eq!(h.app.synth, Synth::Absent);
        assert!(h.app.slots.is_empty() && h.app.dumping.is_none());
        assert_eq!(h.app.status(), Some("MicroFreak unplugged — download stopped"));
    }

    #[test]
    fn x_deletes_the_selected_file_from_disk_once_asked() {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-delete-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        crate::library::save(&dir, &crate::microfreak::tests::preset("Acid", 3)).unwrap();
        crate::library::save(&dir, &crate::microfreak::tests::preset("Bass", 3)).unwrap();
        std::fs::rename(dir.join("Bass.mfp"), dir.join("old.mfp")).unwrap();
        let mut h = harness(dir.clone());
        connect(&mut h, &[("Empty", 0, true)]);
        press(&mut h.app, KeyCode::Char('x'));
        assert!(h.app.confirm.is_none(), "not on the MicroFreak side");

        press(&mut h.app, KeyCode::Tab);
        h.app.clear_status();
        assert!(crate::ui::tests::footer(&h.app).contains("x delete"));
        press(&mut h.app, KeyCode::Char('x'));
        assert_eq!(h.app.confirm.as_ref().unwrap().1, "Delete Acid.mfp from disk?");
        press(&mut h.app, KeyCode::Esc);
        assert!(dir.join("Acid.mfp").exists());
        assert_eq!(h.app.status(), Some("Not deleted"));

        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Delete);
        assert_eq!(h.app.confirm.as_ref().unwrap().1, "Delete old.mfp (the preset Bass) from disk?");
        press(&mut h.app, KeyCode::Char('y'));
        assert!(!dir.join("old.mfp").exists());
        assert_eq!(h.app.disk.len(), 1);
        assert_eq!(h.app.disk_selected, 0);
        assert!(h.commands.try_iter().all(|c| !matches!(c, Command::Upload { .. })));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
