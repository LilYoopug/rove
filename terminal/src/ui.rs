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
    layout::{Alignment, Constraint, Layout, Rect},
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
    let w = w.min(r.width.saturating_sub(4));
    let h = h.min(r.height.saturating_sub(2));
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
fn pending(app: &App) -> bool {
    !matches!(phase(app), "connected" | "sandbox" | "error" | "idle" | "ended")
}
fn phase_color(app: &App, t: Theme) -> Color {
    match phase(app) {
        "connected" | "sandbox" => t.green,
        "error" => t.red,
        "idle" | "ended" => t.faint,
        _ => t.amber,
    }
}
fn spinner(app: &App) -> &'static str {
    ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"][(app.started.elapsed().as_millis() / 110) as usize % 10]
}
/// `● CONNECTED`, with a spinner while a join is under way.
fn status_spans(app: &App, t: Theme) -> Vec<Span<'static>> {
    let color = phase_color(app, t);
    let glyph = if pending(app) {
        spinner(app)
    } else if matches!(phase(app), "idle" | "ended") {
        "○"
    } else {
        "●"
    };
    vec![span(format!("{glyph} "), color), bold(phase(app).to_uppercase(), color)]
}
fn workspace_visible(app: &App) -> bool {
    app.picker.is_none() && app.palette.is_none() && !app.help
}

thread_local! {
    /// Cells holding pictures this frame; colour adaptation leaves them alone.
    static PICTURES: RefCell<Vec<Rect>> = const { RefCell::new(Vec::new()) };
}
/// Draw a picture into `area` and remember it. Terminals with 16 colours or
/// NO_COLOR get no pictures.
fn picture(app: &App, frame: &mut Frame, slot: Slot, key: ImageKey, area: Rect, t: Theme, source: impl FnOnce() -> Source) -> bool {
    if !theme::pictures() || area.is_empty() {
        return false;
    }
    let drawn = app.images.borrow_mut().draw(frame, slot, key, area, t, source);
    if drawn {
        PICTURES.with(|p| p.borrow_mut().push(area));
    }
    drawn
}
fn draw_mark(frame: &mut Frame, app: &App, slot: Slot, area: Rect, t: Theme) -> bool {
    picture(app, frame, slot, ImageKey::new(0, 0, app.theme, area), area, t, || Source::Mark)
}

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
    sidebar: Option<Rect>,
    side_cell: Option<Rect>,
    tabs: Rect,
    metrics: Rect,
    metrics_cell: Rect,
    body: Rect,
    input_cell: Rect,
    console_cell: Option<Rect>,
    footer: Rect,
}
fn metrics_height(area: Rect, app: &App) -> u16 {
    if app.view == View::Console {
        1
    } else if area.height >= 40 {
        6
    } else if area.height >= 26 {
        3
    } else {
        2
    }
}
fn regions(area: Rect, app: &App) -> Regions {
    let c = chrome(area);
    let f = c.frame;
    let side = area.width >= 140 && f.height >= 26;
    let side_w = 26;
    let work_x = if side { f.x + side_w + 1 } else { f.x };
    let work = Rect::new(work_x, f.y, f.right().saturating_sub(work_x), f.height);
    let lines = app.input.text.lines().count().max(1) as u16;
    let wide = app.view == View::Overview && area.width >= 180 && area.height >= 40;
    let input_h = if app.view == View::Console || wide {
        (lines + 1).clamp(5, 10)
    } else if area.height >= 30 {
        lines.clamp(2, 6)
    } else {
        lines.clamp(1, 4).max(2)
    };
    let mh = metrics_height(area, app);
    let metrics_cell = if mh > 0 {
        Rect::new(work.x, work.y, work.width, mh + 2)
    } else {
        Rect::new(work.x, work.y, work.width, 0)
    };
    let body_y = if mh > 0 { metrics_cell.bottom() - 1 } else { work.y };
    let input_y = work.bottom().saturating_sub(input_h + 2);
    let (body, input_cell, console_cell) = if wide {
        let console_w = (work.width * 38 / 100).max(48);
        let split = work.right().saturating_sub(console_w);
        (
            Rect::new(work.x, body_y, split - work.x + 1, work.bottom().saturating_sub(body_y)),
            Rect::new(split, input_y, work.right() - split, input_h + 2),
            Some(Rect::new(split, body_y, work.right() - split, input_y - body_y + 1)),
        )
    } else {
        (
            Rect::new(work.x, body_y, work.width, input_y.saturating_sub(body_y) + 1),
            Rect::new(work.x, input_y, work.width, input_h + 2),
            None,
        )
    };
    let side_cell = side.then(|| Rect::new(f.x, f.y, side_w + 2, f.height));
    Regions {
        header: c.header,
        frame: f,
        sidebar: side_cell.map(inner),
        side_cell,
        tabs: Rect::new(work.x, work.y, work.width, 1.min(work.height)),
        metrics: if mh > 0 { inner(metrics_cell) } else { Rect::new(work.x, work.y, work.width, 0) },
        metrics_cell,
        body,
        input_cell,
        console_cell,
        footer: c.footer,
    }
}
/// The overview body: the memory chart over the activity log, with a session
/// column on the right when there is room. Wide terminals move the log into
/// the console column and put latency beside the session.
struct Overview {
    memory: Rect,
    side: Option<Rect>,
    lower_left: Option<Rect>,
    log: Option<Rect>,
}
fn overview(body: Rect, wide: bool) -> Overview {
    if wide {
        let split = body.y + body.height * 56 / 100;
        let lower = Rect::new(body.x, split, body.width, body.bottom() - split);
        let half = body.x + body.width / 2;
        return Overview {
            memory: Rect::new(body.x, body.y, body.width, split - body.y + 1),
            side: Some(Rect::new(half, split, body.right() - half, lower.height)),
            lower_left: Some(Rect::new(body.x, split, half - body.x + 1, lower.height)),
            log: None,
        };
    }
    let share = if body.height < 24 { 64 } else { 58 };
    let split = body.y + (body.height * share / 100).max(7).min(body.height.saturating_sub(4));
    let top = Rect::new(body.x, body.y, body.width, split - body.y + 1);
    let log = Rect::new(body.x, split, body.width, body.bottom().saturating_sub(split));
    if body.width >= 96 {
        let side_w = (body.width * 34 / 100).clamp(32, 52);
        let x = body.right() - side_w;
        Overview {
            memory: Rect::new(body.x, top.y, x - body.x + 1, top.height),
            side: Some(Rect::new(x, top.y, side_w, top.height)),
            lower_left: None,
            log: Some(log),
        }
    } else {
        Overview { memory: top, side: None, lower_left: None, log: Some(log) }
    }
}
fn network_cells(body: Rect) -> (Rect, Rect) {
    let split = body.y + (body.height * 58 / 100).max(7).min(body.height.saturating_sub(4));
    (
        Rect::new(body.x, body.y, body.width, split - body.y + 1),
        Rect::new(body.x, split, body.width, body.bottom().saturating_sub(split)),
    )
}
fn is_wide(r: &Regions) -> bool {
    r.console_cell.is_some()
}

