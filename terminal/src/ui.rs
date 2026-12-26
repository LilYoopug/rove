#[path = "ui/dashboard.rs"]
mod dashboard;
#[path = "ui/gallery.rs"]
mod gallery;
#[path = "ui/kit.rs"]
mod kit;
use crate::{
    actions::{self, Action, View},
    app::{display, App},
    backend::Target,
    editor::Editor,
    images::{Key as ImageKey, Slot, Source},
    syntax,
    theme::{self, Theme, THEMES},
};
use crossterm::{
    cursor::{Hide, Show},
    event::{DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture},
    execute,
    terminal::{disable_raw_mode, enable_raw_mode, EnterAlternateScreen, LeaveAlternateScreen},
};
use kit::Lines;
use ratatui::{
    backend::CrosstermBackend,
    layout::{Alignment, Rect},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, Clear, Paragraph, Wrap},
    Frame, Terminal,
};
use std::{cell::RefCell, io};

pub struct TerminalGuard;
impl Drop for TerminalGuard {
    fn drop(&mut self) {
        restore();
    }
}
pub fn restore() {
    let _ = disable_raw_mode();
    let _ = execute!(
        io::stdout(),
        DisableBracketedPaste,
        DisableMouseCapture,
        LeaveAlternateScreen,
        Show
    );
}
pub fn enter() -> io::Result<Terminal<CrosstermBackend<io::Stdout>>> {
    enable_raw_mode()?;
    if let Err(e) = execute!(
        io::stdout(),
        EnterAlternateScreen,
        EnableBracketedPaste,
        EnableMouseCapture,
        Hide
    ) {
        restore();
        return Err(e);
    }
    Terminal::new(CrosstermBackend::new(io::stdout())).inspect_err(|_| restore())
}
fn style(fg: Color) -> Style {
    Style::default().fg(fg)
}
fn span(text: impl Into<String>, fg: Color) -> Span<'static> {
    Span::styled(text.into(), style(fg))
}
fn bold(text: impl Into<String>, fg: Color) -> Span<'static> {
    Span::styled(text.into(), style(fg).add_modifier(Modifier::BOLD))
}
fn fill(frame: &mut Frame, r: Rect, bg: Color) {
    frame.render_widget(Block::default().style(Style::default().bg(bg)), r);
}
fn put(frame: &mut Frame, r: Rect, line: Line<'static>) {
    if !r.is_empty() {
        frame.render_widget(Paragraph::new(line), r);
    }
}
fn put_right(frame: &mut Frame, r: Rect, line: Line<'static>) {
    if !r.is_empty() {
        frame.render_widget(Paragraph::new(line).alignment(Alignment::Right), r);
    }
}
fn row(r: Rect, offset: u16) -> Rect {
    if offset >= r.height {
        return Rect::new(r.x, r.y, r.width, 0);
    }
    Rect::new(r.x, r.y + offset, r.width, 1)
}
fn inset(r: Rect, x: u16, y: u16) -> Rect {
    Rect::new(
        r.x.saturating_add(x),
        r.y.saturating_add(y),
        r.width.saturating_sub(x * 2),
        r.height.saturating_sub(y * 2),
    )
}
/// The content of a grid module: inside its border, one cell of padding left and right.
fn inner(cell: Rect) -> Rect {
    inset(cell, 2, 1)
}
fn centered(r: Rect, w: u16, h: u16) -> Rect {
    let w = w.min(r.width);
    let h = h.min(r.height);
    Rect::new(r.x + (r.width - w) / 2, r.y + (r.height - h) / 2, w, h)
}
fn mb(n: u64) -> f64 {
    n as f64 / 1_000_000.0
}
fn duration(n: f64) -> String {
    let n = n.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", n / 3600, n / 60 % 60, n % 60)
}
fn compact(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}m", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1000.0)
    } else {
        n.to_string()
    }
}
/// The session phase. A worker that has not reported one yet is starting.
fn phase(app: &App) -> &str {
    app.telemetry["phase"]
        .as_str()
        .unwrap_or(if app.running { "starting" } else { "idle" })
}
fn spinner(app: &App) -> &'static str {
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][(app.started.elapsed().as_millis() / 110) as usize % 10]
}
/// The state as a dot and a lowercase word: green when running, amber on
/// the way, red when it failed, a hollow dot when nothing runs.
fn status_spans(app: &App, t: Theme, dot_only: bool) -> Vec<Span<'static>> {
    let word = state_word(app);
    let (glyph, dot, ink) = match word {
        "connected" | "sandbox" | "ready" => ("●", t.green, t.text),
        "error" | "failed" => ("●", t.red, t.red),
        "idle" | "waiting" | "ended" => ("○", t.faint, t.text),
        _ => ("●", t.amber, t.text),
    };
    if dot_only {
        return vec![span(glyph, dot)];
    }
    vec![span(format!("{glyph} "), dot), span(word, ink)]
}
/// The session state in a word: the worker's phase, with a join under way
/// shown as joining (signing in, finding a server, connecting) or loading
/// (connected, the world still arriving).
fn state_word(app: &App) -> &'static str {
    let loading = app.telemetry["luau_ready"] != true
        && app.telemetry["load_stage"].as_str().is_some_and(|s| s != "ready")
        && matches!(app.target, Some(Target::Game(_) | Target::PrivateLink(_)));
    match phase(app) {
        "connected" if loading => "loading",
        "connected" => "connected",
        "sandbox" => "sandbox",
        "ready" => "ready",
        "authenticating" | "allocating" | "connecting" | "teleporting" => "joining",
        "starting" => "starting",
        "leaving" => "leaving",
        "error" => "error",
        "failed" => "failed",
        "ended" => "ended",
        "idle" => "idle",
        "waiting" => "waiting",
        _ => "loading",
    }
}
fn workspace_visible(app: &App) -> bool {
    app.picker.is_none() && app.palette.is_none() && !app.help
}

thread_local! {
    /// Cells holding pictures this frame; colour adaptation leaves them alone.
    static PICTURES: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}
/// Draw a picture into `area` and remember it.
fn picture(app: &App, frame: &mut Frame, slot: Slot, key: ImageKey, area: Rect, t: Theme, source: impl FnOnce() -> Source) -> bool {
    if area.is_empty() {
        return false;
    }
    let drawn = app.images.borrow_mut().draw(frame, slot, key, area, t, source);
    if drawn {
        PICTURES.with(|p| p.borrow_mut().push(area));
    }
    drawn
}
/// The R mark: only with 256 colours or more, and not on the terminal's
/// own colours (its square would not match the background).
fn draw_mark(frame: &mut Frame, app: &App, slot: Slot, area: Rect, t: Theme) -> bool {
    theme::pictures() && !t.ansi && picture(app, frame, slot, ImageKey::new(0, 0, app.theme, area), area, t, || Source::Mark)
}

/// Size tiers. Narrow: phones (44–67 columns). Short: 16–21 rows. Regular:
/// 100 × 30 and up, with numerals on the bridge. Compact: the rest.
fn narrow(area: Rect) -> bool {
    area.width < 68
}
fn short(area: Rect) -> bool {
    !narrow(area) && area.height < 22
}
fn regular(area: Rect) -> bool {
    area.width >= 100 && area.height >= 30
}
fn has_rail(area: Rect) -> bool {
    area.width >= 140 && area.height >= 26
}
const MIN_W: u16 = 44;
const MIN_H: u16 = 16;

/// Breathing room around everything on large terminals.
fn margins(area: Rect) -> Rect {
    let x = if area.width >= 160 {
        2
    } else if area.width >= 120 {
        1
    } else {
        0
    };
    let y = u16::from(area.height >= 50);
    inset(area, x, y)
}
struct Chrome {
    header: Rect,
    frame: Rect,
    footer: Rect,
}
fn chrome(area: Rect) -> Chrome {
    let m = margins(area);
    let gap = u16::from(m.height >= 40);
    let header = Rect::new(m.x, m.y, m.width, 1.min(m.height));
    let footer = Rect::new(m.x, m.bottom().saturating_sub(1), m.width, 1.min(m.height));
    let top = header.bottom() + gap;
    let frame = Rect::new(m.x, top, m.width, footer.y.saturating_sub(top + gap));
    Chrome { header, frame, footer }
}

/// Dashboard modules. Cells include their borders and share edges with
/// their neighbours; `inner` gives the content inside.
struct Regions {
    header: Rect,
    frame: Rect,
    footer: Rect,
    side_cell: Option<Rect>,
    sidebar: Option<Rect>,
    tabs: Rect,
    bridge_cell: Option<Rect>,
    bridge: Rect,
    welcome: Option<Rect>,
    /// The memory chart (overview) or the latency chart (network).
    chart: Option<Rect>,
    /// The session panel beside the memory chart, or below it on studio terminals.
    side: Option<Rect>,
    /// The latency chart beside the session on studio terminals.
    lower_left: Option<Rect>,
    /// Activity (overview) or the console's output.
    log: Option<Rect>,
    table: Option<Rect>,
    input_cell: Rect,
}
/// Stack cells top to bottom, sharing edges: the inside heights given.
fn stack(x: u16, y: u16, width: u16, insides: &[u16]) -> Vec<Rect> {
    let mut y = y;
    insides
        .iter()
        .map(|h| {
            let r = Rect::new(x, y, width, h + 2);
            y = r.bottom() - 1;
            r
        })
        .collect()
}
fn regions(area: Rect, app: &App) -> Regions {
    let c = chrome(area);
    let f = c.frame;
    let rail = has_rail(area);
    let side_w = 26;
    let work_x = if rail { f.x + side_w + 1 } else { f.x };
    let work = Rect::new(work_x, f.y, f.right().saturating_sub(work_x), f.height);
    let welcome = app.view == View::Overview && dashboard::is_welcome(app);
    let studio = app.view == View::Overview && !welcome && area.width >= 180 && area.height >= 40;
    let lines = app.input.text.split('\n').count().max(1) as u16;
    let bridge_rows = if welcome {
        0
    } else if narrow(area) {
        if app.view == View::Console { 1 } else { 2 }
    } else if regular(area) && app.view != View::Console {
        6
    } else {
        1
    };
    let bridge_cell = (bridge_rows > 0).then(|| Rect::new(work.x, work.y, work.width, bridge_rows + 2));
    let body_y = bridge_cell.map_or(work.y, |b| b.bottom() - 1);
    // Rows from the body's top edge to the frame's bottom edge.
    let total = work.bottom().saturating_sub(body_y);
    let editor_want = if app.view == View::Console {
        (lines + 1).clamp(3, 10)
    } else if studio {
        (lines + 1).clamp(5, 10)
    } else if narrow(area) || short(area) {
        lines.clamp(1, 3)
    } else if regular(area) {
        lines.clamp(2, 6)
    } else {
        lines.clamp(2, 4)
    };
    let chart_min = if narrow(area) { 7 } else { 5 };
    let mut r = Regions {
        header: c.header,
        frame: f,
        footer: c.footer,
        side_cell: rail.then(|| Rect::new(f.x, f.y, side_w + 2, f.height)),
        sidebar: rail.then(|| inner(Rect::new(f.x, f.y, side_w + 2, f.height))),
        tabs: Rect::new(work.x, work.y, work.width, 1.min(work.height)),
        bridge_cell,
        bridge: bridge_cell.map(inner).unwrap_or(Rect::new(work.x, work.y, work.width, 0)),
        welcome: None,
        chart: None,
        side: None,
        lower_left: None,
        log: None,
        table: None,
        input_cell: Rect::default(),
    };
    if welcome {
        let editor = editor_want.min(total.saturating_sub(3 + 4)).max(1);
        let cells = stack(work.x, body_y, work.width, &[total.saturating_sub(3 + editor), editor]);
        r.welcome = Some(cells[0]);
        r.input_cell = cells[1];
        return r;
    }
    if studio {
        let console_w = (work.width * 38 / 100).max(48);
        let split = work.right().saturating_sub(console_w);
        let editor = editor_want.min(total.saturating_sub(3 + 3)).max(1);
        let right = stack(split, body_y, work.right() - split, &[total.saturating_sub(3 + editor), editor]);
        r.log = Some(right[0]);
        r.input_cell = right[1];
        let left_w = split - work.x + 1;
        let top = total * 56 / 100;
        let left = stack(work.x, body_y, left_w, &[top.saturating_sub(2), total.saturating_sub(top + 1)]);
        r.chart = Some(left[0]);
        let lower = left[1];
        let half = lower.x + lower.width / 2;
        r.lower_left = Some(Rect::new(lower.x, lower.y, half - lower.x + 1, lower.height));
        r.side = Some(Rect::new(half, lower.y, lower.right() - half, lower.height));
        return r;
    }
    match app.view {
        View::Console => {
            let editor = editor_want.min(total.saturating_sub(3 + 2)).max(1);
            let cells = stack(work.x, body_y, work.width, &[total.saturating_sub(3 + editor), editor]);
            r.log = Some(cells[0]);
            r.input_cell = cells[1];
        }
        View::Overview | View::Network => {
            let inner3 = total.saturating_sub(4);
            let lower_want = if app.view == View::Network { dashboard::traffic_rows(work.width, narrow(area)) } else { 0 };
            let lower_min = 2;
            let mut editor = editor_want.min(inner3.saturating_sub(chart_min + lower_min)).max(1);
            let (chart, lower) = if inner3 >= chart_min + lower_min + editor {
                let rest = inner3 - editor;
                let chart = if app.view == View::Network {
                    rest - lower_want.min(rest - chart_min)
                } else {
                    let share = if total < 24 { 64 } else { 58 };
                    (rest * share / 100).clamp(chart_min, rest - lower_min)
                };
                (chart, Some(rest - chart))
            } else {
                let inner2 = total.saturating_sub(3);
                editor = editor_want.min(inner2.saturating_sub(chart_min)).max(1);
                (inner2.saturating_sub(editor), None)
            };
            let insides: Vec<u16> = [Some(chart), lower, Some(editor)].into_iter().flatten().collect();
            let cells = stack(work.x, body_y, work.width, &insides);
            let chart_cell = cells[0];
            r.input_cell = *cells.last().unwrap();
            if let Some(lower) = lower.map(|_| cells[1]) {
                if app.view == View::Network {
                    r.table = Some(lower);
                } else {
                    r.log = Some(lower);
                }
            }
            if app.view == View::Overview && !narrow(area) && !short(area) && work.width >= 100 {
                let side_w = (work.width * 34 / 100).clamp(32, 52);
                let x = chart_cell.right() - side_w;
                r.chart = Some(Rect::new(chart_cell.x, chart_cell.y, x - chart_cell.x + 1, chart_cell.height));
                r.side = Some(Rect::new(x, chart_cell.y, side_w, chart_cell.height));
            } else {
                r.chart = Some(chart_cell);
            }
        }
    }
    r
}

