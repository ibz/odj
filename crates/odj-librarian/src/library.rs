//! Presets on disk: a folder of `.mfp` files — plain text, so the folder
//! diffs well under git — and any `.mfpz` (zipped, as MIDI Control Center
//! exports them) put there.

use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::microfreak::{self as mf, Preset};

/// Where the MicroFreak's presets are kept: next to the crates
/// (`odj_core::crates::crates_root`).
pub fn default_dir() -> PathBuf {
    odj_core::memory::data_dir().join("presets").join("microfreak")
}

/// Moves presets from where earlier versions kept them, if they're there
/// and nothing is where they go now.
pub fn move_old_dir(dir: &Path) {
    let old = odj_core::memory::data_dir().join("librarian").join("microfreak");
    if old.is_dir() && !dir.exists() {
        if let Some(parent) = dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        if std::fs::rename(&old, dir).is_ok() {
            let _ = std::fs::remove_dir(old.parent().unwrap_or(&old));
        }
    }
}

/// A preset file, and what's in it — or why it couldn't be read.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub path: PathBuf,
    pub info: Result<mf::Info, String>,
}

impl Entry {
    pub fn file_name(&self) -> String {
        self.path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

fn is_preset_file(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mfpz") || e.eq_ignore_ascii_case("mfp"))
}

/// The preset files in `dir`, by name.
pub fn list(dir: &Path) -> Vec<Entry> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut entries: Vec<Entry> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_preset_file(p))
        .map(|path| {
            let info = mf::read_text(&path).and_then(|t| mf::parse_info(&t)).map_err(|e| e.to_string());
            Entry { path, info }
        })
        .collect();
    entries.sort_by_key(|e| e.file_name().to_lowercase());
    entries
}

/// A file name for a preset called `name`: as it is, but never empty or
/// with a path separator in it.
pub fn file_stem(name: &str) -> String {
    let stem: String = name.trim().chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    if stem.is_empty() || stem.starts_with('.') { format!("Untitled{stem}") } else { stem }
}

/// Saves `preset` into `dir` as `<name>.mfp` — unless a file of that name
/// (or `<name> (2).mfp`, …, either as `.mfp` or `.mfpz`) holds the very
/// same preset already, so dumping the same presets again adds nothing.
/// Another preset by the same name gets the next free number. The path,
/// and whether it's a new file.
pub fn save(dir: &Path, preset: &Preset) -> Result<(PathBuf, bool)> {
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    let text = preset.serialize();
    let stem = file_stem(&preset.name());
    for n in 1.. {
        let name = if n == 1 { stem.clone() } else { format!("{stem} ({n})") };
        let plain = dir.join(format!("{name}.mfp"));
        let zipped = dir.join(format!("{name}.mfpz"));
        let taken: Vec<&PathBuf> = [&plain, &zipped].into_iter().filter(|p| p.exists()).collect();
        if let Some(same) = taken.iter().find(|p| mf::read_text(p).is_ok_and(|t| t == text)) {
            return Ok(((*same).clone(), false));
        }
        if taken.is_empty() {
            std::fs::write(&plain, &text).with_context(|| format!("writing {}", plain.display()))?;
            return Ok((plain, true));
        }
    }
    unreachable!()
}

/// What [`replace`] did.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    /// There was no file for a preset of that name: a new one.
    New,
    /// `<name>.mfp` already held this very preset.
    Unchanged,
    /// These files went, `<name>.mfp` now holds the preset.
    Replaced(Vec<PathBuf>),
}

/// The files of each preset in `dir`, by the name inside them.
pub fn by_name(dir: &Path) -> std::collections::HashMap<String, Vec<PathBuf>> {
    let mut map: std::collections::HashMap<String, Vec<PathBuf>> = std::collections::HashMap::new();
    for entry in list(dir) {
        if let Ok(info) = entry.info {
            map.entry(info.name).or_default().push(entry.path);
        }
    }
    map
}

/// Saves `preset` into `dir` in place of `existing` — the files holding
/// presets of the same name (see [`by_name`]) — as `<name>.mfp`, so a
/// changed preset is a changed file. Each of `existing` is removed only
/// once the new one's written.
pub fn replace(dir: &Path, preset: &Preset, existing: &[PathBuf]) -> Result<(PathBuf, Outcome)> {
    let text = preset.serialize();
    let target = dir.join(format!("{}.mfp", file_stem(&preset.name())));
    if existing.is_empty() {
        let (path, _) = save(dir, preset)?;
        return Ok((path, Outcome::New));
    }
    if existing == [target.clone()] && mf::read_text(&target).is_ok_and(|t| t == text) {
        return Ok((target, Outcome::Unchanged));
    }
    // Another preset's file with that file name: keep it, take a free one.
    let path = if target.exists() && !existing.contains(&target) {
        dir.join(format!("{}.mfp", free_stem(dir, &file_stem(&preset.name()))))
    } else {
        target
    };
    std::fs::create_dir_all(dir).with_context(|| format!("creating {}", dir.display()))?;
    std::fs::write(&path, &text).with_context(|| format!("writing {}", path.display()))?;
    let mut removed = Vec::new();
    for old in existing.iter().filter(|p| **p != path) {
        std::fs::remove_file(old).with_context(|| format!("removing {}", old.display()))?;
        removed.push(old.clone());
    }
    Ok((path, Outcome::Replaced(removed)))
}

