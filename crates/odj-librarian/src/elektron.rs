//! Elektron's SysEx protocol, as the Model:Cycles speaks it over USB, and
//! its preset and project packages (`.mcpst`, `.mcprj`) — after
//! Elektroid (`src/connectors/elektron.c`, `elektron_pkg.c`), which
//! worked it out.
//!
//! Every message is `F0 00 20 3C 10 00`, then the message 7-bit encoded,
//! then `F7`. A message is a 16-bit sequence number (big-endian), two
//! zero bytes, then a command: its type, then its arguments. The reply
//! echoes the sequence number at bytes 2–3, has the type with its top
//! bit set at byte 4, and (mostly) a status at byte 5: nonzero when it
//! went well. Offsets below count from the start of the decoded
//! message, as Elektroid's do. Numbers are big-endian; paths CP1252,
//! ended by a NUL — taken here as Latin-1, which round-trips.
//!
//! The Cycles keeps presets as files in folders (the "raw" file system,
//! `<name>.mc-snd`) and projects in 128 numbered slots (the "data" file
//! system, under `/projects`).

use std::io::{Read, Write};

use anyhow::{Context, Result, anyhow, bail};

pub const HEADER: [u8; 6] = [0xf0, 0x00, 0x20, 0x3c, 0x10, 0x00];

/// The Model:Cycles' product id, in a ping's reply and a package's
/// manifest.
pub const MODEL_CYCLES_ID: u8 = 27;
/// What Elektron Transfer puts in a Model:Cycles package's manifest as
/// its product — not [`MODEL_CYCLES_ID`], which Elektroid puts there.
pub const MODEL_CYCLES_TRANSFER_ID: u8 = 45;
/// How much each read moves — Elektroid's block.
pub const BLOCK: usize = 0x2000;
/// How much each write moves. Elektroid writes in [`BLOCK`]s, but a
/// message that size, sent through ALSA's sequencer as midir does,
/// never reaches the Cycles (or gets no answer); smaller ones do.
pub const WRITE_BLOCK: usize = 0x400;
/// How many project slots there are.
pub const PROJECT_SLOTS: u32 = 128;
/// What a preset file on the Cycles ends in.
pub const SOUND_EXT: &str = ".mc-snd";
/// Where projects are in the data file system.
pub const PROJECTS: &str = "/projects";

pub const PING: u8 = 0x01;
pub const SOFTWARE_VERSION: u8 = 0x02;
pub const RAW_READ_DIR: u8 = 0x14;
pub const RAW_CREATE_DIR: u8 = 0x15;
pub const RAW_DELETE_DIR: u8 = 0x16;
pub const RAW_DELETE_FILE: u8 = 0x24;
pub const RAW_OPEN_READER: u8 = 0x33;
pub const RAW_CLOSE_READER: u8 = 0x34;
pub const RAW_READ: u8 = 0x35;
pub const RAW_OPEN_WRITER: u8 = 0x43;
pub const RAW_CLOSE_WRITER: u8 = 0x44;
pub const RAW_WRITE: u8 = 0x45;
pub const DATA_LIST: u8 = 0x53;
pub const DATA_READ_OPEN: u8 = 0x54;
pub const DATA_READ_PARTIAL: u8 = 0x55;
pub const DATA_READ_CLOSE: u8 = 0x56;
pub const DATA_WRITE_OPEN: u8 = 0x57;
pub const DATA_WRITE_PARTIAL: u8 = 0x58;
pub const DATA_WRITE_CLOSE: u8 = 0x59;
/// Empties a project slot.
pub const DATA_CLEAR: u8 = 0x5c;

/// Where a raw directory listing's entries start.
const RAW_DIR_START: usize = 5;
/// Where a data listing's entries start.
const DATA_LIST_START: usize = 18;
/// Where a raw read's bytes start in its reply.
pub const RAW_READ_START: usize = 22;
/// Where a data read's bytes start in its reply.
const DATA_READ_START: usize = 27;

