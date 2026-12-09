//! Searching YouTube, or listing a playlist: runs on a background thread
//! so the UI never blocks.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::mpsc;
use std::thread;

use youtube_dl::{SearchOptions, SingleVideo, YoutubeDl, YoutubeDlOutput};

#[derive(Clone, Debug, PartialEq)]
pub struct SearchResult {
    /// The raw YouTube video id (not the whole URL) — `YtDlp::download`'s
    /// own output template always brackets this in the downloaded file's
    /// name, so a previous download (this session, an earlier one, or for
    /// a different crate) can be found by it; see `Download::mark_for`.
    pub id: String,
    pub title: String,
    /// `title` is only a stand-in read off the URL (a flat SoundCloud
    /// listing has none): the real one is looked up in the background,
    /// see [`Fetcher::details`].
    pub title_guessed: bool,
    pub url: String,
    pub channel: Option<String>,
    pub duration: Option<f64>,
}

/// What [`Fetcher::list`] found at a URL.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    pub title: Option<String>,
    pub results: Vec<SearchResult>,
}

/// How results are actually fetched and files actually downloaded — a seam
/// so tests exercise queue/search state without a network or a `yt-dlp`
/// binary on PATH.
pub trait Fetcher: Send + Sync {
    fn search(&self, query: &str) -> Result<Vec<SearchResult>, String>;
    /// Every track behind `url`, a playlist (or a single track), with the
    /// playlist's own title when there is one. By default, as `search`.
    fn list(&self, url: &str) -> Result<Listing, String> {
        self.search(url).map(|results| Listing { title: None, results })
    }
    /// Downloads `url` into `into`, calling `on_progress` with a percent
    /// (0-100) each time `yt-dlp` reports one. There's no guarantee it's
    /// called at all (e.g. the size isn't known yet) or that values are
    /// monotonic (separately-fetched video/audio streams each report their
    /// own percent). Returns the downloaded file's own final path, so the
    /// caller can register it into a crate.
    fn download(&self, url: &str, into: &Path, on_progress: &dyn Fn(f32)) -> Result<PathBuf, String>;
    /// Looks up each of `urls` in full — title, artist, length — and hands
    /// each to `found` as it's known, for results listed without them.
    /// Stops early once `found` returns `false`. By default, nothing.
    fn details(&self, urls: &[String], found: &(dyn Fn(SearchResult) -> bool + Sync)) {
        let _ = (urls, found);
    }
}

/// The real thing: shells out to `yt-dlp`.
pub struct YtDlp;

/// Prefixes the one progress line we ask `yt-dlp` to print per update, so
/// it's unambiguous among its other stdout chatter.
const PROGRESS_PREFIX: &str = "ODJ-PROGRESS ";
/// Prefixes the one line `--print after_move:…` emits once the file is in
/// its final place (after any post-processing/embedding), giving us the
/// path to register with the crate.
const PATH_PREFIX: &str = "ODJ-PATH:";

impl Fetcher for YtDlp {
    /// Uses the `youtube_dl` crate, which runs `yt-dlp -J` (dump JSON, no
    /// download) and parses the result — exactly what a search needs, with
    /// no need for progress. `--flat-playlist` matters a lot here: without
    /// it, yt-dlp fully resolves each result (formats included) before
    /// returning, turning a search into N full video extractions — tens of
    /// seconds instead of about one.
    fn search(&self, query: &str) -> Result<Vec<SearchResult>, String> {
        let options = SearchOptions::youtube(query).with_count(20);
        let output = YoutubeDl::search_for(&options).flat_playlist(true).run().map_err(describe)?;
        let entries = output.into_playlist().and_then(|p| p.entries).unwrap_or_default();
        Ok(entries.into_iter().map(result_of).collect())
    }

    /// A YouTube or SoundCloud playlist (or anything else yt-dlp lists),
    /// flat as `search` is: a SoundCloud set fully resolved takes most of
    /// a minute, flat a few seconds. Flat SoundCloud entries carry no
    /// title though, so theirs comes from their URL (see `result_of`);
    /// the file downloaded still gets its real one.
    fn list(&self, url: &str) -> Result<Listing, String> {
        let output = YoutubeDl::new(url).flat_playlist(true).run().map_err(describe)?;
        Ok(match output {
            YoutubeDlOutput::Playlist(p) => Listing {
                title: p.title,
                results: p.entries.unwrap_or_default().into_iter().map(result_of).collect(),
            },
            YoutubeDlOutput::SingleVideo(v) => Listing { title: None, results: vec![result_of(*v)] },
        })
    }

