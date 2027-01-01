//! Presets on disk on the left, the MicroFreak's on the right.

use odj_core::tui::{AMBER, DIM, key_hint};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::symbols;
use ratatui::widgets::{Block, LineGauge, List, ListItem, ListState, Paragraph, Wrap};

use crate::app::{App, Pane, Synth};
use crate::microfreak::{PRESETS, category_name};

/// A preset's category, next to its name: set apart, but readable.
const CATEGORY: Style = Style::new().fg(Color::Gray);

#[cfg(test)]
pub fn draw(f: &mut Frame, app: &App) {
    draw_in(f, f.area(), app);
}

/// The MicroFreak's view, in `area`.
pub fn draw_in(f: &mut Frame, area: Rect, app: &App) {
    let [panes, footer] = Layout::vertical([Constraint::Fill(1), Constraint::Length(1)]).areas(area);
    let [left, right] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(panes);
    draw_disk(f, left, app);
    draw_synth(f, right, app);
    draw_footer(f, footer, app);
}

/// Each key bold, what it does dim — as odj-player's footer (its
/// `hints_line`), which the other apps' footers follow.
pub(crate) fn hints_line(parts: &[(&str, &str)]) -> Line<'static> {
    let mut spans = vec![Span::raw(" ")];
    for (i, (k, d)) in parts.iter().enumerate() {
        if i > 0 {
            spans.push(Span::raw("  "));
        }
        spans.push(Span::styled(k.to_string(), Style::new().fg(Color::Gray).bold()));
        spans.push(Span::raw(" "));
        spans.push(Span::styled(d.to_string(), Style::new().fg(DIM)));
    }
    spans.push(Span::raw(" "));
    Line::from(spans)
}

/// The keys under the panes, laid out like odj-player's footer: what
/// `Enter` does on this side highlighted far left, then this side's other
/// keys, and the globals pinned far right. Something under way, or a
/// question, takes the left part over; a status message the whole line,
/// for a few seconds.
fn draw_footer(f: &mut Frame, area: Rect, app: &App) {
    let amber = Style::new().fg(AMBER);
    let busy = if let Some(d) = &app.dumping {
        let stopping = if app.stopping { " — stopping…" } else { "" };
        Some(Line::styled(format!(" Downloading preset {:03} ({} of {}){stopping}", d.slot + 1, d.done + 1, d.total), amber))
    } else if let Some((slot, name)) = &app.uploading {
        let name = if name.is_empty() { String::new() } else { format!("{name} ") };
        let (done, total) = app.upload_progress;
        // What it's doing — see `worker::upload`.
        let stage = match (total > 0).then(|| done * 3 / total) {
            Some(0) => " · saving the preset there",
            Some(1) => " · writing",
            Some(_) => " · checking",
            None => "…",
        };
        Some(Line::styled(format!(" Uploading {name}to preset {:03}{stage}", slot + 1), amber))
    } else if let Some((pending, question)) = &app.confirm {
        // The question left, its answers as badges where the keys go.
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
        let (enter, others): (Option<String>, &[(&str, &str)]) = match app.focus {
            Pane::Synth if matches!(app.synth, Synth::Connected { .. }) => {
                (app.can_start().then(|| "download".to_string()), &[("D", "download all"), ("R", "refresh")])
            }
            Pane::Synth if matches!(app.synth, Synth::Unusable(_)) => (None, &[("R", "try again")]),
            Pane::Synth => (None, &[]),
            Pane::Disk => (
                app.can_start()
                    .then(|| app.upload_target())
                    .flatten()
                    .filter(|_| !app.disk.is_empty())
                    .map(|slot| format!("upload to {:03}", slot + 1)),
                &[("R", "refresh")],
            ),
        };
        let mut spans = vec![Span::raw(" ")];
        if let Some(action) = enter {
            spans.extend(key_hint("Enter", &action, AMBER).spans);
        }
        let mut others = others.to_vec();
        if app.can_delete() {
            others.insert(0, ("x", "delete"));
        }
        spans.extend(hints_line(&others).spans);
        Line::from(spans)
    });
    let other_side = if app.focus == Pane::Disk { "MicroFreak" } else { "disk" };
    let right = if app.dumping.is_some() {
        hints_line(&[("Esc", "stop"), ("Ctrl+C", "quit")])
    } else {
        hints_line(&[("Tab", other_side), ("Ctrl+C", "quit")])
    };
    let rw = right.width() as u16;
    let [left_area, _, right_area] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(2), Constraint::Length(rw)]).areas(area);
    let progress = match (&app.dumping, &app.uploading) {
        (Some(d), _) if d.total > 1 => Some(d.done as f64 / d.total as f64),
        (None, Some(_)) if app.upload_progress.1 > 0 => Some(app.upload_progress.0 as f64 / app.upload_progress.1 as f64),
        _ => None,
    };
    match progress {
        // The rest of the line, up to the keys, a bar of how far it's got.
        Some(ratio) => {
            // The bar starts with a space of its own.
            let [text, gauge] =
                Layout::horizontal([Constraint::Length(left.width() as u16), Constraint::Fill(1)]).areas(left_area);
            f.render_widget(Paragraph::new(left), text);
            f.render_widget(bar(ratio), gauge);
        }
        None => f.render_widget(Paragraph::new(left), left_area),
    }
    f.render_widget(Paragraph::new(right), right_area);
}

