//! What the Model:Cycles view shows, and what its keys do. Both panes are
//! at the same place: a folder on the Cycles on the right, the folder on
//! disk that mirrors it on the left.

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::time::{Duration, Instant};

use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind};

use super::device::Item;
use super::library::{self, Entry, Place};
use super::worker::{Command, Event, Listing, Target, Tally, Worker, describe};
use crate::app::{Pane, Synth};
use crate::elektron::{self as el, PROJECT_SLOTS};

const PAGE: usize = 20;
const STATUS_TIME: Duration = Duration::from_secs(4);
/// How long something going wrong shows: longer, to be read.
const ERROR_TIME: Duration = Duration::from_secs(10);

/// A line on the Cycles' side.
#[derive(Debug, Clone, PartialEq)]
pub enum Row {
    /// At the top: its presets, or its projects.
    Section(Place),
    Folder(String),
    Preset { name: String, size: u32 },
    Project { slot: u32, name: String },
    Empty(u32),
}

/// What `y` goes ahead with.
#[derive(Debug, Clone, PartialEq)]
pub enum Pending {
    /// With `choice`, `n` downloads without replacing what differs.
    Download { targets: Vec<Target>, choice: bool },
    Upload { path: PathBuf, place: Place, slot: Option<u32> },
    Delete(Deletion),
}

/// What `x` deletes.
#[derive(Debug, Clone, PartialEq)]
pub enum Deletion {
    /// A file or folder on disk.
    Disk(PathBuf),
    /// From the Cycles, kept on disk first.
    Cycles(Target),
}

impl Pending {
    pub fn answers(&self) -> &'static [(&'static str, &'static str)] {
        match self {
            Pending::Download { choice: true, .. } => &[("y", "replace"), ("n", "keep"), ("Esc", "cancel")],
            Pending::Download { choice: false, .. } => &[("y", "replace"), ("Esc", "cancel")],
            Pending::Upload { .. } => &[("y", "replace"), ("Esc", "cancel")],
            Pending::Delete(_) => &[("y", "delete"), ("Esc", "cancel")],
        }
    }
}

/// A download under way: now on `name`, `done` of `total` (0 while
/// still looking through folders).
#[derive(Debug, Clone, PartialEq)]
pub struct Downloading {
    pub name: String,
    pub done: usize,
    pub total: usize,
    /// The Cycles went away: it carries on once it's back.
    pub paused: bool,
}

pub struct CyclesApp {
    pub base: PathBuf,
    pub place: Place,
    pub synth: Synth,
    pub rows: Vec<Row>,
    pub cycles_selected: usize,
    pub disk: Vec<Entry>,
    pub disk_selected: usize,
    pub focus: Pane,
    pub downloading: Option<Downloading>,
    pub stopping: bool,
    pub uploading: Option<String>,
    pub deleting: Option<String>,
    pub confirm: Option<(Pending, String)>,
    status: Option<(String, Instant)>,
    /// Whether the status says something went wrong: shown longer, and
    /// not covered by "connected" when the Cycles comes back.
    status_is_error: bool,
    /// The preset folder, seen on disk, that the Cycles doesn't have: it,
    /// and the folders in it, aren't asked for (it leaves a listing of a
    /// folder it hasn't unanswered).
    not_on_cycles: Option<String>,
    /// Set when one's just connected, for whoever shows this view.
    pub just_connected: bool,
    commands: Sender<Command>,
    events: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

impl CyclesApp {
    pub fn new(base: PathBuf) -> CyclesApp {
        let Worker { commands, events, cancel } = Worker::start(base.clone());
        CyclesApp::with(base, commands, events, cancel)
    }

    pub fn with(base: PathBuf, commands: Sender<Command>, events: Receiver<Event>, cancel: Arc<AtomicBool>) -> CyclesApp {
        let disk = library::list(&base, &Place::Top);
        CyclesApp {
            base,
            place: Place::Top,
            synth: Synth::Absent,
            rows: Vec::new(),
            cycles_selected: 0,
            disk,
            disk_selected: 0,
            focus: Pane::Synth,
            downloading: None,
            stopping: false,
            uploading: None,
            deleting: None,
            confirm: None,
            status: None,
            status_is_error: false,
            not_on_cycles: None,
            just_connected: false,
            commands,
            events,
            cancel,
        }
    }

    pub fn tick(&mut self) {
        while let Ok(event) = self.events.try_recv() {
            self.event(event);
        }
    }