/// 8-bit bytes as 7-bit ones: each group of up to 7 preceded by a byte
/// of their top bits, the first's at bit 6.
pub fn encode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len() + src.len().div_ceil(7));
    for group in src.chunks(7) {
        let mut bits = 0u8;
        for (k, b) in group.iter().enumerate() {
            if b & 0x80 != 0 {
                bits |= 0x40 >> k;
            }
        }
        out.push(bits);
        out.extend(group.iter().map(|b| b & 0x7f));
    }
    out
}

/// [`encode`] undone.
pub fn decode(src: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(src.len());
    for group in src.chunks(8) {
        let bits = group[0];
        for (k, b) in group[1..].iter().enumerate() {
            out.push(b | if bits & (0x40 >> k) != 0 { 0x80 } else { 0 });
        }
    }
    out
}

/// `command` as the SysEx message that sends it, numbered `seq`.
pub fn frame(seq: u16, command: &[u8]) -> Vec<u8> {
    let mut msg = Vec::with_capacity(4 + command.len());
    msg.extend(seq.to_be_bytes());
    msg.extend([0, 0]);
    msg.extend(command);
    let mut sysex = HEADER.to_vec();
    sysex.extend(encode(&msg));
    sysex.push(0xf7);
    sysex
}

/// A SysEx message from an Elektron, decoded — `None` if it isn't one.
pub fn unframe(sysex: &[u8]) -> Option<Vec<u8>> {
    if sysex.len() < 12 || !sysex.starts_with(&HEADER) || sysex.last() != Some(&0xf7) {
        return None;
    }
    let msg = decode(&sysex[HEADER.len()..sysex.len() - 1]);
    (msg.len() >= 5).then_some(msg)
}

/// A reply's sequence number.
pub fn reply_seq(msg: &[u8]) -> u16 {
    u16::from_be_bytes([msg[2], msg[3]])
}

/// Whether a reply says it went well.
pub fn ok(msg: &[u8]) -> bool {
    msg.get(5).is_some_and(|&s| s != 0)
}

/// The message a failed reply carries, if any.
pub fn error_text(msg: &[u8]) -> String {
    msg.get(6..).map(cstr).unwrap_or_default()
}

