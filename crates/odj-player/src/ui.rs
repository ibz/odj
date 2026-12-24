//! Drawing: the player display in the terminal.

use ratatui::Frame;
use ratatui::buffer::Buffer;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, Clear, List, ListItem, ListState, Paragraph, Widget};
use tui_big_text::{BigText, PixelSize};

use odj_core::key::Key;
use odj_core::track::{Track, WAVE_RATE, WaveBin};
use odj_core::tui::{AMBER, DIM, PAGE_HINT, Page, centered, draw_help, hinted_box, key_hint, tab_span};

use crate::app::{App, AudioRoute, SettingsTab};
use crate::engine::{CD_FRAMES, Lane, LoopEdge, Snapshot, SyncView};
use crate::video;

const CUE_COLOR: Color = Color::Rgb(255, 140, 0);
const HOT_COLOR: Color = Color::Rgb(60, 220, 100);
const PLAYHEAD: Color = Color::Rgb(210, 40, 40);
const MEMORY_COLOR: Color = Color::Rgb(255, 70, 70);
const LOOP_BG: Color = Color::Rgb(40, 70, 25);
const GRID_COLOR: Color = Color::Rgb(90, 200, 230);
/// Backgrounds of the columns a beat or a bar starts in.
const BEAT_BG: Color = Color::Rgb(38, 38, 44);
pub const BAR_BG: Color = Color::Rgb(75, 75, 88);
const SLIP_COLOR: Color = Color::Rgb(200, 110, 255);
/// The column of the slip ghost, where the track would be.
pub const GHOST_BG: Color = Color::Rgb(95, 50, 125);
const SYNC_COLOR: Color = Color::Rgb(255, 200, 40);
const MASTER_COLOR: Color = Color::Rgb(255, 120, 40);
/// Waveform background, and the colours of its bass, mids and highs.
const WAVE_BG: Color = Color::Rgb(14, 14, 18);
const LOW_WAVE: (u8, u8, u8) = (40, 110, 255);
const MID_WAVE: (u8, u8, u8) = (255, 160, 40);
const HIGH_WAVE: (u8, u8, u8) = (235, 240, 255);
const CLIP_WAVE: (u8, u8, u8) = (255, 40, 40);
const CENTRE_LINE: Color = Color::Rgb(55, 55, 68);
const BEAT_TICK: Color = Color::Rgb(70, 110, 125);
/// The wave keeps at least this many rows when the beat lanes take room.
const MIN_WAVE_ROWS: usize = 4;
/// Cells of the phase meter, across one beat.
const PHASE_CELLS: usize = 17;
/// Seconds of track shown in the zoomed waveform.
const ZOOM_SPAN: f64 = 8.0;
/// Bounds on the video pane's width, inside the zoom box: never so narrow
/// it's pointless, and the waveform always keeps at least this much room.
const MIN_VIDEO_COLS: u16 = 24;
const MIN_WAVE_COLS: u16 = 30;

pub fn draw(f: &mut Frame, app: &App, s: &Snapshot) {
    // The status rows wrap inside their box, which grows to fit them. The
    // right-pinned badges (see `status_right_badges`) hold their own
    // corner on the top row, so the flowing text is kept out of their way.
    let badges = status_right_badges(app, s);
    let bw = badges.width() as u16;
    let flow_width = f.area().width.saturating_sub(2).saturating_sub(bw + 2);
    let status_lines = status_lines(app, s, flow_width as usize);
    let [header, status, zoom, overview, info, footer] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(status_lines.len() as u16 + 2),
        Constraint::Min(4),
        // Two rows each side of the centre, and one on top for the markers.
        Constraint::Length(7),
        Constraint::Length(3),
        Constraint::Length(1),
    ])
    .areas(f.area());

    draw_header(f, header, app, s);
    let block = Block::bordered().border_style(Style::new().fg(DIM));
    let status_inner = block.inner(status);
    f.render_widget(block, status);
    f.render_widget(Paragraph::new(status_lines), status_inner);
    let badges_area = Rect { x: status_inner.x + status_inner.width.saturating_sub(bw), width: bw.min(status_inner.width), height: 1, ..status_inner };
    f.render_widget(Paragraph::new(badges), badges_area);

    let zoom_block = Block::bordered().border_style(Style::new().fg(DIM));
    let overview_block = Block::bordered().border_style(Style::new().fg(DIM));
    let zoom_inner = zoom_block.inner(zoom);
    let overview_inner = overview_block.inner(overview);
    f.render_widget(zoom_block, zoom);
    f.render_widget(overview_block, overview);
    let zoom_main = zoom_inner;
    if let Some(track) = &s.track {
        let sr = track.sample_rate as f64;
        let loop_points = s.loop_in.zip(s.loop_out).filter(|_| s.looping).map(|(a, b)| (a / sr, b / sr));
        let (zoom_start, zoom_end) = zoom_window(s.pos / sr, loop_points);
        let wave_inner = match app.video.as_ref().and_then(|v| v.frame.as_ref()) {
            Some(frame) => {
                // Sized from the available height, not a fixed width: the
                // video's own aspect ratio (`video::ASPECT`) then fills it
                // top-to-bottom instead of being letterboxed down to fit a
                // mismatched box.
                let ideal = (zoom_main.height as f64 * video::ASPECT).round() as u16;
                let max_video_cols = zoom_main.width.saturating_sub(MIN_WAVE_COLS).max(MIN_VIDEO_COLS);
                let video_cols = ideal.clamp(MIN_VIDEO_COLS, max_video_cols);
                let [video_area, wave_area] =
                    Layout::horizontal([Constraint::Length(video_cols), Constraint::Fill(1)]).areas(zoom_main);
                draw_video(f, video_area, frame);
                wave_area
            }
            None => zoom_main,
        };
        f.render_widget(
            Wave { track, s, start: zoom_start, end: zoom_end, dim_played: false, beats: s.show_grid, lanes: true },
            wave_inner,
        );
        f.render_widget(
            Wave { track, s, start: 0.0, end: track.duration(), dim_played: true, beats: false, lanes: false },
            overview_inner,
        );
    } else if let Some(name) = app.loading() {
        let msg = format!("Loading {name}…");
        f.render_widget(Paragraph::new(msg).alignment(Alignment::Center).fg(DIM), zoom_main);
    } else {
        draw_no_track(f, zoom_main);
    }

    draw_info(f, info, app, s);
    draw_footer(f, footer, app, s);

    // `Tab`'s six-tab browse dialog (`draw_folder_picker`/`draw_browser`/
    // `draw_crate_browser`/`draw_recent_browser`/`draw_known_tracks_browser`/
    // `draw_crates_tab`/`draw_music_folders_tab`) is the canonical, one
    // and only place in odj-player to browse for a file to load or to
    // activate a crate — see `BrowseTab`'s own doc comment in `app.rs`.
    if let Some(i) = app.picking_folder() {
        draw_folder_picker(f, app, i);
    } else if app.browser.open {
        draw_browser(f, app);
    } else if app.settings_screen.is_open() {
        draw_settings(f, app);
    } else if app.crate_browser.is_open() {
        draw_crate_browser(f, app);
    } else if app.recent_browser.is_open() {
        draw_recent_browser(f, app);
    } else if app.known_tracks_browser.is_open() {
        draw_known_tracks_browser(f, app);
    } else if app.crates_tab_open() {
        draw_crates_tab(f, app);
    } else if app.music_folders_open() {
        draw_music_folders_tab(f, app);
    } else if app.help.is_open() {
        draw_help(f, &app.help, HELP);
    }
}

/// Nothing loaded: "press Tab to browse" as big as the waveform area allows,
/// since it's the only thing worth noticing on an otherwise empty screen.
fn draw_no_track(f: &mut Frame, area: Rect) {
    let lines = ["No track", "press Tab to browse"];
    let longest = lines.iter().map(|l| l.chars().count()).max().unwrap_or(1) as u16;
    let rows = lines.len() as u16;

    // Glyphs are 8x8; (cols, rows) is how many cells one glyph takes at each
    // size. Pick the biggest that still fits, falling back to the smallest.
    let sizes = [
        (PixelSize::Full, 8, 8),
        (PixelSize::HalfWidth, 4, 8),
        (PixelSize::Quadrant, 4, 4),
        (PixelSize::Octant, 4, 2),
    ];
    let (size, _cols, rows_per_line) = sizes
        .into_iter()
        .find(|&(_, cols, rows_per_line)| longest * cols <= area.width && rows * rows_per_line <= area.height)
        .unwrap_or((PixelSize::Octant, 4, 2));

    let big = BigText::builder()
        .pixel_size(size)
        .style(Style::new().fg(DIM))
        .centered()
        .lines(lines.into_iter().map(Line::from).collect::<Vec<_>>())
        .build();
    let height = (rows * rows_per_line).min(area.height);
    let y = area.y + (area.height - height) / 2;
    f.render_widget(big, Rect { y, height, ..area });
}

