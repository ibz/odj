//! Downloading MP3s from a website: one page is fetched and scraped for
//! MP3 links — from its HTML, or from JSON for a page that's really a
//! track list a script loads — and each one picked is downloaded over
//! plain HTTP into `~/Downloads`, alongside yt-dlp's downloads.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde_json::Value;
use ureq::ResponseExt;

use crate::search::{Fetcher, SearchResult};

/// A site known to publish its own music for download, offered before a
/// URL has to be typed.
pub struct Preset {
    pub name: &'static str,
    /// What's there, shown next to the name.
    pub about: &'static str,
    /// The page scraped: for a site whose player loads its tracks from a
    /// script, that list's own URL rather than the page a browser shows.
    pub url: &'static str,
}

pub const PRESETS: &[Preset] = &[Preset {
    name: "orientarepanoramica.ro",
    about: "Sunet: the site's own music",
    // The "Sunet și Imagine" page (muzica.php) fills its player from
    // this JSON list: categories of `{title, url}` tracks.
    url: "https://orientarepanoramica.ro/muzica.php?list=1",
}];

/// The most of a page read for scraping.
const PAGE_LIMIT: u64 = 20 * 1024 * 1024;

/// The real thing: plain HTTP.
pub struct WebFetcher;

impl Fetcher for WebFetcher {
    /// `query` is the page's URL (`https://` assumed if it has no
    /// scheme): every MP3 it links to or lists, in page order.
    fn search(&self, query: &str) -> Result<Vec<SearchResult>, String> {
        let url = with_scheme(query.trim());
        let agent = ureq::Agent::new_with_config(ureq::Agent::config_builder().timeout_global(Some(Duration::from_secs(30))).build());
        let response = agent.get(&encode(&url)).call().map_err(|e| e.to_string())?;
        let page = response.get_uri().to_string();
        let body = response.into_body().with_config().limit(PAGE_LIMIT).read_to_string().map_err(|e| e.to_string())?;
        let found = scrape(&page, &body);
        if found.is_empty() {
            return Err("no MP3s found on that page".to_string());
        }
        Ok(found)
    }

    /// Streams `url` into `into` as "`name` [`id`].mp3" (see
    /// [`file_name`]), through a `.part` file so a broken-off download
    /// never passes for a finished one.
    fn download(&self, url: &str, into: &Path, on_progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
        let agent = ureq::Agent::new_with_config(ureq::Agent::config_builder().timeout_connect(Some(Duration::from_secs(15))).build());
        let response = agent.get(&encode(url)).call().map_err(|e| e.to_string())?;
        let total = response.body().content_length();
        let mut reader = response.into_body().into_reader();
        std::fs::create_dir_all(into).map_err(|e| e.to_string())?;
        let path = into.join(file_name(url));
        let part = path.with_extension("mp3.part");
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 64 * 1024];
        let (mut done, mut shown) = (0u64, -1.0f32);
        loop {
            let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            if let Some(total) = total.filter(|&t| t > 0) {
                let pct = (done as f32 / total as f32 * 100.0).min(100.0);
                if pct - shown >= 1.0 {
                    on_progress(pct);
                    shown = pct;
                }
            }
        }
        drop(file);
        std::fs::rename(&part, &path).map_err(|e| e.to_string())?;
        Ok(path)
    }
}

fn with_scheme(url: &str) -> String {
    if url.contains("://") { url.to_string() } else { format!("https://{url}") }
}

/// Every MP3 `body` (the page at `page`) links to or lists, each once,
/// in page order: from JSON if it is JSON, else from its HTML.
pub fn scrape(page: &str, body: &str) -> Vec<SearchResult> {
    let mut found = Vec::new();
    match serde_json::from_str::<Value>(body) {
        Ok(json) => scrape_json(page, &json, None, &mut found),
        Err(_) => scrape_html(page, body, &mut found),
    }
    let mut seen = std::collections::HashSet::new();
    found.retain(|r| seen.insert(r.url.clone()));
    found
}