pub fn u32_at(msg: &[u8], at: usize) -> Option<u32> {
    msg.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

/// The text up to the first NUL.
fn cstr(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    bytes[..end].iter().map(|&b| char::from(b)).collect()
}

/// `text` as the Cycles spells it, NUL-ended: Latin-1, `?` for anything
/// beyond.
fn path_bytes(text: &str) -> Vec<u8> {
    let mut out: Vec<u8> = text.chars().map(|c| u8::try_from(u32::from(c)).unwrap_or(b'?')).collect();
    out.push(0);
    out
}

/// A command that takes just a path.
pub fn with_path(op: u8, path: &str) -> Vec<u8> {
    let mut cmd = vec![op];
    cmd.extend(path_bytes(path));
    cmd
}

fn with_u32s(op: u8, values: &[u32]) -> Vec<u8> {
    let mut cmd = vec![op];
    for v in values {
        cmd.extend(v.to_be_bytes());
    }
    cmd
}

pub fn raw_read(id: u32, start: u32, size: u32) -> Vec<u8> {
    with_u32s(RAW_READ, &[id, size, start])
}

pub fn raw_close_reader(id: u32) -> Vec<u8> {
    with_u32s(RAW_CLOSE_READER, &[id])
}

pub fn raw_open_writer(path: &str, bytes: u32) -> Vec<u8> {
    let mut cmd = with_u32s(RAW_OPEN_WRITER, &[bytes]);
    cmd.extend(path_bytes(path));
    cmd
}

/// Writing `data`, which starts `offset` bytes in.
pub fn raw_write(id: u32, offset: u32, data: &[u8]) -> Vec<u8> {
    let mut cmd = with_u32s(RAW_WRITE, &[id, data.len() as u32, offset]);
    cmd.extend(data);
    cmd
}

pub fn raw_close_writer(id: u32, bytes: u32) -> Vec<u8> {
    with_u32s(RAW_CLOSE_WRITER, &[id, bytes])
}

/// Lists everything in the data folder `path`.
pub fn data_list(path: &str) -> Vec<u8> {
    let mut cmd = with_path(DATA_LIST, path);
    cmd.extend(0u32.to_be_bytes());
    cmd.extend(0u32.to_be_bytes());
    cmd.push(1);
    cmd
}

/// Opens the datum at `path` for reading, compressed as Elektroid asks
/// for everything but samples.
pub fn data_read_open(path: &str) -> Vec<u8> {
    let mut cmd = with_path(DATA_READ_OPEN, path);
    cmd.extend((BLOCK as u32).to_be_bytes());
    cmd.push(1);
    cmd
}

pub fn data_read_partial(job: u32, seq: u32) -> Vec<u8> {
    with_u32s(DATA_READ_PARTIAL, &[job, seq])
}

pub fn data_read_close(job: u32) -> Vec<u8> {
    with_u32s(DATA_READ_CLOSE, &[job])
}

pub fn data_write_open(path: &str, bytes: u32) -> Vec<u8> {
    let mut cmd = with_u32s(DATA_WRITE_OPEN, &[bytes]);
    cmd.extend(path_bytes(path));
    cmd
}

pub fn data_write_partial(job: u32, seq: u32, data: &[u8]) -> Vec<u8> {
    let mut cmd = with_u32s(DATA_WRITE_PARTIAL, &[job, seq, crc32(data), data.len() as u32]);
    cmd.extend(data);
    cmd
}

pub fn data_write_close(job: u32, bytes: u32) -> Vec<u8> {
    with_u32s(DATA_WRITE_CLOSE, &[job, bytes])
}

/// The checksum a data write carries: zlib's `crc32(0xffffffff, …)`, as
/// Elektroid calls it — the usual CRC-32 without its starting inversion.
pub fn crc32(data: &[u8]) -> u32 {
    let mut c: u32 = 0;
    for &b in data {
        c ^= u32::from(b);
        for _ in 0..8 {
            c = if c & 1 != 0 { (c >> 1) ^ 0xedb8_8320 } else { c >> 1 };
        }
    }
    c ^ 0xffff_ffff
}

/// Who answered a ping: its product id and its name.
pub fn parse_ping(msg: &[u8]) -> Option<(u8, String)> {
    let id = *msg.get(5)?;
    let skip = usize::from(*msg.get(6)?);
    let name = msg.get(7 + skip..).map(cstr).unwrap_or_default();
    Some((id, name))
}

/// The firmware version a software-version reply gives.
pub fn parse_version(msg: &[u8]) -> String {
    msg.get(10..).map(cstr).unwrap_or_default()
}

/// Something in a preset folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawEntry {
    /// For a preset, without its `.mc-snd`.
    pub name: String,
    pub size: u32,
    pub dir: bool,
}

/// What a raw directory listing holds: the folders in it, and the
/// presets — files that aren't presets left out.
pub fn parse_raw_dir(msg: &[u8]) -> Vec<RawEntry> {
    let mut entries = Vec::new();
    let mut pos = RAW_DIR_START;
    // hash, size, write-protected, type, name.
    while pos + 10 < msg.len() {
        let size = u32_at(msg, pos + 4).unwrap_or(0);
        let kind = msg[pos + 9];
        let name_at = pos + 10;
        let len = msg[name_at..].iter().position(|&b| b == 0).unwrap_or(msg.len() - name_at);
        let name = cstr(&msg[name_at..]);
        pos = name_at + len + 1;
        match kind {
            b'D' => entries.push(RawEntry { name, size: 0, dir: true }),
            b'F' => {
                if let Some(stem) = name.strip_suffix(SOUND_EXT) {
                    entries.push(RawEntry { name: stem.to_string(), size, dir: false });
                }
            }
            _ => {}
        }
    }
    entries.sort_by(|a, b| b.dir.cmp(&a.dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())));
    entries
}

/// A project in its slot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Project {
    /// 1-based, as the Cycles numbers them.
    pub slot: u32,
    pub name: String,
    pub size: u32,
}