    /// Split between `DETAIL_PROCESSES` `yt-dlp`s running side by side.
    fn details(&self, urls: &[String], found: &(dyn Fn(SearchResult) -> bool + Sync)) {
        let per = urls.len().div_ceil(DETAIL_PROCESSES).max(1);
        thread::scope(|scope| {
            for chunk in urls.chunks(per) {
                scope.spawn(move || Self::details_of(chunk, found));
            }
        });
    }

    /// Downloads the best video+audio exactly as published — no
    /// re-encoding — for odj-player to eventually play video too. Prefers
    /// an audio stream that isn't Opus: odj-player's decoder (`symphonia`)
    /// has no Opus codec at all, and YouTube's default best-audio choice
    /// almost always is Opus, which would otherwise mux in a track nothing
    /// can decode. This only ever picks among streams YouTube already
    /// offers — e.g. AAC instead of Opus — never a transcode; falls back
    /// to the plain best if nothing else is offered. Embeds the video's
    /// own title/uploader as container tags. Spawns `yt-dlp` directly
    /// rather than through the `youtube_dl` crate: its `download_to`
    /// passes `--no-progress` and only returns once the process exits,
    /// with no way to observe progress as it happens. The explicit `-o`
    /// template always brackets the video id in the filename — not
    /// yt-dlp's own default, but relied on by `Download::mark_for` to spot
    /// a file from a previous download without re-fetching it.
    fn download(&self, url: &str, into: &Path, on_progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
        let mut child = Command::new("yt-dlp")
            .args(["--newline", "--progress-template", &format!("download:{PROGRESS_PREFIX}%(progress._percent_str)s")])
            .args(["--print", &format!("after_move:{PATH_PREFIX}%(filepath)s")])
            // SoundCloud has no video: its best audio that isn't Opus.
            .args(["-f", "bestvideo+bestaudio[acodec!*=opus]/bestaudio[acodec!*=opus]/best"])
            .args(["-o", "%(title)s [%(id)s].%(ext)s"])
            .args(["--no-simulate", "--embed-metadata", "-P"])
            .arg(into)
            .arg(url)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("could not run yt-dlp: {e}"))?;

        let stderr = child.stderr.take().expect("stderr was piped");
        let stderr_thread = thread::spawn(move || {
            let mut text = String::new();
            let _ = BufReader::new(stderr).read_to_string(&mut text);
            text
        });

        let stdout = child.stdout.take().expect("stdout was piped");
        let mut final_path = None;
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Some(pct) = line.strip_prefix(PROGRESS_PREFIX).and_then(|s| s.trim().trim_end_matches('%').parse().ok())
            {
                on_progress(pct);
            } else if let Some(path) = line.strip_prefix(PATH_PREFIX) {
                final_path = Some(PathBuf::from(path));
            }
        }

        let status = child.wait().map_err(|e| e.to_string())?;
        let stderr_text = stderr_thread.join().unwrap_or_default();
        if !status.success() {
            return Err(stderr_text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("yt-dlp failed").to_string());
        }
        final_path.ok_or_else(|| "yt-dlp didn't report the downloaded file's path".to_string())
    }
}

/// How many `yt-dlp` processes look up details at once: each track takes
/// most of a second, one after another.
const DETAIL_PROCESSES: usize = 4;

impl YtDlp {
    /// One `yt-dlp` looking up `urls` in turn, a line per track printed
    /// as each is known.
    fn details_of(urls: &[String], found: &(dyn Fn(SearchResult) -> bool + Sync)) {
        let Ok(mut child) = Command::new("yt-dlp")
            .args(["--no-warnings", "--ignore-errors", "-O", "%(id)s\t%(title)s\t%(uploader)s\t%(duration)s\t%(webpage_url)s"])
            .args(urls)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
        else {
            return;
        };
        let stdout = child.stdout.take().expect("stdout was piped");
        for line in BufReader::new(stdout).lines().map_while(Result::ok) {
            let Some(r) = detail_line(&line) else { continue };
            if !found(r) {
                let _ = child.kill();
                break;
            }
        }
        let _ = child.wait();
    }
}

/// One line of `details_of`'s output: id, title, uploader, duration and
/// URL, tab-separated, "NA" for anything unknown.
fn detail_line(line: &str) -> Option<SearchResult> {
    let mut parts = line.split('\t');
    let known = |s: Option<&str>| s.filter(|s| !s.is_empty() && *s != "NA").map(str::to_string);
    let id = known(parts.next())?;
    let title = known(parts.next())?;
    let channel = known(parts.next());
    let duration = known(parts.next()).and_then(|d| d.parse().ok());
    let url = known(parts.next()).unwrap_or_default();
    Some(SearchResult { id, title, title_guessed: false, url, channel, duration })
}

