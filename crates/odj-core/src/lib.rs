//! Code shared by the odj apps.

pub mod audio;
pub mod audio_link;
pub mod control;
pub mod crates;
pub mod display;
pub mod filter;
pub mod grid;
pub mod key;
pub mod lights;
pub mod library;
pub mod library_index;
pub mod link;
pub mod memory;
pub mod midi;
pub mod midi_out;
pub mod midi_profiles;
pub mod online;
pub mod pad_midi;
pub mod smc_hold;
pub mod smc_pad;
pub mod track;
pub mod tui;
pub mod wav;

/// For tests that point `XDG_DATA_HOME`, `XDG_CONFIG_HOME` or `HOME`
/// somewhere of their own: tests run in parallel and share one
/// environment, so each holds [`test_env::lock`] for as long as it
/// relies on what it set — otherwise another test can change it halfway.
#[cfg(test)]
pub(crate) mod test_env {
    use std::sync::{Mutex, MutexGuard};

    pub fn lock() -> MutexGuard<'static, ()> {
        static LOCK: Mutex<()> = Mutex::new(());
        LOCK.lock().unwrap_or_else(|e| e.into_inner())
    }
}
