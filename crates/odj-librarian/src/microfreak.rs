//! The Arturia MicroFreak's preset protocol and file format.
//!
//! Arturia doesn't document either. What's here follows Elektroid's
//! reverse-engineered MicroFreak connector (github.com/dagargo/elektroid,
//! `src/connectors/microfreak.c`), for firmware 5 (512 presets):
//!
//! - Requests are SysEx `F0 00 20 6B 07 01 <seq> <len> <op> <payload…> F7`,
//!   `seq` counting up from 0 and wrapping at 0x80. A reply has the same
//!   shape, its payload's length at byte 7 and its op at byte 8.
//! - A preset's header (op 0x19, payload `bank, number, 0`) comes back as
//!   op 0x52 with 35 bytes: its name, category, and whether it's an Init
//!   (empty) preset.
//! - Its data: op 0x19 with `bank, number, 1` (answered by op 0x15), then
//!   146 times op 0x18 with `0`, each answered by a 32-byte part — op 0x16,
//!   and 0x17 for the last.
//! - Writing one is the other way round, each step acknowledged by op
//!   0x18: its header (op 0x52, 35 bytes), op 0x52 with `bank, number, 1`,
//!   op 0x15, then its parts as ops 0x16 and 0x17.
//!
//! On disk a preset is MIDI Control Center's text serialization (`.mfp`),
//! usually zipped as a single entry (`.mfpz`) — see [`Preset::serialize`].

use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

/// Presets on firmware 5.
pub const PRESETS: u16 = 512;
/// The parts a preset's data comes in, and each part's size.
pub const PARTS: usize = 146;
pub const PART_LEN: usize = 0x20;
pub const HEADER_LEN: usize = 0x23;
const NAME_LEN: usize = 14;

pub const ARTURIA: [u8; 3] = [0x00, 0x20, 0x6b];
const FAMILY: [u8; 2] = [0x06, 0x00];
const MODEL: [u8; 2] = [0x06, 0x01];

pub const OP_PRESET: u8 = 0x19;
/// A header, sent (writing) or received (reading); also announces the
/// data of a preset being written.
pub const OP_HEADER: u8 = 0x52;
/// Answers asking for a preset's data; starts sending one's data.
pub const OP_DATA_READY: u8 = 0x15;
/// Asks for the next part when reading; acknowledges each step when
/// writing.
pub const OP_NEXT_PART: u8 = 0x18;
pub const OP_PART: u8 = 0x16;
pub const OP_LAST_PART: u8 = 0x17;

/// The universal MIDI identity request.
pub const IDENTITY_REQUEST: [u8; 6] = [0xf0, 0x7e, 0x7f, 0x06, 0x01, 0xf7];

/// The categories a preset can be in, by number.
const CATEGORIES: [&str; 12] =
    ["Bass", "Brass", "Keys", "Lead", "Organ", "Pad", "Percussion", "Sequence", "SFX", "Strings", "Template", "Vocoder"];

pub fn category_name(category: u8) -> &'static str {
    CATEGORIES.get(usize::from(category)).copied().unwrap_or("")
}

/// A request with sequence number `seq`.
pub fn request(seq: u8, op: u8, payload: &[u8]) -> Vec<u8> {
    let mut msg = vec![0xf0, 0x00, 0x20, 0x6b, 0x07, 0x01, seq & 0x7f, payload.len() as u8, op];
    msg.extend_from_slice(payload);
    msg.push(0xf7);
    msg
}

/// The payload asking about preset `slot` (0-based): its header with
/// `what` 0, its data with 1.
pub fn preset_payload(slot: u16, what: u8) -> [u8; 3] {
    [((slot >> 7) & 0x7f) as u8, (slot & 0x7f) as u8, what]
}

/// A reply's op and payload, if `msg` is one of the MicroFreak's.
pub fn reply(msg: &[u8]) -> Option<(u8, &[u8])> {
    if msg.len() < 10 || msg[0] != 0xf0 || msg[1..4] != ARTURIA {
        return None;
    }
    let len = usize::from(msg[7]);
    let payload = msg.get(9..9 + len)?;
    Some((msg[8], payload))
}

/// What a device says it is in its identity reply.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub company: Vec<u8>,
    pub family: [u8; 2],
    pub model: [u8; 2],
    pub version: [u8; 4],
}