    fn event(&mut self, event: Event) {
        match event {
            Event::Absent | Event::Waiting | Event::Unusable(_) => {
                // A paused download waits for it to come back.
                let waiting = self.downloading.as_ref().is_some_and(|d| d.paused);
                if self.uploading.is_some() {
                    self.set_error("The Model:Cycles went away during the upload — it may not have finished: check it once it's back");
                } else if self.deleting.is_some() {
                    self.set_error("The Model:Cycles went away during the delete — some may be left: what's gone is on disk");
                } else if self.downloading.is_some() && !waiting {
                    self.set_status("Model:Cycles unplugged — stopped");
                }
                if !waiting {
                    self.downloading = None;
                }
                self.uploading = None;
                self.deleting = None;
                self.confirm = None;
                self.rows.clear();
                self.rescan();
                self.synth = match event {
                    Event::Waiting => Synth::Waiting,
                    Event::Unusable(why) => Synth::Unusable(why),
                    _ => Synth::Absent,
                };
            }
            Event::Connected { firmware } => {
                // What went wrong stays up: it's why it reconnected.
                if !(self.status_is_error && self.status().is_some()) {
                    self.set_status(format!("Model:Cycles connected (firmware {firmware})"));
                }
                self.synth = Synth::Connected { firmware, listed: false };
                self.just_connected = true;
                self.relist();
            }
            Event::Listed(place, listing) => {
                if place != self.place {
                    return;
                }
                self.rows = rows(&listing);
                self.cycles_selected = self.cycles_selected.min(self.rows.len().saturating_sub(1));
                if let Synth::Connected { listed, .. } = &mut self.synth {
                    *listed = true;
                }
            }
            Event::Downloading { name, done, total } => {
                self.downloading = Some(Downloading { name, done, total, paused: false });
            }
            Event::Paused => {
                if let Some(d) = &mut self.downloading {
                    d.paused = true;
                }
            }
            Event::Downloaded(tally) => {
                self.downloading = None;
                self.stopping = false;
                self.set_status(summary(&tally));
                self.rescan();
            }
            Event::Uploading { name } => self.uploading = Some(name),
            Event::Uploaded { name, kept, verified } => {
                self.uploading = None;
                let mut status = format!("Uploaded {name}");
                if !verified {
                    status.push_str(", but reading it back gives something else");
                }
                if let Some((path, new)) = kept {
                    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    status.push_str(&format!(" — what it replaced is {} {file}", if new { "saved as" } else { "on disk already as" }));
                }
                self.set_status(status);
                // Any folder it went into is there now.
                self.not_on_cycles = None;
                self.rescan();
                self.relist();
            }
            Event::AlreadyThere { name } => {
                self.uploading = None;
                self.set_status(format!("{name} is on the Model:Cycles already, just as it is"));
            }
            Event::Deleting { name } => self.deleting = Some(name),
            Event::Deleted { name, kept } => {
                self.deleting = None;
                let kept = match kept {
                    0 if name.starts_with("the folder ") => " (what was in it is on disk)".to_string(),
                    0 => " (it's on disk)".to_string(),
                    1 => " — saved to disk first".to_string(),
                    n => format!(" — {n} saved to disk first"),
                };
                self.set_status(format!("Deleted {name} from the Model:Cycles{kept}"));
                self.rescan();
                self.relist();
            }
            Event::Error(e) => {
                self.downloading = None;
                self.stopping = false;
                self.uploading = None;
                self.deleting = None;
                self.set_error(e);
                self.rescan();
            }
        }
    }

    fn set_status(&mut self, msg: impl Into<String>) {
        self.status = Some((msg.into(), Instant::now()));
        self.status_is_error = false;
    }

    fn set_error(&mut self, msg: impl Into<String>) {
        self.set_status(msg);
        self.status_is_error = true;
    }

    #[cfg(test)]
    pub fn clear_status(&mut self) {
        self.status = None;
    }

    pub fn status(&self) -> Option<&str> {
        let time = if self.status_is_error { ERROR_TIME } else { STATUS_TIME };
        self.status.as_ref().filter(|(_, at)| at.elapsed() < time).map(|(msg, _)| msg.as_str())
    }

    pub fn busy(&self) -> bool {
        self.downloading.is_some() || self.uploading.is_some() || self.deleting.is_some()
    }

    pub fn listed(&self) -> bool {
        matches!(self.synth, Synth::Connected { listed: true, .. })
    }

    fn connected(&self) -> bool {
        matches!(self.synth, Synth::Connected { .. })
    }

    fn rescan(&mut self) {
        self.disk = library::list(&self.base, &self.place);
        self.disk_selected = self.disk_selected.min(self.disk.len().saturating_sub(1));
    }

    /// Asks for what's at the place again.
    fn relist(&mut self) {
        let missing = self.missing();
        if let Synth::Connected { listed, .. } = &mut self.synth {
            if missing {
                // Nothing there to ask for.
                self.rows.clear();
                *listed = true;
            } else {
                *listed = false;
                let _ = self.commands.send(Command::List(self.place.clone()));
            }
        }
    }

    /// Whether the place is a folder the Cycles doesn't have.
    fn missing(&self) -> bool {
        match (&self.place, &self.not_on_cycles) {
            (Place::Presets(path), Some(gone)) => path == gone || path.starts_with(&format!("{gone}/")),
            _ => false,
        }
    }

