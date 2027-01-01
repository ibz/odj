//! odj-librarian: keeps synths' presets on disk — an Arturia MicroFreak's
//! and an Elektron Model:Cycles'.
//!
//! One synth shows at a time, the one plugged in last; F2 switches.
//!
//! The MicroFreak: the presets on disk (`.mfp`, plain text so the folder
//! suits git, or `.mfpz` as MIDI Control Center exports them) on the
//! left; its 512 on the right. Dumping copies presets from the MicroFreak
//! to disk; uploading writes one from disk into a slot, the preset it
//! replaces saved to disk first.
//!
//! The Model:Cycles: its presets, folders and all, and its 128 project
//! slots, mirrored on disk as `.mcpst` and `.mcprj` packages (as
//! Elektroid makes them). See [`cycles`].

mod app;
mod cycles;
mod device;
mod elektron;
mod library;
mod microfreak;
mod ui;
mod worker;

use std::time::Duration;

use anyhow::Result;
use odj_core::tui::{AMBER, DIM};
use ratatui::Frame;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::layout::{Constraint, Layout};
use ratatui::style::{Color, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::Paragraph;

use crate::app::{App, Synth};
use crate::cycles::app::CyclesApp;

#[derive(Debug, Clone, Copy, PartialEq)]
enum Showing {
    MicroFreak,
    Cycles,
}

/// Both synths' views, one showing.
struct Librarian {
    freak: App,
    cycles: CyclesApp,
    showing: Showing,
    quit: bool,
}

impl Librarian {
    fn tick(&mut self) {
        self.freak.tick();
        self.cycles.tick();
        // Show whichever was just plugged in.
        if std::mem::take(&mut self.freak.just_connected) {
            self.showing = Showing::MicroFreak;
        }
        if std::mem::take(&mut self.cycles.just_connected) {
            self.showing = Showing::Cycles;
        }
    }

    fn key(&mut self, key: KeyEvent) {
        if key.kind == KeyEventKind::Release {
            return;
        }
        if key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL) {
            self.quit = true;
            return;
        }
        let asking = self.freak.confirm.is_some() || self.cycles.confirm.is_some();
        if key.code == KeyCode::F(2) && !asking {
            self.showing = if self.showing == Showing::MicroFreak { Showing::Cycles } else { Showing::MicroFreak };
            return;
        }
        match self.showing {
            Showing::MicroFreak => self.freak.key(key),
            Showing::Cycles => self.cycles.key(key),
        }
    }

    fn draw(&self, f: &mut Frame) {
        let [tabs, view] = Layout::vertical([Constraint::Length(1), Constraint::Fill(1)]).areas(f.area());
        let tab = |name: &str, synth: &Synth, busy: bool, on: bool| {
            let dot = match synth {
                Synth::Connected { .. } => Span::styled(" ●", Style::new().fg(Color::Green)),
                Synth::Waiting => Span::styled(" ●", Style::new().fg(AMBER)),
                Synth::Unusable(_) => Span::styled(" ●", Style::new().fg(Color::Red)),
                Synth::Absent => Span::styled(" ○", Style::new().fg(DIM)),
            };
            let style = if on { Style::new().fg(Color::Black).bg(AMBER).bold() } else { Style::new().fg(Color::Gray) };
            let busy = if busy { Span::styled(" …", Style::new().fg(AMBER)) } else { Span::raw("") };
            vec![Span::styled(format!(" {name} "), style), dot, busy, Span::raw("  ")]
        };
        let freak_busy = self.freak.dumping.is_some() || self.freak.uploading.is_some();
        let mut spans = vec![Span::raw(" ")];
        spans.extend(tab("MicroFreak", &self.freak.synth, freak_busy, self.showing == Showing::MicroFreak));
        spans.extend(tab("Model:Cycles", &self.cycles.synth, self.cycles.busy(), self.showing == Showing::Cycles));
        spans.push(Span::styled("F2", Style::new().fg(Color::Gray).bold()));
        spans.push(Span::styled(" switch", Style::new().fg(DIM)));
        f.render_widget(Paragraph::new(Line::from(spans)), tabs);
        match self.showing {
            Showing::MicroFreak => ui::draw_in(f, view, &self.freak),
            Showing::Cycles => cycles::ui::draw_in(f, view, &self.cycles),
        }
    }
}

fn main() -> Result<()> {
    let dir = library::default_dir();
    library::move_old_dir(&dir);
    let cycles_dir = cycles::library::default_dir();
    if std::env::args().nth(1).is_some_and(|a| a == "-h" || a == "--help") {
        println!(
            "usage: odj-librarian\n\n\
             Keeps synths' presets on disk. The synth plugged in last over USB shows; \
             F2 switches.\n\n\
             Arturia MicroFreak (firmware 5), in {}: the presets there on the left, \
             the MicroFreak's on the right. Enter on the MicroFreak side downloads the \
             selected preset to disk, D every one that isn't empty; a preset already \
             on disk isn't saved again. Enter on the disk side uploads the selected \
             file into the selected slot, saving the preset it replaces to disk first.\n\n\
             Elektron Model:Cycles, mirrored in {}: presets/ holds its preset folders \
             (.mcpst), projects/ its project slots (.mcprj). Both sides show the same \
             folder; Enter opens one, Left goes back up. Enter on the Cycles side \
             downloads the selected preset or project, D everything in the folder and \
             the folders in it. Enter on the disk side uploads the selected file into \
             the folder, or a project into the selected slot, saving what it replaces \
             to disk first.",
            dir.display(),
            cycles_dir.display()
        );
        return Ok(());
    }
    let (mut terminal, key_release) = odj_core::tui::init();
    let result = (|| -> Result<()> {
        let mut app = Librarian { freak: App::new(dir), cycles: CyclesApp::new(cycles_dir), showing: Showing::MicroFreak, quit: false };
        while !app.quit && !app.freak.quit {
            app.tick();
            terminal.draw(|f| app.draw(f))?;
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