/// Paints a decoded video frame as colored half-blocks, nearest-neighbor
/// mapped onto whatever screen area is actually available — the frame's
/// own resolution is fixed regardless of terminal size, see `crate::video`.
/// Each cell shows two source pixel rows (▀'s foreground is its visible
/// upper half, background its lower half) rather than one, doubling the
/// effective vertical resolution for the same cell budget — a cell can
/// already carry two colors, so this is free detail, not a new dependency.
fn draw_video(f: &mut Frame, area: Rect, frame: &video::Frame) {
    if area.width == 0 || area.height == 0 {
        return;
    }
    // `frame.width`/`frame.height` are in source-pixel proportion, not
    // corrected for cells being taller than they are wide — that
    // correction happens here, widening the box a decoded pixel column is
    // worth, so the fitted (largest that stays within `area`, centered)
    // box shows it undistorted instead of either stretched to fill
    // whatever's available or squashed by being mapped cell-for-pixel.
    // `half_rows` is halved for the same reason: two pixel rows become one
    // cell row, so a cell row is only worth half a pixel row's height.
    let cell_width = frame.width as f64 * video::CELL_ASPECT;
    let half_rows = frame.height as f64 / 2.0;
    let scale = (area.width as f64 / cell_width).min(area.height as f64 / half_rows);
    let w = ((cell_width * scale) as u16).clamp(1, area.width);
    let h = ((half_rows * scale) as u16).clamp(1, area.height);
    let (x0, y0) = (area.x + (area.width - w) / 2, area.y + (area.height - h) / 2);

    let buf = f.buffer_mut();
    for y in 0..h {
        let fy_top = (y as u32 * frame.height as u32 / h as u32) as usize;
        let fy_bottom = (fy_top + 1).min(frame.height as usize - 1);
        for x in 0..w {
            let fx = (x as u32 * frame.width as u32 / w as u32) as usize;
            let Some(&top) = frame.pixels.get(fy_top * frame.width as usize + fx) else { continue };
            let bottom = frame.pixels.get(fy_bottom * frame.width as usize + fx).copied().unwrap_or(top);
            let Some(cell) = buf.cell_mut((x0 + x, y0 + y)) else { continue };
            cell.set_char('▀').set_style(Style::new().fg(Color::Rgb(top.0, top.1, top.2)).bg(Color::Rgb(bottom.0, bottom.1, bottom.2)));
        }
    }
}

fn draw_header(f: &mut Frame, area: Rect, app: &App, s: &Snapshot) {
    let badge = Style::new().fg(Color::Black).bg(AMBER).bold();
    let mut left = vec![Span::styled(" ODJ PLAYER ", badge)];
    if let Some(n) = s.sync.deck {
        left.push(Span::styled(format!(" DECK {n} "), Style::new().fg(AMBER).bold()));
    }
    match &app.output {
        AudioRoute::Mixer => {
            left.push(Span::styled(" → ", Style::new().fg(DIM)));
            left.push(Span::styled(" ODJ MIXER ", badge));
        }
        AudioRoute::Direct(name) => left.push(Span::styled(format!(" → {name}"), Style::new().fg(DIM))),
    }
    f.render_widget(Paragraph::new(Line::from(left)), area);

    let mut right = Vec::new();
    if !app.key_release {
        right.push(Span::styled("no key-release events: holds are timed  ", Style::new().fg(Color::Yellow)));
    }
    match (&s.track, app.loading()) {
        (_, Some(name)) => right.push(Span::styled(format!("Loading {name}… "), Style::new().fg(DIM))),
        (Some(t), None) => {
            right.push(Span::styled(t.title.clone(), Style::new().bold()));
            if let Some(artist) = &t.artist {
                right.push(Span::styled(format!(" — {artist}"), Style::new().fg(Color::Gray)));
            }
            right.push(Span::raw(" "));
        }
        (None, None) => right.push(Span::styled("NO DISC ", Style::new().fg(DIM))),
    }
    f.render_widget(Paragraph::new(Line::from(right)).alignment(Alignment::Right), area);
}

/// The deck's state, then the sync row, each wrapped to `width`.
fn status_lines(app: &App, s: &Snapshot, width: usize) -> Vec<Line<'static>> {
    let heard_bpm = s.bpm.map(|b| b * (1.0 + s.tempo / 100.0));
    let mut lines = flow(status_groups(app, s), width);
    lines.extend(flow(sync_groups(&s.sync, heard_bpm, s.key.map(|(k, _)| k)), width));
    lines
}