/// The projects a `/projects` listing holds — empty slots aren't listed.
/// `None` if the listing failed.
pub fn parse_projects(msg: &[u8]) -> Option<Vec<Project>> {
    if !ok(msg) {
        return None;
    }
    let mut projects = Vec::new();
    let mut pos = DATA_LIST_START;
    while pos < msg.len() {
        let len = msg[pos..].iter().position(|&b| b == 0)?;
        let name = cstr(&msg[pos..]);
        pos += len + 1;
        let has_children = *msg.get(pos)?;
        let kind = *msg.get(pos + 1)?;
        pos += 2;
        match kind {
            // A folder: how many it holds.
            1 => pos += 4,
            2 => {
                let id = u32_at(msg, pos)?;
                let size = u32_at(msg, pos + 4)?;
                // id, size, operations (2), valid, has metadata.
                pos += 12;
                if has_children == 0 {
                    projects.push(Project { slot: id, name, size });
                }
            }
            _ => return None,
        }
    }
    Some(projects)
}

/// Where a project holds its own slot (0-based), which the Cycles sets
/// when it's stored.
const PROJECT_SLOT_BYTE: usize = 24;

/// Whether two projects are the same but for the slot each was stored
/// in.
pub fn same_project(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).enumerate().all(|(i, (x, y))| x == y || i == PROJECT_SLOT_BYTE)
}

/// What a data read's partial reply carries: whether it's the last,
/// and its bytes.
pub fn parse_data_read(msg: &[u8]) -> Option<(bool, &[u8])> {
    let last = *msg.get(18)? != 0;
    let size = u32_at(msg, 23)? as usize;
    let data = if size == 0 { &[][..] } else { msg.get(DATA_READ_START..DATA_READ_START + size)? };
    Some((last, data))
}

/// What kind of package.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Preset,
    Project,
}

impl Kind {
    /// The file extension on disk.
    pub fn ext(self) -> &'static str {
        match self {
            Kind::Preset => "mcpst",
            Kind::Project => "mcprj",
        }
    }
}

const MANIFEST: &str = "manifest.json";

/// A package — a zip of `manifest.json` and the payload, named after the
/// preset or project — as Elektroid makes them. Elektroid leaves the
/// firmware out of a preset's and misnames its file type; both are here,
/// since Elektroid's upload wants the firmware, and only the payload's
/// name is read back.
pub fn pack(kind: Kind, name: &str, firmware: &str, payload: &[u8]) -> Result<Vec<u8>> {
    let manifest = serde_json::json!({
        "FormatVersion": "1.0",
        "ProductType": [MODEL_CYCLES_ID.to_string()],
        "Payload": name,
        "FileType": match kind { Kind::Preset => "Preset", Kind::Project => "Project" },
        "FirmwareVersion": firmware,
    });
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default();
    zip.start_file(MANIFEST, options)?;
    zip.write_all(serde_json::to_string_pretty(&manifest)?.as_bytes())?;
    zip.start_file(name, options)?;
    zip.write_all(payload)?;
    Ok(zip.finish()?.into_inner())
}