    /// Goes to `place`, on both sides.
    fn go(&mut self, place: Place, select: Option<String>) {
        self.place = place;
        if !self.missing() {
            self.not_on_cycles = None;
        }
        self.rows.clear();
        self.cycles_selected = 0;
        self.rescan();
        self.disk_selected = select.and_then(|name| self.disk.iter().position(|e| e.name == name)).unwrap_or(0);
        self.relist();
    }

    fn up(&mut self) {
        if let Some(up) = self.place.up() {
            let from = match &self.place {
                Place::Presets(p) if p != "/" => p.rsplit('/').next().map(String::from),
                Place::Presets(_) => Some("presets".into()),
                Place::Projects => Some("projects".into()),
                Place::Top => None,
            };
            self.go(up, from);
        }
    }

    pub fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if let Some((pending, _)) = self.confirm.take() {
            let (yes, no) = (key.code == KeyCode::Char('y'), key.code == KeyCode::Char('n'));
            match pending {
                Pending::Download { targets, .. } if yes => self.start_download(targets, true),
                Pending::Download { targets, choice: true } if no => self.start_download(targets, false),
                Pending::Download { .. } => self.set_status("Not downloaded"),
                Pending::Upload { path, place, slot } if yes => self.send_upload(path, place, slot),
                Pending::Upload { .. } => self.set_status("Not uploaded"),
                Pending::Delete(deletion) if yes => self.do_delete(deletion),
                Pending::Delete(_) => self.set_status("Not deleted"),
            }
            return;
        }
        let (selected, len) = match self.focus {
            Pane::Disk => (&mut self.disk_selected, self.disk.len()),
            Pane::Synth => (&mut self.cycles_selected, self.rows.len()),
        };
        let last = len.saturating_sub(1);
        match key.code {
            KeyCode::Tab | KeyCode::BackTab => self.focus = if self.focus == Pane::Disk { Pane::Synth } else { Pane::Disk },
            KeyCode::Up => *selected = selected.saturating_sub(1),
            KeyCode::Down => *selected = (*selected + 1).min(last),
            KeyCode::PageUp => *selected = selected.saturating_sub(PAGE),
            KeyCode::PageDown => *selected = (*selected + PAGE).min(last),
            KeyCode::Home => *selected = 0,
            KeyCode::End => *selected = last,
            KeyCode::Esc if self.downloading.is_some() => {
                self.cancel.store(true, Ordering::Relaxed);
                self.stopping = true;
                let paused = self.downloading.as_ref().is_some_and(|d| d.paused);
                self.set_status(if paused { "Stopping…" } else { "Stopping after this one…" });
            }
            KeyCode::Left | KeyCode::Backspace => self.up(),
            KeyCode::Char('r' | 'R') => self.refresh(),
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('d' | 'u') => self.enter(key.code),
            KeyCode::Char('D') if self.focus == Pane::Synth => self.download_all(),
            KeyCode::Char('x') | KeyCode::Delete => self.delete(),
            _ => {}
        }
    }

    fn refresh(&mut self) {
        self.rescan();
        if self.busy() {
            return;
        }
        match self.synth {
            Synth::Connected { .. } => self.relist(),
            Synth::Unusable(_) => {
                self.set_status("Trying the Model:Cycles again…");
                let _ = self.commands.send(Command::Retry);
            }
            Synth::Absent | Synth::Waiting => {}
        }
    }

    /// Enter: into a folder, or the selected preset or project across.
    fn enter(&mut self, code: KeyCode) {
        let opening = matches!(code, KeyCode::Enter | KeyCode::Right);
        match self.focus {
            Pane::Synth => match self.rows.get(self.cycles_selected).cloned() {
                Some(Row::Section(place)) if opening => self.go(place, None),
                Some(Row::Folder(name)) if opening => {
                    let place = self.place.child(&name);
                    self.go(place, None);
                }
                Some(Row::Preset { name, .. }) if code != KeyCode::Char('u') => {
                    let Place::Presets(dir) = &self.place else { return };
                    self.download_one(Item::Preset(library::join(dir, &name)));
                }
                Some(Row::Project { slot, name, .. }) if code != KeyCode::Char('u') => self.download_one(Item::Project(slot, name)),
                Some(Row::Empty(slot)) if code != KeyCode::Char('u') => self.set_status(format!("Project slot {slot:03} is empty")),
                _ => {}
            },
            Pane::Disk => match self.disk.get(self.disk_selected).cloned() {
                Some(entry) if entry.dir && opening => {
                    let place = match &self.place {
                        Place::Top if entry.name == "projects" => Place::Projects,
                        Place::Top => Place::Presets("/".into()),
                        place => {
                            // Not in the Cycles' listing here: it hasn't got it.
                            let on_cycles = self.rows.contains(&Row::Folder(entry.name.clone()));
                            let child = place.child(&entry.name);
                            if let Place::Presets(path) = &child
                                && self.listed()
                                && !self.missing()
                                && !on_cycles
                            {
                                self.not_on_cycles = Some(path.clone());
                            }
                            child
                        }
                    };
                    self.go(place, None);
                }
                Some(entry) if !entry.dir && code != KeyCode::Char('d') => self.upload(entry.path),
                _ => {}
            },
        }
    }