/// One search or playlist entry as a result. Flat entries have `url`
/// where a full one has `webpage_url`; a title missing (flat SoundCloud
/// entries) is read off the URL's last part, "my-track" as "my track".
fn result_of(v: SingleVideo) -> SearchResult {
    let url = v.webpage_url.or(v.url).unwrap_or_else(|| format!("https://www.youtube.com/watch?v={}", v.id));
    let title = v.title.filter(|t| !t.trim().is_empty());
    SearchResult {
        title_guessed: title.is_none(),
        title: title.unwrap_or_else(|| title_from_url(&url, &v.id)),
        url,
        channel: v.channel.or(v.uploader),
        duration: v.duration.as_ref().and_then(|d| d.as_f64()),
        id: v.id,
    }
}

/// "https://soundcloud.com/artist/my-track" as "my track"; a URL ending
/// in nothing but its id (SoundCloud's API links) as "Track <id>".
fn title_from_url(url: &str, id: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    match path.trim_end_matches('/').rsplit('/').next() {
        Some(last) if !last.is_empty() && last != id && !last.contains('.') => last.replace(['-', '_'], " "),
        _ => format!("Track {id}"),
    }
}

/// Whether `url` is a YouTube one: worth keeping on the crate's track,
/// for odj-player to offer it when the file's missing.
pub fn is_youtube(url: &str) -> bool {
    let host = url.split("://").nth(1).unwrap_or(url).split(['/', '?']).next().unwrap_or("");
    let host = host.trim_start_matches("www.").trim_start_matches("m.").trim_start_matches("music.");
    host == "youtube.com" || host == "youtu.be"
}

/// A one-line description of a `youtube_dl` error, suitable for the queue's
/// status display.
fn describe(e: youtube_dl::Error) -> String {
    match e {
        youtube_dl::Error::ExitCode { stderr, .. } => stderr
            .lines()
            .rev()
            .find(|l| !l.trim().is_empty())
            .unwrap_or("yt-dlp failed")
            .to_string(),
        youtube_dl::Error::Io(e) => format!("could not run yt-dlp: {e}"),
        other => other.to_string(),
    }
}

/// Spawns a thread running `fetcher.search(query)`, or `fetcher.list` of
/// it as a URL with `list`, returning a receiver for its result.
pub fn search_in_background(fetcher: Arc<dyn Fetcher>, query: String, list: bool) -> mpsc::Receiver<Result<Listing, String>> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let found = if list { fetcher.list(&query) } else { fetcher.search(&query).map(|results| Listing { title: None, results }) };
        let _ = tx.send(found);
    });
    rx
}

#[cfg(test)]
pub mod test_util {
    use super::*;
    use std::sync::Mutex;

    /// A `Fetcher` that returns canned results and records what was
    /// "downloaded", for tests that need neither network access nor a
    /// `yt-dlp` binary.
    pub struct FakeFetcher {
        results: Vec<SearchResult>,
        /// What `list` calls the playlist.
        pub title: Option<String>,
        fail: Option<String>,
        pub downloaded: Mutex<Vec<String>>,
    }

    impl FakeFetcher {
        pub fn new(results: Vec<SearchResult>) -> Self {
            Self { results, title: None, fail: None, downloaded: Mutex::new(Vec::new()) }
        }

        pub fn failing(reason: &str) -> Self {
            Self { results: Vec::new(), title: None, fail: Some(reason.to_string()), downloaded: Mutex::new(Vec::new()) }
        }
    }

    impl Fetcher for FakeFetcher {
        fn search(&self, _query: &str) -> Result<Vec<SearchResult>, String> {
            match &self.fail {
                Some(reason) => Err(reason.clone()),
                None => Ok(self.results.clone()),
            }
        }

        fn list(&self, url: &str) -> Result<Listing, String> {
            self.search(url).map(|results| Listing { title: self.title.clone(), results })
        }

        /// A guessed title's real one is its upper case.
        fn details(&self, urls: &[String], found: &(dyn Fn(SearchResult) -> bool + Sync)) {
            for r in self.results.iter().filter(|r| urls.contains(&r.url)) {
                found(SearchResult { title: r.title.to_uppercase(), title_guessed: false, ..r.clone() });
            }
        }