/// A progress bar `ratio` of the way, amber on dark gray.
pub(crate) fn bar(ratio: f64) -> LineGauge<'static> {
    LineGauge::default()
        .ratio(ratio.clamp(0.0, 1.0))
        .label("")
        .filled_style(Style::new().fg(AMBER))
        .unfilled_style(Style::new().fg(DIM))
        .filled_symbol(symbols::line::THICK.horizontal)
        .unfilled_symbol(symbols::line::THICK.horizontal)
}

/// Draws a pane's box, amber while it has the keys: the area inside.
pub(crate) fn pane(f: &mut Frame, area: Rect, title: String, focused: bool) -> Rect {
    let color = if focused { AMBER } else { DIM };
    let block = Block::bordered().title(Span::styled(title, Style::new().fg(color).bold())).border_style(Style::new().fg(color));
    let inner = block.inner(area);
    f.render_widget(block, area);
    inner
}

/// `$HOME` shown as `~`.
pub(crate) fn tilde(path: &std::path::Path) -> String {
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    match home.as_deref().and_then(|h| path.strip_prefix(h).ok()) {
        Some(rest) => format!("~/{}", rest.display()),
        None => path.display().to_string(),
    }
}

pub(crate) fn draw_list(f: &mut Frame, area: Rect, items: Vec<ListItem>, selected: usize, focused: bool) {
    let highlight = if focused { Style::new().fg(Color::Black).bg(AMBER) } else { Style::new().add_modifier(Modifier::REVERSED) };
    let mut state = ListState::default().with_selected(Some(selected));
    f.render_stateful_widget(List::new(items).highlight_style(highlight), area, &mut state);
}

fn draw_disk(f: &mut Frame, area: Rect, app: &App) {
    let focused = app.focus == Pane::Disk;
    let title = format!(" On disk ({}) · {} ", app.disk.len(), tilde(&app.dir));
    let area = pane(f, area, title, focused);
    if app.disk.is_empty() {
        let text = "No presets here yet.\n\nDownload some from the MicroFreak (right).";
        f.render_widget(Paragraph::new(text).alignment(Alignment::Center).fg(DIM).wrap(Wrap { trim: false }), middle(area, 3));
        return;
    }
    let items = app
        .disk
        .iter()
        .map(|e| match &e.info {
            Ok(info) => {
                let mut spans = vec![Span::raw(format!(" {:<14}  ", info.name)), Span::styled(format!("{:<10}", category_name(info.category)), CATEGORY)];
                let file = e.file_name();
                let plain = file.trim_end_matches(".mfpz").trim_end_matches(".mfp");
                if plain != info.name {
                    spans.push(Span::styled(format!("  {file}"), Style::new().fg(DIM)));
                }
                ListItem::new(Line::from(spans))
            }
            Err(_) => ListItem::new(Line::from(vec![
                Span::raw(format!(" {}", e.file_name())),
                Span::styled("  can't be read", Style::new().fg(Color::Red)),
            ])),
        })
        .collect();
    draw_list(f, area, items, app.disk_selected, focused);
}