    /// Whether something can be sent now — if not, says why.
    fn can_start(&mut self) -> bool {
        let why = if self.downloading.is_some() {
            "Already downloading — Esc stops it"
        } else if self.uploading.is_some() {
            "Wait for the upload to finish"
        } else if self.deleting.is_some() {
            "Wait for the delete to finish"
        } else if !self.connected() {
            "No Model:Cycles connected"
        } else if !self.listed() {
            "Wait for the Model:Cycles to list"
        } else {
            return true;
        };
        self.set_status(why);
        false
    }

    /// Whether downloading can start now: for the footer.
    pub fn ready(&self) -> bool {
        self.listed() && !self.busy()
    }

    fn download_one(&mut self, item: Item) {
        if !self.can_start() {
            return;
        }
        let what = describe(&item);
        let targets = vec![Target::Item(item.clone())];
        if library::mirror_path(&self.base, &item).exists() || matches!(item, Item::Project(..)) && self.slot_on_disk(&item) {
            let prompt = format!("Download {what}: replace what's on disk, if it's changed?");
            self.confirm = Some((Pending::Download { targets, choice: false }, prompt));
        } else {
            self.start_download(targets, false);
        }
    }

    /// Whether a project's slot has a file on disk, under whatever name.
    fn slot_on_disk(&self, item: &Item) -> bool {
        let Item::Project(slot, _) = item else { return false };
        let prefix = format!("{} ", library::slot_label(*slot));
        library::list(&self.base, &Place::Projects).iter().any(|e| e.name.starts_with(&prefix))
    }

    /// D: everything here, and in the folders in it.
    fn download_all(&mut self) {
        if !self.can_start() {
            return;
        }
        let targets = match &self.place {
            Place::Top => vec![Target::Folder("/".into()), Target::Projects],
            Place::Presets(dir) => vec![Target::Folder(dir.clone())],
            Place::Projects => vec![Target::Projects],
        };
        let what = match &self.place {
            Place::Top => "every preset and project".to_string(),
            place => format!("everything in {} and its folders", place.label()),
        };
        let prompt = format!("Download {what}. Files on disk that differ: replace them?");
        self.confirm = Some((Pending::Download { targets, choice: true }, prompt));
    }

    /// With the disk side focused in the projects, the slot `Enter`
    /// uploads into: the one selected on the Cycles' side.
    pub fn upload_target(&self) -> Option<u32> {
        if self.focus != Pane::Disk || self.place != Place::Projects || !self.listed() {
            return None;
        }
        match self.rows.get(self.cycles_selected)? {
            Row::Project { slot, .. } | Row::Empty(slot) => Some(*slot),
            _ => None,
        }
    }

    fn upload(&mut self, path: PathBuf) {
        if !self.can_start() {
            return;
        }
        let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let name = match std::fs::read(&path).map_err(anyhow::Error::from).and_then(|b| el::unpack(&b)) {
            Ok((name, _)) => name,
            Err(e) => {
                self.set_status(format!("{file} can't be read: {e:#}"));
                return;
            }
        };
        let place = self.place.clone();
        match &place {
            Place::Presets(_) => {
                let there = self.rows.iter().any(|r| matches!(r, Row::Preset { name: n, .. } if *n == name));
                if there {
                    let prompt = format!("Replace the preset {name} in {} on the Model:Cycles? (it's kept on disk first)", place.label());
                    self.confirm = Some((Pending::Upload { path, place, slot: None }, prompt));
                } else {
                    self.send_upload(path, place, None);
                }
            }
            Place::Projects => {
                let Some(slot) = self.upload_target() else { return };
                match self.rows.iter().find(|r| matches!(r, Row::Project { slot: s, .. } if *s == slot)) {
                    Some(Row::Project { name: old, .. }) => {
                        let prompt =
                            format!("Replace project {slot:03} {old} with {name}? ({old} is kept on disk first)");
                        self.confirm = Some((Pending::Upload { path, place, slot: Some(slot) }, prompt));
                    }
                    _ => self.send_upload(path, place, Some(slot)),
                }
            }
            Place::Top => {}
        }
    }

