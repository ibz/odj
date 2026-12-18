//! Streams a ring-buffer consumer into an [`odj_core::wav::WavWriter`] on
//! its own background thread, the same shape as [`crate::devices::Devices`].
//! [`Recording`] is reused once per actively-capturing record-mode track
//! (see `record_mode.rs`), not just for one main-output recording — it
//! knows nothing about `Routing`, only about draining whatever ring
//! buffer it's handed. [`MixRecording`] wraps one around the main
//! output's own [`MasterTap`], for `R` on the mixer: the whole mix, to
//! one stereo file.

use std::io;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ringbuf::HeapRb;
use ringbuf::traits::{Consumer, Split};

use odj_core::wav::WavWriter;

use crate::routing::MasterTap;

/// Seconds of the mix [`MixRecording`]'s ring buffer holds while the
/// writer thread catches up: plenty for a slow disk.
const MIX_BUFFER_SECS: usize = 10;

/// How long the writer thread sleeps between polls when there's nothing
/// to write and it hasn't been told to stop yet.
const POLL_INTERVAL: Duration = Duration::from_millis(15);

/// A WAV recording in progress, written by a background thread until
/// [`stop`](Self::stop) (or [`Drop`], if `stop` was never called — an
/// abrupt quit mid-recording still leaves a complete, playable file).
pub struct Recording {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    error: Arc<Mutex<Option<String>>>,
    thread: Option<JoinHandle<()>>,
}

impl Recording {
    pub fn start(path: PathBuf, channels: u16, rate: u32, mut cons: ringbuf::HeapCons<f32>) -> io::Result<Self> {
        let mut writer = WavWriter::create(&path, channels, rate)?;
        let stop = Arc::new(AtomicBool::new(false));
        let error = Arc::new(Mutex::new(None));
        let (stop2, error2) = (stop.clone(), error.clone());
        let thread = std::thread::Builder::new()
            .name("odj-recorder".into())
            .spawn(move || {
                let mut buf = vec![0.0f32; 4096];
                loop {
                    let n = cons.pop_slice(&mut buf);
                    if n > 0 {
                        if let Err(e) = writer.write(&buf[..n]) {
                            *error2.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                            return;
                        }
                    } else if stop2.load(Ordering::Relaxed) {
                        break;
                    } else {
                        std::thread::sleep(POLL_INTERVAL);
                    }
                }
                if let Err(e) = writer.finish() {
                    *error2.lock().unwrap_or_else(|e| e.into_inner()) = Some(e.to_string());
                }
            })
            .expect("spawns the recorder thread");
        Ok(Self { path, stop, error, thread: Some(thread) })
    }

    /// `Some` once the writer thread's hit an error on its own (a failed
    /// write or a failed `finish`) — taken once, same convention as
    /// `odj_core::audio::Errors`.
    pub fn take_error(&self) -> Option<String> {
        self.error.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Signals the thread to drain what's left and finish, joins it, and
    /// reports whichever error (if any) it hit along the way.
    pub fn stop(mut self) -> io::Result<PathBuf> {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        match self.take_error() {
            Some(e) => Err(io::Error::other(e)),
            None => Ok(self.path.clone()),
        }
    }
}

impl Drop for Recording {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// The main output's mix, recorded to one stereo WAV file under
/// `~/.local/share/odj/recordings/` until [`stop`](Self::stop)ped or
/// dropped.
pub struct MixRecording {
    recording: Recording,
    tap: MasterTap,
    rate: u32,
    since: Instant,
}

impl MixRecording {
    /// Starts copying what `tap` receives, interleaved stereo at `rate`,
    /// to a new timestamped file.
    pub fn start(tap: MasterTap, rate: u32) -> io::Result<Self> {
        Self::start_in(&recordings_dir(), tap, rate)
    }