pub fn draw(frame: &mut Frame, app: &App) {
    PICTURES.with(|p| p.borrow_mut().clear());
    let t = THEMES[app.theme];
    let area = frame.area();
    frame.render_widget(Block::default().style(style(t.text).bg(t.bg)), area);
    if area.width < MIN_W || area.height < MIN_H {
        too_small(frame, area, t);
    } else {
        if app.picker.is_some() {
            picker(frame, app, t);
        } else {
            workspace(frame, app, t);
        }
        if app.palette.is_some() || app.help {
            recede(frame, t);
            if app.palette.is_some() {
                palette(frame, app, t);
            }
            if app.help {
                help(frame, t);
            }
        }
    }
    let keep = PICTURES.with(|p| p.borrow().clone());
    theme::adapt(frame.buffer_mut(), &t, &keep);
}
fn too_small(frame: &mut Frame, area: Rect, t: Theme) {
    let r = centered(area, 40.min(area.width), 4.min(area.height));
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(bold("rove", t.accent_text)),
            Line::from(""),
            Line::from(vec![span("needs ", t.muted), span(format!("{MIN_W} × {MIN_H}"), t.text), span(format!(" · now {} × {}", area.width, area.height), t.muted)]),
            Line::from(vec![span("ctrl+q", t.text), span(" quits", t.muted)]),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true }),
        r,
    );
}
/// Everything behind a card sinks into the page: quiet text on the canvas,
/// pictures blanked (dim text with 16 colours or none).
fn recede(frame: &mut Frame, t: Theme) {
    let pictures = PICTURES.with(|p| std::mem::take(&mut *p.borrow_mut()));
    let fg = if theme::plain(&t) { t.muted } else { t.faint };
    let area = frame.area();
    let buf = frame.buffer_mut();
    for y in area.top()..area.bottom() {
        for x in area.left()..area.right() {
            let picture = pictures.iter().any(|r| r.contains(ratatui::layout::Position::new(x, y)));
            if let Some(cell) = buf.cell_mut((x, y)) {
                let block_art = cell.symbol().chars().next().is_some_and(|c| ('\u{2580}'..='\u{259f}').contains(&c));
                if picture || block_art {
                    cell.reset();
                }
                cell.fg = fg;
                cell.bg = t.bg;
                cell.modifier = Modifier::empty();
            }
        }
    }
}
fn workspace(frame: &mut Frame, app: &App, t: Theme) {
    let area = frame.area();
    let r = regions(area, app);
    let mut lines = Lines::new(r.frame);
    lines.rect(r.frame);
    if let Some(cell) = r.side_cell {
        lines.rect(cell);
    }
    if let Some(cell) = r.bridge_cell {
        lines.rect(cell);
        for x in dashboard::channel_dividers(r.bridge, area) {
            lines.vline(x, cell.y, cell.bottom() - 1);
        }
    }
    for cell in [r.welcome, r.chart, r.side, r.lower_left, r.log, r.table].into_iter().flatten() {
        lines.rect(cell);
    }
    lines.rect(r.input_cell);
    lines.render(frame.buffer_mut(), t.line);
    dashboard::header(frame, app, r.header, t, dashboard::Place::Workspace);
    if let (Some(side), Some(cell)) = (r.sidebar, r.side_cell) {
        dashboard::sidebar(frame, app, side, cell, t);
    }
    tabs(frame, app, r.tabs, t);
    if r.bridge.height > 0 {
        dashboard::metrics(frame, app, r.bridge, area, t);
    }
    if let Some(cell) = r.welcome {
        dashboard::welcome(frame, app, cell, t);
    }
    if let Some(cell) = r.chart {
        plot(frame, app, cell, t, app.view == View::Network);
    }
    if let Some(cell) = r.lower_left {
        plot(frame, app, cell, t, true);
    }
    if let Some(cell) = r.side {
        dashboard::session_card(frame, app, cell, t, r.sidebar.is_some());
    }
    if let Some(cell) = r.log {
        let console = app.view == View::Console || r.chart.is_some_and(|c| cell.x > c.x);
        logs(frame, app, cell, t, if console { "console" } else { "activity" });
    }
    if let Some(cell) = r.table {
        dashboard::network_details(frame, app, cell, t);
    }
    editor_module(frame, &app.input, r.input_cell, t, workspace_visible(app), app.telemetry["luau_ready"] == true);
    footer(frame, app, r.footer, t);
}
const VIEWS: [View; 3] = [View::Overview, View::Console, View::Network];
fn tab_label(i: usize) -> String {
    format!("{} {}", i + 1, VIEWS[i].label())
}
fn tab_boxes(r: Rect) -> Vec<Rect> {
    let mut x = r.x + 2;
    let mut boxes = Vec::new();
    for i in 0..VIEWS.len() {
        let w = tab_label(i).len() as u16 + 2;
        boxes.push(Rect::new(x.min(r.right()), r.y, w.min(r.right().saturating_sub(x)), 1));
        x += w + 1;
    }
    boxes.push(Rect::new(x.min(r.right()), r.y, 0, 1));
    let commands = " ctrl+k commands ".len() as u16;
    if r.width >= x.saturating_sub(r.x) + commands + 4 {
        boxes.push(Rect::new(r.right().saturating_sub(commands + 2), r.y, commands, 1));
    } else {
        boxes.push(Rect::new(r.right(), r.y, 0, 1));
    }
    boxes
}
fn tabs(frame: &mut Frame, app: &App, r: Rect, t: Theme) {
    let boxes = tab_boxes(r);
    for (i, v) in VIEWS.iter().enumerate() {
        let b = boxes[i];
        let active = *v == app.view;
        let label = format!(" {} ", tab_label(i));
        if active {
            for x in [b.x.saturating_sub(1), b.right()] {
                if let Some(cell) = frame.buffer_mut().cell_mut((x, b.y)) {
                    cell.set_char('━').set_fg(t.accent);
                }
            }
            put(frame, b, Line::from(vec![bold(label, t.accent_text)]));
        } else {
            put(frame, b, Line::from(span(label, t.muted)));
        }
    }
    if boxes[4].width > 0 {
        put(frame, boxes[4], Line::from(vec![span(" ctrl+k", t.text), span(" commands ", t.muted)]));
    }
}