pub fn draw(frame: &mut Frame, app: &App) {
    PICTURES.with(|p| p.borrow_mut().clear());
    let t = THEMES[app.theme];
    let area = frame.area();
    frame.render_widget(Block::default().style(style(t.text).bg(t.bg)), area);
    if area.width < 68 || area.height < 22 {
        too_small(frame, area, t);
    } else if app.picker.is_some() {
        picker(frame, app, t);
        if app.palette.is_some() || app.help {
            dim(frame, t);
            if app.palette.is_some() {
                palette(frame, app, t);
            }
            if app.help {
                help(frame, t);
            }
        }
    } else {
        workspace(frame, app, t);
        if app.palette.is_some() || app.help {
            dim(frame, t);
        }
        if app.palette.is_some() {
            palette(frame, app, t);
        }
        if app.help {
            help(frame, t);
        }
    }
    let keep = PICTURES.with(|p| p.borrow().clone());
    theme::adapt(frame.buffer_mut(), &t, &keep);
}
fn too_small(frame: &mut Frame, area: Rect, t: Theme) {
    let r = centered(area, 40, 5);
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(bold("rove", t.accent_text)),
            Line::from(""),
            Line::from(vec![span("needs ", t.muted), bold("68 × 22", t.text), span(format!(" · now {} × {}", area.width, area.height), t.muted)]),
            Line::from(span("Ctrl+Q quits.", t.faint)),
        ])
        .alignment(Alignment::Center)
        .wrap(Wrap { trim: true }),
        r,
    );
}
fn dim(frame: &mut Frame, t: Theme) {
    PICTURES.with(|p| p.borrow_mut().clear());
    for cell in &mut frame.buffer_mut().content {
        cell.fg = t.line_hi;
        cell.bg = t.bg;
        cell.modifier = Modifier::empty();
    }
}
fn workspace(frame: &mut Frame, app: &App, t: Theme) {
    let r = regions(frame.area(), app);
    let wide = is_wide(&r);
    let mut lines = Lines::new(r.frame);
    lines.rect(r.frame);
    if let Some(cell) = r.side_cell {
        lines.rect(cell);
    }
    if r.metrics_cell.height > 0 {
        lines.rect(r.metrics_cell);
        for x in dashboard::channel_dividers(r.metrics, app) {
            lines.vline(x, r.metrics_cell.y, r.metrics_cell.bottom() - 1);
        }
    }
    lines.rect(r.input_cell);
    if let Some(cell) = r.console_cell {
        lines.rect(cell);
    }
    let body_cells: Vec<Rect> = match app.view {
        View::Overview if dashboard::is_welcome(app) => vec![r.body],
        View::Overview => {
            let o = overview(r.body, wide);
            [Some(o.memory), o.side, o.lower_left, o.log].into_iter().flatten().collect()
        }
        View::Console => vec![r.body],
        View::Network => {
            let (a, b) = network_cells(r.body);
            vec![a, b]
        }
    };
    for cell in &body_cells {
        lines.rect(*cell);
    }
    lines.render(frame.buffer_mut(), t.line);
    dashboard::header(frame, app, r.header, t);
    if let (Some(side), Some(cell)) = (r.sidebar, r.side_cell) {
        dashboard::sidebar(frame, app, side, cell, t);
    }
    tabs(frame, app, r.tabs, t);
    if r.metrics.height > 0 {
        dashboard::metrics(frame, app, r.metrics, t);
    }
    match app.view {
        View::Overview if dashboard::is_welcome(app) => dashboard::welcome(frame, app, r.body, t),
        View::Overview => {
            let o = overview(r.body, wide);
            plot(frame, app, o.memory, t, false);
            if let Some(cell) = o.lower_left {
                plot(frame, app, cell, t, true);
            }
            if let Some(cell) = o.side {
                dashboard::session_card(frame, app, cell, t);
            }
            if let Some(cell) = o.log {
                logs(frame, app, cell, t);
            }
        }
        View::Console => logs(frame, app, r.body, t),
        View::Network => {
            let (graph, details) = network_cells(r.body);
            plot(frame, app, graph, t, true);
            dashboard::network_details(frame, app, details, t);
        }
    }
    if let Some(cell) = r.console_cell {
        logs(frame, app, cell, t);
    }
    editor_module(
        frame,
        &app.input,
        r.input_cell,
        t,
        workspace_visible(app),
        app.telemetry["luau_ready"] == true,
    );
    footer(frame, app, r.footer, t);
}
fn tab_boxes(r: Rect) -> Vec<Rect> {
    let mut x = r.x + 2;
    let mut boxes = Vec::new();
    for label in ["1 OVERVIEW", "2 CONSOLE", "3 NETWORK"] {
        let w = label.len() as u16 + 2;
        boxes.push(Rect::new(x.min(r.right()), r.y, w.min(r.right().saturating_sub(x)), 1));
        x += w + 1;
    }
    boxes.push(Rect::new(x.min(r.right()), r.y, r.right().saturating_sub(x + 20), 1));
    let commands = 18.min(r.width);
    boxes.push(Rect::new(r.right().saturating_sub(commands + 2), r.y, commands, 1));
    boxes
}
fn tabs(frame: &mut Frame, app: &App, r: Rect, t: Theme) {
    let boxes = tab_boxes(r);
    for (i, v) in [View::Overview, View::Console, View::Network].iter().enumerate() {
        let b = boxes[i];
        let active = *v == app.view;
        let label = format!(" {} {} ", i + 1, v.label().to_uppercase());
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
    if r.width >= 64 {
        put_right(frame, boxes[4], Line::from(vec![span(" ctrl+k ", t.faint), span("COMMANDS ", t.muted)]));
    }
}

/// A strip chart module: memory (the client as an area, client + dashboard
/// as a dotted line above it, the budget as a guide) or transport latency.
fn plot(frame: &mut Frame, app: &App, cell: Rect, t: Theme, network: bool) {
    let inside = inner(cell);
    let mut x = cell.x + 1;
    let label = if network { "LATENCY" } else { "MEMORY" };
    x += kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(label, t.text)]);
    if cell.width >= 40 {
        let legend = if network {
            vec![span("■ ", t.accent), span("rtt", t.muted)]
        } else {
            vec![span("■ ", t.accent), span("client", t.muted), span("  ⠒⠒ ", t.muted), span("client + dashboard", t.muted)]
        };
        kit::title(frame, x, cell.y, cell.right().saturating_sub(x + 14), legend);
    }
    if cell.width >= 30 {
        kit::title_right(
            frame,
            cell.right() - 1,
            cell.y,
            vec![span(["30s", "2m", "10m"][app.graph_window], t.text), span(" f8", t.faint)],
        );
    }
    if inside.height < 3 || inside.width < 12 {
        return;
    }
    let summary_rows = if inside.height >= 8 { 2 } else { 1 };
    let axis = u16::from(inside.height >= 5);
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
        let message = if network {
            "no transport measurements yet"
        } else {
            "waiting for the first sample"
        };
        let y = plot_area.y + plot_area.height / 2;
        let text = kit::fit(message, plot_area.width.saturating_sub(4) as usize);
        let w = text.chars().count() as u16 + 2;
        let r = Rect::new(plot_area.x + plot_area.width.saturating_sub(w) / 2, y, w.min(plot_area.width), 1);
        fill(frame, r, t.bg);
        frame.render_widget(Paragraph::new(span(text, t.muted)).alignment(Alignment::Center), r);
    } else if !network && budget < upper && plot_area.width > 24 {
        let y = plot_area.y + crate::graph::row_of(budget, upper, chart_h);
        put_right(
            frame,
            Rect::new(plot_area.x, y, plot_area.width, 1),
            Line::from(vec![span(" budget ", t.amber), span(format!("{budget:.0} "), t.amber)]),
        );
    }
    if axis == 1 {
        let span_s = if a.is_empty() { period } else { end - start };
        let ticks = [
            (ago(span_s), Alignment::Left),
            (ago(span_s / 2.), Alignment::Center),
            ("now".to_owned(), Alignment::Right),
        ];
        let y = plot_area.bottom();
        for (label, align) in ticks {
            frame.render_widget(
                Paragraph::new(span(label, t.faint)).alignment(align),
                Rect::new(plot_area.x, y, plot_area.width, 1),
            );
        }
    }
    let unit = if network { "ms" } else { "MB" };
    let values: Vec<f64> = a.iter().map(|(_, v)| *v).collect();
    let fmt = |v: Option<f64>| v.map(|v| if network { format!("{v:.0}") } else { format!("{v:.1}") }).unwrap_or("—".into());
    let now = fmt(values.last().copied());
    let avg = fmt((!values.is_empty()).then(|| values.iter().sum::<f64>() / values.len() as f64));
    let max = fmt(values.iter().copied().reduce(f64::max));
    let narrow = inside.width < 44;
    let mut summary = vec![span("now ", t.muted), bold(now, t.text)];
    if !narrow {
        summary.extend([span("   avg ", t.muted), span(avg, t.body)]);
    }
    summary.extend([span("   max ", t.muted), span(max, t.body), span(format!(" {unit}"), t.faint)]);
    let sub = if network {
        span("actual transport observations", t.faint)
    } else {
        span(format!("budget {budget:.0} MB (auto, 10 MB buffer)"), t.faint)
    };
    let sy = inside.bottom() - summary_rows;
    if summary_rows == 2 {
        put(frame, row(inside, inside.height - 2), Line::from(summary));
        put(frame, row(inside, inside.height - 1), Line::from(sub));
    } else {
        let line = Line::from(summary.clone());
        if line.width() + 3 + sub.width() <= inside.width as usize {
            summary.push(span("   ", t.faint));
            summary.push(sub);
        }
        put(frame, Rect::new(inside.x, sy, inside.width, 1), Line::from(summary));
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
    } else if s % 60 == 0 {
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
        _ => t.faint,
    }
}
fn logs(frame: &mut Frame, app: &App, cell: Rect, t: Theme) {
    let rows = app.visible_logs();
    let end = rows
        .len()
        .saturating_sub(app.log_scroll.min(rows.len().saturating_sub(1)));
    let inside = inner(cell);
    let console = app.view == View::Console || cell.x > frame.area().x + frame.area().width / 3;
    let x = cell.x + 1;
    let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(if console { "CONSOLE" } else { "ACTIVITY" }, t.text)]);
    if cell.width >= 34 {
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
        frame.render_widget(
            Paragraph::new(span(
                if app.log_filter == 2 {
                    "No problems in the activity log."
                } else {
                    "Output will appear here as your session runs."
                },
                t.faint,
            )),
            row(inside, 0),
        );
        return;
    }
    let levels = inside.width >= 46;
    let lead = if levels { 16 } else { 11 };
    let text_w = (inside.width as usize).saturating_sub(lead + usize::from(levels)).max(8);
    // Newest entries last; long ones wrap under their text (up to six rows),
    // and the oldest visible entry gives up its first rows when space runs out.
    let mut lines: Vec<Line<'static>> = Vec::new();
    let mut index = end;
    while index > 0 && lines.len() < available {
        index -= 1;
        let log = rows[index];
        let color = log_color(log.level, t);
        let text = if log.level == "input" {
            log.text.strip_prefix("> ").unwrap_or(&log.text).to_owned()
        } else {
            log.text.clone()
        };
        let text_color = match log.level {
            "error" => t.red,
            "print" | "input" => t.text,
            "result" | "warn" => t.body,
            _ => t.muted,
        };
        let mut head = vec![span(format!("{} ", duration(log.at)), t.faint)];
        if levels {
            head.push(span(format!("{:<7}", log.level), color));
        } else {
            head.push(span(
                match log.level {
                    "input" => "› ",
                    "result" => "↳ ",
                    "error" => "✕ ",
                    "warn" => "! ",
                    "print" => "  ",
                    _ => "· ",
                },
                color,
            ));
        }
        let mut indent = lead;
        if log.level == "input" && levels {
            head.push(span("› ", t.accent_text));
        } else if levels {
            head.push(span(" ", t.faint));
        }
        if levels {
            indent += 1;
        }
        let pieces = kit::wrap(&text, if log.level == "input" && levels { text_w.saturating_sub(1) } else { text_w }, 6);
        let mut entry: Vec<Line<'static>> = Vec::new();
        for (n, piece) in pieces.into_iter().enumerate() {
            if n == 0 {
                let mut spans = head.clone();
                spans.push(span(piece, text_color));
                entry.push(Line::from(spans));
            } else {
                entry.push(Line::from(vec![span(" ".repeat(indent + usize::from(log.level == "input" && levels)), t.faint), span(piece, text_color)]));
            }
        }
        for line in entry.into_iter().rev() {
            if lines.len() >= available {
                break;
            }
            lines.push(line);
        }
    }
    lines.reverse();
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
    let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold("LUAU", t.text)]);
    kit::title(
        frame,
        x + used,
        cell.y,
        18,
        if ready {
            vec![span("● ", t.green), span("ready", t.muted)]
        } else {
            vec![span("○ ", t.faint), span("waiting", t.faint)]
        },
    );
    if cell.width > 72 {
        kit::title_right(
            frame,
            cell.right() - 1,
            cell.y,
            vec![span("enter", t.body), span(" run · ", t.faint), span("alt+enter", t.body), span(" newline", t.faint)],
        );
    }
    let (row, col) = input.position();
    if cell.width >= 32 && cell.height >= 3 {
        kit::title_right(frame, cell.right() - 1, cell.bottom() - 1, vec![span(format!("{}:{}", row + 1, col + 1), t.muted)]);
    }
    editor_text(frame, input, inner(cell), t, focused, true, "-- write Luau here; Enter runs, Alt+Enter adds a line", t.well);
}
#[allow(clippy::too_many_arguments)]
fn editor_text(frame: &mut Frame, input: &Editor, inside: Rect, t: Theme, focused: bool, code: bool, placeholder: &str, bg: Color) {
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
        frame.render_widget(Paragraph::new(placeholder.to_owned()).style(style(t.faint)), area);
    } else {
        let lines: Vec<_> = input
            .text
            .split('\n')
            .skip(sy)
            .take(inside.height as usize)
            .map(|line| if code { syntax::line(line, t) } else { Line::from(span(line.to_owned(), t.text)) })
            .collect();
        frame.render_widget(
            Paragraph::new(lines).scroll((0, sx.min(u16::MAX as usize) as u16)),
            area,
        );
    }
    if code {
        let count = input.text.split('\n').count();
        let numbers: Vec<_> = (sy..(sy + inside.height as usize).min(count))
            .map(|n| {
                Line::from(span(
                    format!("{:>2}  ", n + 1),
                    if n == row && focused { t.accent_text } else { t.faint },
                ))
            })
            .collect();
        frame.render_widget(Paragraph::new(numbers), Rect::new(inside.x, inside.y, gutter, inside.height));
    }
    let _ = bg;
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
    hints(
        frame,
        r,
        t,
        &[("ctrl+k", "actions"), ("f2", "games"), ("alt+1/2/3", "views"), ("ctrl+t", "theme"), ("ctrl+d", "leave")],
        &[("f1", "help"), ("ctrl+q", "quit")],
    );
}
fn key(key: &str, label: &str, t: Theme) -> Vec<Span<'static>> {
    vec![
        Span::styled(format!(" {key} "), style(t.text).bg(t.raised)),
        span(format!(" {label}  "), t.muted),
    ]
}
/// Key hints that fit, always keeping the `tail` ones.
fn hints(frame: &mut Frame, r: Rect, t: Theme, optional: &[(&str, &str)], tail: &[(&str, &str)]) {
    let tail: Vec<_> = tail.iter().flat_map(|(k, l)| key(k, l, t)).collect();
    let reserved = Line::from(tail.clone()).width();
    let mut spans = Vec::new();
    for (binding, label) in optional {
        let next = key(binding, label, t);
        if Line::from(spans.clone()).width() + Line::from(next.clone()).width() + reserved <= r.width as usize {
            spans.extend(next);
        }
    }
    spans.extend(tail);
    put(frame, r, Line::from(spans));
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
fn picker_rects(area: Rect, expanded: bool) -> PickerRects {
    let c = chrome(area);
    let f = c.frame;
    let search_h = if expanded { 0 } else { 4 };
    let search_cell = Rect::new(f.x, f.y, f.width, search_h);
    let content_y = if expanded { f.y } else { search_cell.bottom() - 1 };
    let action_cell = Rect::new(f.x, f.bottom().saturating_sub(3), f.width, 3.min(f.height));
    let content = Rect::new(f.x, content_y, f.width, action_cell.y.saturating_sub(content_y) + 1);
    let (list_cell, detail_cell) = if expanded {
        (None, Some(content))
    } else if f.width >= 86 {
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
    let button_w = 30.min(actions.width);
    let toggle_w = 24.min(actions.width.saturating_sub(button_w + 2));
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
fn picker_row_height(area: Rect) -> u16 {
    if area.height >= 18 {
        3
    } else {
        2
    }
}
fn selection_start(selected: usize, slots: usize) -> usize {
    selected.saturating_sub(slots.saturating_sub(1))
}
fn popup(frame: &mut Frame, r: Rect, t: Theme, title: &str) {
    frame.render_widget(Clear, r);
    fill(frame, r, t.bg);
    let mut lines = Lines::new(r);
    lines.rect(r);
    lines.render(frame.buffer_mut(), t.line_hi);
    kit::title(frame, r.x + 1, r.y, r.width.saturating_sub(4), vec![bold(title.to_uppercase(), t.text)]);
}
fn highlighted(text: &str, positions: &[usize], t: Theme, base: Color) -> Vec<Span<'static>> {
    text.chars()
        .enumerate()
        .map(|(i, c)| {
            Span::styled(
                c.to_string(),
                if positions.contains(&i) {
                    style(t.accent_text).add_modifier(Modifier::BOLD | Modifier::UNDERLINED)
                } else {
                    style(base)
                },
            )
        })
        .collect()
}

struct PreviewRegions {
    heading: Rect,
    hero: Rect,
    thumbs: Vec<Rect>,
    copy: Rect,
    footer: Rect,
}
fn preview_inner(detail: Rect) -> Rect {
    detail
}
fn preview_regions(inside: Rect) -> PreviewRegions {
    let heading = Rect::new(inside.x, inside.y, inside.width, 2.min(inside.height));
    let body_top = heading.bottom() + u16::from(inside.height > 10);
    let available = inside.bottom().saturating_sub(body_top + 1);
    let strip_h = if available >= 20 && inside.width < 100 { 5 } else { 0 };
    let copy_h = if available >= 24 && inside.width < 100 {
        6
    } else if available >= 13 {
        4
    } else {
        2.min(available)
    };
    let hero_h = available.saturating_sub(strip_h + copy_h + 1);
    let hero = Rect::new(inside.x, body_top, inside.width, hero_h);
    let strip = Rect::new(inside.x, hero.bottom(), inside.width, strip_h);
    let thumbs = if strip_h > 0 {
        Layout::horizontal([Constraint::Ratio(1, 3); 3])
            .spacing(1)
            .split(strip)
            .to_vec()
    } else {
        vec![]
    };
    let copy = Rect::new(inside.x, strip.bottom() + 1, inside.width, copy_h);
    PreviewRegions {
        heading,
        hero,
        thumbs,
        copy,
        footer: Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1.min(inside.height)),
    }
}
fn preview(frame: &mut Frame, app: &App, t: Theme, detail: Rect) {
    let p = app.picker.as_ref().unwrap();
    let inside = preview_inner(detail);
    let active = app.palette.is_none() && !app.help;
    let Some(game) = p.selected_game() else {
        gallery::empty(frame, app, inside, t, active);
        return;
    };
    let r = preview_regions(inside);
    let shown = kit::name(&game.name);
    let mut name = vec![bold(kit::fit(&shown, inside.width as usize), t.text)];
    if game.verified && inside.width > shown.chars().count() as u16 + 4 {
        name.push(span(" ✓", t.accent_text));
    }
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(name),
            Line::from(span(
                if game.creator.is_empty() { format!("place {}", game.place_id) } else { game.creator.clone() },
                t.muted,
            )),
        ]),
        r.heading,
    );
    let (artwork, chosen, status) = {
        let images = app.images.borrow();
        (
            images.art.get(game.place_id).cloned(),
            images.art.picture,
            if !images.enabled() {
                "images are turned off".to_owned()
            } else if !theme::pictures() {
                "pictures need 256 colours".to_owned()
            } else {
                images.art.status(game.place_id).to_owned()
            },
        )
    };
    let count = artwork.as_ref().map(|a| a.pictures.len()).unwrap_or(0);
    let selected = chosen.min(count.saturating_sub(1));
    if r.hero.height > 2 {
        let image = artwork.as_ref().and_then(|a| a.pictures.get(selected)).cloned();
        let stage = gallery::stage(r.hero);
        let hero = gallery::frame(frame, stage, t.line_hi);
        if count > 0 {
            kit::title_right(frame, stage.right() - 1, stage.bottom() - 1, vec![span(format!("{} / {}", selected + 1, count), t.body)]);
        }
        let drawn = active
            && image.is_some_and(|image| {
                picture(
                    app,
                    frame,
                    Slot::Hero,
                    ImageKey::new(game.place_id.wrapping_mul(4) + selected as u64, 0, app.theme, hero),
                    hero,
                    t,
                    || Source::Picture(image),
                )
            });
        if !drawn {
            gallery::placeholder(frame, hero, t, if count > 0 && theme::pictures() { "preparing preview…" } else { &status });
        }
        if let Some(art) = &artwork {
            gallery::thumbnails(frame, app, t, &r.thumbs, game.place_id, &art.pictures, selected, active);
        }
    }
    if r.copy.height > 0 {
        let mut stats = vec![
            span("PLAYING ", t.muted),
            bold(game.players.map(kit::grouped).unwrap_or("—".into()), t.text),
            span("   RATING ", t.muted),
            bold(game.approval.map(|v| format!("{v:.0}%")).unwrap_or("—".into()), t.text),
        ];
        if r.copy.width >= 52 {
            stats.extend([span("   PLACE ", t.muted), span(game.place_id.to_string(), t.body)]);
        }
        put(frame, row(r.copy, 0), Line::from(stats));
        if r.copy.height >= 3 {
            frame.render_widget(
                Paragraph::new(span(
                    game.description.chars().take(500).collect::<String>(),
                    t.muted,
                ))
                .wrap(Wrap { trim: true }),
                Rect::new(r.copy.x, r.copy.y + 2, r.copy.width, r.copy.height - 2),
            );
        }
    }
    put(
        frame,
        r.footer,
        Line::from(vec![span("ctrl+←/→", t.body), span(" photos  ", t.faint), span("f6", t.body), span(" expand / restore", t.faint)]),
    );
}
fn suggestion_rows(list: Rect) -> Vec<(Rect, &'static str)> {
    ["Natural Disaster Survival", "Obby", "Driving"]
        .into_iter()
        .enumerate()
        .map(|(i, name)| (row(list, 3 + i as u16 * 2), name))
        .filter(|(r, _)| r.height > 0)
        .collect()
}