impl Identity {
    pub fn parse(msg: &[u8]) -> Option<Self> {
        if msg.len() < 5 || msg[0] != 0xf0 || msg[1] != 0x7e || msg[3] != 0x06 || msg[4] != 0x02 {
            return None;
        }
        let offset = match msg.len() {
            15 => 0,
            17 => 2,
            _ => return None,
        };
        Some(Self {
            company: msg[5..6 + offset].to_vec(),
            family: msg[6 + offset..8 + offset].try_into().ok()?,
            model: msg[8 + offset..10 + offset].try_into().ok()?,
            version: msg[10 + offset..14 + offset].try_into().ok()?,
        })
    }

    pub fn is_microfreak(&self) -> bool {
        self.company == ARTURIA && self.family == FAMILY && self.model == MODEL
    }

    pub fn firmware(&self) -> String {
        let [a, b, c, d] = self.version;
        format!("{a}.{b}.{c}.{d}")
    }
}

/// A preset's header, as the MicroFreak sends it.
#[derive(Debug, Clone, PartialEq)]
pub struct Header(pub [u8; HEADER_LEN]);

/// The characters a MicroFreak preset's name can have.
const ALPHABET: &str = " ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789._-";

impl Header {
    pub fn parse(payload: &[u8]) -> Option<Self> {
        Some(Self(payload.try_into().ok()?))
    }

    /// A header to write: `name` (cut to 14 characters, any the
    /// MicroFreak can't show as `.`) in `category`.
    pub fn new(name: &str, category: u8, init: bool, p1: u8) -> Self {
        let mut h = [0u8; HEADER_LEN];
        h[3] = if init { 0x08 } else { 0 };
        h[10] = category;
        h[11] = p1;
        for (i, c) in name.chars().take(NAME_LEN).enumerate() {
            h[12 + i] = if ALPHABET.contains(c) { c as u8 } else { b'.' };
        }
        Self(h)
    }

    /// This header for writing into `slot` (0-based).
    pub fn for_slot(&self, slot: u16) -> [u8; HEADER_LEN] {
        let mut h = self.0;
        let [bank, number, _] = preset_payload(slot, 0);
        h[0] = bank;
        h[1] = number;
        h[8] = number;
        h
    }

    pub fn name(&self) -> String {
        let raw = &self.0[12..12 + NAME_LEN];
        let end = raw.iter().position(|&b| b == 0).unwrap_or(NAME_LEN);
        String::from_utf8_lossy(&raw[..end]).into_owned()
    }

    pub fn category(&self) -> u8 {
        self.0[10]
    }

    /// An Init preset: an empty slot, with no data of its own.
    pub fn is_init(&self) -> bool {
        self.0[3] & 0x08 != 0
    }

    fn p1(&self) -> u8 {
        self.0[11]
    }
}

/// A whole preset: its header and data (none for an Init one).
#[derive(Debug, Clone, PartialEq)]
pub struct Preset {
    pub header: Header,
    pub data: Vec<u8>,
}

const TAG: &str = "serialization::archive";
const VERSION: &str = "174";
const ZEROS: &str = "000000000000000000";
/// The name of the one entry in a `.mfpz`.
#[cfg(test)]
const ZIP_ENTRY: &str = "0_preset";

impl Preset {
    pub fn name(&self) -> String {
        self.header.name()
    }

    /// MIDI Control Center's text form, as in a `.mfp` file — a Boost
    /// text archive: `22 serialization::archive 10 0 4 3 174 <name length>
    /// <name> <category> 0 0 18 000…0 <init> 0 <p1> <data length> <each
    /// data byte>`, then a newline.
    pub fn serialize(&self) -> Vec<u8> {
        let name = self.name();
        let mut out = format!(
            "{} {TAG} 10 0 4 {} {VERSION} {} {name} {} 0 0 {} {ZEROS} {} 0 {} {}",
            TAG.len(),
            VERSION.len(),
            name.len(),
            self.header.category(),
            ZEROS.len(),
            u8::from(self.header.is_init()),
            self.header.p1(),
            self.data.len()
        );
        for &b in &self.data {
            out.push_str(&format!(" {}", b as i8));
        }
        out.push('\n');
        out.into_bytes()
    }
}

/// `text` as a `.mfpz`: a zip with it as its only entry.
#[cfg(test)]
pub fn zip(text: &[u8]) -> Result<Vec<u8>> {
    use std::io::Write;
    let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    zip.start_file(ZIP_ENTRY, zip::write::SimpleFileOptions::default())?;
    zip.write_all(text)?;
    Ok(zip.finish()?.into_inner())
}