/// `stem`, or `stem (2)`, …: the first with neither a `.mfp` nor a `.mfpz`.
fn free_stem(dir: &Path, stem: &str) -> String {
    (1..)
        .map(|n| if n == 1 { stem.to_string() } else { format!("{stem} ({n})") })
        .find(|name| !dir.join(format!("{name}.mfp")).exists() && !dir.join(format!("{name}.mfpz")).exists())
        .unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::microfreak::tests::preset;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("odj-librarian-test-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn saving_the_same_preset_twice_keeps_one_file_and_a_different_one_gets_a_number() {
        let dir = temp_dir("save");
        let a = preset("Acid Line", 0);
        let (path, new) = save(&dir, &a).unwrap();
        assert_eq!((path.file_name().unwrap().to_str().unwrap(), new), ("Acid Line.mfp", true));
        assert_eq!(std::fs::read(&path).unwrap(), a.serialize(), "plain text");
        assert_eq!(save(&dir, &a).unwrap(), (path.clone(), false), "already there");

        let mut b = a.clone();
        b.data[0] = 99;
        let (path_b, new_b) = save(&dir, &b).unwrap();
        assert_eq!((path_b.file_name().unwrap().to_str().unwrap(), new_b), ("Acid Line (2).mfp", true));
        assert_eq!(save(&dir, &b).unwrap(), (path_b, false));

        // One zipped by MIDI Control Center counts as on disk too.
        let c = crate::microfreak::tests::preset("Zipped", 1);
        let zipped = dir.join("Zipped.mfpz");
        std::fs::write(&zipped, mf::zip(&c.serialize()).unwrap()).unwrap();
        assert_eq!(save(&dir, &c).unwrap(), (zipped, false));
        std::fs::remove_file(dir.join("Zipped.mfpz")).unwrap();

        std::fs::write(dir.join("broken.mfp"), "nope").unwrap();
        std::fs::write(dir.join("notes.txt"), "not a preset").unwrap();
        let listed = list(&dir);
        let names: Vec<_> = listed.iter().map(Entry::file_name).collect();
        assert_eq!(names, ["Acid Line (2).mfp", "Acid Line.mfp", "broken.mfp"]);
        assert_eq!(listed[1].info, Ok(mf::Info { name: "Acid Line".into(), category: 0 }));
        assert!(listed[2].info.is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn replacing_puts_a_preset_in_name_mfp_and_removes_its_other_files() {
        let dir = temp_dir("replace");
        let old = preset("Acid Line", 0);
        let mut new = old.clone();
        new.data[0] = 99;
        save(&dir, &old).unwrap();
        save(&dir, &new).unwrap(); // Acid Line (2).mfp
        let other = crate::microfreak::tests::preset("Other", 1);
        save(&dir, &other).unwrap();

        let existing = by_name(&dir).remove("Acid Line").unwrap();
        assert_eq!(existing.len(), 2);
        let (path, what) = replace(&dir, &new, &existing).unwrap();
        assert_eq!(path, dir.join("Acid Line.mfp"));
        assert_eq!(what, Outcome::Replaced(vec![dir.join("Acid Line (2).mfp")]));
        assert_eq!(std::fs::read(&path).unwrap(), new.serialize(), "changed in place");
        let names: Vec<_> = list(&dir).iter().map(Entry::file_name).collect();
        assert_eq!(names, ["Acid Line.mfp", "Other.mfp"], "the copy's gone, the other preset kept");

        assert_eq!(replace(&dir, &new, std::slice::from_ref(&path)).unwrap(), (path, Outcome::Unchanged));
        let fresh = crate::microfreak::tests::preset("Fresh", 2);
        assert_eq!(replace(&dir, &fresh, &[]).unwrap(), (dir.join("Fresh.mfp"), Outcome::New));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn file_names_are_never_empty_hidden_or_nested() {
        assert_eq!(file_stem("  "), "Untitled");
        assert_eq!(file_stem("a/b"), "a_b");
        assert_eq!(file_stem(".hidden"), "Untitled.hidden");
    }
}
