//! The Model:Cycles on disk: a mirror of it, as packages.
//!
//! `presets/` holds its preset folders as they are on the Cycles, each
//! preset `<name>.mcpst`; `projects/` its projects, `<slot> <name>.mcprj`
//! (slot as three digits). Packages are zips (see
//! [`crate::elektron::pack`]), made the same way each time, so an
//! unchanged preset is an unchanged file.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use super::device::Item;
use crate::elektron::{self as el, Kind};
use crate::library::file_stem;

/// Where the Model:Cycles' mirror is kept: next to the MicroFreak's.
pub fn default_dir() -> PathBuf {
    odj_core::memory::data_dir().join("presets").join("model-cycles")
}

/// Where on the Cycles one is looking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Place {
    /// Its presets and its projects.
    Top,
    /// A preset folder: `/` the top one, `/Drums`, …
    Presets(String),
    Projects,
}

impl Place {
    /// The folder on disk that mirrors it.
    pub fn disk_dir(&self, base: &Path) -> PathBuf {
        match self {
            Place::Top => base.to_path_buf(),
            Place::Presets(path) => {
                let mut dir = base.join("presets");
                for part in path.split('/').filter(|p| !p.is_empty()) {
                    dir.push(file_stem(part));
                }
                dir
            }
            Place::Projects => base.join("projects"),
        }
    }

    /// The place one up, if there is one.
    pub fn up(&self) -> Option<Place> {
        match self {
            Place::Top => None,
            Place::Projects => Some(Place::Top),
            Place::Presets(path) if path == "/" => Some(Place::Top),
            Place::Presets(path) => {
                let parent = path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
                Some(Place::Presets(if parent.is_empty() { "/".into() } else { parent.into() }))
            }
        }
    }

    /// The preset folder `name` in this one.
    pub fn child(&self, name: &str) -> Place {
        match self {
            Place::Presets(path) => Place::Presets(join(path, name)),
            _ => self.clone(),
        }
    }

    /// How it's shown: `Presets/Drums`, `Projects`.
    pub fn label(&self) -> String {
        match self {
            Place::Top => "Model:Cycles".into(),
            Place::Presets(path) => format!("Presets{}", if path == "/" { "" } else { path }),
            Place::Projects => "Projects".into(),
        }
    }
}

/// `name` in the preset folder `dir`.
pub fn join(dir: &str, name: &str) -> String {
    format!("{}/{name}", dir.trim_end_matches('/'))
}

/// The file on disk that mirrors `item`.
pub fn mirror_path(base: &Path, item: &Item) -> PathBuf {
    match item {
        Item::Preset(path) => {
            let (dir, name) = path.rsplit_once('/').unwrap_or(("", path));
            let dir = if dir.is_empty() { "/" } else { dir };
            Place::Presets(dir.into()).disk_dir(base).join(format!("{}.{}", file_stem(name), Kind::Preset.ext()))
        }
        Item::Project(slot, name) => {
            Place::Projects.disk_dir(base).join(format!("{} {}.{}", slot_label(*slot), file_stem(name), Kind::Project.ext()))
        }
    }
}

/// A slot as three digits.
pub fn slot_label(slot: u32) -> String {
    format!("{slot:03}")
}

/// The files on disk that stand for `item`: its mirror, and for a
/// project any other file of its slot (it had another name).
fn files_for(base: &Path, item: &Item) -> Vec<PathBuf> {
    let mirror = mirror_path(base, item);
    let mut files: Vec<PathBuf> = vec![mirror.clone()].into_iter().filter(|p| p.is_file()).collect();
    if let Item::Project(slot, _) = item
        && let Ok(read) = std::fs::read_dir(Place::Projects.disk_dir(base))
    {
        let prefix = format!("{} ", slot_label(*slot));
        let ext = format!(".{}", Kind::Project.ext());
        for path in read.flatten().map(|e| e.path()) {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            if path != mirror && name.starts_with(&prefix) && name.ends_with(&ext) {
                files.push(path);
            }
        }
    }
    files
}