    /// What `x` would delete, and the question it asks; `None` if
    /// nothing selected can be.
    pub fn deletion(&self) -> Option<(Deletion, String)> {
        let kept = "kept on disk first";
        match self.focus {
            Pane::Synth => {
                let (target, question) = match (self.rows.get(self.cycles_selected)?, &self.place) {
                    (Row::Folder(name), Place::Presets(dir)) => {
                        let path = library::join(dir, name);
                        let question = format!(
                            "Delete the folder {} and everything in it from the Model:Cycles? (each {kept})",
                            path.trim_start_matches('/')
                        );
                        (Target::Folder(path), question)
                    }
                    (Row::Preset { name, .. }, Place::Presets(dir)) => {
                        let item = Item::Preset(library::join(dir, name));
                        let question = format!("Delete {} from the Model:Cycles? ({kept})", describe(&item));
                        (Target::Item(item), question)
                    }
                    (Row::Project { slot, name }, _) => {
                        let item = Item::Project(*slot, name.clone());
                        let question = format!("Delete {} from the Model:Cycles? ({kept})", describe(&item));
                        (Target::Item(item), question)
                    }
                    _ => return None,
                };
                Some((Deletion::Cycles(target), question))
            }
            Pane::Disk => {
                let entry = self.disk.get(self.disk_selected)?;
                if self.place == Place::Top {
                    return None;
                }
                let question = if entry.dir {
                    let files = count_files(&entry.path);
                    let what = match files {
                        0 => "it's empty".to_string(),
                        1 => "1 file in it".to_string(),
                        n => format!("{n} files in it"),
                    };
                    format!("Delete the folder {} from disk? ({what})", entry.name)
                } else {
                    let file = entry.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                    format!("Delete {file} from disk?")
                };
                Some((Deletion::Disk(entry.path.clone()), question))
            }
        }
    }

    /// Whether `x` would delete something now: for the footer.
    pub fn can_delete(&self) -> bool {
        match self.focus {
            Pane::Synth => {
                self.ready()
                    && matches!(
                        (self.rows.get(self.cycles_selected), &self.place),
                        (Some(Row::Folder(_) | Row::Preset { .. }), Place::Presets(_)) | (Some(Row::Project { .. }), _)
                    )
            }
            Pane::Disk => !self.busy() && self.place != Place::Top && self.disk_selected < self.disk.len(),
        }
    }

    /// x: asks, then deletes what's selected on the focused side.
    fn delete(&mut self) {
        let Some((deletion, question)) = self.deletion() else { return };
        match &deletion {
            Deletion::Cycles(_) if !self.can_start() => return,
            Deletion::Disk(_) if self.busy() => {
                self.set_status("Wait for the Model:Cycles to finish");
                return;
            }
            _ => {}
        }
        self.confirm = Some((Pending::Delete(deletion), question));
    }

    fn do_delete(&mut self, deletion: Deletion) {
        match deletion {
            Deletion::Cycles(target) => {
                if !self.can_start() {
                    return;
                }
                self.deleting = Some(String::new());
                self.status = None;
                let _ = self.commands.send(Command::Delete(target));
            }
            Deletion::Disk(path) => {
                let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                let result = if path.is_dir() { std::fs::remove_dir_all(&path) } else { std::fs::remove_file(&path) };
                match result {
                    Ok(()) => self.set_status(format!("Deleted {file} from disk")),
                    Err(e) => self.set_error(format!("Couldn't delete {file}: {e}")),
                }
                self.rescan();
            }
        }
    }

    fn send_upload(&mut self, path: PathBuf, place: Place, slot: Option<u32>) {
        self.uploading = Some(String::new());
        self.status = None;
        let _ = self.commands.send(Command::Upload { path, place, slot });
    }

    fn start_download(&mut self, targets: Vec<Target>, replace: bool) {
        self.cancel.store(false, Ordering::Relaxed);
        self.stopping = false;
        self.downloading = Some(Downloading { name: String::new(), done: 0, total: 0, paused: false });
        self.status = None;
        let _ = self.commands.send(Command::Download { targets, replace });
    }
}

/// How many files are in the folder `dir` and those in it.
fn count_files(dir: &std::path::Path) -> usize {
    std::fs::read_dir(dir)
        .map(|read| read.flatten().map(|e| e.path()).map(|p| if p.is_dir() { count_files(&p) } else { 1 }).sum())
        .unwrap_or(0)
}

/// The lines a listing makes: every project slot, empty ones too.
fn rows(listing: &Listing) -> Vec<Row> {
    match listing {
        Listing::Top => vec![Row::Section(Place::Presets("/".into())), Row::Section(Place::Projects)],
        Listing::Presets(entries) => entries
            .iter()
            .map(|e| if e.dir { Row::Folder(e.name.clone()) } else { Row::Preset { name: e.name.clone(), size: e.size } })
            .collect(),
        Listing::Projects(projects) => (1..=PROJECT_SLOTS)
            .map(|slot| match projects.iter().find(|p| p.slot == slot) {
                Some(p) => Row::Project { slot, name: p.name.clone() },
                None => Row::Empty(slot),
            })
            .collect(),
    }
}