/// Lays `groups` along lines of `width`, each after its gap of spaces,
/// moving a group that doesn't fit to the next line whole. A line drops the
/// gap before its first group.
fn flow(groups: Vec<(usize, Vec<Span<'static>>)>, width: usize) -> Vec<Line<'static>> {
    let mut lines = vec![Line::default()];
    for (gap, spans) in groups {
        let group: usize = spans.iter().map(Span::width).sum();
        let line = lines.last_mut().unwrap();
        if line.width() == 0 {
            line.spans.extend(spans);
        } else if line.width() + gap + group <= width {
            line.push_span(" ".repeat(gap));
            line.spans.extend(spans);
        } else {
            lines.push(Line::from(spans));
        }
    }
    lines
}

/// The play state, time, tempo, BPM, key, bar and switches, as groups for
/// [`flow`].
fn status_groups(app: &App, s: &Snapshot) -> Vec<(usize, Vec<Span<'static>>)> {
    let (state, color) = if s.cue_preview {
        ("● CUE  ", CUE_COLOR)
    } else if s.sync.waiting {
        ("◆ WAIT ", SYNC_COLOR)
    } else if s.playing && s.reverse {
        ("◀ REV  ", Color::Cyan)
    } else if s.playing {
        ("▶ PLAY ", Color::Green)
    } else if s.speed != 0.0 {
        ("▶ BRAKE", Color::Yellow)
    } else {
        ("‖ PAUSE", CUE_COLOR)
    };

    let mut groups = vec![(0, vec![Span::styled(format!(" {state} "), Style::new().fg(Color::Black).bg(color).bold())])];

    let mut spans = Vec::new();
    if let Some(t) = &s.track {
        let elapsed = s.pos / t.sample_rate as f64;
        let remaining = (t.duration() - elapsed).max(0.0);
        // The remaining time flashes in the last 30 seconds.
        let warn = remaining < 30.0 && s.playing && (remaining * 2.0) as i64 % 2 == 0;
        let (label, value) = if app.show_remaining {
            ("REMAIN ", format!("-{}", display_time(remaining)))
        } else {
            ("TIME ", display_time(elapsed))
        };
        spans.push(Span::styled(label, Style::new().fg(DIM)));
        spans.push(Span::styled(value, Style::new().bold().fg(if warn { Color::Red } else { Color::White })));
        spans.push(Span::styled(" M:S:F", Style::new().fg(DIM)));
    } else {
        spans.push(Span::styled("TIME --:--:--", Style::new().fg(DIM)));
    }
    groups.push((2, spans));

    if let (Some(g), Some(t)) = (s.grid, &s.track)
        && s.show_grid
    {
        let (bar, beat) = g.bar_beat(s.pos, t.sample_rate as f64);
        let mut spans = vec![Span::styled("BAR ", Style::new().fg(DIM)), Span::styled(format!("{bar}.{beat} "), Style::new().bold())];
        for b in 1..=4 {
            let lit = Style::new().fg(if beat == 1 { Color::Red } else { GRID_COLOR });
            spans.push(if b == beat { Span::styled("■", lit) } else { Span::styled("□", Style::new().fg(DIM)) });
        }
        groups.push((3, spans));
    }

    let mut spans = vec![Span::styled("TEMPO ", Style::new().fg(DIM))];
    let tempo_style = if s.tempo == 0.0 { Style::new().fg(Color::Green) } else { Style::new().bold() };
    spans.push(Span::styled(format!("{:+.2}%", s.tempo), tempo_style));
    spans.push(Span::styled(format!(" ±{}", s.range.percent()).replace("±100", "WIDE"), Style::new().fg(DIM)));
    if s.bend != 0.0 {
        spans.push(Span::styled(format!(" JOG {:+.0}%", s.bend), Style::new().fg(Color::Cyan)));
    }
    groups.push((4, spans));

    let mt_style = match (s.master_tempo, s.master_tempo_available) {
        (true, _) => Style::new().fg(Color::Black).bg(Color::Red).bold(),
        (false, true) => Style::new().fg(DIM),
        (false, false) => Style::new().fg(DIM).add_modifier(Modifier::CROSSED_OUT),
    };
    groups.push((4, vec![Span::styled(" MT ", mt_style)]));

    let mut spans = vec![Span::styled("BPM ", Style::new().fg(DIM))];
    match s.bpm {
        Some(bpm) => {
            let heard = bpm * (1.0 + s.tempo / 100.0);
            spans.push(Span::styled(format!("{heard:.1}"), Style::new().bold()));
            if s.grid_edited {
                spans.push(Span::styled(" GRID", Style::new().fg(GRID_COLOR)));
            }
        }
        None => spans.push(Span::styled("---.-", Style::new().fg(DIM))),
    }
    groups.push((4, spans));
    if s.track.is_some() {
        let mut spans = vec![Span::styled("KEY ", Style::new().fg(DIM))];
        match s.key {
            Some((key, shift)) => {
                spans.push(Span::styled(key.camelot(), Style::new().bold()));
                spans.push(Span::styled(format!(" {}", key.name()), Style::new().fg(Color::Gray)));
                if shift != 0 {
                    spans.push(Span::styled(format!(" {shift:+}"), Style::new().fg(Color::Yellow)));
                }
            }
            None => spans.push(Span::styled("--", Style::new().fg(DIM))),
        }
        groups.push((3, spans));
    }
    groups
}

/// A.CUE, QUANTIZE and SLIP — pinned to the status box's top-right
/// corner instead of flowing inline with the rest, so they're always in
/// the same place regardless of how much else is showing.
fn status_right_badges(app: &App, s: &Snapshot) -> Line<'static> {
    let a_cue = if app.auto_cue() { Style::new().fg(Color::Black).bg(CUE_COLOR).bold() } else { Style::new().fg(DIM) };
    let q_style = match (s.quantize, s.grid.is_some()) {
        (true, _) => Style::new().fg(Color::Black).bg(GRID_COLOR).bold(),
        (false, true) => Style::new().fg(DIM),
        (false, false) => Style::new().fg(DIM).add_modifier(Modifier::CROSSED_OUT),
    };
    let slip_style = if s.slip { Style::new().fg(Color::Black).bg(SLIP_COLOR).bold() } else { Style::new().fg(DIM) };
    let mut spans = vec![
        Span::styled(" A.CUE ", a_cue),
        Span::raw(" "),
        Span::styled(" QUANTIZE ", q_style),
        Span::raw(" "),
        Span::styled(" SLIP ", slip_style),
    ];
    if s.grid_adjust {
        spans.push(Span::raw(" "));
        spans.push(Span::styled(" GRID ADJ ", Style::new().fg(Color::Black).bg(GRID_COLOR).bold()));
    }
    Line::from(spans)
}

/// SYNC and MASTER, the phase meter, and the other decks: their tempo, and
/// their key, in green where it mixes with `key`. As groups for [`flow`].
fn sync_groups(sync: &SyncView, heard_bpm: Option<f64>, key: Option<Key>) -> Vec<(usize, Vec<Span<'static>>)> {
    let badge = |on: bool, color: Color| {
        if on { Style::new().fg(Color::Black).bg(color).bold() } else { Style::new().fg(DIM) }
    };
    if sync.deck.is_none() {
        return vec![(0, vec![Span::styled(" SYNC ", Style::new().fg(DIM).add_modifier(Modifier::CROSSED_OUT))])];
    }
    let mut spans = Vec::new();
    let label = if sync.synced && sync.leader.is_some() && !sync.phase_lock { " SYNC BPM " } else { " SYNC " };
    spans.push(Span::styled(label, badge(sync.synced, SYNC_COLOR)));
    spans.push(Span::raw(" "));
    spans.push(Span::styled(" MASTER ", badge(sync.master, MASTER_COLOR)));
    match sync.leader {
        Some(n) => spans.push(Span::styled(format!(" → D{n}"), Style::new().fg(SYNC_COLOR).bold())),
        None if sync.synced && !sync.master => spans.push(Span::styled(" no master yet", Style::new().fg(DIM))),
        None => {}
    }
    let mut groups = vec![(0, spans)];

    let mut spans = vec![Span::styled("PHASE ", Style::new().fg(DIM))];
    match sync.phase {
        Some((deck, beats)) => {
            let ms = heard_bpm.map_or(0.0, |bpm| beats * 60_000.0 / bpm);
            let color = match ms.abs() {
                m if m < 5.0 => Color::Green,
                m if m < 20.0 => Color::Yellow,
                _ => Color::Red,
            };
            let at = (((beats + 0.5) * PHASE_CELLS as f64) as usize).min(PHASE_CELLS - 1);
            let meter: String = (0..PHASE_CELLS)
                .map(|i| match i {
                    _ if i == at => '●',
                    _ if i == PHASE_CELLS / 2 => '┃',
                    _ => '·',
                })
                .collect();
            spans.push(Span::styled(format!("▕{meter}▏"), Style::new().fg(color)));
            spans.push(Span::styled(format!(" {ms:+4.0} ms"), Style::new().fg(color).bold()));
            spans.push(Span::styled(format!(" vs D{deck}"), Style::new().fg(DIM)));
        }
        None => spans.push(Span::styled(format!("▕{}▏", "·".repeat(PHASE_CELLS)), Style::new().fg(DIM))),
    }
    groups.push((4, spans));

    for p in &sync.others {
        let mut spans = Vec::new();
        let style = if p.master { Style::new().fg(MASTER_COLOR).bold() } else { Style::new().fg(Color::Gray) };
        spans.push(Span::styled(format!("D{} ", p.deck), style));
        spans.push(Span::styled(if p.playing { "▶ " } else { "‖ " }, Style::new().fg(DIM)));
        let bpm = p.bpm.map_or("---.--".to_string(), |b| format!("{b:.2}"));
        spans.push(Span::styled(bpm, style));
        match p.key {
            Some(k) => {
                let mixes = key.is_some_and(|key| key.compatible(k));
                spans.push(Span::styled(format!(" {}", k.camelot()), if mixes { Style::new().fg(Color::Green).bold() } else { style }));
            }
            None => spans.push(Span::styled(" --", Style::new().fg(DIM))),
        }
        if p.master {
            spans.push(Span::styled(" M", style));
        }
        if p.synced && !p.master {
            spans.push(Span::styled(" S", Style::new().fg(SYNC_COLOR)));
        }
        groups.push((4, spans));
    }
    groups
}

fn draw_info(f: &mut Frame, area: Rect, app: &App, s: &Snapshot) {
    let block = Block::bordered().border_style(Style::new().fg(DIM));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let sr = s.track.as_ref().map_or(44_100, |t| t.sample_rate) as f64;

    let mut spans = vec![if app.hot_rec {
        Span::styled(" REC ", Style::new().fg(Color::Black).bg(Color::Red).bold())
    } else {
        Span::styled(" PLAY", Style::new().fg(DIM))
    }];
    // A hot cue waiting for the beat blinks with the beats.
    let blink = s.grid.is_some_and(|g| g.beat_at(s.pos, sr).rem_euclid(1.0) < 0.5);
    for (i, hot) in s.hot.iter().enumerate() {
        let letter = (b'A' + i as u8) as char;
        match hot {
            Some(h) => {
                let kind = if h.loop_out.is_some() { "⟲" } else { "" };
                let bg = if s.pending_hot == Some(i) && blink { AMBER } else { HOT_COLOR };
                spans.push(Span::styled(format!(" {letter} "), Style::new().fg(Color::Black).bg(bg).bold()));
                spans.push(Span::styled(format!(" {}{kind}  ", short_time(h.pos / sr)), Style::new().fg(HOT_COLOR)));
            }
            None => spans.push(Span::styled(format!(" {letter} ----  "), Style::new().fg(DIM))),
        }
    }

    spans.push(Span::raw("  "));
    let loop_style = if s.looping { Style::new().fg(Color::Black).bg(Color::Green).bold() } else { Style::new().fg(DIM) };
    spans.push(Span::styled(" LOOP ", loop_style));
    if let Some(edge) = s.loop_adjust {
        let label = if edge == LoopEdge::In { " IN ADJ " } else { " OUT ADJ " };
        spans.push(Span::styled(label, Style::new().fg(Color::Black).bg(Color::Yellow).bold()));
    }
    if let Some(beats) = s.roll {
        spans.push(Span::styled(format!(" ROLL {} ", fmt_beats(beats)), Style::new().fg(Color::Black).bg(SLIP_COLOR).bold()));
    }
    match (s.loop_in, s.loop_out) {
        (Some(a), Some(b)) => {
            let len = match s.loop_beats {
                Some(n) => format!("{} beats", fmt_beats(n)),
                None => format!("{:.2}s", (b - a) / sr),
            };
            spans.push(Span::raw(format!(" {} → {}  {len}", short_time(a / sr), short_time(b / sr))));
        }
        (Some(a), None) => spans.push(Span::raw(format!(" IN {} …", short_time(a / sr)))),
        _ => spans.push(Span::styled(format!(" L: {} beats", fmt_beats(s.loop_size)), Style::new().fg(DIM))),
    }
    spans.push(Span::raw("    "));
    spans.push(Span::styled("MEM ", Style::new().fg(DIM)));
    spans.push(Span::styled(s.memories.len().to_string(), Style::new().fg(MEMORY_COLOR)));
    if let Some((a, b)) = s.auto_loop {
        spans.push(Span::raw("    "));
        spans.push(Span::styled("AUTO LOOP ", Style::new().fg(DIM)));
        spans.push(Span::styled(
            format!("{} → {}", short_time(a / sr), short_time(b / sr)),
            Style::new().fg(MEMORY_COLOR).add_modifier(Modifier::ITALIC),
        ));
    }
    spans.push(Span::raw("    "));
    spans.push(Span::styled("CUE ", Style::new().fg(DIM)));
    spans.push(Span::styled(short_time(s.cue / sr), Style::new().fg(CUE_COLOR)));
    if s.reverse {
        spans.push(Span::styled("   REV", Style::new().fg(Color::Cyan).bold()));
    }
    f.render_widget(Paragraph::new(Line::from(spans)), inner);
}

/// The live screen's footer — contextual keys left, globals (`` ` ``
/// settings, `?` help, `Ctrl+C` quit) pinned right in that fixed order,
/// plain `DIM`, no badge. **This is the reference layout and naming the
/// other apps' own footers/hint lines are meant to mirror** (odj-mixer,
/// odj-sampler, odj-crates — see their own footer-drawing functions,
/// each with a comment pointing back here): "Settings" not
/// "Preferences", "quit" not "exit", and the globals always flush right
/// via a `Layout::horizontal` split (`Fill` in the middle) rather than
/// just trailing after the contextual text — so they stay in the same
/// place and never get pushed off a narrow terminal. A status message
/// takes over the whole line instead, below, since it's more urgent
/// than any hint.
/// Each key highlighted (bold, set apart from the rest), what it does dim —
/// the same convention odj-sampler's shortcuts use.
fn hints_line(parts: &[(&str, &str)]) -> Line<'static> {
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

const GLOBAL_HINTS: &[(&str, &str)] = &[("`", "settings"), ("?", "help"), ("Ctrl+C", "quit")];
/// Same, plus `Tab` — pinned right, before Settings, whenever a track's
/// own deck keys are already shown on the left (so it's not competing
/// with the no-track case's own, differently emphasized `Tab` hint).
const PLAYING_GLOBAL_HINTS: &[(&str, &str)] = &[("Tab", "browse"), ("`", "settings"), ("?", "help"), ("Ctrl+C", "quit")];

fn draw_footer(f: &mut Frame, area: Rect, app: &App, s: &Snapshot) {
    // A running search takes priority over a one-off status message —
    // it's the more currently-relevant thing — but steps aside the
    // instant it's done, for the "Found N"/"No missing tracks" message
    // `finish_search_for_missing_tracks` sets right as it finishes.
    if let Some(msg) = app.crate_browser.search_status().or_else(|| app.status().map(str::to_string)) {
        let line = Line::from(Span::styled(format!(" {msg}"), Style::new().fg(AMBER)));
        f.render_widget(Paragraph::new(line), area);
        return;
    }
    if s.track.is_none() {
        // No track: the deck keys are all moot, so highlight the one that
        // isn't — Tab — pinned left, with the keys that still work regardless
        // pinned right instead of trailing right after it.
        let mut left_spans = vec![Span::raw(" ")];
        left_spans.extend(key_hint("Tab", "browse", AMBER).spans);
        let left = Line::from(left_spans);
        let right = hints_line(GLOBAL_HINTS);
        let (lw, rw) = (left.width() as u16, right.width() as u16);
        let [left_area, _, right_area] =
            Layout::horizontal([Constraint::Length(lw), Constraint::Fill(1), Constraint::Length(rw)]).areas(area);
        f.render_widget(Paragraph::new(left), left_area);
        f.render_widget(Paragraph::new(right), right_area);
        return;
    }
    // Four mutually exclusive sets of deck keys on the left, depending on
    // what's going on right now — hot cue REC mode wins over loop adjust
    // and looping if somehow more than one is true, since it's the one
    // the last keypress asked for — with the globals (now including Tab,
    // see `PLAYING_GLOBAL_HINTS`) always fully visible, pinned right.
    let left = if app.hot_rec {
        hints_line(&[("1 2 3", "set hot cue"), ("I/O", "as a loop"), ("E", "exit")])
    } else if let Some(edge) = s.loop_adjust {
        match edge {
            LoopEdge::In => hints_line(&[(",/.", "move in point"), ("O", "move out point"), ("I", "finish")]),
            LoopEdge::Out => hints_line(&[(",/.", "move out point"), ("I", "move in point"), ("O", "finish")]),
        }
    } else if s.looping {
        hints_line(&[("L", "exit loop"), ("I/O", "adjust start/end"), ("[ / ]", "halve/double")])
    } else {
        let hot_cue = if s.hot.iter().any(Option::is_some) { "1 2 3" } else { "E" };
        hints_line(&[
            ("Space", "play"),
            ("←→ -/=", "search/jump"),
            ("↑↓", "tempo"),
            ("L", "auto loop"),
            ("P", "reloop"),
            (hot_cue, "hot cue"),
        ])
    };
    let right = hints_line(PLAYING_GLOBAL_HINTS);
    let rw = right.width() as u16;
    // A fixed gap, so clipped-on-narrow left text never runs straight into
    // the right group instead of just being cut off.
    let [left_area, _, right_area] =
        Layout::horizontal([Constraint::Fill(1), Constraint::Length(2), Constraint::Length(rw)]).areas(area);
    f.render_widget(Paragraph::new(left), left_area);
    f.render_widget(Paragraph::new(right), right_area);
}

fn draw_browser(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 70, 70);
    let b = &app.browser;
    // No music folder yet: a one-time "pick one and go" framing instead of
    // the ongoing "manage several" one, regardless of how you got here.
    let first_run = app.music_dirs().is_empty();
    // Already inside one of them: Ctrl+U here would have nothing to do.
    let already_covered = app.music_dirs().iter().any(|d| b.dir.starts_with(d));
    let title = if first_run {
        " Pick your music folder ".to_string()
    } else {
        format!(" {} ", b.dir.display())
    };
    let mut block = Block::bordered()
        .title(title)
        .title_bottom(key_hint("Tab", next_browse_tab_label("Folder"), PAGE_HINT).right_aligned())
        .border_style(Style::new().fg(AMBER));
    if !already_covered {
        let badge = if first_run { "Use current folder" } else { "Add to music folders" };
        block = block.title_bottom(key_hint("Ctrl+U", badge, AMBER).left_aligned());
    }
    if first_run && b.query.is_empty() {
        block = block.title(Line::from(format!(" {} ", b.dir.display())).right_aligned());
    }
    if !b.query.is_empty() {
        block = block.title(Line::from(format!(" filter: {}▏", b.query)).right_aligned().bold());
    }
    let items: Vec<ListItem> = if b.visible.is_empty() {
        let msg = if b.entries.is_empty() { "(no folders or audio files)" } else { "(no matches)" };
        vec![ListItem::new(msg).fg(DIM)]
    } else {
        b.visible
            .iter()
            .map(|(i, matched)| {
                let e = &b.entries[*i];
                let (icon, suffix, color) =
                    if e.is_dir { ("▸ ", "/", Color::Cyan) } else { ("♪ ", "", Color::Reset) };
                let mut spans = vec![Span::raw(icon)];
                spans.extend(e.name.chars().enumerate().map(|(k, c)| {
                    if matched.contains(&k) {
                        Span::styled(c.to_string(), Style::new().fg(AMBER).add_modifier(Modifier::BOLD | Modifier::UNDERLINED))
                    } else {
                        Span::raw(c.to_string())
                    }
                }));
                spans.push(Span::raw(suffix));
                ListItem::new(Line::from(spans)).fg(color)
            })
            .collect()
    };
    // A tab row below the top border (see `draw_tabbed_list`'s own doc
    // comment — this screen predates it and has its own title/Ctrl+U
    // badge going on, so it isn't built from that helper, but still gets
    // the same tab row and border Tab badge). Three groups on the hints
    // row below the list: the primary action highlighted on the left,
    // how to search in the middle, plain navigation on the right.
    let inner = block.inner(area);
    let [tabs_area, _, list_area, hints_row] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Fill(1),
        Constraint::Length(1),
    ])
    .areas(inner);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    draw_browse_tabs_row(f, tabs_area, "Folder");

    // Onboarding: Ctrl+U (on the border) is the one highlighted action, so
    // Enter/open isn't a second one — it's folded into plain navigation,
    // leaving only Esc on the left.
    let left = if first_run {
        Line::styled("Esc", Style::new().fg(DIM))
    } else {
        let mut spans = key_hint("Enter/→", "open", AMBER).spans;
        spans.push(Span::styled("  Esc", Style::new().fg(DIM)));
        Line::from(spans)
    };
    let center = Line::styled("type to filter", Style::new().fg(DIM));
    let right = if first_run {
        Line::styled("PgUp PgDn Home End ← → navigate", Style::new().fg(DIM))
    } else {
        Line::styled("PgUp PgDn Home End ← navigate", Style::new().fg(DIM))
    };
    let (lw, cw, rw) = (left.width() as u16, center.width() as u16, right.width() as u16);
    let [left_a, _, center_a, _, right_a] = Layout::horizontal([
        Constraint::Length(lw),
        Constraint::Fill(1),
        Constraint::Length(cw),
        Constraint::Fill(1),
        Constraint::Length(rw),
    ])
    .areas(hints_row.inner(Margin::new(1, 0)));
    f.render_widget(Paragraph::new(left), left_a);
    f.render_widget(Paragraph::new(center), center_a);
    f.render_widget(Paragraph::new(right), right_a);

    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(b.selected));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// The settings screen: just Auto Cue now — music folders and crates