/// Any string ending in `.mp3` is a track, titled by its object's own
/// `title` (or `name`), grouped under the nearest enclosing object's
/// `name` (or `title`), as a track list's categories are.
fn scrape_json(page: &str, value: &Value, group: Option<&str>, found: &mut Vec<SearchResult>) {
    match value {
        Value::Array(items) => items.iter().for_each(|v| scrape_json(page, v, group, found)),
        Value::Object(fields) => {
            let text = |key| fields.get(key).and_then(Value::as_str).filter(|s| !is_mp3(s));
            for v in fields.values() {
                if let Some(link) = v.as_str().filter(|s| is_mp3(s))
                    && let Some(url) = resolve(page, link)
                {
                    let title = text("title").or(text("name")).map_or_else(|| title_of(&url), str::to_string);
                    found.push(result(url, title, group));
                }
            }
            let inner = text("name").or(text("title")).or(group);
            for v in fields.values().filter(|v| v.is_array() || v.is_object()) {
                scrape_json(page, v, inner, found);
            }
        }
        _ => {}
    }
}

/// Every `href` or `src` attribute that points to an MP3, titled by its
/// file name.
fn scrape_html(page: &str, body: &str, found: &mut Vec<SearchResult>) {
    let lower = body.to_ascii_lowercase();
    // Where each was found, to put them back in page order.
    let mut at_positions: Vec<(usize, SearchResult)> = Vec::new();
    for attr in ["href=", "src="] {
        let mut from = 0;
        while let Some(at) = lower[from..].find(attr) {
            let start = from + at + attr.len();
            from = start;
            // Only a whole attribute name: not `data-src=` or the like.
            if lower[..start - attr.len()].chars().next_back().is_some_and(|c| c.is_ascii_alphanumeric() || c == '-') {
                continue;
            }
            let rest = &body[start..];
            let value = match rest.chars().next() {
                Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or(""),
                _ => rest.split(|c: char| c.is_whitespace() || c == '>').next().unwrap_or(""),
            };
            let link = html_unescape(value.trim());
            if is_mp3(&link)
                && let Some(url) = resolve(page, &link)
            {
                at_positions.push((from, result(url.clone(), title_of(&url), None)));
            }
        }
    }
    at_positions.sort_by_key(|(at, _)| *at);
    found.extend(at_positions.into_iter().map(|(_, r)| r));
}

fn result(url: String, title: String, group: Option<&str>) -> SearchResult {
    SearchResult { id: id_of(&url), title, title_guessed: false, url, channel: group.map(str::to_string), duration: None }
}

/// Whether `link` names an MP3 file, whatever follows a `?` or `#`.
fn is_mp3(link: &str) -> bool {
    let path = link.split(['?', '#']).next().unwrap_or(link);
    path.len() > 4 && path[path.len() - 4..].eq_ignore_ascii_case(".mp3")
}

fn html_unescape(s: &str) -> String {
    s.replace("&quot;", "\"").replace("&#39;", "'").replace("&#039;", "'").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

/// `link` made absolute against `page`; `None` for anything but HTTP(S).
pub fn resolve(page: &str, link: &str) -> Option<String> {
    let page = page.split('#').next().unwrap_or(page);
    let (scheme, rest) = page.split_once("://")?;
    let origin_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let origin = format!("{scheme}://{}", &rest[..origin_end]);
    // A scheme of its own, as `mailto:` has too.
    let own_scheme = link.split_once(':').map(|(s, _)| s).filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c)));
    if let Some(own) = own_scheme {
        return matches!(own.to_ascii_lowercase().as_str(), "http" | "https").then(|| link.to_string());
    }
    if let Some(host_path) = link.strip_prefix("//") {
        return Some(format!("{scheme}://{host_path}"));
    }
    let absolute = if link.starts_with('/') {
        link.to_string()
    } else {
        let path = &rest[origin_end..];
        let path = path.split('?').next().unwrap_or(path);
        let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
        format!("{}{link}", if dir.is_empty() { "/" } else { dir })
    };
    Some(format!("{origin}{}", remove_dot_segments(&absolute)))
}