/// A preset file's text: a `.mfpz` unzipped, a `.mfp` as it is.
pub fn read_text(path: &Path) -> Result<Vec<u8>> {
    let bytes = std::fs::read(path).with_context(|| format!("reading {}", path.display()))?;
    if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("mfpz")) {
        unzip(&bytes)
    } else {
        Ok(bytes)
    }
}

fn unzip(bytes: &[u8]) -> Result<Vec<u8>> {
    let mut archive = zip::ZipArchive::new(std::io::Cursor::new(bytes))?;
    if archive.len() != 1 {
        bail!("{} entries, not 1", archive.len());
    }
    let mut text = Vec::new();
    archive.by_index(0)?.read_to_end(&mut text)?;
    Ok(text)
}

/// A preset file's name and category, read from its text.
#[derive(Debug, Clone, PartialEq)]
pub struct Info {
    pub name: String,
    pub category: u8,
}

pub fn parse_info(text: &[u8]) -> Result<Info> {
    let mut c = Cursor { text, at: 0 };
    let tag_len = c.int()?;
    if c.bytes(tag_len)? != TAG.as_bytes() {
        bail!("not a preset");
    }
    for _ in 0..3 {
        c.int()?;
    }
    let version_len = c.int()?;
    c.bytes(version_len)?;
    let name_len = c.int()?;
    let name = String::from_utf8_lossy(c.bytes(name_len)?).into_owned();
    let category = c.int()?;
    Ok(Info { name, category: u8::try_from(category).unwrap_or(u8::MAX) })
}

/// A whole preset from a file's text — see [`Preset::serialize`].
pub fn parse_preset(text: &[u8]) -> Result<Preset> {
    let mut c = Cursor { text, at: 0 };
    let tag_len = c.int()?;
    if c.bytes(tag_len)? != TAG.as_bytes() {
        bail!("not a preset");
    }
    for _ in 0..3 {
        c.int()?;
    }
    let version_len = c.int()?;
    c.bytes(version_len)?;
    let name_len = c.int()?;
    let name = String::from_utf8_lossy(c.bytes(name_len)?).into_owned();
    let category = c.byte()?;
    c.int()?;
    c.int()?;
    let zeros = c.int()?;
    c.bytes(zeros)?;
    let init = c.int()? != 0;
    c.int()?;
    let p1 = c.byte()?;
    let len = c.int()?;
    if len != 0 && len != PARTS * PART_LEN {
        bail!("{len} bytes of data, not {}", PARTS * PART_LEN);
    }
    let data = (0..len)
        .map(|_| {
            let v = c.signed()?;
            // Sent as SysEx, so every byte is 7 bits.
            u8::try_from(v).ok().filter(|&b| b < 0x80).with_context(|| format!("a data byte of {v}"))
        })
        .collect::<Result<Vec<u8>>>()?;
    if init != data.is_empty() {
        bail!("an Init preset with data, or another without");
    }
    Ok(Preset { header: Header::new(&name, category, init, p1), data })
}

/// Reads a Boost text archive: numbers separated by spaces, and strings
/// as a length, one space, then exactly that many bytes.
struct Cursor<'a> {
    text: &'a [u8],
    at: usize,
}