/// What [`save`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    New,
    /// The file already held it.
    Unchanged,
    /// The file held something else and now holds it; these other files
    /// of its slot went.
    Replaced(Vec<PathBuf>),
    /// The file holds something else, left as it is.
    Kept,
}

/// A package's payload, if the file is one.
pub fn payload(path: &Path) -> Option<Vec<u8>> {
    std::fs::read(path).ok().and_then(|bytes| el::unpack(&bytes).ok()).map(|(_, payload)| payload)
}

/// Mirrors `item`, which holds `data`, to disk: a new file, or — with
/// `replace` — in place of one holding something else.
pub fn save(base: &Path, item: &Item, firmware: &str, data: &[u8], replace: bool) -> Result<(PathBuf, Outcome)> {
    let path = mirror_path(base, item);
    let existing = files_for(base, item);
    if existing == [path.clone()] && payload(&path).as_deref() == Some(data) {
        return Ok((path, Outcome::Unchanged));
    }
    if !existing.is_empty() && !replace {
        return Ok((path, Outcome::Kept));
    }
    let existed = !existing.is_empty();
    write(&path, item, firmware, data)?;
    let mut removed = Vec::new();
    for old in existing.into_iter().filter(|p| *p != path) {
        std::fs::remove_file(&old).with_context(|| format!("removing {}", old.display()))?;
        removed.push(old);
    }
    Ok((path, if existed { Outcome::Replaced(removed) } else { Outcome::New }))
}

fn write(path: &Path, item: &Item, firmware: &str, data: &[u8]) -> Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    }
    let bytes = el::pack(item.kind(), item.name(), firmware, data)?;
    std::fs::write(path, bytes).with_context(|| format!("writing {}", path.display()))
}

/// Keeps `item`, which holds `data`, on disk without touching any file
/// there: in its mirror's folder, under its mirror's name or the next
/// free `… (2)`, unless one of those holds it already. The path, and
/// whether it's a new file.
pub fn keep(base: &Path, item: &Item, firmware: &str, data: &[u8]) -> Result<(PathBuf, bool)> {
    let mirror = mirror_path(base, item);
    let dir = mirror.parent().map(Path::to_path_buf).unwrap_or_default();
    let stem = mirror.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let ext = item.kind().ext();
    for n in 1.. {
        let path = if n == 1 { mirror.clone() } else { dir.join(format!("{stem} ({n}).{ext}")) };
        if !path.exists() {
            write(&path, item, firmware, data)?;
            return Ok((path, true));
        }
        if payload(&path).as_deref() == Some(data) {
            return Ok((path, false));
        }
    }
    unreachable!()
}

/// Something in a folder on disk.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub path: PathBuf,
    /// The file's name, without its extension for a package.
    pub name: String,
    pub dir: bool,
}