/// each moved into their own tab of the browse screen.
/// Settings: General (Auto-cue) and MIDI — the same device list and
/// per-pad configure as odj-sampler's own MIDI tab (`odj_core::pad_midi`),
/// here with each pad's memory point named alongside it.
fn draw_settings(f: &mut Frame, app: &App) {
    let tab = app.settings_screen.tab;
    let midi_tall = tab == SettingsTab::Midi;
    let area = centered(f.area(), if midi_tall { 70 } else { 60 }, if midi_tall { 70 } else { 30 });
    let block = Block::bordered().title(" Settings ").border_style(Style::new().fg(AMBER));
    let hints: &[&'static str] = match tab {
        SettingsTab::General => &["Enter toggle", "Tab MIDI", "Esc close"],
        SettingsTab::Midi if app.midi.pad_config.is_some() || app.deck_controls.is_some() => &["Enter learn", "X clear", "Esc back"],
        SettingsTab::Midi => &["Enter use", "C pads", "D deck controls", "X forget pads", "Tab General", "Esc close"],
    };
    let inner = hinted_box(f, area, block, hints);
    let [tabs_area, _, body] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    let tabs = Line::from(vec![
        tab_span("General", tab == SettingsTab::General),
        Span::raw(" "),
        tab_span("MIDI", tab == SettingsTab::Midi),
    ]);
    f.render_widget(Paragraph::new(tabs), tabs_area);
    match tab {
        SettingsTab::General => {
            let items = vec![ListItem::new(format!("Auto-cue: {}", if app.auto_cue() { "On" } else { "Off" }))];
            let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
            let mut state = ListState::default().with_selected(Some(0));
            f.render_stateful_widget(list, body, &mut state);
        }
        SettingsTab::Midi => match &app.deck_controls {
            Some(screen) => screen.draw(f, body),
            None => app.midi.draw(f, body, |pad| Some(format!("→ memory {}", pad + 1))),
        },
    }
}