    fn start_in(dir: &std::path::Path, tap: MasterTap, rate: u32) -> io::Result<Self> {
        std::fs::create_dir_all(dir)?;
        let path = mix_path(dir);
        let (prod, cons) = HeapRb::<f32>::new(rate as usize * 2 * MIX_BUFFER_SECS).split();
        let recording = Recording::start(path, 2, rate, cons)?;
        *tap.lock().unwrap_or_else(|e| e.into_inner()) = Some(prod);
        Ok(Self { recording, tap, rate, since: Instant::now() })
    }

    /// The sample rate it was started at: the main output's, which can
    /// change when that's reopened.
    pub fn rate(&self) -> u32 {
        self.rate
    }

    /// How long it's been recording.
    pub fn elapsed(&self) -> Duration {
        self.since.elapsed()
    }

    pub fn take_error(&self) -> Option<String> {
        self.recording.take_error()
    }

    /// Takes the tap away, then finishes the file and says where it is.
    pub fn stop(self) -> io::Result<PathBuf> {
        self.tap.lock().unwrap_or_else(|e| e.into_inner()).take();
        self.recording.stop()
    }
}

fn recordings_dir() -> PathBuf {
    odj_core::memory::data_dir().join("recordings")
}

/// `mix-<date>-<time>.wav` in `dir`, with `-2`, `-3`… on a same-second
/// collision, so a recording never overwrites another.
fn mix_path(dir: &std::path::Path) -> PathBuf {
    let base = chrono::Local::now().format("%Y-%m-%d-%H%M%S").to_string();
    let mut path = dir.join(format!("mix-{base}.wav"));
    let mut n = 1;
    while path.exists() {
        n += 1;
        path = dir.join(format!("mix-{base}-{n}.wav"));
    }
    path
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh temp directory for the span of one test — tests across
    /// the crate share this process's filesystem, so each test needs
    /// its own.
    fn isolate() -> PathBuf {
        use std::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = std::env::temp_dir().join(format!("odj-mixer-recorder-test-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    #[test]
    fn recording_writes_pushed_samples_to_a_playable_wav_file() {
        use ringbuf::HeapRb;
        use ringbuf::traits::{Producer, Split};

        let root = isolate();
        let path = root.join("take.wav");
        let (mut prod, cons) = HeapRb::<f32>::new(64).split();
        let samples = [0.1f32, -0.2, 0.3, -0.4];
        prod.push_slice(&samples);

        let rec = Recording::start(path.clone(), 2, 48_000, cons).unwrap();
        // Give the writer thread a moment to drain what's already queued.
        std::thread::sleep(Duration::from_millis(50));
        assert!(rec.take_error().is_none());
        let saved = rec.stop().unwrap();
        assert_eq!(saved, path);

        let decoded = odj_core::track::decode(&path).unwrap();
        assert_eq!(decoded.sample_rate, 48_000);
        assert_eq!(decoded.samples.len(), samples.len());
        for (i, &s) in samples.iter().enumerate() {
            assert!((decoded.samples[i] - s).abs() < 0.01, "sample {i}: {} vs {s}", decoded.samples[i]);
        }

        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_mix_recording_writes_what_the_tap_receives_until_stopped() {
        use ringbuf::traits::Producer;

        let root = isolate();
        let tap: MasterTap = Arc::new(Mutex::new(None));
        let rec = MixRecording::start_in(&root, tap.clone(), 48_000).unwrap();
        let samples = [0.1f32, -0.2, 0.3, -0.4];
        tap.lock().unwrap().as_mut().expect("started, the tap is installed").push_slice(&samples);
        let path = rec.stop().unwrap();
        assert!(tap.lock().unwrap().is_none(), "stopping takes the tap away");
        assert!(path.file_name().unwrap().to_str().unwrap().starts_with("mix-"), "{path:?}");

        let decoded = odj_core::track::decode(&path).unwrap();
        assert_eq!(decoded.samples.len(), samples.len());

        // A second one in the same second gets a file of its own.
        let again = MixRecording::start_in(&root, tap.clone(), 48_000).unwrap().stop().unwrap();
        assert_ne!(again, path);

        std::fs::remove_dir_all(&root).unwrap();
    }
}