/// A package's payload, and its name.
pub fn unpack(bytes: &[u8]) -> Result<(String, Vec<u8>)> {
    let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).context("not a package (a zip)")?;
    let manifest: serde_json::Value = {
        let mut text = String::new();
        zip.by_name(MANIFEST).context("no manifest.json in it")?.read_to_string(&mut text)?;
        serde_json::from_str(&text).context("its manifest.json can't be read")?
    };
    let name = manifest["Payload"].as_str().ok_or_else(|| anyhow!("its manifest names no payload"))?.to_string();
    let cycles = |t: &serde_json::Value| {
        let id = t.as_str().and_then(|s| s.trim().parse().ok()).or_else(|| t.as_u64());
        id.is_some_and(|id| id == u64::from(MODEL_CYCLES_ID) || id == u64::from(MODEL_CYCLES_TRANSFER_ID))
    };
    if let Some(types) = manifest["ProductType"].as_array()
        && !types.iter().any(cycles)
    {
        bail!("it's for another Elektron");
    }
    let mut payload = Vec::new();
    zip.by_name(&name).with_context(|| format!("its payload {name} is missing"))?.read_to_end(&mut payload)?;
    Ok((name, payload))
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn seven_bit_encoding_puts_the_first_bytes_top_bit_at_bit_6() {
        assert_eq!(encode(&[0x80, 0x01]), vec![0x40, 0x00, 0x01]);
        assert_eq!(encode(&[1, 2, 3, 4, 5, 6, 0xff, 0x81]), vec![0x01, 1, 2, 3, 4, 5, 6, 0x7f, 0x40, 0x01]);
        let all: Vec<u8> = (0..=255).collect();
        assert_eq!(decode(&encode(&all)), all);
        assert!(encode(&all).iter().all(|b| b & 0x80 == 0));
    }

    #[test]
    fn a_ping_is_framed_as_elektroid_frames_it() {
        // Elektroid's first ping: seq 0, then the type.
        assert_eq!(frame(0, &[PING]), vec![0xf0, 0, 0x20, 0x3c, 0x10, 0, 0x00, 0, 0, 0, 0, 0x01, 0xf7]);
        // A reply echoes the sequence number two bytes on.
        let sysex = [&HEADER[..], &encode(&[0, 0, 0x12, 0x34, 0x81, 27]), &[0xf7]].concat();
        let msg = unframe(&sysex).unwrap();
        assert_eq!(reply_seq(&msg), 0x1234);
        assert_eq!(msg[4], 0x81);
        assert!(unframe(&[0xf0, 0x7e, 0xf7]).is_none());
    }

    /// A reply as the Cycles would give it, decoded: seq 0, type, then
    /// `rest`.
    pub fn reply(kind: u8, rest: &[u8]) -> Vec<u8> {
        let mut msg = vec![0, 0, 0, 0, kind];
        msg.extend(rest);
        msg
    }

    fn raw_entry(kind: u8, size: u32, name: &str) -> Vec<u8> {
        let mut e = vec![0xde, 0xad, 0xbe, 0xef];
        e.extend(size.to_be_bytes());
        e.push(0);
        e.push(kind);
        e.extend(name.as_bytes());
        e.push(0);
        e
    }

    #[test]
    fn a_raw_listing_gives_folders_first_then_presets_without_their_extension() {
        let mut rest = Vec::new();
        rest.extend(raw_entry(b'F', 1200, "kick.mc-snd"));
        rest.extend(raw_entry(b'D', 0, "Drums"));
        rest.extend(raw_entry(b'F', 10, "readme.txt"));
        rest.extend(raw_entry(b'F', 900, "Acid.mc-snd"));
        let entries = parse_raw_dir(&reply(0x94, &rest));
        assert_eq!(
            entries,
            vec![
                RawEntry { name: "Drums".into(), size: 0, dir: true },
                RawEntry { name: "Acid".into(), size: 900, dir: false },
                RawEntry { name: "kick".into(), size: 1200, dir: false },
            ]
        );
        assert!(parse_raw_dir(&reply(0x94, &[])).is_empty());
    }

    fn project_entry(slot: u32, name: &str, size: u32) -> Vec<u8> {
        let mut e = name.as_bytes().to_vec();
        e.push(0);
        e.extend([0, 2]);
        e.extend(slot.to_be_bytes());
        e.extend(size.to_be_bytes());
        e.extend([0, 0, 1, 0]);
        e
    }

    #[test]
    fn a_project_listing_gives_the_projects_in_their_slots() {
        // Status, then 12 bytes before the entries.
        let mut rest = vec![1];
        rest.extend([0; 12]);
        rest.extend(project_entry(1, "SONG A", 40000));
        rest.extend(project_entry(7, "JAM", 123));
        let projects = parse_projects(&reply(0xd3, &rest)).unwrap();
        assert_eq!(
            projects,
            vec![Project { slot: 1, name: "SONG A".into(), size: 40000 }, Project { slot: 7, name: "JAM".into(), size: 123 }]
        );
        assert_eq!(parse_projects(&reply(0xd3, &[0])), None, "a failed listing");
    }

    #[test]
    fn commands_put_their_numbers_where_elektroid_does() {
        // Offsets count from the message's start: 4 bytes before the type.
        let mut msg = vec![0; 4];
        msg.extend(raw_read(5, 0x2000, 0x100));
        assert_eq!(u32_at(&msg, 5), Some(5));
        assert_eq!(u32_at(&msg, 9), Some(0x100), "size");
        assert_eq!(u32_at(&msg, 13), Some(0x2000), "start");
        let mut msg = vec![0; 4];
        msg.extend(raw_open_writer("/a.mc-snd", 77));
        assert_eq!(u32_at(&msg, 5), Some(77));
        assert_eq!(&msg[9..], b"/a.mc-snd\0");
        let mut msg = vec![0; 4];
        msg.extend(raw_write(3, 0x2000, &[9, 9]));
        assert_eq!((u32_at(&msg, 5), u32_at(&msg, 9), u32_at(&msg, 13)), (Some(3), Some(2), Some(0x2000)));
        assert_eq!(&msg[17..], &[9, 9]);
        assert_eq!(data_list("/projects"), [&[DATA_LIST][..], b"/projects\0", &[0, 0, 0, 0, 0, 0, 0, 0, 1]].concat());
        assert_eq!(data_read_open("/projects/3"), [&[DATA_READ_OPEN][..], b"/projects/3\0", &[0, 0, 0x20, 0, 1]].concat());
        assert_eq!(data_write_open("/projects/3", 5), [&[DATA_WRITE_OPEN, 0, 0, 0, 5][..], b"/projects/3\0"].concat());
        assert_eq!(with_path(RAW_READ_DIR, "/Drums/é"), vec![0x14, b'/', b'D', b'r', b'u', b'm', b's', b'/', 0xe9, 0]);
    }

    #[test]
    fn the_write_checksum_is_zlibs_started_from_all_ones() {
        // zlib.crc32(b"123456789", 0xffffffff) in Python.
        assert_eq!(crc32(b"123456789"), 0xd202_d277);
        assert_eq!(crc32(b""), 0xffff_ffff);
    }

    #[test]
    fn projects_are_the_same_whatever_slot_theyre_stored_in() {
        let mut a = vec![0u8; 40];
        let mut b = a.clone();
        b[24] = 2;
        assert!(same_project(&a, &b));
        a[10] = 1;
        assert!(!same_project(&a, &b));
        assert!(!same_project(&b, &b[..39]));
    }

    #[test]
    fn a_data_read_reply_gives_its_bytes_and_whether_its_the_last() {
        let mut rest = vec![1];
        rest.extend(9u32.to_be_bytes()); // job
        rest.extend(0u32.to_be_bytes()); // seq
        rest.extend(500u32.to_be_bytes()); // progress
        rest.push(1); // last
        rest.extend(0u32.to_be_bytes()); // hash
        rest.extend(3u32.to_be_bytes());
        rest.extend([7, 8, 9]);
        assert_eq!(parse_data_read(&reply(0xd5, &rest)), Some((true, &[7, 8, 9][..])));
    }

    #[test]
    fn a_ping_reply_gives_the_product_and_its_name() {
        let mut rest = vec![27, 2, 0xaa, 0xbb];
        rest.extend(b"Elektron Model:Cycles\0");
        assert_eq!(parse_ping(&reply(0x81, &rest)), Some((27, "Elektron Model:Cycles".into())));
    }

    #[test]
    fn a_package_round_trips_and_one_for_another_elektron_is_refused() {
        let bytes = pack(Kind::Preset, "KICK 1", "1.31", &[1, 2, 3]).unwrap();
        assert_eq!(unpack(&bytes).unwrap(), ("KICK 1".to_string(), vec![1, 2, 3]));
        assert_eq!(bytes, pack(Kind::Preset, "KICK 1", "1.31", &[1, 2, 3]).unwrap(), "the same bytes every time");
        let for_product = |product: &str| {
            let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
            zip.start_file(MANIFEST, zip::write::SimpleFileOptions::default()).unwrap();
            let manifest = format!(r#"{{"ProductType":["{product}"],"Payload":"X","FileType":"Project"}}"#);
            zip.write_all(manifest.as_bytes()).unwrap();
            zip.start_file("X", zip::write::SimpleFileOptions::default()).unwrap();
            zip.write_all(&[7]).unwrap();
            zip.finish().unwrap().into_inner()
        };
        assert!(unpack(&for_product("12")).unwrap_err().to_string().contains("another Elektron"));
        // Elektron Transfer's way of saying Model:Cycles.
        assert_eq!(unpack(&for_product("45")).unwrap(), ("X".to_string(), vec![7]));
    }
}