fn draw_synth(f: &mut Frame, area: Rect, app: &App) {
    let focused = app.focus == Pane::Synth;
    let title = match &app.synth {
        Synth::Connected { firmware, .. } => format!(" MicroFreak · firmware {firmware} "),
        _ => " MicroFreak ".to_string(),
    };
    let area = pane(f, area, title, focused);
    if let Synth::Connected { listed: false, .. } = app.synth {
        draw_listing(f, area, app.slots.len());
        return;
    }
    let message = match &app.synth {
        Synth::Absent => Some("No MicroFreak connected.\n\nPlug it in over USB:\nits presets show up here.".to_string()),
        Synth::Waiting => Some("Waiting for the Freak…".to_string()),
        Synth::Unusable(why) => Some(format!("Found a MicroFreak, but\n{why}.")),
        Synth::Connected { .. } => None,
    };
    if let Some(text) = message {
        let lines = text.lines().count() as u16;
        f.render_widget(Paragraph::new(text).alignment(Alignment::Center).fg(DIM).wrap(Wrap { trim: false }), middle(area, lines));
        return;
    }
    let items = app
        .slots
        .iter()
        .enumerate()
        .map(|(slot, h)| {
            let style = if h.is_init() { Style::new().fg(DIM) } else { Style::new() };
            // On the disk side, the slot `Enter` uploads into is pointed at.
            let target = app.upload_target() == Some(slot as u16);
            ListItem::new(Line::from(vec![
                Span::styled(if target { "▶".to_string() } else { " ".to_string() }, Style::new().fg(AMBER)),
                Span::styled(format!("{:03}  ", slot + 1), Style::new().fg(DIM)),
                Span::styled(format!("{:<14}  ", h.name()), style),
                Span::styled(category_name(h.category()), CATEGORY),
            ]))
        })
        .collect();
    draw_list(f, area, items, app.synth_selected, focused);
}

/// How far reading the presets' names has got: `read` of them.
fn draw_listing(f: &mut Frame, area: Rect, read: usize) {
    let width = area.width.saturating_sub(8).min(48);
    let [_, column, _] = Layout::horizontal([Constraint::Fill(1), Constraint::Length(width), Constraint::Fill(1)]).areas(middle(area, 5));
    let [text, _, bar, _, count] = Layout::vertical([Constraint::Length(1); 5]).areas(column);
    f.render_widget(Paragraph::new("Reading the MicroFreak's presets…").alignment(Alignment::Center).fg(DIM), text);
    f.render_widget(self::bar(read as f64 / f64::from(PRESETS)), bar);
    f.render_widget(Paragraph::new(format!("{read} of {PRESETS}")).alignment(Alignment::Center).fg(DIM), count);
}

