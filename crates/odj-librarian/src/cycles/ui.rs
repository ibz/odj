//! The Model:Cycles' view: its mirror on disk on the left, the Cycles on
//! the right, both at the same place.

use odj_core::tui::{AMBER, DIM, key_hint};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{ListItem, Paragraph, Wrap};

use super::app::{CyclesApp, Row};
use super::library::Place;
use crate::app::{Pane, Synth};
use crate::ui::{bar, draw_list, hints_line, middle, pane, tilde};

const FOLDER: Style = Style::new().fg(Color::Cyan);

pub fn draw_in(f: &mut Frame, area: Rect, app: &CyclesApp) {
    let [panes, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let [left, right] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(panes);
    draw_disk(f, left, app);
    draw_cycles(f, right, app);
    draw_footer(f, footer, app);
}

/// A size, short.
fn size(bytes: u32) -> String {
    if bytes < 1024 { format!("{bytes} B") } else { format!("{:.1} KB", f64::from(bytes) / 1024.0) }
}

fn draw_disk(f: &mut Frame, area: Rect, app: &CyclesApp) {
    let focused = app.focus == Pane::Disk;
    let title = format!(" On disk · {} ", tilde(&app.place.disk_dir(&app.base)));
    let area = pane(f, area, title, focused);
    if app.disk.is_empty() {
        let text = match app.place {
            Place::Projects => "No projects here yet.",
            _ => "Nothing here yet.",
        };
        f.render_widget(Paragraph::new(text).alignment(Alignment::Center).fg(DIM), middle(area, 1));
        return;
    }
    let items = app
        .disk
        .iter()
        .map(|e| {
            if e.dir {
                ListItem::new(Line::from(Span::styled(format!(" {}/", e.name), FOLDER)))
            } else {
                ListItem::new(Line::raw(format!(" {}", e.name)))
            }
        })
        .collect();
    draw_list(f, area, items, app.disk_selected, focused);
}

fn draw_cycles(f: &mut Frame, area: Rect, app: &CyclesApp) {
    let focused = app.focus == Pane::Synth;
    let title = match &app.synth {
        Synth::Connected { firmware, .. } if app.place == Place::Top => format!(" Model:Cycles · firmware {firmware} "),
        Synth::Connected { .. } => format!(" Model:Cycles · {} ", app.place.label()),
        _ => " Model:Cycles ".to_string(),
    };
    let area = pane(f, area, title, focused);
    let message = match &app.synth {
        Synth::Absent => Some("No Model:Cycles connected.\n\nPlug it in over USB:\nits presets and projects show up here.".to_string()),
        Synth::Waiting => Some("Waiting for the Model:Cycles…".to_string()),
        Synth::Unusable(why) => Some(format!("Found a Model:Cycles, but\n{why}.")),
        Synth::Connected { listed: false, .. } => Some(format!("Reading {}…", app.place.label())),
        Synth::Connected { .. } if app.rows.is_empty() && app.place == Place::Presets("/".into()) => Some(
            "No presets of your own on the +Drive yet.\n\nThe factory presets are part of the\nfirmware: they can't be copied off.\nSave one on the Cycles to see it here.".to_string(),
        ),
        Synth::Connected { .. } if app.rows.is_empty() => Some("Nothing here.".to_string()),
        Synth::Connected { .. } => None,
    };
    if let Some(text) = message {
        let lines = text.lines().count() as u16;
        f.render_widget(Paragraph::new(text).alignment(Alignment::Center).fg(DIM).wrap(Wrap { trim: false }), middle(area, lines));
        return;
    }
    let target = app.upload_target();
    let items = app
        .rows
        .iter()
        .map(|row| match row {
            Row::Section(place) => ListItem::new(Line::from(Span::styled(format!(" {}/", place.label()), FOLDER))),
            Row::Folder(name) => ListItem::new(Line::from(Span::styled(format!(" {name}/"), FOLDER))),
            Row::Preset { name, size: bytes } => {
                ListItem::new(Line::from(vec![Span::raw(format!(" {name:<24} ")), Span::styled(size(*bytes), Style::new().fg(DIM))]))
            }
            // No size: the Cycles gives the room a slot takes, the same
            // for every project.
            Row::Project { slot, name } => ListItem::new(Line::from(vec![
                Span::styled(if target == Some(*slot) { "▶" } else { " " }, Style::new().fg(AMBER)),
                Span::styled(format!("{slot:03}  "), Style::new().fg(DIM)),
                Span::raw(name.clone()),
            ])),
            Row::Empty(slot) => ListItem::new(Line::from(vec![
                Span::styled(if target == Some(*slot) { "▶" } else { " " }, Style::new().fg(AMBER)),
                Span::styled(format!("{slot:03}  —"), Style::new().fg(DIM)),
            ])),
        })
        .collect();
    draw_list(f, area, items, app.cycles_selected, focused);
}

/// What `Enter` does with the selection on the focused side, if anything.
fn enter_action(app: &CyclesApp) -> Option<String> {
    match app.focus {
        Pane::Synth => match app.rows.get(app.cycles_selected)? {
            Row::Section(_) | Row::Folder(_) => Some("open".into()),
            Row::Preset { .. } | Row::Project { .. } => app.ready().then(|| "download".into()),
            Row::Empty(_) => None,
        },
        Pane::Disk => {
            let entry = app.disk.get(app.disk_selected)?;
            if entry.dir {
                Some("open".into())
            } else if !app.ready() {
                None
            } else {
                match &app.place {
                    Place::Presets(_) => Some(format!("upload to {}", app.place.label())),
                    Place::Projects => app.upload_target().map(|slot| format!("upload to {slot:03}")),
                    Place::Top => None,
                }
            }
        }
    }
}

fn draw_footer(f: &mut Frame, area: Rect, app: &CyclesApp) {
    let amber = Style::new().fg(AMBER);
    let busy = if let Some(d) = &app.downloading {
        let stopping = if app.stopping { " — stopping…" } else { "" };
        let text = if d.paused {
            let got = if d.total > 0 { format!(" ({} of {} done)", d.done, d.total) } else { String::new() };
            format!(" Download paused: the Model:Cycles went away — carries on once it's back{got}{stopping}")
        } else if d.total == 0 {
            format!(" Looking through {}…{stopping}", if d.name.is_empty() { "the Model:Cycles" } else { &d.name })
        } else {
            format!(" Downloading {} ({} of {}){stopping}", d.name, d.done + 1, d.total)
        };
        Some(Line::styled(text, amber))
    } else if let Some(name) = &app.uploading {
        let name = if name.is_empty() { String::new() } else { format!(" {name}") };
        Some(Line::styled(format!(" Uploading{name}…"), amber))
    } else if let Some(name) = &app.deleting {
        let name = if name.is_empty() { String::new() } else { format!(" {name}") };
        Some(Line::styled(format!(" Deleting{name}…"), amber))
    } else if let Some((pending, question)) = &app.confirm {
        let mut spans = Vec::new();
        for (i, &(key, action)) in pending.answers().iter().enumerate() {
            spans.extend(key_hint(key, action, if i == 0 { AMBER } else { Color::Gray }).spans);
            spans.push(Span::raw(" "));
        }
        let answers = Line::from(spans);
        let [left, _, right] =
            Layout::horizontal([Constraint::Fill(1), Constraint::Length(2), Constraint::Length(answers.width() as u16)])
                .areas(area);
        f.render_widget(Paragraph::new(Line::styled(format!(" {question}"), amber.bold())), left);
        f.render_widget(Paragraph::new(answers), right);
        return;
    } else if let Some(status) = app.status() {
        f.render_widget(Paragraph::new(Line::styled(format!(" {status}"), amber)), area);
        return;
    } else {
        None
    };
    let left = busy.unwrap_or_else(|| {
        let mut others: Vec<(&str, &str)> = Vec::new();
        if app.focus == Pane::Synth && app.ready() {
            others.push(("D", if app.place == Place::Top { "download all" } else { "download all here" }));
        }
        if app.can_delete() {
            others.push(("x", "delete"));
        }
        if app.place != Place::Top {
            others.push(("←", "up"));
        }
        let connected = matches!(app.synth, Synth::Connected { .. });
        let unusable = matches!(app.synth, Synth::Unusable(_));
        others.push(("R", if unusable { "try again" } else { "refresh" }));
        let mut spans = vec![Span::raw(" ")];
        if let Some(action) = enter_action(app).filter(|_| connected || app.focus == Pane::Disk) {
            spans.extend(key_hint("Enter", &action, AMBER).spans);
        }
        spans.extend(hints_line(&others).spans);
        Line::from(spans)
    });
    let other_side = if app.focus == Pane::Disk { "Model:Cycles" } else { "disk" };
    let right = if app.downloading.is_some() {
        hints_line(&[("Esc", "stop"), ("Ctrl+C", "quit")])
    } else {
        hints_line(&[("Tab", other_side), ("Ctrl+C", "quit")])
    };
    let rw = right.width() as u16;
    let [left_area, _, right_area] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(2), Constraint::Length(rw)]).areas(area);
    match app.downloading.as_ref().filter(|d| d.total > 1 && !d.paused) {
        Some(d) => {
            let [text, gauge] =
                Layout::horizontal([Constraint::Length(left.width() as u16), Constraint::Fill(1)]).areas(left_area);
            f.render_widget(Paragraph::new(left), text);
            f.render_widget(bar(d.done as f64 / d.total as f64), gauge);
        }
        None => f.render_widget(Paragraph::new(left), left_area),
    }
    f.render_widget(Paragraph::new(right), right_area);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cycles::app::tests::{harness, press};
    use crate::cycles::worker::{Event, Listing};
    use crate::elektron::RawEntry;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;

    fn screen(app: &CyclesApp) -> String {
        let mut terminal = Terminal::new(TestBackend::new(120, 16)).unwrap();
        terminal.draw(|f| draw_in(f, f.area(), app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_cycles_side_says_whats_there_and_the_footer_what_enter_does() {
        let base = std::env::temp_dir().join(format!("odj-librarian-test-cycles-ui-{}", std::process::id()));
        let mut h = harness(base);
        let s = screen(&h.app);
        assert!(s.contains("No Model:Cycles connected."), "{s}");
        assert!(s.contains("presets/") && s.contains("projects/"), "the disk side's top: {s}");

        h.events.send(Event::Connected { firmware: "1.31".into() }).unwrap();
        h.app.tick();
        assert!(screen(&h.app).contains("Reading Model:Cycles…"));
        h.events.send(Event::Listed(Place::Top, Listing::Top)).unwrap();
        h.app.tick();
        h.app.clear_status();
        let s = screen(&h.app);
        assert!(s.contains("Model:Cycles · firmware 1.31") && s.contains(" Presets/") && s.contains(" Projects/"), "{s}");
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with("  Enter  open  D download all  R refresh"), "{footer}");
        assert!(footer.ends_with("Tab disk  Ctrl+C quit "), "{footer}");

        press(&mut h.app, KeyCode::Enter);
        let entries = vec![RawEntry { name: "Drums".into(), size: 0, dir: true }, RawEntry { name: "ACID".into(), size: 1536, dir: false }];
        h.events.send(Event::Listed(Place::Presets("/".into()), Listing::Presets(entries))).unwrap();
        h.app.tick();
        press(&mut h.app, KeyCode::Down);
        let s = screen(&h.app);
        assert!(s.contains("Model:Cycles · Presets "), "{s}");
        assert!(s.contains(" Drums/") && s.contains("ACID") && s.contains("1.5 KB"), "{s}");
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with("  Enter  download  D download all here  x delete  ← up  R refresh"), "{footer}");

        h.events.send(Event::Downloading { name: "Drums/KICK".into(), done: 2, total: 10 }).unwrap();
        h.app.tick();
        let footer = screen(&h.app).lines().last().unwrap().to_string();
        assert!(footer.starts_with(" Downloading Drums/KICK (3 of 10) ━"), "{footer}");
        assert!(footer.ends_with("Esc stop  Ctrl+C quit "), "{footer}");

        // Projects: no size, it's the same for every slot.
        h.app.downloading = None;
        press(&mut h.app, KeyCode::Left);
        h.events.send(Event::Listed(Place::Top, Listing::Top)).unwrap();
        h.app.tick();
        press(&mut h.app, KeyCode::Down);
        press(&mut h.app, KeyCode::Enter);
        let projects = vec![crate::elektron::Project { slot: 1, name: "STOCK".into(), size: 4_194_304 }];
        h.events.send(Event::Listed(Place::Projects, Listing::Projects(projects))).unwrap();
        h.app.tick();
        let s = screen(&h.app);
        assert!(s.contains(" 001  STOCK ") && s.contains(" 002  —"), "{s}");
        assert!(!s.contains("KB"), "{s}");
    }
}