/// `a/./b/../c` → `a/c`, as a browser resolves a relative link.
fn remove_dot_segments(path: &str) -> String {
    let (path, query) = match path.find(['?', '#']) {
        Some(i) => path.split_at(i),
        None => (path, ""),
    };
    let mut out: Vec<&str> = Vec::new();
    let segments: Vec<&str> = path.split('/').collect();
    for (i, seg) in segments.iter().enumerate() {
        match *seg {
            "." => {
                if i == segments.len() - 1 {
                    out.push("");
                }
            }
            ".." => {
                if out.len() > 1 {
                    out.pop();
                }
                if i == segments.len() - 1 {
                    out.push("");
                }
            }
            s => out.push(s),
        }
    }
    format!("{}{query}", out.join("/"))
}

/// `url` as it can be requested: spaces, non-ASCII letters and the like
/// percent-encoded, what's already encoded left as it is.
pub fn encode(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = String::with_capacity(url.len());
    for (i, &b) in bytes.iter().enumerate() {
        let encoded_already = b == b'%' && bytes.get(i + 1..i + 3).is_some_and(|h| h.iter().all(u8::is_ascii_hexdigit));
        if b.is_ascii_alphanumeric() || b"-._~:/?#[]@!$&'()*+,;=".contains(&b) || encoded_already {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `url` with its percent-escapes decoded, for showing.
fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (bytes[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A track's title from its URL alone: the file's name, without `.mp3`.
fn title_of(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let name = decode(path.rsplit('/').next().unwrap_or(path));
    name.get(..name.len().saturating_sub(4)).filter(|t| !t.is_empty()).unwrap_or(&name).to_string()
}

/// A short id for `url` that stays the same from one run to the next, put
/// in brackets in the downloaded file's name (see [`file_name`]) so
/// `Download::mark_for` spots a file downloaded before, as it does
/// yt-dlp's.
pub fn id_of(url: &str) -> String {
    // FNV-1a, 64 bits.
    let hash = url.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    format!("web-{:012x}", hash >> 16)
}

/// "`title` [`id`].mp3", the title made safe for a file name.
pub fn file_name(url: &str) -> String {
    let title: String = title_of(url).chars().map(|c| if c == '/' || c == '\\' || c.is_control() { '_' } else { c }).collect();
    format!("{} [{}].mp3", title.trim(), id_of(url))
}

#[cfg(test)]
mod tests {
    use super::*;

    const PAGE: &str = "https://orientarepanoramica.ro/muzica.php?list=1";

    #[test]
    fn a_json_track_list_gives_its_tracks_titles_and_categories() {
        let body = r#"{"audio":[{"name":"dance","tracks":[
            {"title":"Adgam","url":"muzica\/dance\/Adgam.mp3"},
            {"title":"Două Mii Patru","url":"muzica\/dance\/Două Mii Patru.mp3"}]},
            {"name":"eleNam","tracks":[{"title":"X","url":"muzica\/eleNam\/X.mp3"}]}],
            "video":[{"name":"clips","tracks":[{"title":"V","url":"video\/V.mp4"}]}]}"#;
        let found = scrape(PAGE, body);
        let rows: Vec<(&str, &str, Option<&str>)> = found.iter().map(|r| (r.title.as_str(), r.url.as_str(), r.channel.as_deref())).collect();
        assert_eq!(
            rows,
            [
                ("Adgam", "https://orientarepanoramica.ro/muzica/dance/Adgam.mp3", Some("dance")),
                ("Două Mii Patru", "https://orientarepanoramica.ro/muzica/dance/Două Mii Patru.mp3", Some("dance")),
                ("X", "https://orientarepanoramica.ro/muzica/eleNam/X.mp3", Some("eleNam")),
            ],
            "no video"
        );
    }

    #[test]
    fn an_html_page_gives_the_mp3s_it_links_to_once_each() {
        let body = r#"<a href="/a/One%20Song.mp3">One</a> <a href='two.MP3?dl=1'>Two</a>
            <audio src="https://cdn.example.com/3.mp3"></audio> <a href="/a/One%20Song.mp3">again</a>
            <a href="page.html">not music</a> <img data-src="x.mp3"> <a href="mailto:a.mp3">"#;
        let found = scrape("https://example.com/music/index.html", body);
        let rows: Vec<(&str, &str)> = found.iter().map(|r| (r.title.as_str(), r.url.as_str())).collect();
        assert_eq!(
            rows,
            [
                ("One Song", "https://example.com/a/One%20Song.mp3"),
                ("two", "https://example.com/music/two.MP3?dl=1"),
                ("3", "https://cdn.example.com/3.mp3"),
            ]
        );
    }

    #[test]
    fn links_resolve_against_the_page_as_a_browser_does() {
        let page = "https://example.com/a/b/page.php?x=1#top";
        assert_eq!(resolve(page, "c.mp3").unwrap(), "https://example.com/a/b/c.mp3");
        assert_eq!(resolve(page, "../c.mp3").unwrap(), "https://example.com/a/c.mp3");
        assert_eq!(resolve(page, "./d/c.mp3").unwrap(), "https://example.com/a/b/d/c.mp3");
        assert_eq!(resolve(page, "/c.mp3").unwrap(), "https://example.com/c.mp3");
        assert_eq!(resolve(page, "//cdn.example.com/c.mp3").unwrap(), "https://cdn.example.com/c.mp3");
        assert_eq!(resolve(page, "http://other.org/c.mp3").unwrap(), "http://other.org/c.mp3");
        assert_eq!(resolve("https://example.com", "c.mp3").unwrap(), "https://example.com/c.mp3");
        assert_eq!(resolve(page, "ftp://example.com/c.mp3"), None);
    }

    #[test]
    fn urls_are_encoded_for_requesting_once() {
        assert_eq!(encode("https://x.ro/muzica/Două Mii.mp3"), "https://x.ro/muzica/Dou%C4%83%20Mii.mp3");
        assert_eq!(encode("https://x.ro/a%20b.mp3?q=1&r=2"), "https://x.ro/a%20b.mp3?q=1&r=2", "already encoded: left alone");
    }

    /// Against the real preset, over the network: run with `cargo test
    /// -p odj-crates -- --ignored live_preset`.
    #[test]
    #[ignore = "needs the network"]
    fn live_preset_lists_its_tracks_and_one_downloads() {
        let found = WebFetcher.search(PRESETS[0].url).unwrap();
        println!("{} MP3s, first: {:?}", found.len(), found.first());
        let track = found.iter().find(|r| !r.title.is_ascii()).unwrap_or(&found[0]);
        let dir = std::env::temp_dir().join(format!("odj-crates-live-{}", std::process::id()));
        let path = WebFetcher.download(&track.url, &dir, &|_| {}).unwrap();
        let size = std::fs::metadata(&path).unwrap().len();
        println!("downloaded {} ({size} bytes)", path.display());
        let decoded = odj_core::track::decode(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(size > 100_000);
        let d = decoded.unwrap();
        println!("decoded: title {:?}, artist {:?}", d.title, d.artist);
    }

    #[test]
    fn a_downloaded_file_is_named_by_title_and_a_stable_id() {
        let url = "https://x.ro/muzica/dance/Pe%20Lin.mp3";
        assert_eq!(id_of(url), id_of(url));
        assert_ne!(id_of(url), id_of("https://x.ro/muzica/dance/Other.mp3"));
        assert_eq!(file_name(url), format!("Pe Lin [{}].mp3", id_of(url)));
    }
}