/// A strip chart module: memory (the client as an area, client + dashboard
/// as a dotted line above it, the budget as a rule) or transport latency.
fn plot(frame: &mut Frame, app: &App, cell: Rect, t: Theme, network: bool) {
    let inside = inner(cell);
    let mut x = cell.x + 1;
    let label = if network { "latency" } else { "memory" };
    x += kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(label, t.text)]);
    if cell.width >= 34 {
        let legend = if network {
            vec![span("■ ", t.accent), span("rtt", t.muted)]
        } else if cell.width >= 62 {
            vec![span("■ ", t.accent), span("client", t.muted), span("  ⠒⠒ ", t.muted), span("client + dashboard", t.muted)]
        } else {
            vec![span("■ ", t.accent), span("client", t.muted)]
        };
        kit::title(frame, x, cell.y, cell.right().saturating_sub(x + 12), legend);
    }
    if cell.width >= 24 {
        kit::title_right(frame, cell.right() - 1, cell.y, vec![span(["30s", "2m", "10m"][app.graph_window], t.text), span(" f8", t.faint)]);
    }
    if inside.height < 3 || inside.width < 12 {
        return;
    }
    let summary_rows = if inside.height >= 11 { 2 } else { 1 };
    let axis = u16::from(inside.height >= summary_rows + 5);
    let chart_h = inside.height - summary_rows - axis;
    let period: f64 = [30., 120., 600.][app.graph_window];
    let end = app.samples.back().map(|s| s.time).unwrap_or(0.).max(1.);
    let start = (end - period).max(0.);
    let a: Vec<_> = app
        .samples
        .iter()
        .filter(|s| s.time >= start)
        .filter_map(|s| {
            if network {
                s.rtt_ms.filter(|v| v.is_finite() && *v >= 0.).map(|v| (s.time, v))
            } else {
                Some((s.time, mb(s.client_bytes)))
            }
        })
        .collect();
    let total: Vec<_> = if network {
        vec![]
    } else {
        app.samples
            .iter()
            .filter(|s| s.time >= start)
            .map(|s| (s.time, mb(s.client_bytes.saturating_add(s.ui_bytes))))
            .collect()
    };
    let budget = mb(app.ram_budget.limit_bytes());
    let high = a.iter().chain(&total).map(|(_, v)| *v).fold(1., f64::max);
    let upper = crate::graph::ceiling(high);
    let gutter = if upper >= 1000. { 6 } else { 5 };
    let plot_area = Rect::new(inside.x + gutter, inside.y, inside.width.saturating_sub(gutter), chart_h);
    if !a.is_empty() {
        for value in [upper, upper / 2., 0.] {
            let y = inside.y + crate::graph::row_of(value, upper, chart_h);
            put_right(frame, Rect::new(inside.x, y, gutter - 1, 1), Line::from(span(format!("{value:.0}"), t.faint)));
        }
    }
    let guide = (!network).then_some(budget);
    let supports_pixels = app.images.borrow().pixels();
    let pixel_chart = !a.is_empty()
        && workspace_visible(app)
        && supports_pixels
        && picture(
            app,
            frame,
            if network { Slot::Network } else { Slot::Memory },
            ImageKey::new(
                app.graph_window as u64 ^ app.samples.front().map(|s| s.time.to_bits()).unwrap_or(0),
                (end * 2.) as u64,
                app.theme,
                plot_area,
            ),
            plot_area,
            t,
            || {
                Source::Chart(crate::graph::Chart {
                    primary: a.clone(),
                    secondary: total.clone(),
                    start,
                    end,
                    upper,
                    guide,
                })
            },
        );
    if !pixel_chart {
        frame.render_widget(
            crate::graph::History {
                primary: &a,
                secondary: &total,
                start,
                end,
                upper,
                guide,
                theme: t,
                fill: theme::fill(&t),
            },
            plot_area,
        );
    }
    if a.is_empty() {
        let message = match (network, &app.target) {
            (true, Some(Target::Sandbox)) => "no transport in the offline sandbox",
            (true, _) => "no transport measurements yet",
            (false, _) => "waiting for the first sample",
        };
        let y = plot_area.y + plot_area.height / 2;
        let text = kit::fit(message, plot_area.width.saturating_sub(4) as usize);
        let w = text.chars().count() as u16 + 2;
        let r = Rect::new(plot_area.x + plot_area.width.saturating_sub(w) / 2, y, w.min(plot_area.width), 1);
        fill(frame, r, t.bg);
        frame.render_widget(Paragraph::new(span(text, t.muted)).alignment(Alignment::Center), r);
    } else if !network && budget < upper && plot_area.width > 24 {
        let y = plot_area.y + crate::graph::row_of(budget, upper, chart_h);
        put_right(frame, Rect::new(plot_area.x, y, plot_area.width, 1), Line::from(vec![span(format!(" budget {budget:.0} "), t.amber)]));
    }
    if axis == 1 {
        let span_s = if a.is_empty() { period } else { end - start };
        let mut ticks = vec![(ago(span_s), Alignment::Left), ("now".to_owned(), Alignment::Right)];
        if plot_area.width >= 30 && !narrow(frame.area()) {
            ticks.push((ago(span_s / 2.), Alignment::Center));
        }
        let y = plot_area.bottom();
        for (label, align) in ticks {
            frame.render_widget(Paragraph::new(span(label, t.faint)).alignment(align), Rect::new(plot_area.x, y, plot_area.width, 1));
        }
    }
    let unit = if network { "ms" } else { "MB" };
    let values: Vec<f64> = a.iter().map(|(_, v)| *v).collect();
    let fmt = |v: Option<f64>| v.map(|v| if network { format!("{v:.0}") } else { format!("{v:.1}") }).unwrap_or("—".into());
    let now = fmt(values.last().copied());
    let avg = fmt((!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64));
    let max = fmt(values.iter().copied().reduce(f64::max));
    let mut summary = vec![span("now ", t.muted), bold(now, t.text)];
    if inside.width >= 40 {
        summary.extend([span("  avg ", t.muted), span(avg, t.text)]);
    }
    summary.extend([span("  max ", t.muted), span(max, t.text), span(format!(" {unit}"), t.muted)]);
    let sub = if network {
        span("actual transport observations", t.muted)
    } else {
        span(format!("budget {budget:.0} MB (auto, 10 MB buffer)"), t.muted)
    };
    let sy = inside.bottom() - summary_rows;
    if summary_rows == 2 {
        put(frame, row(inside, inside.height - 2), Line::from(summary));
        put(frame, row(inside, inside.height - 1), Line::from(sub));
    } else {
        if Line::from(summary.clone()).width() + 3 + sub.width() <= inside.width as usize {
            summary.push(span("   ", t.faint));
            summary.push(sub);
        }
        put(frame, Rect::new(inside.x, sy, inside.width, 1), Line::from(kit::clip(summary, inside.width as usize)));
    }
}
/// `−45s`, `−2m`, `−2m30s`: how long ago, on a chart axis.
fn ago(seconds: f64) -> String {
    if seconds < 9.5 {
        return if seconds < 0.05 { "now".into() } else { format!("−{seconds:.1}s") };
    }
    let s = seconds.round() as u64;
    if s < 120 {
        format!("−{s}s")
    } else if s.is_multiple_of(60) {
        format!("−{}m", s / 60)
    } else {
        format!("−{}m{:02}s", s / 60, s % 60)
    }
}
fn log_color(level: &str, t: Theme) -> Color {
    match level {
        "error" => t.red,
        "warn" => t.amber,
        "result" => t.green,
        "input" => t.accent_text,
        "print" => t.text,
        "info" => t.muted,
        _ => t.faint,
    }
}
fn log_glyph(level: &str) -> &'static str {
    match level {
        "input" => "›",
        "error" => "✕",
        "warn" => "!",
        "result" => "=",
        "print" => " ",
        _ => "·",
    }
}
/// The rows of one log entry: its head (time and kind) and text wrapped
/// under the text column, at most `max` rows, the last ending in `…` when
/// text remains.
fn log_entry(log: &crate::app::Log, t: Theme, words: bool, narrow: bool, text_w: usize, max: usize) -> Vec<Line<'static>> {
    let color = log_color(log.level, t);
    let input = log.level == "input";
    let text = if input { log.text.strip_prefix("> ").unwrap_or(&log.text).to_owned() } else { log.text.clone() };
    let text_color = if log.level == "error" { t.red } else { t.body };
    let at = log.at.max(0.) as u64;
    let time = if narrow { format!("{:02}:{:02} ", at / 60 % 60, at % 60) } else { format!("{} ", duration(log.at)) };
    let mut head = vec![span(time.clone(), t.faint)];
    let mut indent = time.chars().count();
    if words {
        head.push(span(format!("{:<7} ", log.level), color));
        indent += 8;
        if input {
            head.push(span("› ", t.accent_text));
            indent += 2;
        }
    } else {
        head.push(span(format!("{} ", log_glyph(log.level)), color));
        indent += 2;
    }
    let width = text_w.saturating_sub(if input && words { 2 } else { 0 }).max(4);
    kit::wrap(&text, width, max.max(1))
        .into_iter()
        .enumerate()
        .map(|(n, piece)| {
            if n == 0 {
                let mut spans = head.clone();
                spans.push(span(piece, text_color));
                Line::from(spans)
            } else {
                Line::from(vec![Span::raw(" ".repeat(indent)), span(piece, text_color)])
            }
        })
        .collect()
}
fn logs(frame: &mut Frame, app: &App, cell: Rect, t: Theme, title: &str) {
    let rows = app.visible_logs();
    let end = rows.len().saturating_sub(app.log_scroll.min(rows.len().saturating_sub(1)));
    let inside = inner(cell);
    let x = cell.x + 1;
    let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(title.to_owned(), t.text)]);
    if cell.width >= 40 {
        kit::title(
            frame,
            x + used,
            cell.y,
            cell.width.saturating_sub(used + 20),
            vec![span(["all", "scripts", "problems"][app.log_filter], t.body), span(" ctrl+e", t.faint)],
        );
    }
    kit::title_right(
        frame,
        cell.right() - 1,
        cell.y,
        if app.log_scroll > 0 {
            vec![span("↑ ", t.amber), span("history", t.amber), span(" pgdn", t.faint)]
        } else {
            vec![span("● ", t.green), span("live", t.muted)]
        },
    );
    if inside.height == 0 || inside.width < 8 {
        return;
    }
    let available = inside.height as usize;
    if rows.is_empty() {
        let message = if app.log_filter == 2 { "No problems in the activity log." } else { "Output will appear here as your session runs." };
        put(frame, row(inside, 0), Line::from(span(kit::fit(message, inside.width as usize), t.muted)));
        return;
    }
    let narrow = narrow(frame.area());
    let words = inside.width >= 46 && !narrow;
    let time_w = if narrow { 6 } else { 9 };
    let lead = time_w + if words { 8 } else { 2 };
    let text_w = (inside.width as usize).saturating_sub(lead).max(8);
    // Whole entries only, newest last: the view always starts at an entry's
    // first row. An entry taller than the panel shows its first rows.
    let mut blocks: Vec<Vec<Line<'static>>> = Vec::new();
    let mut used = 0;
    let mut index = end;
    while index > 0 && used < available {
        index -= 1;
        let entry = log_entry(rows[index], t, words, narrow, text_w, 6);
        if used + entry.len() > available {
            if blocks.is_empty() {
                blocks.push(log_entry(rows[index], t, words, narrow, text_w, available));
            }
            break;
        }
        used += entry.len();
        blocks.push(entry);
    }
    let lines: Vec<Line<'static>> = blocks.into_iter().rev().flatten().collect();
    frame.render_widget(Paragraph::new(lines), inside);
}
/// The Luau editor module: an inset well with line numbers, outlined in
/// violet while it has the keyboard.
fn editor_module(frame: &mut Frame, input: &Editor, cell: Rect, t: Theme, focused: bool, ready: bool) {
    let well = Rect::new(cell.x + 1, cell.y + 1, cell.width.saturating_sub(2), cell.height.saturating_sub(2));
    fill(frame, well, t.well);
    if focused {
        kit::outline(frame.buffer_mut(), cell, t.accent);
    }
    let x = cell.x + 1;
    let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold("luau", t.text)]);
    kit::title(
        frame,
        x + used.saturating_sub(1),
        cell.y,
        18,
        if ready { vec![span("● ", t.green), span("ready", t.body)] } else { vec![span("○ ", t.faint), span("waiting", t.muted)] },
    );
    if cell.width > 64 {
        kit::title_right(
            frame,
            cell.right() - 1,
            cell.y,
            vec![span("enter", t.text), span(" run · ", t.muted), span("alt+enter", t.text), span(" newline", t.muted)],
        );
    }
    let (row, col) = input.position();
    if cell.width >= 32 && cell.height >= 3 {
        kit::title_right(frame, cell.right() - 1, cell.bottom() - 1, vec![span(format!("{}:{}", row + 1, col + 1), t.muted)]);
    }
    editor_text(frame, input, inner(cell), t, focused, true, "-- write Luau here; Enter runs, Alt+Enter adds a line");
}
fn editor_text(frame: &mut Frame, input: &Editor, inside: Rect, t: Theme, focused: bool, code: bool, placeholder: &str) {
    if inside.width < 5 || inside.height == 0 {
        return;
    }
    let (row, col) = input.position();
    let sy = row.saturating_sub(inside.height.saturating_sub(1) as usize);
    let gutter = if code { 4 } else { 0 };
    let width = inside.width.saturating_sub(gutter);
    let sx = col.saturating_sub(width.saturating_sub(1) as usize);
    let area = Rect::new(inside.x + gutter, inside.y, width, inside.height);
    if code && focused && inside.height > 1 {
        fill(frame, Rect::new(inside.x, inside.y + (row - sy) as u16, inside.width, 1), t.raised);
    }
    if input.text.is_empty() {
        frame.render_widget(Paragraph::new(placeholder.to_owned()).style(style(if code { t.faint } else { t.muted })), area);
    } else {
        let lines: Vec<_> = input
            .text
            .split('\n')
            .skip(sy)
            .take(inside.height as usize)
            .map(|line| if code { syntax::line(line, t) } else { Line::from(span(line.to_owned(), t.text)) })
            .collect();
        frame.render_widget(Paragraph::new(lines).scroll((0, sx.min(u16::MAX as usize) as u16)), area);
    }
    if code {
        let count = input.text.split('\n').count();
        let numbers: Vec<_> = (sy..(sy + inside.height as usize).min(count))
            .map(|n| Line::from(span(format!("{:>2}  ", n + 1), if n == row && focused { t.accent_text } else { t.faint })))
            .collect();
        frame.render_widget(Paragraph::new(numbers), Rect::new(inside.x, inside.y, gutter, inside.height));
    }
    if focused {
        frame.set_cursor_position((area.x + (col - sx) as u16, area.y + (row - sy) as u16));
    }
}
fn footer(frame: &mut Frame, app: &App, r: Rect, t: Theme) {
    if let Some((message, when)) = &app.toast {
        if when.elapsed().as_secs_f32() < 3.0 {
            put(frame, r, Line::from(vec![span(" ✓ ", t.green), span(message.clone(), t.text)]));
            return;
        }
    }
    if app.quitting {
        put(frame, r, Line::from(vec![span(format!(" {} ", spinner(app)), t.amber), span("leaving the session…", t.amber)]));
        return;
    }
    if narrow(frame.area()) {
        hints(frame, r, t, &[], &[("ctrl+k", "menu"), ("f1", "help"), ("ctrl+q", "quit")]);
        return;
    }
    hints(
        frame,
        r,
        t,
        &[("ctrl+k", "actions"), ("f2", "games"), ("alt+1/2/3", "views"), ("ctrl+t", "theme"), ("ctrl+d", "leave")],
        &[("f1", "help"), ("ctrl+q", "quit")],
    );
}
/// A key cap and what it does. Without colour the cap is bold.
fn key(key: &str, label: &str, t: Theme) -> Vec<Span<'static>> {
    let mut cap = style(t.text).bg(t.raised);
    if theme::plain(&t) {
        cap = cap.add_modifier(Modifier::BOLD);
    }
    vec![Span::styled(format!(" {key} "), cap), span(format!(" {label}  "), t.muted)]
}
/// Key hints that fit, whole ones only: the optional ones go first (from
/// the right), then the `tail` ones, never part of a word.
fn hints(frame: &mut Frame, r: Rect, t: Theme, optional: &[(&str, &str)], tail: &[(&str, &str)]) {
    let width = |hints: &[(&str, &str)]| -> usize { hints.iter().map(|(k, l)| Line::from(key(k, l, t)).width()).sum() };
    let mut tail = tail.to_vec();
    while !tail.is_empty() && width(&tail) > r.width as usize {
        tail.pop();
    }
    let mut chosen: Vec<(&str, &str)> = Vec::new();
    for hint in optional {
        if width(&chosen) + width(&[*hint]) + width(&tail) <= r.width as usize {
            chosen.push(*hint);
        } else {
            break;
        }
    }
    chosen.extend(tail);
    put(frame, r, Line::from(chosen.iter().flat_map(|(k, l)| key(k, l, t)).collect::<Vec<_>>()));
}