/// The next tab `Tab` would cycle to, in `Recent → Known tracks → Crate
/// contents → Folder → Crates → Music folders → Recent` order.
fn next_browse_tab_label(current: &str) -> &'static str {
    match current {
        "Recent" => "Known tracks",
        "Known tracks" => "Crate contents",
        "Crate contents" => "Folder",
        "Folder" => "Crates",
        "Crates" => "Music folders",
        _ => "Recent",
    }
}

/// The six browse tabs, split left (Recent/Known tracks/Crate contents/
/// Folder) and right (Crates/Music folders) — same content-left/
/// globals-right convention every footer in this codebase already uses;
/// `current` is styled black-on-amber among the rest (see
/// `odj_core::tui::tab_span`).
fn browse_tabs_row(current: &str) -> (Line<'static>, Line<'static>) {
    let left = Line::from(vec![
        tab_span("Recent", current == "Recent"),
        Span::raw("  "),
        tab_span("Known tracks", current == "Known tracks"),
        Span::raw("  "),
        tab_span("Crate contents", current == "Crate contents"),
        Span::raw("  "),
        tab_span("Folder", current == "Folder"),
    ]);
    let right = Line::from(vec![
        tab_span("Crates", current == "Crates"),
        Span::raw("  "),
        tab_span("Music folders", current == "Music folders"),
    ]);
    (left, right)
}

/// Renders `browse_tabs_row` into `area`, left and right flush to its edges.
fn draw_browse_tabs_row(f: &mut Frame, area: Rect, current: &str) {
    let (left, right) = browse_tabs_row(current);
    let (lw, rw) = (left.width() as u16, right.width() as u16);
    let [left_area, _, right_area] =
        Layout::horizontal([Constraint::Length(lw), Constraint::Fill(1), Constraint::Length(rw)]).areas(area);
    f.render_widget(Paragraph::new(left), left_area);
    f.render_widget(Paragraph::new(right), right_area);
}

/// Borders a list with the four browse tabs atop it and the usual hints
/// below, the way the help overlay's own `Esc`/`Tab` corners and tab row
/// look (see `odj_core::tui::draw_help`); `current` is this screen's own
/// tab name. `middle` is whatever's specific to this screen (e.g.
/// "Enter/→ open"). `query` shows a "filter: …" badge, top right, when
/// it's non-empty (see `draw_browser`'s own identical badge) — pass ""
/// for a tab with no typed filter.
fn draw_tabbed_list(f: &mut Frame, area: Rect, title: &str, current: &str, middle: &str, query: &str) -> Rect {
    let mut block = Block::bordered()
        .title(format!(" {title} "))
        .title_bottom(key_hint("Esc", "Close", AMBER).left_aligned())
        .title_bottom(Line::styled(format!(" {middle} "), Style::new().fg(DIM)).centered())
        .title_bottom(key_hint("Tab", next_browse_tab_label(current), PAGE_HINT).right_aligned())
        .border_style(Style::new().fg(AMBER));
    if !query.is_empty() {
        block = block.title(Line::from(format!(" filter: {query}▏")).right_aligned().bold());
    }
    let inner = block.inner(area);
    f.render_widget(Clear, area);
    f.render_widget(block, area);
    let [tabs_area, _, list_area] =
        Layout::vertical([Constraint::Length(1), Constraint::Length(1), Constraint::Fill(1)]).areas(inner);
    draw_browse_tabs_row(f, tabs_area, current);
    list_area
}

/// The Folder tab's own "which saved folder" step — shown instead of
/// `draw_browser` while there's more than one saved.
fn draw_folder_picker(f: &mut Frame, app: &App, selected: usize) {
    // 70%, not 60% — same width as the other browse-tab screens; the six-
    // tab row no longer fits a narrower one (see `browse_tabs_row`).
    let area = centered(f.area(), 70, 50);
    let list_area = draw_tabbed_list(f, area, "Pick a music folder", "Folder", "Enter/→ open", "");
    let items: Vec<ListItem> = app.music_dirs().iter().map(|d| ListItem::new(d.display().to_string())).collect();
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(selected));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// A track row's spans: `prefix` (the fuzzy-matched title/artist text —
/// see `app::track_search_text`) with `matched`'s positions highlighted
/// in amber, then `suffix` (the availability marker and "— on YouTube",
/// plain), then its crate tag(s) (if any) pushed to the right edge of
/// `width` and highlighted in amber too, so it's easy to spot which
/// crate(s) a track came from at a glance. `prefix` is trimmed first so
/// a long title can never crowd the suffix or the tag out.
fn tagged_row_line(prefix: &str, matched: &[usize], suffix: &str, color: Color, tags: &[String], width: u16) -> Line<'static> {
    let width = width as usize;
    let tag = tags.join(", ");
    let budget = width.saturating_sub(if tag.is_empty() { 0 } else { tag.chars().count() + 1 });
    let max_prefix = budget.saturating_sub(suffix.chars().count());
    let count = prefix.chars().count();
    let truncated = count > max_prefix;
    let keep = if truncated { max_prefix.saturating_sub(1) } else { count };
    let mut spans: Vec<Span<'static>> = prefix
        .chars()
        .take(keep)
        .enumerate()
        .map(|(i, c)| {
            if matched.contains(&i) {
                Span::styled(c.to_string(), Style::new().fg(AMBER).add_modifier(Modifier::BOLD | Modifier::UNDERLINED))
            } else {
                Span::styled(c.to_string(), Style::new().fg(color))
            }
        })
        .collect();
    if truncated {
        spans.push(Span::styled("…", Style::new().fg(color)));
    }
    if !suffix.is_empty() {
        spans.push(Span::styled(suffix.to_string(), Style::new().fg(color)));
    }
    if !tag.is_empty() {
        let shown: usize = spans.iter().map(|s| s.content.chars().count()).sum();
        let gap = width.saturating_sub(shown + tag.chars().count()).max(1);
        spans.push(Span::raw(" ".repeat(gap)));
        spans.push(Span::styled(tag, Style::new().fg(AMBER)));
    }
    Line::from(spans)
}