        fn download(&self, url: &str, into: &Path, on_progress: &dyn Fn(f32)) -> Result<PathBuf, String> {
            match &self.fail {
                Some(reason) => Err(reason.clone()),
                None => {
                    on_progress(50.0);
                    self.downloaded.lock().unwrap().push(url.to_string());
                    // A real (tiny) WAV, not just a touched empty file —
                    // tests that register a finished download need
                    // something `odj_core::track::decode` can actually read.
                    let _ = std::fs::create_dir_all(into);
                    // Named as the real downloads are, the id in brackets
                    // (see `Download::mark_for`): `result`'s ids are its
                    // URL's last part.
                    let id = slug(url.rsplit('/').next().unwrap_or(url));
                    let path = into.join(format!("{} [{id}].wav", slug(url)));
                    // Different audio for each URL: a crate tells tracks
                    // apart by a fingerprint of their audio.
                    let x = url.bytes().fold(0u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b))) % 1000;
                    let v = 0.1 + x as f32 / 2000.0;
                    odj_core::wav::write_wav(&path, &[v, -v, 0.2, -0.2], 2, 44_100).map_err(|e| e.to_string())?;
                    Ok(path)
                }
            }
        }
    }

    /// Filesystem-safe stand-in for a URL, so each one gets its own file.
    fn slug(url: &str) -> String {
        url.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect()
    }

    pub fn result(title: &str) -> SearchResult {
        SearchResult {
            id: slug(title),
            title: title.to_string(),
            title_guessed: false,
            url: format!("https://example.com/{title}"),
            channel: Some("Some Channel".to_string()),
            duration: Some(185.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_entry_without_a_title_takes_it_from_its_url() {
        assert_eq!(title_from_url("https://soundcloud.com/aisakebeats/hinas-favorite-toy", "1"), "hinas favorite toy");
        assert_eq!(title_from_url("https://api-v2.soundcloud.com/tracks/2320898009", "2320898009"), "Track 2320898009");
    }

    #[test]
    fn a_details_line_reads_back_into_a_result() {
        let r = detail_line("2320898009\tquiet for a little while\tWYS\t30.0\thttps://soundcloud.com/wys/q").unwrap();
        assert_eq!((r.id.as_str(), r.title.as_str(), r.channel.as_deref(), r.duration), ("2320898009", "quiet for a little while", Some("WYS"), Some(30.0)));
        assert!(!r.title_guessed);
        assert_eq!(detail_line("1\tNA\tNA\tNA\tNA"), None, "no title, nothing learned");
    }

    #[test]
    fn youtube_urls_are_told_from_others() {
        assert!(is_youtube("https://www.youtube.com/watch?v=x"));
        assert!(is_youtube("https://youtu.be/x"));
        assert!(is_youtube("https://music.youtube.com/watch?v=x"));
        assert!(!is_youtube("https://soundcloud.com/a/b"));
        assert!(!is_youtube("https://example.com/youtube.com"));
    }

    /// Lists a real SoundCloud set and a real YouTube playlist, then
    /// downloads one SoundCloud track — needs the network and `yt-dlp`:
    /// `cargo test -p odj-crates -- --ignored live_playlists`.
    #[test]
    #[ignore]
    fn live_playlists_list_and_a_soundcloud_track_downloads() {
        let sc = YtDlp.list("https://soundcloud.com/lofi_girl/sets/chill-guitar").unwrap();
        println!("{:?}: {} tracks, first {:?}", sc.title, sc.results.len(), sc.results.first());
        assert!(sc.results.len() > 10);
        let yt = YtDlp.list("https://www.youtube.com/playlist?list=PLFgquLnL59alCl_2TQvOiD5Vgm1hCaGSI").unwrap();
        println!("{:?}: {} videos, first {:?}", yt.title, yt.results.len(), yt.results.first());
        assert!(yt.results.iter().all(|r| is_youtube(&r.url)));
        assert!(sc.results.iter().all(|r| r.title_guessed), "flat SoundCloud entries have no titles");
        let urls: Vec<String> = sc.results.iter().map(|r| r.url.clone()).collect();
        let started = std::time::Instant::now();
        let looked_up = std::sync::Mutex::new(Vec::new());
        YtDlp.details(&urls, &|r| {
            looked_up.lock().unwrap().push(r);
            true
        });
        let looked_up = looked_up.into_inner().unwrap();
        println!("looked up {} of {} in {:?}, e.g. {:?}", looked_up.len(), urls.len(), started.elapsed(), looked_up.first());
        assert!(looked_up.len() > urls.len() * 9 / 10);
        let track = sc.results.iter().find(|r| r.url.contains("api-v2")).unwrap_or(&sc.results[0]);
        let dir = std::env::temp_dir().join(format!("odj-crates-live-sc-{}", std::process::id()));
        let path = YtDlp.download(&track.url, &dir, &|_| {}).unwrap();
        println!("{} -> {}", track.url, path.display());
        assert!(path.file_name().unwrap().to_string_lossy().contains(&format!("[{}]", track.id)));
        let d = odj_core::track::decode(&path).unwrap();
        println!("decoded: {:?} by {:?}", d.title, d.artist);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