struct PickerRects {
    outer: Rect,
    heading: Rect,
    input: Rect,
    message: Rect,
    list: Rect,
    detail: Option<Rect>,
    button: Rect,
    toggle: Rect,
    footer: Rect,
    search_cell: Rect,
    list_cell: Option<Rect>,
    detail_cell: Option<Rect>,
    action_cell: Rect,
}
fn button_labels(narrow: bool) -> (u16, u16) {
    if narrow {
        (16, 14)
    } else {
        (" enter  join this world → ".chars().count() as u16, " f6  expand preview ".chars().count() as u16)
    }
}
fn picker_rects(area: Rect, expanded: bool) -> PickerRects {
    let c = chrome(area);
    let f = c.frame;
    let narrow = narrow(area);
    let search_h = if expanded { 0 } else { 4 };
    let search_cell = Rect::new(f.x, f.y, f.width, search_h);
    let content_y = if expanded { f.y } else { search_cell.bottom() - 1 };
    let action_cell = Rect::new(f.x, f.bottom().saturating_sub(3), f.width, 3.min(f.height));
    let content = Rect::new(f.x, content_y, f.width, action_cell.y.saturating_sub(content_y) + 1);
    let (list_cell, detail_cell) = if expanded {
        (None, Some(content))
    } else if !narrow && f.width >= 86 {
        let list_w = (content.width * 38 / 100).max(34);
        let split = content.x + list_w;
        (
            Some(Rect::new(content.x, content.y, split - content.x + 1, content.height)),
            Some(Rect::new(split, content.y, content.right() - split, content.height)),
        )
    } else {
        (Some(content), None)
    };
    let search = inner(search_cell);
    let actions = inner(action_cell);
    let (primary, secondary) = button_labels(narrow);
    let button_w = primary.min(actions.width);
    let toggle_w = secondary.min(actions.width.saturating_sub(button_w + 2));
    PickerRects {
        outer: f,
        heading: c.header,
        input: if expanded { Rect::default() } else { row(search, 0) },
        message: if expanded { Rect::default() } else { row(search, 1) },
        list: list_cell.map(inner).unwrap_or_default(),
        detail: detail_cell.map(|d| Rect::new(d.x + 2, d.y + 1, d.width.saturating_sub(4), d.height.saturating_sub(2))),
        button: Rect::new(actions.x, actions.y, button_w, 1.min(actions.height)),
        toggle: Rect::new(actions.right().saturating_sub(toggle_w), actions.y, toggle_w, 1.min(actions.height)),
        footer: c.footer,
        search_cell,
        list_cell,
        detail_cell,
        action_cell,
    }
}
/// Rows per game in the results: two and a blank on tall terminals, two
/// on compact ones, one on short or narrow ones.
fn picker_row_height(area: Rect) -> u16 {
    if narrow(area) || area.height < 22 {
        1
    } else if area.height >= 30 {
        3
    } else {
        2
    }
}
fn selection_start(selected: usize, slots: usize) -> usize {
    selected.saturating_sub(slots.saturating_sub(1))
}
/// Match highlights: runs of two or more matched characters, in bold
/// violet (underlined when there is no colour).
fn highlighted(text: &str, positions: &[usize], t: Theme, base: Style) -> Vec<Span<'static>> {
    let chars: Vec<char> = text.chars().collect();
    let on = |i: usize| positions.contains(&i);
    let lit = |i: usize| on(i) && ((i > 0 && on(i - 1)) || (i + 1 < chars.len() && on(i + 1)));
    let mut mark = style(t.accent_text).add_modifier(Modifier::BOLD);
    if theme::mono() {
        mark = mark.add_modifier(Modifier::UNDERLINED);
    }
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut current = String::new();
    let mut current_lit = false;
    for (i, c) in chars.iter().enumerate() {
        let l = lit(i);
        if l != current_lit && !current.is_empty() {
            spans.push(Span::styled(std::mem::take(&mut current), if current_lit { base.patch(mark) } else { base }));
        }
        current_lit = l;
        current.push(*c);
    }
    if !current.is_empty() {
        spans.push(Span::styled(current, if current_lit { base.patch(mark) } else { base }));
    }
    spans
}

struct PreviewRegions {
    heading: Rect,
    hero: Rect,
    thumbs: Vec<Rect>,
    stats: Rect,
    copy: Rect,
    footer: Rect,
}
fn preview_inner(detail: Rect) -> Rect {
    detail
}
/// The preview, top to bottom: the name, the photo (16:9, as large as fits)
/// with numbered thumbnails under it when there is room, the figures, the
/// description and the photo keys. The gallery gives the photo every row
/// between the name and the figures. Without pictures, one line stands in.
fn preview_regions(inside: Rect, gallery: bool, pictures: bool, description: usize) -> PreviewRegions {
    let heading = Rect::new(inside.x, inside.y, inside.width, 2.min(inside.height));
    let roomy = !gallery && inside.height >= 24;
    let spacer = u16::from(!gallery && inside.height > 16);
    let copy_h = (description as u16).min(3).min(inside.height.saturating_sub(12) / 2);
    let footer = if gallery { Rect::default() } else { Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1.min(inside.height)) };
    if !pictures {
        // One line stands in for the photos; the rest moves up under it.
        let clip = |y: u16, h: u16| Rect::new(inside.x, y.min(inside.bottom()), inside.width, h.min(inside.bottom().saturating_sub(y + u16::from(!gallery))));
        let hero = clip(heading.bottom() + spacer, 1);
        let stats = clip(hero.bottom() + 1, 1);
        let copy = clip(stats.bottom() + 1, copy_h);
        return PreviewRegions { heading, hero, thumbs: vec![], stats, copy, footer };
    }
    // Bottom up: the keys, the description, the figures.
    let mut y = if gallery { inside.bottom() } else { footer.y };
    if roomy {
        y = y.saturating_sub(1);
    }
    y = y.saturating_sub(copy_h);
    let copy = Rect::new(inside.x, y.max(heading.bottom()), inside.width, copy_h);
    if copy_h > 0 && !gallery {
        y = y.saturating_sub(1);
    }
    y = y.saturating_sub(1).max(heading.bottom());
    let stats = Rect::new(inside.x, y, inside.width, 1.min(inside.bottom().saturating_sub(y)));
    let top = heading.bottom() + spacer;
    let available = y.saturating_sub(top + spacer);
    let (hero_h, strip_h) = if !gallery && available >= 18 {
        (available - 5, 5)
    } else {
        (available, 0)
    };
    let hero = Rect::new(inside.x, top, inside.width, hero_h);
    let thumbs = if strip_h > 0 {
        // Three 16:9 frames, centred as a group under the photo.
        let h = strip_h;
        let w = gallery::frame_width(h);
        let gap = 2;
        let total = w * 3 + gap * 2;
        let x = inside.x + inside.width.saturating_sub(total) / 2;
        (0..3).map(|i| Rect::new(x + i * (w + gap), hero.bottom(), w.min(inside.width), h)).collect()
    } else {
        vec![]
    };
    PreviewRegions { heading, hero, thumbs, stats, copy, footer }
}
fn description_lines(app: &App, width: u16) -> usize {
    let p = app.picker.as_ref();
    p.and_then(|p| p.selected_game())
        .map(|g| if g.description.trim().is_empty() { 0 } else { kit::wrap(&g.description.replace('\n', " "), width as usize, 3).len() })
        .unwrap_or(0)
}
fn preview(frame: &mut Frame, app: &App, t: Theme, detail: Rect) {
    let p = app.picker.as_ref().unwrap();
    let inside = preview_inner(detail);
    let active = app.palette.is_none() && !app.help;
    let Some(game) = p.selected_game() else {
        gallery::empty(frame, app, inside, t, active);
        return;
    };
    let (artwork, chosen, status) = {
        let images = app.images.borrow();
        (images.art.get(game.place_id).cloned(), images.art.picture, images.art.status(game.place_id).to_owned())
    };
    let count = artwork.as_ref().map(|a| a.pictures.len()).unwrap_or(0);
    let off = gallery::off_line(app, count);
    let r = preview_regions(inside, p.expanded_preview, off.is_none(), description_lines(app, inside.width));
    let shown = kit::name(&game.name);
    let mut name = vec![bold(kit::fit(&shown, inside.width.saturating_sub(2) as usize), t.text)];
    if game.verified && inside.width > shown.chars().count() as u16 + 4 {
        name.push(span(" ✓", t.accent_text));
    }
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(name),
            Line::from(span(if game.creator.is_empty() { format!("place {}", game.place_id) } else { game.creator.clone() }, t.muted)),
        ]),
        r.heading,
    );
    let selected = chosen.min(count.saturating_sub(1));
    if let Some(line) = off {
        put(frame, row(r.hero, 0), Line::from(span(kit::fit(&line, r.hero.width as usize), t.muted)));
    } else if r.hero.height > 2 {
        let image = artwork.as_ref().and_then(|a| a.pictures.get(selected)).cloned();
        let stage = gallery::stage(r.hero);
        let hero = gallery::frame(frame, stage, t.line_hi);
        if count > 0 {
            kit::title_right(frame, stage.right() - 1, stage.bottom() - 1, vec![span(format!("{} / {}", selected + 1, count), t.text)]);
        }
        let drawn = active
            && image.is_some_and(|image| {
                picture(app, frame, Slot::Hero, ImageKey::new(game.place_id.wrapping_mul(4) + selected as u64, 0, app.theme, hero), hero, t, || Source::Picture(image))
            });
        if !drawn {
            gallery::placeholder(frame, hero, t, if count > 0 { "preparing preview…" } else { &status });
        }
        if let Some(art) = &artwork {
            gallery::thumbnails(frame, app, t, &r.thumbs, game.place_id, &art.pictures, selected, active);
        }
    }
    if r.stats.height > 0 {
        let mut stats = vec![
            span("playing ", t.muted),
            span(game.players.map(kit::grouped).unwrap_or("—".into()), t.text),
            span(" · rating ", t.muted),
            span(game.approval.map(|v| format!("{v:.0}%")).unwrap_or("—".into()), t.text),
        ];
        if r.stats.width >= 46 {
            stats.extend([span(" · place ", t.muted), span(game.place_id.to_string(), t.text)]);
        }
        put(frame, r.stats, Line::from(kit::clip(stats, r.stats.width as usize)));
    }
    if r.copy.height > 0 {
        let lines: Vec<Line> = kit::wrap(&game.description.replace('\n', " "), r.copy.width as usize, r.copy.height as usize)
            .into_iter()
            .map(|l| Line::from(span(l, t.muted)))
            .collect();
        frame.render_widget(Paragraph::new(lines), r.copy);
    }
    put(frame, r.footer, Line::from(vec![span("ctrl+←/→", t.text), span(" photos · ", t.faint), span("f6", t.text), span(" expand", t.faint)]));
}
fn suggestion_rows(list: Rect) -> Vec<(Rect, &'static str)> {
    ["Natural Disaster Survival", "Obby", "Driving"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| (row(list, 2 + i as u16 * 2), name))
        .filter(|(r, _)| r.height > 0)
        .collect()
}