/// Every active crate's tracks, merged: title/artist, a right-aligned
/// availability marker, "— on YouTube" when missing with a URL, and
/// (right-aligned past that) which crate(s) it's in.
fn draw_crate_browser(f: &mut Frame, app: &App) {
    use odj_core::crates::Availability;
    let area = centered(f.area(), 70, 70);
    let any_missing = app.crate_browser.tracks().iter().any(|t| app.crate_browser.availability(&t.id) == Some(Availability::Missing));
    let middle = if any_missing { "Enter/→ load  Ctrl+S search missing" } else { "Enter/→ load" };
    let list_area = draw_tabbed_list(f, area, "Crate contents", "Crate contents", middle, app.crate_browser.query());
    let width = list_area.width.saturating_sub(2); // the highlight symbol's own width
    let visible: Vec<_> = app.crate_browser.visible().collect();
    let items: Vec<ListItem> = if visible.is_empty() {
        let msg = if app.crate_browser.tracks().is_empty() {
            "(no crates active — pick some from the Crates tab)"
        } else {
            "(no matches)"
        };
        vec![ListItem::new(msg).fg(DIM)]
    } else {
        visible
            .into_iter()
            .map(|(t, matched)| {
                let (marker, color) = match app.crate_browser.availability(&t.id) {
                    Some(Availability::Changed) => (" (changed)", Color::Yellow),
                    Some(Availability::Missing) => (" (missing)", Color::Red),
                    Some(Availability::Available) | None => ("", Color::Reset),
                };
                let youtube = match (&t.youtube_url, app.crate_browser.availability(&t.id)) {
                    (Some(_), Some(Availability::Missing)) => " — on YouTube",
                    _ => "",
                };
                let prefix = crate::app::track_search_text(t);
                let suffix = format!("{marker}{youtube}");
                ListItem::new(tagged_row_line(&prefix, matched, &suffix, color, app.crate_browser.tags(&t.id), width))
            })
            .collect()
    };
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(app.crate_browser.selected()));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// `Settings.recent_tracks`, newest first: title/artist, same fuzzy
/// filter and row styling as the Crate contents tab, but no availability
/// marker or crate tags — a recent track isn't tied to one.
fn draw_recent_browser(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 70, 70);
    let list_area = draw_tabbed_list(f, area, "Recent", "Recent", "Enter/→ load", app.recent_browser.query());
    let width = list_area.width.saturating_sub(2); // the highlight symbol's own width
    let visible: Vec<_> = app.recent_browser.visible().collect();
    let items: Vec<ListItem> = if visible.is_empty() {
        let msg = if app.recent_browser.is_empty() { "(nothing opened yet)" } else { "(no matches)" };
        vec![ListItem::new(msg).fg(DIM)]
    } else {
        visible
            .into_iter()
            .map(|(t, matched)| {
                let prefix = crate::app::recent_search_text(t);
                ListItem::new(tagged_row_line(&prefix, matched, "", Color::Reset, &[], width))
            })
            .collect()
    };
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(app.recent_browser.selected()));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// Every track the global library has any memory for, sorted by title:
/// same fuzzy filter and row styling as the other tabs, no availability
/// marker or crate tags — this isn't about any one crate. `X`/Delete
/// forgets a track's cues/loops/grid entirely; the armed row shows it.
fn draw_known_tracks_browser(f: &mut Frame, app: &App) {
    let area = centered(f.area(), 70, 70);
    let list_area =
        draw_tabbed_list(f, area, "Known tracks", "Known tracks", "Enter/→ load  X/Del forget", app.known_tracks_browser.query());
    let width = list_area.width.saturating_sub(2); // the highlight symbol's own width
    let visible: Vec<_> = app.known_tracks_browser.visible().collect();
    let items: Vec<ListItem> = if visible.is_empty() {
        let msg = if app.known_tracks_browser.is_empty() { "(no tracks have any memory yet)" } else { "(no matches)" };
        vec![ListItem::new(msg).fg(DIM)]
    } else {
        visible
            .into_iter()
            .map(|(t, matched)| {
                let suffix = if app.known_tracks_browser.armed() == Some(t.id.as_str()) { " — press again to forget" } else { "" };
                let prefix = crate::app::library_track_search_text(t);
                ListItem::new(tagged_row_line(&prefix, matched, suffix, Color::Reset, &[], width))
            })
            .collect()
    };
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected(Some(app.known_tracks_browser.selected()));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// Every crate that exists, `Space` toggling its membership in the
/// shared active set. The canonical way to activate a crate — odj-player
/// has no other screen that writes to `Settings.active_crates` (odj-
/// sampler's own "Crates" tab shares and toggles the very same setting).
fn draw_crates_tab(f: &mut Frame, app: &App) {
    // 70%, not 60% — see `draw_folder_picker`'s own note.
    let area = centered(f.area(), 70, 50);
    let list_area = draw_tabbed_list(f, area, "Crates", "Crates", "Space toggle active", "");
    let rows = app.crates_tab.rows();
    let active = app.active_crates();
    let items: Vec<ListItem> = if rows.is_empty() {
        vec![ListItem::new("(no crates yet — create one in odj-crates)").fg(DIM)]
    } else {
        rows.iter()
            .map(|c| {
                let marker = if active.iter().any(|s| *s == c.slug()) { "[x] " } else { "[ ] " };
                ListItem::new(format!("{marker}{}", c.name))
            })
            .collect()
    };
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected((!rows.is_empty()).then_some(app.crates_tab.selected()));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// The music folders list — moved here from Settings. `X`/`Delete`
/// removes one; `N` browses anywhere to add a brand new one (`Ctrl+U`
/// there to confirm). No drilling into an existing folder from here.
fn draw_music_folders_tab(f: &mut Frame, app: &App) {
    // 70%, not 60% — see `draw_folder_picker`'s own note.
    let area = centered(f.area(), 70, 50);
    let list_area = draw_tabbed_list(f, area, "Music folders", "Music folders", "X/Del remove  N add new", "");
    let dirs = app.music_dirs();
    let items: Vec<ListItem> = if dirs.is_empty() {
        vec![ListItem::new("(none yet — N to browse and add one)").fg(DIM)]
    } else {
        dirs.iter().map(|d| ListItem::new(d.display().to_string())).collect()
    };
    let list = List::new(items).highlight_style(Style::new().fg(Color::Black).bg(AMBER)).highlight_symbol("› ");
    let mut state = ListState::default().with_selected((!dirs.is_empty()).then_some(app.music_folders_selected()));
    f.render_stateful_widget(list, list_area, &mut state);
}

/// A gain in dB, signed except right at 0 (flat) — `-6.0` as `"-6.0 dB"`,
/// `0.0` as plain `"0.0 dB"` rather than `"+0.0 dB"`.
/// The help's pages: the keys for playing first, the rest by topic.
pub const HELP: &[Page] = &[
    Page::Keys(
        "Basics",
        &[
            ("Space", "Play / Pause"),
            ("C", "Cue"),
            ("1 2 3", "Hot cue A/B/C"),
            ("L", "Auto loop / exit the loop"),
            ("← / →", "Search (Shift: super fast)"),
            ("↑ / ↓", "Tempo (Shift: ×10)"),
            (", / .", "Jog: hold to slow down / speed up 3% (Shift: 12%)"),
            ("R", "Reverse"),
            ("F", "Sync to the master deck"),
            ("B / N", "Previous / next track in folder"),
            ("Tab", "Browse: recent, known tracks, crate contents, folders, active crates, music folders"),
            ("`", "Settings: auto-cue"),
        ],
    ),
    Page::Keys(
        "Cues",
        &[
            ("C", "Cue — playing: back to cue & pause · paused: set cue · hold on cue: preview"),
            ("Space while holding C", "Keep playing after releasing Cue"),
            ("1 2 3", "Hot cue A/B/C: jump & play (on the next beat when quantizing) · REC mode: store the cue, or the loop while looping"),
            ("1 2 3 held in slip", "Play the hot cue while held, then back to where the track would be"),
            ("E", "Hot cue REC / PLAY mode"),
            ("Shift+1 2 3", "Clear hot cue (REC mode only)"),
            ("W / J / K / X", "Memory: store cue or loop / jump to the nearest one left / right / delete"),
            ("X X on a loop memory", "A loop needs a second X within 2s to confirm the delete"),
            ("T", "Elapsed / remaining time"),
            ("Shift+T", "Auto Cue on/off"),
        ],
    ),
    Page::Keys(
        "Loops",
        &[
            ("I / O / P", "Loop in / Loop out / Reloop-Exit (back into whatever loop you're at or just left)"),
            ("I / O while looping", "Loop in / out adjust: , / . or the jog wheel move that point (Shift: ×10), I / O again to finish"),
            ("R while looping", "Play the loop backwards, R again for forwards"),
            ("L", "Auto loop of the loop size / exit the loop"),
            ("Shift+P", "Jump to the start of the loop you're in — or, not looping, back to the auto loop (I/O/L), even after visiting another memory"),
            ("Shift+L", "Promote the auto loop to a real memory"),
            ("[ / ]", "Halve / double the roll or loop, else the next beat loop's size"),
            ("Shift+[ / ]", "Same, but from the in point: extends or shrinks the loop to the left"),
            ("; (hold)", "Loop roll of the loop size, [ / ] change it; back to where the track would be"),
            ("- / =", "Beatjump back / forward (moves the loop while looping)"),
            ("Shift+- / =", "Beatjump size 1 … 64 beats"),
            ("Z", "Slip: loops, reverse, held hot cues and pause carry on underneath"),
        ],
    ),
    Page::Keys(
        "Tempo",
        &[
            ("↑ / ↓", "Tempo fader (Shift: ×10)"),
            ("0 / G", "Reset tempo / cycle range ±6 ±10 ±16 WIDE"),
            ("H", "Master Tempo (key lock)"),
            ("F", "Sync to the master deck's tempo and beats"),
            ("Shift+F", "Make this deck the master"),
            (", / .", "Jog: hold to slow down / speed up 3% (Shift: 12%) · paused: 1 frame (Shift: 1 beat, 1 s without a BPM)"),
            ("S / V", "Cycle start / brake time"),
        ],
    ),
    Page::Keys(
        "Beat grid",
        &[
            ("Q", "Quantize this track: cues, loops and jumps go on the beat (always on while synced)"),
            ("A", "Tap BPM (playing: the beats go on the taps)"),
            ("Shift+A", "Back to the detected grid"),
            ("D", "Make the playhead beat 1 of a bar"),
            ("Y", "Grid adjust: , / . shift the beats 1 ms (Shift: 10 ms) · ↑/↓ BPM ±0.01 (Shift: ±0.1) · Y or Esc to finish"),
        ],
    ),
    Page::About(odj_core::about!()),
];

/// A waveform over a time window, with markers, loop region and playhead.
/// Of all the loop, at most this much of the zoomed waveform: a loop
/// up to this long holds the view still, with room around it to see
/// both ends.
const ZOOM_LOOP_FILL: f64 = 0.9;

/// The seconds the zoomed waveform shows, from `now` and the loop
/// playing, if any (its start and end, in seconds): centred on the
/// playhead, scrolling with it — except while a loop that fits plays,
/// when it holds still, centred on the loop, the playhead moving across
/// it instead.
fn zoom_window(now: f64, looping: Option<(f64, f64)>) -> (f64, f64) {
    let centre = match looping {
        Some((a, b)) if b - a <= ZOOM_SPAN * ZOOM_LOOP_FILL => (a + b) / 2.0,
        _ => now,
    };
    (centre - ZOOM_SPAN / 2.0, centre + ZOOM_SPAN / 2.0)
}

struct Wave<'a> {
    track: &'a Track,
    s: &'a Snapshot,
    start: f64,
    end: f64,
    dim_played: bool,
    /// Show the beats and bars.
    beats: bool,
    /// A row for the markers on top, and rows under the wave for this deck's
    /// beats and the other decks'; clipping in red.
    lanes: bool,
}

impl Widget for Wave<'_> {
    fn render(self, area: Rect, buf: &mut Buffer) {
        const BARS: [char; 9] = [' ', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
        if area.width == 0 || area.height == 0 || self.end <= self.start {
            return;
        }
        let (w, h) = (area.width as usize, area.height as usize);
        let sr = self.track.sample_rate as f64;
        let per_col = (self.end - self.start) / w as f64;
        let now = self.s.pos / sr;
        let bins = &self.track.wave;
        let col_of = |sec: f64| -> Option<u16> {
            let c = ((sec - self.start) / per_col).floor();
            (c >= 0.0 && c < w as f64).then_some(c as u16)
        };
        let loop_range = match (self.s.loop_in, self.s.loop_out) {
            (Some(a), Some(b)) => Some((a / sr, b / sr)),
            _ => None,
        };
        let grid = self.s.grid.filter(|g| self.beats && g.period(sr) / sr > 2.0 * per_col);
        // The beat that starts in [t0, t1), if any.
        let tick = |t0: f64, t1: f64| -> Option<f64> {
            let g = grid?;
            let n = g.beat_at(t0 * sr, sr).ceil();
            (g.beat_pos(n, sr) < t1 * sr).then_some(n)
        };
        let lanes = self.lanes && h >= 2 + MIN_WAVE_ROWS;
        let shown = if lanes { shown_lanes(&self.s.sync.lanes, h - 2 - MIN_WAVE_ROWS) } else { Vec::new() };
        // Without the beat ruler, beats are shaded through the wave; grid
        // adjust shades them too, to line them up with the hits.
        let shade = self.beats && (!lanes || self.s.grid_adjust);

        // The wave is mirrored around a centre line, `half` rows each way; with
        // an odd height the spare row goes on top, under the markers.
        let (wave_top, wave_h) = if lanes { (1, h - 2 - shown.len()) } else { (0, h) };
        let half = wave_h / 2;
        let centre = wave_top + wave_h - half;
        let depth = (half * 8) as f32;
        let scale = self.track.wave_scale;
        let eighths = |level: f32| ((level / scale).min(1.0) * depth).round() as usize;
        let now_col = col_of(now);
        let ghost_col = self.s.ghost.and_then(|g| col_of(g / sr));

        for x in 0..w {
            let t0 = self.start + x as f64 * per_col;
            let t1 = t0 + per_col;
            let in_loop = loop_range.is_some_and(|(a, b)| t1 > a && t0 < b);
            let b0 = (t0 * WAVE_RATE).max(0.0) as usize;
            let b1 = ((t1 * WAVE_RATE).ceil().max(0.0) as usize).min(bins.len()).max(b0 + 1);
            let bin = (t1 > 0.0 && b0 < bins.len()).then(|| {
                bins[b0..b1].iter().fold(WaveBin::default(), |a, b| WaveBin {
                    peak: a.peak.max(b.peak),
                    low: a.low.max(b.low),
                    mid: a.mid.max(b.mid),
                    high: a.high.max(b.high),
                    clipped: a.clipped || b.clipped,
                })
            });
            let playhead = now_col == Some(x as u16);
            let ghost = ghost_col == Some(x as u16);
            let tick_major = tick(t0, t1).filter(|_| shade).map(|n| n.rem_euclid(4.0) == 0.0);
            let base_bg = match tick_major {
                Some(true) => BAR_BG,
                Some(false) => BEAT_BG,
                None => WAVE_BG,
            };
            let loop_bg = match tick_major {
                _ if !self.s.looping => Color::Rgb(30, 40, 25),
                Some(_) => Color::Rgb(70, 115, 45),
                None => LOOP_BG,
            };
            // Full height in the zoomed wave; in the overview (no lanes) the
            // loop only marks the bottom row — a thin indicator rather than
            // recoloring the whole track-at-a-glance.
            let loop_everywhere = in_loop && self.lanes;
            let bg = if playhead {
                PLAYHEAD
            } else if ghost {
                GHOST_BG
            } else if loop_everywhere {
                loop_bg
            } else {
                base_bg
            };
            // Bands from the centre out, each drawn over the next: bass, mids,
            // then the whole signal, whose rim shows the highs; clipping turns
            // the outer half row red.
            // While actively looping, the deck never reaches anything past
            // the loop until it's exited, so ghosting by raw playhead
            // position (which sits inside the loop) would dim the loop's
            // own first half and leave its second half bright, split by
            // wherever the loop happens to be right now. Ghost by whether
            // it's in the loop instead: everything outside it, both before
            // and after, not the loop itself.
            let dim = if self.s.looping { !in_loop } else { t1 <= now };
            let shade = |c: (u8, u8, u8)| {
                let c = if playhead { lerp(c, (255, 90, 90), 0.4) } else { c };
                let played = if self.dim_played { 0.6 } else { 0.35 };
                let c = if dim { lerp(c, (0, 0, 0), played) } else { c };
                Color::Rgb(c.0, c.1, c.2)
            };
            let layers = bin.map(|b| {
                let full = eighths(b.peak);
                let tip = if b.clipped && self.lanes { full.saturating_sub(4) } else { full };
                [
                    (eighths(b.low).min(tip), shade(LOW_WAVE)),
                    (eighths(b.mid).min(tip), shade(MID_WAVE)),
                    (tip, shade(HIGH_WAVE)),
                    (full, shade(CLIP_WAVE)),
                ]
            });
            // The colour at `d` eighths out from the centre, and where it ends.
            let at = |d: usize| layers.and_then(|l| l.into_iter().find(|&(e, _)| e > d));

            for row in 0..h {
                let Some(cell) = buf.cell_mut((area.x + x as u16, area.y + row as u16)) else {
                    continue;
                };
                let row_bg = if !loop_everywhere && in_loop && !playhead && !ghost && row == h - 1 { loop_bg } else { bg };
                cell.set_char(' ').set_bg(row_bg);
                if row < centre - half || row >= centre + half {
                    continue;
                }
                let k = if row < centre { centre - 1 - row } else { row - centre };
                let Some((end, inner)) = at(k * 8) else {
                    if row == centre - 1 && bin.is_some() {
                        cell.set_char('▁').set_fg(CENTRE_LINE);
                    }
                    continue;
                };
                let fill = (end - k * 8).min(8);
                let outer = if fill == 8 { inner } else { at(end).map_or(row_bg, |(_, c)| c) };
                if row < centre {
                    cell.set_char(BARS[fill]).set_fg(inner).set_bg(outer);
                } else {
                    // Growing down: the background colour fills from the bottom.
                    cell.set_char(BARS[8 - fill]).set_fg(outer).set_bg(inner);
                }
            }
        }

        if lanes {
            self.draw_beats(area, buf, per_col, &tick, &shown);
        }

        let mut marker = |sec: f64, ch: char, color: Color| {
            if let Some(x) = col_of(sec)
                && let Some(cell) = buf.cell_mut((area.x + x, area.y))
            {
                cell.set_char(ch).set_style(Style::new().fg(color).add_modifier(Modifier::BOLD));
            }
        };
        if let Some((a, b)) = loop_range {
            marker(a, '[', Color::Green);
            marker(b, ']', Color::Green);
        }
        for (i, hot) in self.s.hot.iter().enumerate() {
            if let Some(hc) = hot {
                marker(hc.pos / sr, (b'A' + i as u8) as char, HOT_COLOR);
            }
        }
        for m in &self.s.memories {
            marker(m.pos / sr, '▾', MEMORY_COLOR);
        }
        marker(self.s.cue / sr, '▼', CUE_COLOR);
    }
}

impl Wave<'_> {
    /// The bottom rows: this deck's beats, with bar numbers, and right under
    /// them a row for each other deck's, so beats in phase line up.
    fn draw_beats(
        &self,
        area: Rect,
        buf: &mut Buffer,
        per_col: f64,
        tick: &dyn Fn(f64, f64) -> Option<f64>,
        lanes: &[Lane],
    ) {
        let ruler = area.y + area.height - 1 - lanes.len() as u16;
        let mut put = |x: u16, y: u16, ch: char, style: Style| {
            if x < area.width
                && let Some(cell) = buf.cell_mut((area.x + x, y))
            {
                cell.set_char(ch).set_style(style);
            }
        };
        for x in 0..area.width {
            let t0 = self.start + x as f64 * per_col;
            let t1 = t0 + per_col;
            if let Some(n) = tick(t0, t1) {
                if n.rem_euclid(4.0) == 0.0 {
                    let bar = (n / 4.0) as i64 + 1;
                    // Phrases start every 16 bars.
                    let color = if (bar - 1).rem_euclid(16) == 0 { AMBER } else { GRID_COLOR };
                    put(x, ruler, '┃', Style::new().fg(color).bold());
                    // Bars before the grid's first downbeat go unnumbered.
                    let number = if bar >= 1 { bar.to_string() } else { String::new() };
                    for (i, ch) in number.chars().enumerate() {
                        put(x + 1 + i as u16, ruler, ch, Style::new().fg(color));
                    }
                } else {
                    put(x, ruler, '│', Style::new().fg(BEAT_TICK));
                }
            }
        }
        for (i, lane) in lanes.iter().enumerate() {
            let row = ruler + 1 + i as u16;
            let color = lane_color(lane);
            if let Some(b) = lane.beats.filter(|b| b.period > 2.0 * per_col) {
                for x in 0..area.width {
                    let t0 = self.start + x as f64 * per_col;
                    let k = (b.beat + (t0 - b.at) / b.period).ceil();
                    if b.at + (k - b.beat) * b.period < t0 + per_col {
                        let ch = if k.rem_euclid(4.0) == 0.0 { '┃' } else { '│' };
                        put(x, row, ch, Style::new().fg(color));
                    }
                }
            }
            let label = format!("D{}{}", lane.deck, if lane.playing { "" } else { " ‖" });
            let style = if lane.beats.is_some() { Style::new().fg(color).bold() } else { Style::new().fg(DIM) };
            for (x, ch) in label.chars().enumerate() {
                put(x as u16, row, ch, style);
            }
        }
    }
}