fn picker(frame: &mut Frame, app: &App, t: Theme) {
    let p = app.picker.as_ref().unwrap();
    let r = picker_rects(frame.area(), p.expanded_preview);
    let matches = p.matches();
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
    // Heading: the wordmark, then where you are.
    let mut head = vec![bold("rove", t.accent_text), span("  /  ", t.faint)];
    head.push(span(if p.expanded_preview { "gallery" } else { "find a game" }, t.text));
    put(frame, r.heading, Line::from(head));
    let counter = if p.searching {
        vec![span(format!("{} ", spinner(app)), t.amber), span("searching roblox", t.muted)]
    } else if !p.results.is_empty() {
        vec![bold(matches.len().to_string(), t.text), span(if p.filtering { format!(" of {} results", p.results.len()) } else { " results".into() }, t.muted)]
    } else {
        vec![span("roblox public search", t.faint)]
    };
    put_right(frame, r.heading, Line::from(counter));
    let row_height = picker_row_height(r.list);
    let slots = (r.list.height / row_height).max(1) as usize;
    let start = selection_start(p.selected, slots);
    if let Some(cell) = r.list_cell {
        let title = if p.filtering { "FILTER" } else { "RESULTS" };
        let x = cell.x + 1;
        let used = kit::title(frame, x, cell.y, cell.width.saturating_sub(4), vec![bold(title, t.text)]);
        if !matches.is_empty() && cell.width > 30 {
            let last = (start + slots).min(matches.len());
            kit::title(frame, x + used, cell.y, cell.width.saturating_sub(used + 4), vec![span(format!("{}–{} of {}", start + 1, last, matches.len()), t.faint)]);
        }
    }
    if p.expanded_preview {
        // The full content area belongs to the gallery.
    } else if p.results.is_empty() {
        if let Some(id) = crate::search::place_id(&p.input.text) {
            frame.render_widget(
                Paragraph::new(vec![
                    Line::from(span("PLACE", t.muted)),
                    Line::from(bold(id.to_string(), t.text)),
                    Line::from(""),
                    Line::from(vec![span("enter", t.body), span(" joins this place.", t.muted)]),
                ]),
                inset(r.list, 0, 1),
            );
        } else {
            put(frame, row(r.list, 1), Line::from(span("SUGGESTED", t.muted)));
            for (rect, name) in suggestion_rows(r.list) {
                put(frame, rect, Line::from(vec![span("› ", t.accent_text), span(name, t.text)]));
            }
            if r.list.height > 10 {
                put(frame, row(r.list, 10), Line::from(span("Type above, or click a suggestion.", t.faint)));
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
            let remote = crate::fuzzy::match_text(&game.name, &p.searched_for)
                .map(|(_, pos)| pos)
                .unwrap_or_default();
            let positions = if p.filtering { filter_positions } else { &remote };
            let y = r.list.y + ((row_no - start) * row_height as usize) as u16;
            let item = Rect::new(r.list.x.saturating_sub(1), y, r.list.width + 2, 2);
            if selected {
                fill(frame, item, t.raised);
                if let Some(cell) = frame.buffer_mut().cell_mut((item.x.saturating_sub(1), y)) {
                    cell.set_char('▐').set_fg(t.accent);
                }
                if let Some(cell) = frame.buffer_mut().cell_mut((item.x.saturating_sub(1), y + 1)) {
                    cell.set_char('▐').set_fg(t.accent);
                }
            }
            let players = game.players.map(kit::grouped).unwrap_or("—".into());
            let name_w = r.list.width.saturating_sub(players.len() as u16 + 2) as usize;
            let (shown, map) = kit::plain(&game.name);
            let mapped: Vec<usize> = positions.iter().filter_map(|i| map.get(*i).copied().flatten()).collect();
            let name = kit::fit(&shown, name_w);
            let mut title = highlighted(&name, &mapped, t, if selected { t.text } else { t.body });
            if selected {
                title = title.into_iter().map(|s| s.patch_style(Style::default().add_modifier(Modifier::BOLD))).collect();
            }
            let content = Rect::new(r.list.x, y, r.list.width, 1);
            put(frame, content, Line::from(title));
            put_right(frame, content, Line::from(span(players, if game.players.is_some() { t.body } else { t.faint })));
            let creator = if game.creator.is_empty() { "Roblox experience".to_owned() } else { game.creator.clone() };
            let mut sub = vec![span(kit::fit(&creator, r.list.width.saturating_sub(10) as usize), t.muted)];
            if game.verified {
                sub.push(span(" ✓", t.accent_text));
            }
            put(frame, Rect::new(r.list.x, y + 1, r.list.width, 1), Line::from(sub));
            put_right(frame, Rect::new(r.list.x, y + 1, r.list.width, 1), Line::from(span("playing", t.faint)));
        }
        if matches.len() > slots {
            if let Some(cell) = r.list_cell {
                let track = Rect::new(cell.right() - 1, cell.y + 1, 1, cell.height.saturating_sub(2));
                let height = track.height as usize;
                let thumb = (height * slots / matches.len()).max(1);
                let offset = start * (height - thumb) / (matches.len() - slots).max(1);
                for y in offset..(offset + thumb).min(height) {
                    if let Some(c) = frame.buffer_mut().cell_mut((track.x, track.y + y as u16)) {
                        c.set_char('┃').set_fg(t.accent);
                    }
                }
            }
        }
    }
    if let Some(detail) = r.detail {
        if let Some(cell) = r.detail_cell {
            if p.expanded_preview {
                kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("GALLERY", t.text)]);
            } else {
                kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("PREVIEW", t.text)]);
            }
        }
        preview(frame, app, t, detail);
    }
    if r.search_cell.height > 0 {
        let focused = !app.help && app.palette.is_none();
        let well = Rect::new(r.search_cell.x + 1, r.search_cell.y + 1, r.search_cell.width - 2, 1);
        fill(frame, well, t.well);
        let x = r.search_cell.x + 1;
        let used = kit::title(frame, x, r.search_cell.y, 20, vec![bold(if p.filtering { "FILTER" } else { "SEARCH" }, t.text)]);
        kit::title(
            frame,
            x + used,
            r.search_cell.y,
            40,
            vec![span(if p.filtering { "these results, on this device" } else { "roblox" }, t.muted)],
        );
        kit::title_right(
            frame,
            r.search_cell.right() - 1,
            r.search_cell.y,
            vec![span("tab", t.body), span(if p.filtering { " web search" } else { " filter results" }, t.faint)],
        );
        put(frame, Rect::new(r.input.x, r.input.y, 2, 1), Line::from(span("› ", t.accent_text)));
        let field = Rect::new(r.input.x + 2, r.input.y, r.input.width.saturating_sub(2), 1);
        editor_text(
            frame,
            if p.filtering { &p.filter } else { &p.input },
            field,
            t,
            focused,
            false,
            if p.filtering { "type a few letters to narrow these results" } else { "game name, place ID, or Roblox link" },
            t.well,
        );
        let (status, color) = if let Some(feedback) = &p.feedback {
            (feedback.clone(), t.amber)
        } else if p.searching {
            (format!("{} searching Roblox…", spinner(app)), t.amber)
        } else if p.filtering {
            (format!("{} of {} results · the filter stays on this device", matches.len(), p.results.len()), t.muted)
        } else if p.results.is_empty() && p.message != crate::app::Picker::default().message && !p.searched_for.is_empty() {
            (p.message.clone(), t.amber)
        } else if p.message == crate::app::Picker::default().message {
            ("names search as you type · place IDs and links join on Enter".to_owned(), t.faint)
        } else {
            (p.message.clone(), t.muted)
        };
        put(frame, r.message, Line::from(span(status, color)));
    }
    // Actions.
    let ready = (p.input.text.trim() == p.searched_for && p.selected_game().is_some())
        || crate::search::direct(&p.input.text).is_some();
    let none = p.filtering && matches.is_empty();
    let label = if none {
        "no selection"
    } else if ready {
        "enter  join this world →"
    } else {
        "enter  search →"
    };
    frame.render_widget(
        Paragraph::new(label)
            .alignment(Alignment::Center)
            .style(style(if none { t.muted } else { t.bg }).bg(if none { t.raised } else { t.accent }).add_modifier(Modifier::BOLD)),
        r.button,
    );
    let has_game = p.selected_game().is_some();
    frame.render_widget(
        Paragraph::new(if p.expanded_preview { "f6  back to results" } else { "f6  expand preview" })
            .alignment(Alignment::Center)
            .style(style(if has_game { t.text } else { t.faint }).bg(t.raised)),
        r.toggle,
    );
    let between = Rect::new(r.button.right() + 2, r.button.y, r.toggle.x.saturating_sub(r.button.right() + 4), 1);
    if between.width > 20 {
        if let Some(game) = p.selected_game().filter(|_| ready) {
            put(frame, between, Line::from(vec![span("joins ", t.faint), span(kit::fit(&kit::name(&game.name), between.width as usize - 6), t.body)]));
        }
    }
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
struct PaletteRects {
    outer: Rect,
    input: Rect,
    list: Rect,
    footer: Rect,
}
fn palette_rects(area: Rect) -> PaletteRects {
    let outer = centered(area, 86, 26);
    let inside = inset(outer, 2, 1);
    PaletteRects {
        outer,
        input: Rect::new(inside.x, inside.y + 1, inside.width, 1),
        list: Rect::new(inside.x, inside.y + 3, inside.width, inside.height.saturating_sub(5)),
        footer: Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1),
    }
}
fn palette(frame: &mut Frame, app: &App, t: Theme) {
    let p = app.palette.as_ref().unwrap();
    let r = palette_rects(frame.area());
    popup(frame, r.outer, t, "commands");
    let field = Rect::new(r.outer.x + 1, r.input.y, r.outer.width - 2, 1);
    fill(frame, field, t.well);
    put(frame, Rect::new(r.input.x, r.input.y, 2, 1), Line::from(span("› ", t.accent_text)));
    editor_text(
        frame,
        &p.input,
        Rect::new(r.input.x + 2, r.input.y, r.input.width.saturating_sub(2), 1),
        t,
        true,
        false,
        "search, theme, export, leave…",
        t.well,
    );
    let mut lines = Lines::new(r.outer);
    lines.hline(r.outer.x, r.outer.right() - 1, r.input.y + 1);
    lines.rect(r.outer);
    lines.render(frame.buffer_mut(), t.line_hi);
    kit::title(frame, r.outer.x + 1, r.outer.y, r.outer.width.saturating_sub(4), vec![bold("COMMANDS", t.text)]);
    let rows = actions::matching(&p.input.text);
    let slots = (r.list.height / 2).max(1) as usize;
    let start = selection_start(p.selected, slots);
    if rows.is_empty() {
        put(frame, row(r.list, 0), Line::from(span("No actions match. Try a shorter phrase.", t.muted)));
    }
    for (n, index) in rows.iter().enumerate().skip(start).take(slots) {
        let item = &actions::ITEMS[*index];
        let active = n == p.selected;
        let y = r.list.y + ((n - start) * 2) as u16;
        let line = Rect::new(r.list.x, y, r.list.width, 1);
        if active {
            fill(frame, Rect::new(r.outer.x + 1, y, r.outer.width - 2, 1), t.raised);
            if let Some(cell) = frame.buffer_mut().cell_mut((r.outer.x, y)) {
                cell.set_char('▐').set_fg(t.accent);
            }
        }
        put(
            frame,
            line,
            Line::from(vec![
                if active { bold(item.name, t.text) } else { span(item.name, t.body) },
                span(format!("   {}", item.hint), if active { t.muted } else { t.faint }),
            ]),
        );
        put_right(frame, line, Line::from(span(item.key.to_lowercase(), if active { t.accent_text } else { t.muted })));
    }
    put(
        frame,
        r.footer,
        Line::from(vec![
            bold(rows.len().to_string(), t.text),
            span(" actions", t.muted),
            span("   ↑↓ ", t.body),
            span("navigate", t.faint),
            span("   enter ", t.body),
            span("select", t.faint),
            span("   esc ", t.body),
            span("close", t.faint),
        ]),
    );
}
fn help(frame: &mut Frame, t: Theme) {
    let r = centered(frame.area(), 86, 28);
    popup(frame, r, t, "keyboard guide");
    let inside = inset(r, 3, 2);
    let k = |keys: &'static str, what: &'static str| (0, Line::from(vec![span(format!("{keys:<19}"), t.accent_text), span(what, t.body)]));
    // 0 always shows; 1 is spacing; 2 is commentary.
    let rows = vec![
        (2, Line::from(span("Everything is a few keys away.", t.muted))),
        (2, Line::from("")),
        k("ctrl+k / ctrl+p", "searchable command menu"),
        k("f2", "find a game by name, ID, or link"),
        k("alt+1 / 2 / 3", "overview / console / network"),
        k("ctrl+t", "cycle themes: dark, light, terminal"),
        k("f8", "graph window: 30s / 2m / 10m"),
        k("ctrl+e", "activity filter: all / scripts / problems"),
        (1, Line::from("")),
        (1, Line::from(span("WRITING LUAU", t.muted))),
        k("enter", "run your source"),
        k("alt+enter", "newline; multiline paste waits for Enter"),
        k("↑ / ↓", "command history"),
        k("ctrl+u / ctrl+l", "clear input / clear activity"),
        k(":run PATH", "load a script file (up to 1 MiB)"),
        k(":status ID", "inspect a script job"),
        k(":save PATH", "export RAM measurements to a new CSV"),
        (1, Line::from("")),
        k("ctrl+d / ctrl+q", "leave / leave and quit"),
        (2, Line::from(span("Search: Tab filters; F6 expands artwork; Esc returns.", t.faint))),
        (2, Line::from(span("RAM uses decimal MB; total includes the dashboard process.", t.faint))),
    ];
    // Keep every key binding readable in a standard 80x24 terminal: drop
    // the commentary first, then the spacing.
    let room = inside.height.saturating_sub(1) as usize;
    let mut level = 3;
    while level > 1 && rows.iter().filter(|(p, _)| *p < level).count() > room {
        level -= 1;
    }
    let rows: Vec<Line> = rows.into_iter().filter(|(p, _)| *p < level).map(|(_, l)| l).collect();
    frame.render_widget(
        Paragraph::new(rows),
        Rect::new(inside.x, inside.y, inside.width, inside.height.saturating_sub(1)),
    );
    put(
        frame,
        Rect::new(inside.x, inside.bottom().saturating_sub(1), inside.width, 1),
        Line::from(vec![span("esc", t.body), span(" or ", t.faint), span("f1", t.body), span(" closes this guide", t.faint)]),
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
    if app.help {
        return None;
    }
    if let Some(p) = &app.palette {
        let r = palette_rects(area);
        if r.list.contains(at) {
            let rows = actions::matching(&p.input.text);
            let start = selection_start(p.selected, (r.list.height / 2).max(1) as usize);
            return rows
                .get(start + (y - r.list.y) as usize / 2)
                .map(|i| Hit::Palette(*i));
        }
        return None;
    }
    if let Some(p) = &app.picker {
        let r = picker_rects(area, p.expanded_preview);
        if let Some(detail) = r.detail {
            let inner = preview_inner(detail);
            let art = preview_regions(inner);
            if let Some(game) = p.selected_game() {
                let count = app
                    .images
                    .borrow()
                    .art
                    .get(game.place_id)
                    .map(|a| a.pictures.len())
                    .unwrap_or(0);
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
                return suggestion_rows(r.list)
                    .into_iter()
                    .find(|(rect, _)| rect.contains(at))
                    .map(|(_, name)| Hit::Query(name.into()));
            }
            let row_height = picker_row_height(r.list);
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
    if app.view == View::Overview && dashboard::is_welcome(app) {
        for (rect, action) in dashboard::welcome_actions(dashboard::welcome_area(r.body)) {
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
    if app.view != View::Console && !(app.view == View::Overview && dashboard::is_welcome(app)) {
        let graph = if app.view == View::Network {
            network_cells(r.body).0
        } else {
            overview(r.body, is_wide(&r)).memory
        };
        if y == graph.y && x >= graph.right().saturating_sub(10) && x < graph.right() {
            return Some(Hit::Action(Action::Window));
        }
    }
    if let Some(theme) = dashboard::theme_rect(app, r.header) {
        if theme.contains(at) {
            return Some(Hit::Action(Action::Theme));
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
    #[test]
    fn compact_help_keeps_commands_and_exit_visible() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.help = true;
        for (w, h) in [(80, 24), (68, 22)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
            let text = text(&terminal);
            for label in [
                "ctrl+k / ctrl+p",
                ":run PATH",
                ":save PATH",
                "ctrl+d / ctrl+q",
                "esc or f1 closes",
            ] {
                assert!(text.contains(label), "missing {label} at {w}x{h}");
            }
        }
    }
    #[test]
    fn all_views_and_overlays_fit_supported_terminal_sizes() {
        let mut app = App::new(Options::default(), None);
        for (w, h) in [(220, 64), (200, 60), (140, 46), (120, 40), (100, 32), (80, 24), (68, 22), (30, 10), (1, 1)] {
            for view in [View::Overview, View::Console, View::Network] {
                app.view = view;
                for theme in 0..THEMES.len() {
                    app.theme = theme;
                    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                    terminal.draw(|f| draw(f, &app)).unwrap();
                }
            }
        }
        app.picker = None;
        app.theme = 0;
        app.view = View::Overview;
        app.samples.push_back(Sample {
            time: 1.0,
            client_bytes: 50_000_000,
            ui_bytes: 10_000_000,
            rtt_ms: None,
        });
        for (w, h) in [(220, 64), (200, 60), (140, 46), (120, 40), (100, 32), (80, 24), (68, 22)] {
            for view in [View::Overview, View::Console, View::Network] {
                app.view = view;
                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                terminal.draw(|f| draw(f, &app)).unwrap();
            }
        }
        app.view = View::Overview;
        let mut terminal = Terminal::new(TestBackend::new(140, 46)).unwrap();
        terminal.draw(|f| draw(f, &app)).unwrap();
        let shown = text(&terminal);
        assert!(shown.contains("client"));
        assert!(shown.contains("dashboard"));
        assert!(shown.contains("MEMORY"));
        assert!(shown.contains("budget 128 MB (auto, 10 MB buffer)"));
        app.ram_budget.observe(118_000_000);
        terminal.draw(|f| draw(f, &app)).unwrap();
        assert!(text(&terminal).contains("budget 138 MB (auto, 10 MB buffer)"));
        app.palette = Some(crate::actions::Palette::default());
        terminal.draw(|f| draw(f, &app)).unwrap();
        app.help = true;
        terminal.draw(|f| draw(f, &app)).unwrap();
    }
    #[test]
    fn compact_metrics_keep_values_and_units_readable() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.telemetry = serde_json::json!({"phase":"connected","rss_bytes":51200000,
            "peak_sampled_rss_bytes":65000000,"rtt_ms":42,"connected_seconds":65});
        for (w, h) in [(68, 22), (80, 24), (100, 32), (120, 40), (140, 46), (200, 60)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
            let text = text(&terminal);
            for value in ["51.2 MB", "65.0 MB", "42 ms", "00:01:05"] {
                assert!(text.contains(value), "missing {value} at {w}x{h}");
            }
        }
    }
    #[test]
    fn welcome_actions_are_visible_and_clickable_at_compact_sizes() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        for (w, h) in [(68, 22), (80, 24), (140, 46), (200, 60)] {
            let area = Rect::new(0, 0, w, h);
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
            let text = text(&terminal);
            assert!(text.contains("find a game"), "{w}x{h}");
            assert!(text.contains("try local sandbox"), "{w}x{h}");
            let body = regions(area, &app).body;
            for (r, action) in dashboard::welcome_actions(dashboard::welcome_area(body)) {
                assert!(matches!(hit(&app,area,r.x+2,r.y),Some(Hit::Action(a)) if a==action));
            }
        }
    }
    #[test]
    fn discover_rows_and_expanded_gallery_keep_click_targets_in_bounds() {
        let mut app = App::new(Options::default(), None);
        app.picker.as_mut().unwrap().results = (1..=20)
            .map(|n| crate::search::direct(&n.to_string()).unwrap())
            .collect();
        for (w, h) in [(68, 22), (80, 24), (100, 32), (140, 46), (200, 60)] {
            for expanded in [false, true] {
                app.picker.as_mut().unwrap().expanded_preview = expanded;
                let area = Rect::new(0, 0, w, h);
                let r = picker_rects(area, expanded);
                let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
                terminal.draw(|f| draw(f, &app)).unwrap();
                assert!(matches!(
                    hit(&app, area, r.toggle.x + 1, r.toggle.y),
                    Some(Hit::Preview)
                ));
                assert!(matches!(
                    hit(&app, area, r.button.x + 1, r.button.y),
                    Some(Hit::Join)
                ));
                for rect in [r.button, r.toggle] {
                    assert!(rect.height == 1 && rect.bottom() <= r.outer.bottom(), "{w}x{h}");
                }
                if expanded {
                    assert!(r.list.is_empty());
                    assert!(r.detail.is_some());
                    assert!(r.input.is_empty());
                } else {
                    let row = picker_row_height(r.list);
                    assert!(matches!(
                        hit(&app, area, r.list.x + 1, r.list.y + row),
                        Some(Hit::Game(1))
                    ));
                }
                if let Some(detail) = r.detail {
                    let inner = preview_inner(detail);
                    let preview = preview_regions(inner);
                    for rect in [preview.heading, preview.hero, preview.copy, preview.footer] {
                        assert!(rect.bottom() <= inner.bottom(), "preview overflows {w}x{h}");
                    }
                }
            }
        }
    }
    #[test]
    fn suggestions_are_clickable_where_they_are_drawn() {
        let app = App::new(Options::default(), None);
        for (w, h) in [(80, 24), (140, 46)] {
            let area = Rect::new(0, 0, w, h);
            let r = picker_rects(area, false);
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
            let shown = text(&terminal);
            for (rect, name) in suggestion_rows(r.list) {
                assert!(shown.contains(name));
                assert!(matches!(hit(&app, area, rect.x + 3, rect.y), Some(Hit::Query(q)) if q == name));
            }
        }
    }

    #[test]
    fn pointer_targets_follow_the_same_layout_as_rendering() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        let area = Rect::new(0, 0, 140, 46);
        let r = regions(area, &app);
        let (row, _) = dashboard::sidebar_rows(r.sidebar.unwrap())
            .into_iter()
            .find(|(_, a)| *a == Action::View(View::Console))
            .unwrap();
        assert!(matches!(
            hit(&app, area, row.x + 1, row.y),
            Some(Hit::Action(Action::View(View::Console)))
        ));
        let tabs = tab_boxes(r.tabs);
        assert!(matches!(
            hit(&app, area, tabs[1].x + 2, tabs[1].y),
            Some(Hit::Action(Action::View(View::Console)))
        ));
        assert!(matches!(hit(&app, area, tabs[4].x + 2, tabs[4].y), Some(Hit::Commands)));
        app.palette = Some(crate::actions::Palette::default());
        let p = palette_rects(area);
        assert!(matches!(
            hit(&app, area, p.list.x + 2, p.list.y),
            Some(Hit::Palette(0))
        ));
    }
    #[test]
    fn module_borders_join_into_one_grid() {
        let mut app = App::new(Options::default(), None);
        app.picker = None;
        app.telemetry = serde_json::json!({"phase":"sandbox","rss_bytes":51200000,"elapsed_seconds":3.0});
        app.samples.push_back(Sample { time: 1.0, client_bytes: 50_000_000, ui_bytes: 10_000_000, rtt_ms: None });
        for (w, h) in [(80, 24), (120, 40), (200, 60)] {
            let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
            terminal.draw(|f| draw(f, &app)).unwrap();
            let shown = text(&terminal);
            assert!(shown.contains('├') && shown.contains('┤') && shown.contains('┴'), "{w}x{h}");
            let rows: Vec<String> = (0..h).map(|y| (0..w).map(|x| terminal.backend().buffer()[(x, y)].symbol().to_owned()).collect()).collect();
            assert!(
                rows.iter().all(|r| !r.contains("││") && !r.contains("┐┌") && !r.contains("┘└")),
                "doubled borders at {w}x{h}:\n{}",
                rows.join("\n")
            );
        }
    }
}

#[cfg(test)]
#[path = "ui/preview_tests.rs"]
mod preview_tests;