fn picker(frame: &mut Frame, app: &App, t: Theme) {
    let p = app.picker.as_ref().unwrap();
    let area = frame.area();
    let r = picker_rects(area, p.expanded_preview);
    let matches = p.matches();
    let plain = theme::plain(&t);
    let mut lines = Lines::new(r.outer);
    lines.rect(r.outer);
    if r.search_cell.height > 0 {
        lines.rect(r.search_cell);
    }
    for cell in [r.list_cell, r.detail_cell].into_iter().flatten() {
        lines.rect(cell);
    }
    lines.rect(r.action_cell);
    lines.render(frame.buffer_mut(), t.line);
    if r.search_cell.height > 0 && !app.help && app.palette.is_none() {
        kit::outline(frame.buffer_mut(), r.search_cell, t.accent);
    }
    dashboard::header(frame, app, r.heading, t, if p.expanded_preview { dashboard::Place::Gallery } else { dashboard::Place::Discover });
    let row_height = picker_row_height(area);
    let slots = (r.list.height / row_height).max(1) as usize;
    let start = selection_start(p.selected, slots);
    if let Some(cell) = r.list_cell {
        let title = if p.filtering { "filter" } else { "results" };
        let x = cell.x + 1;
        let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(title, t.text)]);
        if !matches.is_empty() && cell.width > 24 {
            let last = (start + slots).min(matches.len());
            kit::title(frame, x + used.saturating_sub(1), cell.y, cell.width.saturating_sub(used + 4), vec![span(format!("{}–{} of {}", start + 1, last, matches.len()), t.faint)]);
        }
    }
    if p.expanded_preview {
        // The full content area belongs to the gallery.
    } else if p.results.is_empty() {
        if let Some(id) = crate::search::place_id(&p.input.text) {
            frame.render_widget(
                Paragraph::new(vec![
                    Line::from(bold(format!("place {id}"), t.text)),
                    Line::from(""),
                    Line::from(span("Enter joins this place.", t.muted)),
                ]),
                inset(r.list, 0, 1),
            );
        } else {
            put(frame, row(r.list, 0), Line::from(span("suggested", t.faint)));
            for (rect, name) in suggestion_rows(r.list) {
                put(frame, rect, Line::from(vec![span("› ", t.accent_text), span(name, t.text)]));
            }
            if r.list.height > 8 {
                let lines: Vec<Line> = kit::wrap("Type above, or click a suggestion.", r.list.width as usize, 2).into_iter().map(|l| Line::from(span(l, t.muted))).collect();
                frame.render_widget(Paragraph::new(lines), Rect::new(r.list.x, r.list.y + 8, r.list.width, 2.min(r.list.height - 8)));
            }
        }
    } else if matches.is_empty() {
        frame.render_widget(
            Paragraph::new(vec![
                Line::from(bold("No matches in these results.", t.text)),
                Line::from(""),
                Line::from(span("Shorten the filter, or Tab to search Roblox.", t.muted)),
            ])
            .wrap(Wrap { trim: true }),
            inset(r.list, 0, 1),
        );
    } else {
        for (row_no, (index, filter_positions)) in matches.iter().enumerate().skip(start).take(slots) {
            let game = &p.results[*index];
            let selected = row_no == p.selected;
            let remote = crate::fuzzy::match_text(&game.name, &p.searched_for).map(|(_, pos)| pos).unwrap_or_default();
            let positions = if p.filtering { filter_positions } else { &remote };
            let y = r.list.y + ((row_no - start) * row_height as usize) as u16;
            let item_rows = row_height.min(2);
            let item = Rect::new(r.list.x.saturating_sub(1), y, r.list.width + 2, item_rows);
            if selected {
                fill(frame, item, t.select);
                if !plain {
                    for dy in 0..item_rows {
                        if let Some(cell) = frame.buffer_mut().cell_mut((item.x, y + dy)) {
                            cell.set_char('▎').set_fg(t.accent);
                        }
                    }
                }
            }
            let players = game.players.map(kit::grouped).unwrap_or("—".into());
            let name_w = r.list.width.saturating_sub(players.len() as u16 + 2) as usize;
            let (shown, map) = kit::plain(&game.name);
            let mapped: Vec<usize> = positions.iter().filter_map(|i| map.get(*i).copied().flatten()).collect();
            let name = kit::fit(&shown, name_w);
            let base = if selected { style(t.text).add_modifier(Modifier::BOLD) } else { style(t.body) };
            let content = Rect::new(r.list.x, y, r.list.width, 1);
            put(frame, content, Line::from(highlighted(&name, &mapped, t, base)));
            put_right(frame, content, Line::from(span(players, if game.players.is_some() { t.text } else { t.faint })));
            if item_rows >= 2 {
                let creator = if game.creator.is_empty() { "Roblox experience".to_owned() } else { game.creator.clone() };
                let mut sub = vec![span(kit::fit(&creator, r.list.width.saturating_sub(12) as usize), t.muted)];
                if game.verified {
                    sub.push(span(" ✓", t.accent_text));
                }
                let below = Rect::new(r.list.x, y + 1, r.list.width, 1);
                put(frame, below, Line::from(sub));
                put_right(frame, below, Line::from(span("playing", t.faint)));
            }
        }
        if matches.len() > slots {
            if let Some(cell) = r.list_cell {
                let track = Rect::new(cell.right() - 1, cell.y + 1, 1, cell.height.saturating_sub(2));
                let height = track.height as usize;
                let thumb = (height * slots / matches.len()).max(1);
                let offset = start * (height - thumb) / (matches.len() - slots).max(1);
                for y in offset..(offset + thumb).min(height) {
                    if let Some(c) = frame.buffer_mut().cell_mut((track.x, track.y + y as u16)) {
                        c.set_char('┃').set_fg(t.line_hi);
                    }
                }
            }
        }
    }
    if let Some(detail) = r.detail {
        if let Some(cell) = r.detail_cell {
            let title = if p.expanded_preview { "gallery" } else { "preview" };
            kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold(title, t.text)]);
        }
        preview(frame, app, t, detail);
    }
    if r.search_cell.height > 0 {
        let focused = !app.help && app.palette.is_none();
        let well = Rect::new(r.search_cell.x + 1, r.search_cell.y + 1, r.search_cell.width - 2, 1);
        fill(frame, well, t.well);
        let x = r.search_cell.x + 1;
        let used = kit::title(frame, x, r.search_cell.y, 20, vec![bold(if p.filtering { "filter" } else { "search" }, t.text)]);
        if r.search_cell.width >= 50 {
            kit::title(
                frame,
                x + used.saturating_sub(1),
                r.search_cell.y,
                40,
                vec![span(if p.filtering { "these results, on this device" } else { "roblox" }, t.muted)],
            );
            kit::title_right(
                frame,
                r.search_cell.right() - 1,
                r.search_cell.y,
                vec![span("tab", t.text), span(if p.filtering { " web search" } else { " filter results" }, t.muted)],
            );
        }
        put(frame, Rect::new(r.input.x, r.input.y, 2, 1), Line::from(span("› ", t.accent)));
        let field = Rect::new(r.input.x + 2, r.input.y, r.input.width.saturating_sub(2), 1);
        editor_text(
            frame,
            if p.filtering { &p.filter } else { &p.input },
            field,
            t,
            focused,
            false,
            if p.filtering { "type a few letters to narrow these results" } else { "game name, place ID, or Roblox link" },
        );
        let searched_error = p.results.is_empty() && !p.searched_for.is_empty() && !p.message.starts_with("No games found");
        let (status, color) = if let Some(feedback) = &p.feedback {
            (feedback.clone(), t.amber)
        } else if p.searching {
            (format!("{} searching Roblox…", spinner(app)), t.amber)
        } else if p.filtering {
            (format!("{} of {} results · the filter stays on this device", matches.len(), p.results.len()), t.muted)
        } else if let Some(id) = crate::search::place_id(&p.input.text).filter(|_| !p.results.is_empty()) {
            (format!("place {id} · Enter joins this place"), t.muted)
        } else if p.message == crate::app::Picker::default().message {
            ("names search as you type · place IDs and links join on Enter".to_owned(), t.muted)
        } else if searched_error || p.message.starts_with("Use a positive") {
            (p.message.clone(), t.red)
        } else {
            (p.message.clone(), t.muted)
        };
        put(frame, r.message, Line::from(span(kit::fit(&status, r.message.width as usize), color)));
    }
    // Actions.
    let ready = (p.input.text.trim() == p.searched_for && p.selected_game().is_some()) || crate::search::direct(&p.input.text).is_some();
    let none = p.filtering && matches.is_empty();
    let narrow = narrow(area);
    let label = if none {
        "no selection"
    } else if ready {
        if narrow { "enter  join →" } else { "enter  join this world →" }
    } else if narrow {
        "enter  search"
    } else {
        "enter  search →"
    };
    if none {
        frame.render_widget(Paragraph::new(label).alignment(Alignment::Center).style(style(t.muted).bg(t.raised)), r.button);
    } else {
        dashboard::button(frame, r.button, r.button, label, t, true);
    }
    let has_game = p.selected_game().is_some();
    let mut toggle = style(if has_game { t.text } else { t.faint }).bg(t.raised);
    if plain {
        toggle = toggle.add_modifier(Modifier::BOLD);
    }
    let toggle_label = match (p.expanded_preview, narrow) {
        (true, true) => "f6  back",
        (true, false) => "f6  back to results",
        (false, true) => "f6  gallery",
        (false, false) => "f6  expand preview",
    };
    frame.render_widget(Paragraph::new(toggle_label).alignment(Alignment::Center).style(toggle), r.toggle);
    let between = Rect::new(r.button.right() + 2, r.button.y, r.toggle.x.saturating_sub(r.button.right() + 4), 1);
    if between.width > 16 && ready {
        if let Some(name) = join_caption(p) {
            put(frame, between, Line::from(span(format!("joins {}", kit::fit(&name, between.width as usize - 6)), t.muted)));
        }
    }
    if narrow {
        hints(frame, r.footer, t, &[], &[("ctrl+k", "menu"), ("f1", "help"), ("esc", "back")]);
    } else {
        hints(
            frame,
            r.footer,
            t,
            &if p.expanded_preview {
                vec![("←/→", "photos"), ("↑↓", "games"), ("enter", "join")]
            } else {
                vec![("↑↓", "select"), ("tab", "filter"), ("ctrl+←/→", "photos"), ("ctrl+k", "actions")]
            },
            &if p.expanded_preview { vec![("f6/esc", "close preview")] } else { vec![("esc", "back")] },
        );
    }
}
/// What Enter joins, as the button's caption says it: a place ID or game
/// link in the search field before the selected result (as `picker_key`
/// decides), named by the result when it is that place.
fn join_caption(p: &crate::app::Picker) -> Option<String> {
    let selected = p.selected_game();
    match crate::search::place_id(&p.input.text) {
        Some(id) if selected.is_none_or(|g| g.place_id != id) => Some(format!("place {id}")),
        _ => selected.map(|g| kit::name(&g.name)),
    }
}
struct PaletteRects {
    outer: Rect,
    input: Rect,
    list: Rect,
    footer: Rect,
}
/// A card over the receded screen: 76 wide at most, full screen when narrow.
fn card_rect(area: Rect, height: u16) -> Rect {
    if narrow(area) {
        return area;
    }
    centered(area, 76.min(area.width.saturating_sub(4)), height.min(area.height.saturating_sub(2)))
}
fn palette_rects(area: Rect) -> PaletteRects {
    let outer = card_rect(area, 26);
    let inside = inset(outer, 2, 1);
    PaletteRects {
        outer,
        input: Rect::new(inside.x, inside.y + 1, inside.width, 1),
        list: Rect::new(inside.x, inside.y + 3, inside.width, inside.height.saturating_sub(5)),
        footer: Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1),
    }
}
/// A card on the raised colour with a one-cell shadow; with 16 colours or
/// none, an outline instead.
fn card(frame: &mut Frame, r: Rect, t: Theme, title: &str) {
    let area = frame.area();
    if !theme::plain(&t) && r != area {
        let shadow = Rect::new(r.x + 1, r.y + 1, r.width, r.height).intersection(area);
        fill(frame, shadow, t.shadow);
    }
    frame.render_widget(Clear, r);
    frame.render_widget(Block::default().style(style(t.text).bg(t.raised)), r);
    if theme::plain(&t) {
        let mut lines = Lines::new(r);
        lines.rect(r);
        lines.render(frame.buffer_mut(), t.line_hi);
    }
    let head = Rect::new(r.x + 2, r.y + 1, r.width.saturating_sub(4), 1);
    put(frame, head, Line::from(bold(title.to_owned(), t.text)));
    put_right(frame, head, Line::from(span("esc", t.faint)));
}
fn palette(frame: &mut Frame, app: &App, t: Theme) {
    let p = app.palette.as_ref().unwrap();
    let r = palette_rects(frame.area());
    card(frame, r.outer, t, "commands");
    fill(frame, Rect::new(r.input.x - 1, r.input.y, r.input.width + 2, 1), t.well);
    put(frame, Rect::new(r.input.x, r.input.y, 2, 1), Line::from(span("› ", t.accent)));
    editor_text(frame, &p.input, Rect::new(r.input.x + 2, r.input.y, r.input.width.saturating_sub(2), 1), t, true, false, "search, theme, export, leave…");
    let rows = actions::matching(&p.input.text);
    let slots = (r.list.height / 2).max(1) as usize;
    let start = selection_start(p.selected, slots);
    if rows.is_empty() {
        put(frame, row(r.list, 0), Line::from(span("No actions match. Try a shorter phrase.", t.muted)));
    }
    let plain = theme::plain(&t);
    for (n, index) in rows.iter().enumerate().skip(start).take(slots) {
        let item = &actions::ITEMS[*index];
        let active = n == p.selected;
        let y = r.list.y + ((n - start) * 2) as u16;
        let line = Rect::new(r.list.x, y, r.list.width, 1);
        if active {
            fill(frame, Rect::new(r.outer.x + 1, y, r.outer.width.saturating_sub(2), 1), t.select);
            if !plain {
                if let Some(cell) = frame.buffer_mut().cell_mut((r.outer.x + 1, y)) {
                    cell.set_char('▎').set_fg(t.accent);
                }
            }
        }
        let key_w = item.key.len() + 2;
        let room = (line.width as usize).saturating_sub(key_w);
        put(
            frame,
            line,
            Line::from(kit::clip(
                vec![
                    if active { bold(item.name, t.text) } else { span(item.name, t.body) },
                    span(format!("   {}", item.hint), if active { t.muted } else { t.faint }),
                ],
                room,
            )),
        );
        put_right(frame, line, Line::from(span(item.key.to_lowercase(), if active { t.accent_text } else { t.muted })));
    }
    // Whole hints only, dropped from the right (the card's corner says esc).
    let mut groups = vec![(rows.len().to_string(), " actions"), ("↑↓".into(), " navigate"), ("enter".into(), " select"), ("esc".into(), " close")];
    let width = |groups: &[(String, &str)]| groups.iter().map(|(k, l)| k.chars().count() + l.chars().count() + 3).sum::<usize>().saturating_sub(3);
    while groups.len() > 1 && width(&groups) > r.footer.width as usize {
        groups.pop();
    }
    let mut footer = Vec::new();
    for (i, (key, label)) in groups.into_iter().enumerate() {
        if i > 0 {
            footer.push(span(" · ", t.muted));
        }
        footer.push(span(key, t.text));
        footer.push(span(label, t.muted));
    }
    put(frame, r.footer, Line::from(kit::clip(footer, r.footer.width as usize)));
}
fn help(frame: &mut Frame, t: Theme) {
    let r = card_rect(frame.area(), 28);
    card(frame, r, t, "keys");
    let inside = inset(r, 2, 1);
    let inside = Rect::new(inside.x, inside.y + 2, inside.width, inside.height.saturating_sub(2));
    let key_w = if inside.width >= 60 { 19 } else { 16 };
    let width = inside.width as usize;
    let k = |keys: &'static str, what: &'static str| (0, Line::from(kit::clip(vec![span(format!("{keys:<key_w$}"), t.accent_text), span(what, t.body)], width)));
    // 0 always shows; 1 is spacing; 2 is commentary.
    let rows = vec![
        k("ctrl+k / ctrl+p", "searchable command menu"),
        k("f2", "find a game by name, ID, or link"),
        k("alt+1 / 2 / 3", "overview / console / network"),
        k("ctrl+t", "cycle themes: dark, light, terminal"),
        k("f8", "graph window: 30s / 2m / 10m"),
        k("ctrl+e", "activity filter: all / scripts / problems"),
        (1, Line::from("")),
        (0, Line::from(bold("writing luau", t.text))),
        k("enter", "run your source"),
        k("alt+enter", "newline; multiline paste waits for Enter"),
        k("↑ / ↓", "command history"),
        k("ctrl+u / ctrl+l", "clear input / clear activity"),
        k(":run PATH", "load a script file (up to 1 MiB)"),
        k(":status ID", "inspect a script job"),
        k(":save PATH", "export RAM measurements to a new CSV"),
        (1, Line::from("")),
        k("ctrl+d / ctrl+q", "leave / leave and quit"),
        (2, Line::from(kit::clip(vec![span("Search: Tab filters; F6 expands artwork; Esc returns.", t.faint)], width))),
        (2, Line::from(kit::clip(vec![span("RAM uses decimal MB; total includes the dashboard process.", t.faint)], width))),
    ];
    // Keep every key binding readable in a small terminal: drop the
    // commentary first, then the spacing.
    let room = inside.height.saturating_sub(1) as usize;
    let mut level = 3;
    while level > 1 && rows.iter().filter(|(p, _)| *p < level).count() > room {
        level -= 1;
    }
    let rows: Vec<Line> = rows.into_iter().filter(|(p, _)| *p < level).map(|(_, l)| l).collect();
    frame.render_widget(Paragraph::new(rows), Rect::new(inside.x, inside.y, inside.width, inside.height.saturating_sub(1)));
    put(
        frame,
        Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1),
        Line::from(vec![span("esc", t.text), span(" or ", t.muted), span("f1", t.text), span(" closes this guide", t.muted)]),
    );
}
pub enum Hit {
    Action(Action),
    Palette(usize),
    Game(usize),
    Picture(usize),
    Preview,
    Join,
    Query(String),
    Commands,
}
pub fn hit(app: &App, area: Rect, x: u16, y: u16) -> Option<Hit> {
    let at = ratatui::layout::Position::new(x, y);
    if app.help || area.width < MIN_W || area.height < MIN_H {
        return None;
    }
    if let Some(p) = &app.palette {
        let r = palette_rects(area);
        if r.list.contains(at) {
            let rows = actions::matching(&p.input.text);
            let start = selection_start(p.selected, (r.list.height / 2).max(1) as usize);
            return rows.get(start + (y - r.list.y) as usize / 2).map(|i| Hit::Palette(*i));
        }
        return None;
    }
    if let Some(p) = &app.picker {
        let r = picker_rects(area, p.expanded_preview);
        if let Some(detail) = r.detail {
            let inner = preview_inner(detail);
            if let Some(game) = p.selected_game() {
                let count = app.images.borrow().art.get(game.place_id).map(|a| a.pictures.len()).unwrap_or(0);
                let art = preview_regions(inner, p.expanded_preview, gallery::off_line(app, count).is_none(), description_lines(app, inner.width));
                for (index, slot) in art.thumbs.iter().enumerate().take(count) {
                    if slot.contains(at) {
                        return Some(Hit::Picture(index));
                    }
                }
            }
        }
        if r.toggle.contains(at) {
            return Some(Hit::Preview);
        }
        if r.button.contains(at) {
            return Some(Hit::Join);
        }
        if r.list.contains(at) {
            if p.results.is_empty() {
                return suggestion_rows(r.list).into_iter().find(|(rect, _)| rect.contains(at)).map(|(_, name)| Hit::Query(name.into()));
            }
            let row_height = picker_row_height(area);
            let start = selection_start(p.selected, (r.list.height / row_height).max(1) as usize);
            let index = start + (y - r.list.y) as usize / row_height as usize;
            if index < p.matches().len() {
                return Some(Hit::Game(index));
            }
        }
        return None;
    }
    let r = regions(area, app);
    if let Some(side) = r.sidebar {
        for (row, action) in dashboard::sidebar_rows(side) {
            if row.contains(at) {
                return Some(Hit::Action(action));
            }
        }
    }
    if let Some(cell) = r.welcome {
        for (rect, action) in dashboard::welcome_actions(dashboard::welcome_area(cell), dashboard::mark_shown(app, THEMES[app.theme])) {
            if rect.contains(at) {
                return Some(Hit::Action(action));
            }
        }
    }
    let tabs = tab_boxes(r.tabs);
    for (i, v) in [View::Overview, View::Console, View::Network].iter().enumerate() {
        if tabs[i].contains(at) {
            return Some(Hit::Action(Action::View(*v)));
        }
    }
    if tabs[4].contains(at) {
        return Some(Hit::Commands);
    }
    for graph in [r.chart, r.lower_left].into_iter().flatten() {
        if y == graph.y && x >= graph.right().saturating_sub(10) && x < graph.right() {
            return Some(Hit::Action(Action::Window));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{app::Sample, backend::Options};
    use ratatui::backend::TestBackend;
    fn text(terminal: &Terminal<TestBackend>) -> String {
        terminal.backend().buffer().content().iter().map(|c| c.symbol()).collect()
    }
    fn rows(terminal: &Terminal<TestBackend>) -> Vec<String> {
        let b = terminal.backend().buffer();
        (0..b.area.height).map(|y| (0..b.area.width).map(|x| b[(x, y)].symbol().to_owned()).collect()).collect()
    }
    /// Cells `x0..x1` of row `y`, as text.
    fn cells(terminal: &Terminal<TestBackend>, y: u16, x0: u16, x1: u16) -> String {
        let b = terminal.backend().buffer();
        (x0..x1).map(|x| b[(x, y)].symbol().to_owned()).collect()
    }
    fn render(app: &App, w: u16, h: u16) -> Terminal<TestBackend> {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, app)).unwrap();
        terminal
    }
    fn sandbox() -> App {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.target = Some(Target::Sandbox);
        app.telemetry = serde_json::json!({"phase":"sandbox","rss_bytes":51200000,"peak_sampled_rss_bytes":65000000,
            "total_rss_bytes":71000000,"elapsed_seconds":65.0,"luau_ready":true,"active_jobs":0,"vm_requests":7118,"pending_tasks":8});
        for i in 0..60 {
            app.samples.push_back(Sample { time: i as f64, client_bytes: 50_000_000 + i * 120_000, ui_bytes: 10_000_000, rtt_ms: None });
        }
        app
    }
    #[test]
    fn compact_help_keeps_commands_and_exit_visible() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.help = true;
        for (w, h) in [(80, 24), (68, 22), (50, 30)] {
            let text = text(&render(&app, w, h));
            for label in ["ctrl+k / ctrl+p", ":run PATH", ":save PATH", "ctrl+d / ctrl+q", "esc or f1 closes"] {
                assert!(text.contains(label), "missing {label} at {w}x{h}");
            }
        }
    }
    #[test]
    fn all_views_and_overlays_fit_supported_terminal_sizes() {
        let mut app = App::new(Options::default(), None);
        let sizes = [(220, 64), (200, 60), (140, 46), (130, 22), (120, 40), (110, 23), (110, 20), (100, 32), (90, 26), (80, 24), (72, 22), (68, 22), (60, 20), (50, 30), (44, 16), (30, 10), (1, 1)];
        for depth in [theme::Depth::True, theme::Depth::Ansi256, theme::Depth::Ansi16, theme::Depth::Mono] {
            theme::force(depth, depth == theme::Depth::Ansi16);
            for (w, h) in sizes {
                for view in [View::Overview, View::Console, View::Network] {
                    app.view = view;
                    for theme in 0..THEMES.len() {
                        app.theme = theme;
                        render(&app, w, h);
                    }
                }
            }
        }
        theme::force(theme::Depth::True, false);
        let mut app = sandbox();
        for (w, h) in sizes {
            for view in [View::Overview, View::Console, View::Network] {
                app.view = view;
                render(&app, w, h);
                app.palette = Some(crate::actions::Palette::default());
                render(&app, w, h);
                app.palette = None;
                app.help = true;
                render(&app, w, h);
                app.help = false;
            }
        }
        app.view = View::Overview;
        let shown = text(&render(&app, 140, 46));
        assert!(shown.contains("client"));
        assert!(shown.contains("dashboard"));
        assert!(shown.contains("memory"));
        assert!(shown.contains("budget 128 MB (auto, 10 MB buffer)"));
        app.ram_budget.observe(118_000_000);
        assert!(text(&render(&app, 140, 46)).contains("budget 138 MB (auto, 10 MB buffer)"));
    }
    #[test]
    fn compact_metrics_keep_values_and_units_readable() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.telemetry = serde_json::json!({"phase":"connected","rss_bytes":51200000,
            "peak_sampled_rss_bytes":65000000,"rtt_ms":42,"connected_seconds":65});
        for (w, h) in [(50, 30), (68, 22), (80, 24), (100, 32), (120, 40), (140, 46), (200, 60)] {
            let text = text(&render(&app, w, h));
            // Regular terminals draw the figure in numerals and keep the
            // exact value on the readout row.
            for value in ["51.2 MB", "65.0 MB", "42 ms", "00:01:05"] {
                assert!(text.contains(value), "missing {value} at {w}x{h}");
            }
        }
    }
    #[test]
    fn welcome_actions_sit_side_by_side_and_are_clickable() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        for (w, h) in [(50, 30), (68, 22), (80, 24), (120, 40), (140, 46), (200, 60)] {
            let area = Rect::new(0, 0, w, h);
            let text = text(&render(&app, w, h));
            assert!(text.contains("find a game"), "{w}x{h}");
            assert!(text.contains("try local sandbox"), "{w}x{h}");
            let body = regions(area, &app).welcome.unwrap();
            let actions = dashboard::welcome_actions(dashboard::welcome_area(body), dashboard::mark_shown(&app, THEMES[0]));
            if w >= 68 {
                assert_eq!(actions[0].0.y, actions[1].0.y, "side by side at {w}x{h}");
            }
            for (r, action) in actions {
                assert!(matches!(hit(&app, area, r.x + 2, r.y), Some(Hit::Action(a)) if a == action), "{w}x{h}");
            }
        }
    }
    #[test]
    fn the_idle_overview_draws_no_bridge() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        for (w, h) in [(80, 24), (120, 40), (200, 60)] {
            let r = regions(Rect::new(0, 0, w, h), &app);
            assert!(r.bridge_cell.is_none() && r.welcome.is_some(), "{w}x{h}");
            let text = text(&render(&app, w, h));
            assert!(!text.contains("worker time") && !text.contains("peak") && !text.contains("sampled"), "{w}x{h}");
        }
    }
    #[test]
    fn the_chart_keeps_four_rows_with_a_full_editor() {
        let mut app = sandbox();
        app.input.set("local a = 1\nlocal b = 2\nlocal c = 3\nprint(a, b, c)".into());
        for (w, h) in [(80, 24), (110, 23), (72, 22), (68, 16), (130, 22), (44, 16)] {
            for view in [View::Overview, View::Network] {
                app.view = view;
                let r = regions(Rect::new(0, 0, w, h), &app);
                let chart = inner(r.chart.unwrap());
                let plot = chart.height - if chart.height >= 11 { 2 } else { 1 } - u16::from(chart.height >= 6);
                let floor = if w < 68 { 5 } else { 4 };
                assert!(plot >= floor, "{view:?} chart {plot} rows at {w}x{h}");
                assert!(inner(r.input_cell).height >= 1, "{w}x{h}");
            }
        }
    }
    #[test]
    fn discover_rows_and_expanded_gallery_keep_click_targets_in_bounds() {
        let mut app = App::new(Options::default(), None);
        app.picker.as_mut().unwrap().results = (1..=20).map(|n| crate::search::direct(&n.to_string()).unwrap()).collect();
        for (w, h) in [(50, 30), (68, 22), (80, 24), (100, 32), (110, 20), (140, 46), (200, 60)] {
            for expanded in [false, true] {
                app.picker.as_mut().unwrap().expanded_preview = expanded;
                let area = Rect::new(0, 0, w, h);
                let r = picker_rects(area, expanded);
                render(&app, w, h);
                assert!(matches!(hit(&app, area, r.toggle.x + 1, r.toggle.y), Some(Hit::Preview)), "{w}x{h}");
                assert!(matches!(hit(&app, area, r.button.x + 1, r.button.y), Some(Hit::Join)), "{w}x{h}");
                for rect in [r.button, r.toggle] {
                    assert!(rect.height == 1 && rect.bottom() <= r.outer.bottom(), "{w}x{h}");
                }
                if expanded {
                    assert!(r.list.is_empty());
                    assert!(r.detail.is_some());
                    assert!(r.input.is_empty());
                } else {
                    let row = picker_row_height(area);
                    assert!(matches!(hit(&app, area, r.list.x + 1, r.list.y + row), Some(Hit::Game(1))), "{w}x{h}");
                }
                if let Some(detail) = r.detail {
                    let inner = preview_inner(detail);
                    let preview = preview_regions(inner, expanded, true, 3);
                    for rect in [preview.heading, preview.hero, preview.stats, preview.copy, preview.footer] {
                        assert!(rect.bottom() <= inner.bottom(), "preview overflows {w}x{h}");
                    }
                }
            }
        }
    }
    #[test]
    fn the_gallery_photo_uses_the_rows_between_title_and_figures() {
        for (w, h, rows) in [(80u16, 24u16, 11u16), (120, 40, 24)] {
            let r = picker_rects(Rect::new(0, 0, w, h), true);
            let p = preview_regions(r.detail.unwrap(), true, true, 1);
            let stage = gallery::stage(p.hero);
            assert!(stage.height - 2 >= rows, "photo {} rows at {w}x{h}", stage.height - 2);
            assert_eq!(p.hero.y, p.heading.bottom(), "no spacer under the title");
        }
    }
    #[test]
    fn suggestions_are_clickable_where_they_are_drawn() {
        let app = App::new(Options::default(), None);
        for (w, h) in [(50, 30), (80, 24), (140, 46)] {
            let area = Rect::new(0, 0, w, h);
            let r = picker_rects(area, false);
            let shown = text(&render(&app, w, h));
            for (rect, name) in suggestion_rows(r.list) {
                assert!(shown.contains(name));
                assert!(matches!(hit(&app, area, rect.x + 3, rect.y), Some(Hit::Query(q)) if q == name));
            }
        }
    }
    #[test]
    fn pointer_targets_follow_the_same_layout_as_rendering() {
        let mut app = sandbox();
        let area = Rect::new(0, 0, 140, 46);
        let r = regions(area, &app);
        let (row, _) = dashboard::sidebar_rows(r.sidebar.unwrap()).into_iter().find(|(_, a)| *a == Action::View(View::Console)).unwrap();
        assert!(matches!(hit(&app, area, row.x + 1, row.y), Some(Hit::Action(Action::View(View::Console)))));
        let tabs = tab_boxes(r.tabs);
        assert!(matches!(hit(&app, area, tabs[1].x + 2, tabs[1].y), Some(Hit::Action(Action::View(View::Console)))));
        assert!(matches!(hit(&app, area, tabs[4].x + 2, tabs[4].y), Some(Hit::Commands)));
        let chart = r.chart.unwrap();
        assert!(matches!(hit(&app, area, chart.right() - 3, chart.y), Some(Hit::Action(Action::Window))));
        let shown = rows(&render(&app, 140, 46));
        assert!(shown[chart.y as usize].contains("2m f8"));
        app.palette = Some(crate::actions::Palette::default());
        let p = palette_rects(area);
        assert!(matches!(hit(&app, area, p.list.x + 2, p.list.y), Some(Hit::Palette(0))));
    }
    #[test]
    fn module_borders_join_into_one_grid_with_rounded_corners() {
        let app = sandbox();
        for (w, h) in [(80, 24), (120, 40), (200, 60)] {
            let terminal = render(&app, w, h);
            let shown = text(&terminal);
            assert!(shown.contains('├') && shown.contains('┤') && shown.contains('┴'), "{w}x{h}");
            assert!(shown.contains('╭') && shown.contains('╯'), "rounded corners at {w}x{h}");
            assert!(!shown.contains('┌') && !shown.contains('┘'), "square corners at {w}x{h}");
            let rows = rows(&terminal);
            assert!(
                rows.iter().all(|r| !r.contains("││") && !r.contains("╮╭") && !r.contains("╯╰")),
                "doubled borders at {w}x{h}:\n{}",
                rows.join("\n")
            );
        }
    }
    fn styled(app: &App, w: u16, h: u16, depth: theme::Depth) -> ratatui::buffer::Buffer {
        theme::force(depth, false);
        let terminal = render(app, w, h);
        theme::force(theme::Depth::True, false);
        terminal.backend().buffer().clone()
    }
    #[test]
    fn each_colour_depth_emits_only_its_own_colours() {
        let mut app = sandbox();
        app.palette = Some(crate::actions::Palette::default());
        for view in [View::Overview, View::Console, View::Network] {
            app.view = view;
            for theme in 0..THEMES.len() {
                app.theme = theme;
                let b256 = styled(&app, 120, 40, theme::Depth::Ansi256);
                assert!(b256.content.iter().all(|c| !matches!(c.fg, Color::Rgb(..)) && !matches!(c.bg, Color::Rgb(..))), "RGB in 256 colours");
                let b16 = styled(&app, 120, 40, theme::Depth::Ansi16);
                assert!(
                    b16.content.iter().all(|c| !matches!(c.fg, Color::Rgb(..) | Color::Indexed(_)) && !matches!(c.bg, Color::Rgb(..) | Color::Indexed(_))),
                    "256 or RGB colours in 16"
                );
                for c in &b16.content {
                    assert!(!matches!(c.fg, Color::LightYellow | Color::Gray | Color::White), "ANSI 11 or 7 as text");
                }
                let mono = styled(&app, 120, 40, theme::Depth::Mono);
                assert!(mono.content.iter().all(|c| c.fg == Color::Reset && c.bg == Color::Reset), "colour under NO_COLOR");
            }
        }
    }
    #[test]
    fn without_colour_the_selected_row_is_reversed_and_has_no_bar() {
        let mut app = App::new(Options::default(), None);
        app.picker.as_mut().unwrap().results = (1..=5).map(|n| crate::search::direct(&n.to_string()).unwrap()).collect();
        for depth in [theme::Depth::Ansi16, theme::Depth::Mono] {
            let b = styled(&app, 120, 40, depth);
            let r = picker_rects(Rect::new(0, 0, 120, 40), false);
            let cell = &b[(r.list.x + 1, r.list.y)];
            assert!(cell.modifier.contains(Modifier::REVERSED), "{depth:?}");
            assert_ne!(b[(r.list.x - 1, r.list.y)].symbol(), "▎", "{depth:?}");
        }
        let b = styled(&app, 120, 40, theme::Depth::True);
        let r = picker_rects(Rect::new(0, 0, 120, 40), false);
        assert_eq!(b[(r.list.x - 1, r.list.y)].symbol(), "▎");
        assert_eq!(b[(r.list.x + 1, r.list.y)].bg, THEMES[0].select);
    }
    #[test]
    fn activity_never_starts_with_an_orphaned_continuation() {
        let mut app = sandbox();
        app.logs.clear();
        for i in 0..30 {
            let text = if i % 3 == 0 { "a long line ".repeat(30) } else { format!("short line {i}") };
            app.log("info", &text);
        }
        for (w, h) in [(80, 24), (120, 40), (68, 22)] {
            let terminal = render(&app, w, h);
            let r = regions(Rect::new(0, 0, w, h), &app);
            let inside = inner(r.log.unwrap());
            let first = cells(&terminal, inside.y, inside.x, inside.x + 8);
            assert!(first.starts_with("00:"), "starts mid-entry at {w}x{h}: {first:?}");
        }
        // The newest entry alone taller than the panel shows its first rows.
        app.log("error", &"the bridge is out ".repeat(80));
        let terminal = render(&app, 80, 24);
        let r = regions(Rect::new(0, 0, 80, 24), &app);
        let inside = inner(r.log.unwrap());
        assert!(cells(&terminal, inside.y, inside.x, inside.right()).starts_with("00:"));
        let last = cells(&terminal, inside.bottom() - 1, inside.x, inside.right());
        assert!(last.trim_end().ends_with('…'), "{last:?}");
    }
    #[test]
    fn without_pictures_the_preview_has_no_frame() {
        let mut app = App::new(Options::default(), None);
        let mut game = crate::search::direct("189707").unwrap();
        game.name = "Natural Disaster Survival".into();
        app.picker.as_mut().unwrap().results = vec![game];
        app.picker.as_mut().unwrap().searched_for = String::new();
        let terminal = render(&app, 120, 40);
        let r = picker_rects(Rect::new(0, 0, 120, 40), false);
        let detail = r.detail.unwrap();
        let body: String = (detail.y + 2..detail.bottom()).map(|y| cells(&terminal, y, detail.x, detail.right()) + "\n").collect();
        assert!(!body.contains('╭') && !body.contains('│'), "a frame without pictures:\n{body}");
        assert!(body.contains("pictures are off"));
    }
    #[test]
    fn cards_recede_what_is_behind_them() {
        let mut app = sandbox();
        app.palette = Some(crate::actions::Palette::default());
        let b = styled(&app, 120, 40, theme::Depth::True);
        let t = THEMES[0];
        // The header's wordmark, behind the card, is now faint on the canvas.
        assert_eq!(b[(1, 0)].fg, t.faint);
        assert!(!b[(1, 0)].modifier.contains(Modifier::BOLD));
        let p = palette_rects(Rect::new(0, 0, 120, 40));
        assert_eq!(b[(p.outer.x + 4, p.outer.y + 1)].bg, t.raised);
        assert_eq!(b[(p.outer.x + 4, p.list.y)].bg, t.select);
        assert_eq!(b[(p.outer.right(), p.outer.bottom())].bg, t.shadow);
        let mono = styled(&app, 120, 40, theme::Depth::Mono);
        assert!(mono[(1, 0)].modifier.contains(Modifier::DIM));
    }
    #[test]
    fn the_join_caption_names_the_place_enter_will_join() {
        let mut app = App::new(Options::default(), None);
        let mut nds = crate::search::direct("189707").unwrap();
        nds.name = "Natural Disaster Survival".into();
        let p = app.picker.as_mut().unwrap();
        p.results = vec![nds, crate::search::direct("2201").unwrap()];
        p.searched_for = "natural disaster".into();
        p.input.set("natural disaster".into());
        assert!(text(&render(&app, 120, 40)).contains("joins Natural Disaster Survival"));
        // A place ID typed over the results: Enter joins it, not the selection.
        app.picker.as_mut().unwrap().input.set("606849621".into());
        let shown = text(&render(&app, 120, 40));
        assert!(shown.contains("joins place 606849621"), "{shown}");
        assert!(shown.contains("place 606849621 · Enter joins this place"), "{shown}");
        assert!(!shown.contains("joins Natural Disaster Survival"));
        // A link to the selected result names it.
        app.picker.as_mut().unwrap().input.set("https://www.roblox.com/games/189707/Natural-Disaster-Survival".into());
        assert!(text(&render(&app, 120, 40)).contains("joins Natural Disaster Survival"));
    }
    #[test]
    fn readouts_keep_their_context_whole_and_gauge_their_own_figure() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.target = Some(Target::Game(crate::search::direct("189707").unwrap()));
        app.telemetry = serde_json::json!({"phase":"connected","rss_bytes":134_900_000,"peak_sampled_rss_bytes":137_500_000,
            "total_rss_bytes":158_300_000,"ram_budget_bytes":178_000_000,"rtt_ms":13.0,"connected_seconds":26.0,"luau_ready":true});
        for i in 0..30 {
            app.samples.push_back(Sample { time: i as f64, client_bytes: 134_900_000, ui_bytes: 23_400_000, rtt_ms: Some(11. + (i % 4) as f64) });
        }
        for (w, h) in [(100, 30), (120, 40), (200, 60)] {
            let bridge = rows(&render(&app, w, h))[1..10].join("\n");
            assert!(!bridge.contains('…'), "{w}x{h}:\n{bridge}");
            for value in ["134.9 MB  total 158", "137.5 MB  highest", "13 ms  range 11–14"] {
                assert!(bridge.contains(value), "{value} at {w}x{h}:\n{bridge}");
            }
            // Each gauge measures the figure above it: 134.9 and 137.5 of 178.
            assert!(bridge.contains("76%") && bridge.contains("77%"), "{w}x{h}:\n{bridge}");
        }
    }
    #[test]
    fn welcome_buttons_answer_clicks_anywhere_they_are_drawn() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        let area = Rect::new(0, 0, 120, 40);
        let terminal = render(&app, 120, 40);
        let body = regions(area, &app).welcome.unwrap();
        for (r, action) in dashboard::welcome_actions(dashboard::welcome_area(body), dashboard::mark_shown(&app, THEMES[0])) {
            assert_eq!(r.height, 3);
            for y in r.top()..r.bottom() {
                for x in r.left()..r.right() {
                    assert!(matches!(hit(&app, area, x, y), Some(Hit::Action(a)) if a == action), "{x},{y}");
                }
            }
            let b = terminal.backend().buffer();
            assert_ne!(b[(r.x + 1, r.y)].symbol(), " ", "the button's top row is drawn");
            assert_ne!(b[(r.x + 1, r.bottom() - 1)].symbol(), " ", "the button's bottom row is drawn");
        }
    }
    #[test]
    fn the_sandbox_says_it_has_no_transport_instead_of_waiting_for_it() {
        let mut app = sandbox();
        app.view = View::Network;
        let shown = text(&render(&app, 120, 40));
        assert!(shown.contains("no transport in the offline sandbox"));
        assert!(!shown.contains("measurements yet"));
    }
    #[test]
    fn the_palette_footer_drops_whole_hints() {
        let mut app = sandbox();
        app.palette = Some(crate::actions::Palette::default());
        for (w, h) in [(50, 30), (80, 24), (120, 40)] {
            let terminal = render(&app, w, h);
            let r = palette_rects(Rect::new(0, 0, w, h));
            let footer = cells(&terminal, r.footer.y, r.footer.x, r.footer.right());
            assert!(!footer.contains('…'), "{w}x{h}: {footer}");
            assert!(footer.contains("16 actions"), "{w}x{h}: {footer}");
        }
    }
}

#[cfg(test)]
#[path = "ui/preview_tests.rs"]
mod preview_tests;
#[cfg(test)]
#[path = "ui/snapshots.rs"]
mod snapshots;