/// `lines` rows in the middle of `area`.
pub(crate) fn middle(area: Rect, lines: u16) -> Rect {
    let [_, mid, _] = Layout::vertical([Constraint::Fill(1), Constraint::Length(lines), Constraint::Fill(1)]).areas(area);
    mid
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::app::tests::{connect, harness, press};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;

    /// The footer line, on a terminal 140 wide.
    pub fn footer(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(140, 10)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.width).map(|x| buf[(x, buf.area.height - 1)].symbol()).collect()
    }

    pub fn screen(app: &App) -> String {
        let mut terminal = Terminal::new(TestBackend::new(100, 20)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        let buf = terminal.backend().buffer();
        (0..buf.area.height)
            .map(|y| (0..buf.area.width).map(|x| buf[(x, y)].symbol()).collect::<String>())
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn the_right_pane_says_when_theres_no_microfreak_and_lists_one_once_its_there() {
        let mut h = harness(std::env::temp_dir().join("odj-librarian-test-ui-nothing"));
        let s = screen(&h.app);
        assert!(s.contains("No MicroFreak connected."), "{s}");
        assert!(s.contains("No presets here yet."), "{s}");

        h.events.send(crate::worker::Event::Connected { firmware: "5.0.0.0".into() }).unwrap();
        for slot in 0..128 {
            h.events.send(crate::worker::Event::Header(slot, crate::microfreak::tests::header("Acid Bass", 0, false))).unwrap();
        }
        h.app.tick();
        let s = screen(&h.app);
        assert!(s.contains("Reading the MicroFreak's presets…") && s.contains("128 of 512"), "{s}");
        assert!(!s.contains("Acid Bass"), "no list until it's all read: {s}");

        h = harness(std::env::temp_dir().join("odj-librarian-test-ui-nothing"));
        connect(&mut h, &[("Acid Bass", 0, false), ("Init", 0, true)]);
        let s = screen(&h.app);
        assert!(s.lines().last().unwrap().starts_with(" MicroFreak connected (firmware 5.0.0.0)"), "a status message takes the footer: {s}");
        h.app.clear_status();
        let s = screen(&h.app);
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with("  Enter  download  D download all  R refresh"), "{footer}");
        assert!(footer.ends_with("Tab disk  Ctrl+C quit "), "{footer}");
        press(&mut h.app, KeyCode::Tab);
        let s = screen(&h.app);
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with("  R refresh"), "no Enter with nothing on disk to upload: {footer}");
        assert!(footer.ends_with("Tab MicroFreak  Ctrl+C quit "), "{footer}");
        press(&mut h.app, KeyCode::Tab);
        assert!(s.contains("MicroFreak · firmware 5.0.0.0"), "{s}");
        assert!(s.contains("001  Acid Bass"), "{s}");
        assert!(s.contains("002  Init"), "{s}");
        press(&mut h.app, KeyCode::Char('d'));
        let s = screen(&h.app);
        assert!(s.contains("Downloading preset 001 (1 of 1)"), "{s}");
        assert!(s.contains("Esc stop  Ctrl+C quit"), "{s}");
        assert!(!s.lines().last().unwrap().contains('━'), "no bar for a single preset: {s}");
        h.events.send(crate::worker::Event::Dumping { slot: 9, done: 5, total: 10 }).unwrap();
        h.app.tick();
        let s = screen(&h.app);
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with(" Downloading preset 010 (6 of 10) ━━━"), "{footer}");
        assert!(footer.contains("━━━   Esc stop  Ctrl+C quit "), "the bar runs up to the keys: {footer}");
        h.events.send(crate::worker::Event::Dumped { saved: 1, replaced: 0, already: 0, init: 0, cancelled: false }).unwrap();
        h.events.send(crate::worker::Event::Uploading { slot: 1, name: "Acid Bass".into() }).unwrap();
        h.app.tick();
        assert!(screen(&h.app).contains("Uploading Acid Bass to preset 002…"));
        h.events.send(crate::worker::Event::UploadProgress { done: 200, total: 438 }).unwrap();
        h.app.tick();
        let s = screen(&h.app);
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with(" Uploading Acid Bass to preset 002 · writing ━━━"), "{footer}");
        assert!(footer.contains("━━━   Tab disk  Ctrl+C quit "), "{footer}");
        h.app.uploading = None;
        h.app.confirm = Some((
            crate::app::Pending::Download { slots: vec![0], same_names: 1 },
            "Replace the 1 files on disk with the same names?".into(),
        ));
        let s = screen(&h.app);
        let footer = s.lines().last().unwrap();
        assert!(footer.starts_with(" Replace the 1 files on disk with the same names?"), "{footer}");
        assert!(footer.trim_end().ends_with(" y  replace   n  skip   Esc  cancel"), "{footer}");
    }
}
