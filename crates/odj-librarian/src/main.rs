//! odj-librarian: keeps an Arturia MicroFreak's presets on disk.
//!
//! The presets on disk (`.mfp`, plain text so the folder suits git, or
//! `.mfpz` as MIDI Control Center exports them) on
//! the left; the MicroFreak's 512 on the right, once one's plugged in
//! over USB. Dumping copies presets from the MicroFreak to disk;
//! uploading writes one from disk into a slot, the preset it replaces
//! saved to disk first.

mod app;
mod device;
mod library;
mod microfreak;
mod ui;
mod worker;

use std::time::Duration;

use anyhow::Result;
use ratatui::crossterm::event::{self, Event};

fn main() -> Result<()> {
    let dir = library::default_dir();
    library::move_old_dir(&dir);
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!(
            "usage: odj-librarian\n\n\
             Keeps an Arturia MicroFreak's presets (firmware 5) on disk, in {}: \
             the presets there on the left, the MicroFreak's on the right once \
             it's plugged in over USB. Enter on the MicroFreak side downloads the \
             selected preset to disk, D every one that isn't empty; a preset already \
             on disk isn't saved again. Enter on the disk side uploads the selected \
             file into the selected slot, saving the preset it replaces to disk first.",
            dir.display()
        );
        return Ok(());
    }
    let (mut terminal, key_release) = odj_core::tui::init();
    let result = (|| -> Result<()> {
        let mut app = app::App::new(dir);
        while !app.quit {
            app.tick();
            terminal.draw(|f| ui::draw(f, &app))?;
            if event::poll(Duration::from_millis(50))? {
                loop {
                    if let Event::Key(key) = event::read()? {
                        app.key(key);
                    }
                    if !event::poll(Duration::ZERO)? {
                        break;
                    }
                }
            }
        }
        Ok(())
    })();
    odj_core::tui::restore(key_release);
    result
}