/// The master in the sync colour, the other decks each in their own.
fn lane_color(lane: &Lane) -> Color {
    if lane.master {
        return SYNC_COLOR;
    }
    match lane.deck {
        1 => Color::Rgb(255, 120, 170),
        2 => Color::Rgb(110, 220, 150),
        3 => Color::Rgb(170, 150, 255),
        _ => Color::Rgb(120, 200, 255),
    }
}

/// The lanes that fit in `room` rows, by deck number; the master's stays.
fn shown_lanes(lanes: &[Lane], room: usize) -> Vec<Lane> {
    let (master, rest): (Vec<Lane>, Vec<Lane>) = lanes.iter().partition(|l| l.master);
    let mut shown: Vec<Lane> = master.into_iter().chain(rest).take(room).collect();
    shown.sort_by_key(|l| l.deck);
    shown
}

fn lerp(a: (u8, u8, u8), b: (u8, u8, u8), t: f32) -> (u8, u8, u8) {
    let mix = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    (mix(a.0, b.0), mix(a.1, b.1), mix(a.2, b.2))
}

/// Display time: minutes, seconds and 1/75 s frames.
fn display_time(secs: f64) -> String {
    let secs = secs.max(0.0);
    let m = (secs / 60.0).floor();
    let s = (secs % 60.0).floor();
    let frames = (secs.fract() * CD_FRAMES).floor();
    format!("{m:02}:{s:02}:{frames:02}")
}