impl Cursor<'_> {
    fn int(&mut self) -> Result<usize> {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        let start = self.at;
        while self.text.get(self.at).is_some_and(u8::is_ascii_digit) {
            self.at += 1;
        }
        let digits = std::str::from_utf8(&self.text[start..self.at])?;
        digits.parse().with_context(|| format!("expected a number at byte {start}"))
    }

    fn byte(&mut self) -> Result<u8> {
        let v = self.int()?;
        u8::try_from(v).with_context(|| format!("{v} is too big"))
    }

    fn signed(&mut self) -> Result<i64> {
        while self.text.get(self.at).is_some_and(u8::is_ascii_whitespace) {
            self.at += 1;
        }
        let negative = self.text.get(self.at) == Some(&b'-');
        if negative {
            self.at += 1;
        }
        let v = self.int()? as i64;
        Ok(if negative { -v } else { v })
    }

    fn bytes(&mut self, n: usize) -> Result<&[u8]> {
        let start = self.at + 1;
        let bytes = self.text.get(start..start + n).context("ends early")?;
        self.at = start + n;
        Ok(bytes)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A header named `name`, in category `category`.
    pub fn header(name: &str, category: u8, init: bool) -> Header {
        let mut h = [0u8; HEADER_LEN];
        h[3] = if init { 0x08 } else { 0 };
        h[10] = category;
        h[11] = 1;
        h[12..12 + name.len()].copy_from_slice(name.as_bytes());
        Header(h)
    }

    pub fn preset(name: &str, category: u8) -> Preset {
        Preset { header: header(name, category, false), data: (0..PARTS * PART_LEN).map(|i| (i % 128) as u8).collect() }
    }

    #[test]
    fn requests_and_replies_are_framed_like_elektroids() {
        assert_eq!(
            request(3, OP_PRESET, &preset_payload(300, 1)),
            vec![0xf0, 0x00, 0x20, 0x6b, 0x07, 0x01, 3, 3, 0x19, 2, 44, 1, 0xf7]
        );
        let mut msg = vec![0xf0, 0x00, 0x20, 0x6b, 0x07, 0x01, 9, 2, OP_PART, 5, 6, 0xf7];
        assert_eq!(reply(&msg), Some((OP_PART, &[5u8, 6][..])));
        msg[7] = 40;
        assert_eq!(reply(&msg), None, "a payload longer than the message");
        assert_eq!(reply(&IDENTITY_REQUEST), None);
    }

    #[test]
    fn identity_recognizes_a_microfreak_and_its_firmware() {
        let msg = [0xf0, 0x7e, 0x7f, 0x06, 0x02, 0x00, 0x20, 0x6b, 0x06, 0x00, 0x06, 0x01, 5, 1, 0, 3, 0xf7];
        let id = Identity::parse(&msg).unwrap();
        assert!(id.is_microfreak());
        assert_eq!(id.firmware(), "5.1.0.3");
        let other = [0xf0, 0x7e, 0x7f, 0x06, 0x02, 0x00, 0x20, 0x6b, 0x02, 0x00, 0x05, 0x01, 1, 0, 0, 0, 0xf7];
        assert!(!Identity::parse(&other).unwrap().is_microfreak());
    }

    #[test]
    fn a_header_gives_name_category_and_init() {
        let h = header("Bass Hit 2", 0, false);
        assert_eq!((h.name().as_str(), category_name(h.category()), h.is_init()), ("Bass Hit 2", "Bass", false));
        let full = header("ABCDEFGHIJKLMN", 11, true);
        assert_eq!(full.name(), "ABCDEFGHIJKLMN", "a full 14-character name has no NUL");
        assert!(full.is_init());
        assert_eq!(category_name(200), "");
    }

    #[test]
    fn a_preset_serializes_like_midi_control_center_and_reads_back() {
        let p = Preset { header: header("Old Pad", 5, false), data: vec![0, 1, 127] };
        let text = String::from_utf8(p.serialize()).unwrap();
        assert_eq!(
            text,
            "22 serialization::archive 10 0 4 3 174 7 Old Pad 5 0 0 18 000000000000000000 0 0 1 3 0 1 127\n"
        );
        assert_eq!(parse_info(text.as_bytes()).unwrap(), Info { name: "Old Pad".into(), category: 5 });

        let zipped = zip(&preset("Zip Me", 3).serialize()).unwrap();
        assert_eq!(unzip(&zipped).unwrap(), preset("Zip Me", 3).serialize());
        assert!(parse_info(b"not a preset at all").is_err());
    }

    #[test]
    fn a_whole_preset_reads_back_as_it_was_written() {
        let p = preset("Round Trip", 9);
        let back = parse_preset(&p.serialize()).unwrap();
        assert_eq!(back, p);
        assert_eq!(back.serialize(), p.serialize());

        let init = Preset { header: header("Init", 0, true), data: Vec::new() };
        assert_eq!(parse_preset(&init.serialize()).unwrap().header, init.header);

        let short = String::from_utf8(p.serialize()).unwrap().replacen(" 4672 ", " 4671 ", 1);
        assert!(parse_preset(short.as_bytes()).is_err(), "the wrong amount of data");
        let wide = Preset { header: header("Wide", 0, false), data: vec![200; PARTS * PART_LEN] };
        assert!(parse_preset(&wide.serialize()).is_err(), "data that isn't 7-bit");
    }

    #[test]
    fn a_header_to_write_fits_the_microfreaks_names_and_names_its_slot() {
        let h = Header::new("Ünïcode/Long name here", 2, false, 1);
        assert_eq!(h.name(), ".n.code.Long n");
        assert_eq!(h, header(".n.code.Long n", 2, false));
        let raw = h.for_slot(300);
        assert_eq!((raw[0], raw[1], raw[8]), (2, 44, 44));
    }
}