fn summary(t: &Tally) -> String {
    let mut parts = vec![format!("{} saved", t.new)];
    if t.replaced > 0 {
        parts.push(format!("{} replaced", t.replaced));
    }
    if t.unchanged > 0 {
        parts.push(format!("{} unchanged", t.unchanged));
    }
    if t.kept > 0 {
        parts.push(format!("{} differ on disk, kept", t.kept));
    }
    format!("{}: {}", if t.cancelled { "Download stopped" } else { "Downloaded" }, parts.join(", "))
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::elektron::{Project, RawEntry};
    use ratatui::crossterm::event::KeyModifiers;
    use std::sync::mpsc;

    pub struct Harness {
        pub app: CyclesApp,
        pub commands: Receiver<Command>,
        pub events: Sender<Event>,
    }

    pub fn harness(base: PathBuf) -> Harness {
        let (commands, command_rx) = mpsc::channel();
        let (events, event_rx) = mpsc::channel();
        let app = CyclesApp::with(base, commands, event_rx, Arc::new(AtomicBool::new(false)));
        Harness { app, commands: command_rx, events }
    }

    pub fn press(app: &mut CyclesApp, code: KeyCode) {
        app.key(KeyEvent::new(code, if matches!(code, KeyCode::Char(c) if c.is_uppercase()) { KeyModifiers::SHIFT } else { KeyModifiers::NONE }));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-cycles-app-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn sent(h: &Harness) -> Vec<Command> {
        h.commands.try_iter().collect()
    }

    fn connected(name: &str) -> Harness {
        let mut h = harness(temp_dir(name));
        h.events.send(Event::Connected { firmware: "1.31".into() }).unwrap();
        h.app.tick();
        assert_eq!(sent(&h), vec![Command::List(Place::Top)]);
        h.events.send(Event::Listed(Place::Top, Listing::Top)).unwrap();
        h.app.tick();
        h
    }

    fn preset(name: &str) -> RawEntry {
        RawEntry { name: name.into(), size: 100, dir: false }
    }

    #[test]
    fn enter_goes_into_folders_on_both_sides_and_left_comes_back() {
        let mut h = connected("walk");
        assert!(h.app.just_connected);
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(h.app.place, Place::Presets("/".into()));
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/".into()))]);
        assert!(!h.app.listed(), "until the listing comes");
        let listing = Listing::Presets(vec![RawEntry { name: "Drums".into(), size: 0, dir: true }, preset("ACID")]);
        h.events.send(Event::Listed(Place::Presets("/".into()), listing)).unwrap();
        h.app.tick();
        assert_eq!(h.app.rows[0], Row::Folder("Drums".into()));
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(h.app.place, Place::Presets("/Drums".into()));
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/Drums".into()))]);
        // A stale listing for where it was is ignored.
        h.events.send(Event::Listed(Place::Presets("/".into()), Listing::Presets(vec![preset("X")]))).unwrap();
        h.app.tick();
        assert!(h.app.rows.is_empty());
        press(&mut h.app, KeyCode::Left);
        press(&mut h.app, KeyCode::Left);
        assert_eq!(h.app.place, Place::Top);
        assert_eq!(h.app.disk_selected, 0, "on presets/, where it came from");
        // The disk side walks too.
        h.events.send(Event::Listed(Place::Top, Listing::Top)).unwrap();
        h.app.tick();
        press(&mut h.app, KeyCode::Tab);
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(h.app.place, Place::Projects);
    }

    #[test]
    fn enter_on_a_preset_downloads_it_asking_first_if_its_on_disk() {
        let mut h = connected("download");
        h.app.go(Place::Presets("/Drums".into()), None);
        h.events.send(Event::Listed(Place::Presets("/Drums".into()), Listing::Presets(vec![preset("KICK")]))).unwrap();
        h.app.tick();
        sent(&h);
        press(&mut h.app, KeyCode::Enter);
        let kick = Item::Preset("/Drums/KICK".into());
        assert_eq!(sent(&h), vec![Command::Download { targets: vec![Target::Item(kick.clone())], replace: false }]);
        h.events.send(Event::Downloaded(Tally { new: 1, ..Tally::default() })).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Downloaded: 1 saved"));

        library::save(&h.app.base, &kick, "1.31", &[1], false).unwrap();
        press(&mut h.app, KeyCode::Enter);
        assert!(sent(&h).is_empty());
        assert!(h.app.confirm.as_ref().unwrap().1.contains("replace what's on disk"));
        press(&mut h.app, KeyCode::Char('y'));
        assert_eq!(sent(&h), vec![Command::Download { targets: vec![Target::Item(kick)], replace: true }]);
        std::fs::remove_dir_all(&h.app.base).unwrap();
    }

    #[test]
    fn capital_d_downloads_everything_here_replacing_or_keeping_what_differs() {
        let mut h = connected("all");
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Char('n'));
        assert_eq!(
            sent(&h),
            vec![Command::Download { targets: vec![Target::Folder("/".into()), Target::Projects], replace: false }]
        );
        h.events.send(Event::Downloaded(Tally { new: 2, unchanged: 3, kept: 1, ..Tally::default() })).unwrap();
        h.app.tick();
        assert_eq!(h.app.status(), Some("Downloaded: 2 saved, 3 unchanged, 1 differ on disk, kept"));
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Esc);
        assert!(sent(&h).is_empty());
    }

    #[test]
    fn a_project_uploads_into_the_selected_slot_asking_before_replacing_one() {
        let mut h = connected("upload");
        let file = library::mirror_path(&h.app.base, &Item::Project(1, "SONG".into()));
        library::save(&h.app.base, &Item::Project(1, "SONG".into()), "1.31", &[7], false).unwrap();
        h.app.go(Place::Projects, None);
        let projects = vec![Project { slot: 2, name: "JAM".into(), size: 5 }];
        h.events.send(Event::Listed(Place::Projects, Listing::Projects(projects))).unwrap();
        h.app.tick();
        sent(&h);
        assert_eq!(h.app.rows.len(), 128);
        assert_eq!(h.app.rows[0], Row::Empty(1));
        press(&mut h.app, KeyCode::Tab);
        assert_eq!(h.app.upload_target(), Some(1));
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(sent(&h), vec![Command::Upload { path: file.clone(), place: Place::Projects, slot: Some(1) }]);
        h.events.send(Event::Uploaded { name: "SONG".into(), kept: None, verified: true }).unwrap();
        h.app.tick();
        assert_eq!(sent(&h), vec![Command::List(Place::Projects)], "listed again after writing");
        assert_eq!(h.app.upload_target(), None, "until it's listed");
        let projects = vec![Project { slot: 1, name: "SONG".into(), size: 1 }, Project { slot: 2, name: "JAM".into(), size: 5 }];
        h.events.send(Event::Listed(Place::Projects, Listing::Projects(projects))).unwrap();
        h.app.tick();
        h.app.cycles_selected = 1;
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(h.app.confirm.as_ref().unwrap().1, "Replace project 002 JAM with SONG? (JAM is kept on disk first)");
        press(&mut h.app, KeyCode::Char('y'));
        assert_eq!(sent(&h), vec![Command::Upload { path: file, place: Place::Projects, slot: Some(2) }]);
        std::fs::remove_dir_all(&h.app.base).unwrap();
    }

    #[test]
    fn a_download_cut_off_waits_for_the_cycles_to_come_back() {
        let mut h = connected("paused");
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Char('y'));
        h.events.send(Event::Downloading { name: "KICK".into(), done: 3, total: 10 }).unwrap();
        h.events.send(Event::Paused).unwrap();
        h.events.send(Event::Absent).unwrap();
        h.app.tick();
        assert!(h.app.downloading.as_ref().is_some_and(|d| d.paused && d.done == 3), "still under way");
        assert_eq!(h.app.status(), None);
        h.events.send(Event::Connected { firmware: "1.13".into() }).unwrap();
        h.events.send(Event::Downloading { name: "SNARE".into(), done: 4, total: 10 }).unwrap();
        h.app.tick();
        assert!(h.app.downloading.as_ref().is_some_and(|d| !d.paused && d.done == 4));
        // Esc while it's away stops it.
        h.events.send(Event::Paused).unwrap();
        h.app.tick();
        press(&mut h.app, KeyCode::Esc);
        assert!(h.app.cancel.load(Ordering::Relaxed));
        assert_eq!(h.app.status(), Some("Stopping…"));
    }

    #[test]
    fn a_folder_only_on_disk_isnt_asked_for_until_an_upload_makes_it() {
        let mut h = connected("disk-only");
        let base = h.app.base.clone();
        std::fs::create_dir_all(base.join("presets/NEW/DEEPER")).unwrap();
        library::save(&base, &Item::Preset("/NEW/KICK".into()), "1.13", &[1], false).unwrap();
        h.app.go(Place::Presets("/".into()), None);
        let listing = Listing::Presets(vec![RawEntry { name: "Drums".into(), size: 0, dir: true }]);
        h.events.send(Event::Listed(Place::Presets("/".into()), listing)).unwrap();
        h.app.tick();
        sent(&h);
        press(&mut h.app, KeyCode::Tab);
        assert_eq!(h.app.disk[0].name, "NEW");
        press(&mut h.app, KeyCode::Enter);
        assert_eq!(h.app.place, Place::Presets("/NEW".into()));
        assert!(sent(&h).is_empty(), "not asked for");
        assert!(h.app.listed() && h.app.rows.is_empty());
        // Straight back up: the Cycles' folder is asked for again.
        press(&mut h.app, KeyCode::Left);
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/".into()))]);
        assert!(!h.app.listed());
        let listing = Listing::Presets(vec![RawEntry { name: "Drums".into(), size: 0, dir: true }]);
        h.events.send(Event::Listed(Place::Presets("/".into()), listing)).unwrap();
        h.app.tick();
        assert!(h.app.listed(), "listed once the listing comes");
        h.app.disk_selected = 0;
        press(&mut h.app, KeyCode::Enter);
        assert!(sent(&h).is_empty());
        press(&mut h.app, KeyCode::Enter); // DEEPER
        assert_eq!(h.app.place, Place::Presets("/NEW/DEEPER".into()));
        assert!(sent(&h).is_empty(), "nor what's in it");
        press(&mut h.app, KeyCode::Left);
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Enter); // upload KICK
        assert!(matches!(&sent(&h)[..], [Command::Upload { .. }]));
        h.events.send(Event::Uploaded { name: "KICK".into(), kept: None, verified: true }).unwrap();
        h.app.tick();
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/NEW".into()))], "there now");
        press(&mut h.app, KeyCode::Left);
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/".into()))]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_upload_cut_off_says_so_and_coming_back_doesnt_hide_it() {
        let mut h = connected("upload-cut");
        h.events.send(Event::Uploading { name: "KICK".into() }).unwrap();
        h.events.send(Event::Absent).unwrap();
        h.app.tick();
        assert!(h.app.status().unwrap().contains("may not have finished"));
        h.events.send(Event::Connected { firmware: "1.13".into() }).unwrap();
        h.app.tick();
        assert!(h.app.status().unwrap().contains("may not have finished"), "{:?}", h.app.status());
    }

    #[test]
    fn unplugging_ends_whats_under_way() {
        let mut h = connected("unplug");
        press(&mut h.app, KeyCode::Char('D'));
        press(&mut h.app, KeyCode::Char('y'));
        assert!(h.app.busy());
        h.events.send(Event::Absent).unwrap();
        h.app.tick();
        assert!(!h.app.busy());
        assert_eq!(h.app.synth, Synth::Absent);
        assert!(h.app.rows.is_empty());
        assert_eq!(h.app.status(), Some("Model:Cycles unplugged — stopped"));
    }

    #[test]
    fn x_deletes_from_the_cycles_once_asked() {
        let mut h = connected("delete-cycles");
        h.app.go(Place::Presets("/".into()), None);
        let listing = Listing::Presets(vec![
            RawEntry { name: "Drums".into(), size: 0, dir: true },
            RawEntry { name: "ACID".into(), size: 3, dir: false },
        ]);
        h.events.send(Event::Listed(Place::Presets("/".into()), listing)).unwrap();
        h.app.tick();
        sent(&h);

        // The folder: Esc, and nothing goes.
        press(&mut h.app, KeyCode::Char('x'));
        let (_, question) = h.app.confirm.clone().unwrap();
        assert!(question.starts_with("Delete the folder Drums and everything in it"), "{question}");
        press(&mut h.app, KeyCode::Esc);
        assert!(sent(&h).is_empty());
        assert_eq!(h.app.status(), Some("Not deleted"));

        // The preset: y.
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Delete);
        press(&mut h.app, KeyCode::Char('y'));
        assert_eq!(sent(&h), vec![Command::Delete(Target::Item(Item::Preset("/ACID".into())))]);
        assert!(h.app.busy());
        h.events.send(Event::Deleting { name: "ACID".into() }).unwrap();
        h.events.send(Event::Deleted { name: "ACID".into(), kept: 1 }).unwrap();
        h.app.tick();
        assert!(!h.app.busy());
        assert_eq!(h.app.status(), Some("Deleted ACID from the Model:Cycles — saved to disk first"));
        assert_eq!(sent(&h), vec![Command::List(Place::Presets("/".into()))], "listed again");
        let _ = std::fs::remove_dir_all(&h.app.base);
    }

    #[test]
    fn x_deletes_from_disk_once_asked_but_not_the_top_folders() {
        let mut h = connected("delete-disk");
        let base = h.app.base.clone();
        library::save(&base, &Item::Preset("/Drums/KICK".into()), "1.13", &[1], false).unwrap();
        library::save(&base, &Item::Preset("/Drums/Deep/SUB".into()), "1.13", &[2], false).unwrap();
        press(&mut h.app, KeyCode::Tab);
        h.app.rescan();
        press(&mut h.app, KeyCode::Char('x'));
        assert!(h.app.confirm.is_none(), "presets/ and projects/ stay");

        h.app.go(Place::Presets("/".into()), None);
        assert_eq!(h.app.disk[0].name, "Drums");
        press(&mut h.app, KeyCode::Char('x'));
        let (_, question) = h.app.confirm.clone().unwrap();
        assert_eq!(question, "Delete the folder Drums from disk? (2 files in it)");
        press(&mut h.app, KeyCode::Char('y'));
        assert!(!base.join("presets/Drums").exists());
        assert!(h.app.disk.is_empty());
        assert!(!sent(&h).iter().any(|c| matches!(c, Command::Delete(_))), "nothing asked of the Cycles");
        std::fs::remove_dir_all(&base).unwrap();
    }
}