/// What's on disk at `place`: at the top, the presets and projects
/// folders; in a preset folder, the folders in it and the presets; in
/// the projects folder, the projects.
pub fn list(base: &Path, place: &Place) -> Vec<Entry> {
    if *place == Place::Top {
        return vec![
            Entry { path: base.join("presets"), name: "presets".into(), dir: true },
            Entry { path: base.join("projects"), name: "projects".into(), dir: true },
        ];
    }
    let ext = match place {
        Place::Projects => Kind::Project.ext(),
        _ => Kind::Preset.ext(),
    };
    let Ok(read) = std::fs::read_dir(place.disk_dir(base)) else { return Vec::new() };
    let mut entries: Vec<Entry> = read
        .flatten()
        .map(|e| e.path())
        .filter_map(|path| {
            let name = path.file_name()?.to_string_lossy().into_owned();
            if name.starts_with('.') {
                return None;
            }
            if path.is_dir() {
                return matches!(place, Place::Presets(_)).then_some(Entry { path, name, dir: true });
            }
            let stem = path.extension().filter(|e| e.eq_ignore_ascii_case(ext)).and(path.file_stem())?;
            Some(Entry { name: stem.to_string_lossy().into_owned(), path, dir: false })
        })
        .collect();
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-cycles-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn the_mirror_follows_the_cycles_folders() {
        let base = Path::new("/m");
        assert_eq!(mirror_path(base, &Item::Preset("/KICK".into())), Path::new("/m/presets/KICK.mcpst"));
        assert_eq!(mirror_path(base, &Item::Preset("/Drums/Hats/HH 1".into())), Path::new("/m/presets/Drums/Hats/HH 1.mcpst"));
        assert_eq!(mirror_path(base, &Item::Project(7, "JAM/2".into())), Path::new("/m/projects/007 JAM_2.mcprj"));
        assert_eq!(Place::Presets("/Drums".into()).disk_dir(base), Path::new("/m/presets/Drums"));
        assert_eq!(Place::Presets("/Drums/Hats".into()).up(), Some(Place::Presets("/Drums".into())));
        assert_eq!(Place::Presets("/Drums".into()).up(), Some(Place::Presets("/".into())));
        assert_eq!(Place::Presets("/".into()).up(), Some(Place::Top));
        assert_eq!(Place::Projects.up(), Some(Place::Top));
        assert_eq!(Place::Top.up(), None);
        assert_eq!(Place::Presets("/".into()).child("Drums"), Place::Presets("/Drums".into()));
        assert_eq!(Place::Presets("/Drums".into()).label(), "Presets/Drums");
    }

    #[test]
    fn saving_makes_replaces_only_when_asked_and_leaves_the_same_alone() {
        let base = temp_dir("save");
        let kick = Item::Preset("/Drums/KICK".into());
        let (path, what) = save(&base, &kick, "1.0", &[1, 2], false).unwrap();
        assert_eq!((path.clone(), what), (base.join("presets/Drums/KICK.mcpst"), Outcome::New));
        assert_eq!(el::unpack(&std::fs::read(&path).unwrap()).unwrap(), ("KICK".into(), vec![1, 2]));
        assert_eq!(save(&base, &kick, "1.0", &[1, 2], false).unwrap().1, Outcome::Unchanged);
        assert_eq!(save(&base, &kick, "1.0", &[3], false).unwrap().1, Outcome::Kept);
        assert_eq!(payload(&path), Some(vec![1, 2]));
        assert_eq!(save(&base, &kick, "1.0", &[3], true).unwrap().1, Outcome::Replaced(vec![]));
        assert_eq!(payload(&path), Some(vec![3]));

        // A project renamed on the Cycles: its old file goes when replaced.
        save(&base, &Item::Project(2, "OLD".into()), "1.0", &[5], false).unwrap();
        let renamed = Item::Project(2, "NEW".into());
        assert_eq!(save(&base, &renamed, "1.0", &[5], false).unwrap().1, Outcome::Kept);
        let (path, what) = save(&base, &renamed, "1.0", &[5], true).unwrap();
        assert_eq!(what, Outcome::Replaced(vec![base.join("projects/002 OLD.mcprj")]));
        assert_eq!(path, base.join("projects/002 NEW.mcprj"));

        let listed = list(&base, &Place::Presets("/".into()));
        assert_eq!(listed, vec![Entry { path: base.join("presets/Drums"), name: "Drums".into(), dir: true }]);
        let names: Vec<String> = list(&base, &Place::Projects).into_iter().map(|e| e.name).collect();
        assert_eq!(names, ["002 NEW"]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn keeping_never_overwrites_and_adds_nothing_when_its_there_already() {
        let base = temp_dir("keep");
        let kick = Item::Preset("/KICK".into());
        assert_eq!(keep(&base, &kick, "1.0", &[1]).unwrap(), (base.join("presets/KICK.mcpst"), true));
        assert_eq!(keep(&base, &kick, "1.0", &[1]).unwrap(), (base.join("presets/KICK.mcpst"), false));
        assert_eq!(keep(&base, &kick, "1.0", &[2]).unwrap(), (base.join("presets/KICK (2).mcpst"), true));
        assert_eq!(payload(&base.join("presets/KICK.mcpst")), Some(vec![1]));
        std::fs::remove_dir_all(&base).unwrap();
    }
}