fn short_time(secs: f64) -> String {
    let secs = secs.max(0.0);
    format!("{}:{:04.1}", (secs / 60.0).floor(), secs % 60.0)
}

fn fmt_beats(n: f64) -> String {
    if (n - n.round()).abs() < 0.01 {
        format!("{}", n.round())
    } else if n < 1.0 {
        format!("1/{}", (1.0 / n).round())
    } else {
        format!("{n:.2}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_zoomed_wave_holds_still_on_a_loop_that_fits() {
        assert_eq!(zoom_window(30.0, None), (26.0, 34.0), "not looping: it follows the playhead");
        assert_eq!(zoom_window(30.0, Some((29.0, 31.0))), (26.0, 34.0), "a loop: centred on it");
        assert_eq!(zoom_window(30.9, Some((29.0, 31.0))), (26.0, 34.0), "and it stays put while the loop plays");
        assert_eq!(zoom_window(30.0, Some((28.0, 38.0))), (26.0, 34.0), "too long a loop: it scrolls as usual");
    }
    use odj_core::link::Packet;

    #[test]
    fn other_decks_keys_are_green_where_they_mix() {
        let deck = |deck, key| Packet {
            deck,
            playing: true,
            synced: false,
            master: false,
            steady: true,
            running: true,
            master_since: 0.0,
            bpm: Some(128.0),
            beat: 0.0,
            rate: 128.0 / 60.0,
            time: 0.0,
            key,
        };
        let em = Key { tonic: 4, minor: true }; // 9A
        let bbm = Key { tonic: 10, minor: true }; // 3A
        let sync = SyncView { deck: Some(1), others: vec![deck(2, Some(em)), deck(3, Some(bbm)), deck(4, None)], ..SyncView::default() };
        let groups = sync_groups(&sync, Some(128.0), Some(Key { tonic: 9, minor: true }));
        let style = |text: &str| groups.iter().flat_map(|(_, spans)| spans).find(|s| s.content == text).map(|s| s.style.fg).unwrap_or_else(|| panic!("{text}"));
        assert_eq!(style(" 9A"), Some(Color::Green), "Em mixes with Am");
        assert_ne!(style(" 3A"), Some(Color::Green), "Bbm doesn't");
        assert_eq!(style(" --"), Some(DIM), "no key yet");
    }

    #[test]
    fn tagged_row_line_trims_a_long_prefix_so_the_tag_still_fits() {
        let prefix = "A".repeat(50);
        let line = tagged_row_line(&prefix, &[], "", Color::Reset, &["my-crate".to_string()], 30);
        assert_eq!(line.width(), 30, "the tag wasn't crowded off the row: {line:?}");
        assert!(line.to_string().ends_with("my-crate"), "the tag is still the tail: {line:?}");
    }

    #[test]
    fn tagged_row_line_highlights_matched_positions() {
        let line = tagged_row_line("Around the World", &[0, 7], "", Color::Reset, &[], 30);
        let styled_at = |i: usize| line.spans[i].style.fg;
        assert_eq!(styled_at(0), Some(AMBER), "A is matched");
        assert_eq!(styled_at(7), Some(AMBER), "W is matched");
        assert_ne!(styled_at(1), Some(AMBER), "r is not matched");
    }

    #[test]
    fn tagged_row_line_leaves_room_for_the_suffix_too() {
        let prefix = "A".repeat(50);
        let line = tagged_row_line(&prefix, &[], " (missing)", Color::Reset, &[], 30);
        assert_eq!(line.width(), 30);
        assert!(line.to_string().ends_with(" (missing)"), "{line:?}");
    }

    #[test]
    fn groups_that_dont_fit_go_on_the_next_line_whole() {
        let group = |gap, text: &'static str| (gap, vec![Span::raw(text)]);
        let text = |lines: Vec<Line>| lines.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        let groups = || vec![group(0, "PLAY"), group(2, "TIME 1:00"), group(4, "BPM 128.0")];
        assert_eq!(text(flow(groups(), 80)), ["PLAY  TIME 1:00    BPM 128.0"]);
        assert_eq!(text(flow(groups(), 15)), ["PLAY  TIME 1:00", "BPM 128.0"]);
        assert_eq!(text(flow(groups(), 5)), ["PLAY", "TIME 1:00", "BPM 128.0"]);
    }

    #[test]
    fn draw_video_fits_the_frame_instead_of_stretching_it() {
        use ratatui::Terminal;
        use ratatui::backend::TestBackend;

        // A 1:1 pixel frame — cell-equivalent width 4 * 2 = 8, pixel rows
        // pack 2-per-cell so its cell-equivalent height is 4 / 2 = 2, a
        // 4:1 box overall — into an area that's much taller than it's
        // wide: width is the constraining dimension (20/8 = 2.5 < 10/2 = 5.0).
        let frame = video::Frame { width: 4, height: 4, pixels: vec![(200, 10, 10); 16] };
        let area = Rect { x: 0, y: 0, width: 20, height: 10 };
        let mut t = Terminal::new(TestBackend::new(20, 10)).unwrap();
        t.draw(|f| draw_video(f, area, &frame)).unwrap();
        let buf = t.backend().buffer();

        let painted: Vec<(u16, u16)> = (0..area.height)
            .flat_map(|y| (0..area.width).map(move |x| (x, y)))
            .filter(|&(x, y)| buf[(x, y)].symbol() == "▀")
            .collect();
        assert!(!painted.is_empty());
        let (min_x, max_x) = (painted.iter().map(|&(x, _)| x).min().unwrap(), painted.iter().map(|&(x, _)| x).max().unwrap());
        let (min_y, max_y) = (painted.iter().map(|&(_, y)| y).min().unwrap(), painted.iter().map(|&(_, y)| y).max().unwrap());
        assert_eq!((min_x, max_x), (0, 19), "width is the constraining dimension: fills it");
        assert_eq!(max_y - min_y + 1, 5, "height scales down with it (2 * 2.5), not stretched to fill 10");
        assert_eq!(min_y, 2, "and is centered: (10 - 5) / 2 blank rows above");
    }
}
