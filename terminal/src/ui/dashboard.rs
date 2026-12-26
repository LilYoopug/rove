//! The workspace: top bar, session rail, meter bridge, welcome, session card
//! and the traffic table.
use super::*;
use serde_json::Value;

pub(super) fn is_welcome(app: &App) -> bool {
    phase(app) == "idle" && app.samples.is_empty()
}
fn clock(app: &App) -> Option<f64> {
    app.telemetry["connected_seconds"]
        .as_f64()
        .or_else(|| app.telemetry["elapsed_seconds"].as_f64())
}
fn count(value: &Value) -> String {
    value.as_u64().map(kit::grouped).unwrap_or_else(|| display(value))
}

/// The top bar: wordmark, what is running, its state and clock, the theme.
pub(super) fn header(frame: &mut Frame, app: &App, r: Rect, t: Theme) {
    let theme = theme_rect(app, r);
    let mut right = status_spans(app, t);
    right.push(span("   ", t.faint));
    right.push(match clock(app) {
        Some(n) => span(duration(n), t.text),
        None => span("--:--:--", t.faint),
    });
    let right_line = Line::from(right);
    let right_w = right_line.width() as u16 + 3;
    let theme_w = theme.map_or(0, |r| r.width);
    put_right(
        frame,
        Rect::new(r.x, r.y, r.width.saturating_sub(theme_w), 1),
        right_line,
    );
    if let Some(theme) = theme {
        put_right(frame, theme, Line::from(vec![span("theme ", t.faint), span(THEMES[app.theme].name, t.muted)]));
    }
    let mut left = vec![bold("rove", t.accent_text), span("  /  ", t.faint)];
    let room = r.width.saturating_sub(right_w + theme_w + 12) as usize;
    match &app.target {
        Some(target) => {
            let shown = kit::name(target.name());
            left.push(span(kit::fit(&shown, room), t.text));
            if let Some(id) = target.place_id().filter(|id| target.name() != format!("place {id}")) {
                if room > shown.chars().count() + 12 {
                    left.push(span(format!("  {id}"), t.faint));
                }
            } else if matches!(target, Target::Sandbox) && room > 40 {
                left.push(span("  offline · fixture world", t.faint));
            }
        }
        None => left.push(span("no session", t.faint)),
    }
    put(frame, r, Line::from(left));
}
pub(super) fn theme_rect(app: &App, header: Rect) -> Option<Rect> {
    (header.width >= 100).then(|| {
        let w = 6 + THEMES[app.theme].name.len() as u16 + 3;
        Rect::new(header.right().saturating_sub(w), header.y, w, 1)
    })
}

const NAV: [(u16, Action, &str, &str); 7] = [
    (1, Action::Search, "f2", "find a game"),
    (2, Action::View(View::Overview), "alt+1", "overview"),
    (3, Action::View(View::Console), "alt+2", "console"),
    (4, Action::View(View::Network), "alt+3", "network"),
    (7, Action::Load, ":run", "open script"),
    (8, Action::Export, ":save", "export samples"),
    (9, Action::Sandbox, ":sandbox", "local sandbox"),
];
pub(super) fn sidebar_rows(side: Rect) -> Vec<(Rect, Action)> {
    NAV.iter()
        .filter(|(offset, ..)| *offset < side.height)
        .map(|(offset, action, ..)| (Rect::new(side.x, side.y + offset, side.width, 1), *action))
        .collect()
}
fn spec(frame: &mut Frame, r: Rect, key: &str, value: Vec<Span<'static>>, t: Theme) {
    put(frame, r, Line::from(span(key.to_owned(), t.muted)));
    put_right(frame, r, Line::from(value));
}
pub(super) fn sidebar(frame: &mut Frame, app: &App, side: Rect, cell: Rect, t: Theme) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("SESSION", t.text)]);
    for (offset, label) in [(0, "NAVIGATE"), (6, "TOOLS")] {
        put(frame, row(side, offset), Line::from(span(label, t.faint)));
    }
    for (offset, action, key, label) in NAV {
        let r = row(side, offset);
        if r.height == 0 {
            continue;
        }
        let active = matches!(action, Action::View(v) if v == app.view);
        if active {
            fill(frame, Rect::new(cell.x + 1, r.y, cell.width.saturating_sub(2), 1), t.raised);
            if let Some(c) = frame.buffer_mut().cell_mut((cell.x + 1, r.y)) {
                c.set_char('▐').set_fg(t.accent);
            }
        }
        put(
            frame,
            r,
            Line::from(vec![
                span(format!("{key:<10}"), if active { t.accent_text } else { t.faint }),
                if active { bold(label, t.text) } else { span(label, t.body) },
            ]),
        );
    }
    let sandbox = matches!(app.target, Some(Target::Sandbox));
    let d = &app.telemetry;
    let ready = d["luau_ready"] == true;
    let mut rows: Vec<(&str, Vec<Span<'static>>)> = vec![
        ("state", status_spans(app, t)),
        (
            "luau",
            if ready {
                vec![span("● ", t.green), span("ready", t.body)]
            } else {
                vec![span("○ ", t.faint), span("waiting", t.muted)]
            },
        ),
        (
            "link",
            if sandbox {
                vec![span("○ ", t.faint), span("offline", t.muted)]
            } else if d["connected_seconds"].is_number() {
                vec![span("● ", t.green), span("connected", t.body)]
            } else {
                vec![span("○ ", t.faint), span("waiting", t.muted)]
            },
        ),
        (
            "account",
            vec![span(
                kit::fit(d["account"].as_str().unwrap_or(if sandbox { "none needed" } else { "—" }), 14),
                t.body,
            )],
        ),
    ];
    if let Some(stage) = d["load_stage"].as_str().filter(|s| *s != "ready") {
        let nodes = d["load_progress"]["world_nodes"].as_u64().map(|n| format!(" {}", kit::grouped(n))).unwrap_or_default();
        rows.push(("loading", vec![span(format!("{stage}{nodes}"), t.amber)]));
    }
    if d["active_jobs"].is_number() {
        rows.push(("jobs", vec![span(count(&d["active_jobs"]), t.body)]));
    }
    let start = 12;
    if side.height > start + 1 {
        put(frame, row(side, start), Line::from(span("STATUS", t.faint)));
        for (i, (key, value)) in rows.into_iter().enumerate() {
            let r = row(side, start + 1 + i as u16);
            if r.height > 0 && r.y + 9 < side.bottom() {
                spec(frame, r, key, value, t);
            }
        }
    }
    if side.height >= 30 {
        let base = side.height - 8;
        put(frame, row(side, base), Line::from(span("NEXT LAUNCH", t.faint)));
        let values = [
            ("physics", if app.options.physics { "on" } else { "off" }.to_owned()),
            ("world", if app.options.lightweight { "lightweight" } else { "full" }.to_owned()),
            ("luau cap", format!("{} MiB", app.options.memory_mib)),
            ("budget", format!("{:.0} MB", mb(app.ram_budget.limit_bytes()))),
        ];
        for (i, (key, value)) in values.into_iter().enumerate() {
            spec(frame, row(side, base + 1 + i as u16), key, vec![span(value, t.text)], t);
        }
        put_right(frame, row(side, base + 5), Line::from(span("auto · 10 MB buffer", t.faint)));
    }
    if side.height > 2 {
        put(
            frame,
            row(side, side.height - 1),
            Line::from(vec![span("ctrl+k", t.body), span("  all actions", t.faint)]),
        );
    }
}

enum Meter {
    Gauge(f64, String),
    Spark(Vec<Option<f64>>),
    State(Vec<Span<'static>>),
    /// A segmented bar, one segment per stage.
    Steps(Vec<Color>),
}
/// How far a game join has come: signing in, finding a server, connecting,
/// loading the world, starting Luau. Done stages are green, the current one
/// amber, the rest unlit. None when there is no game join to show.
fn join_steps(app: &App, t: Theme) -> Option<Vec<Color>> {
    if !matches!(app.target, Some(Target::Game(_) | Target::PrivateLink(_))) {
        return None;
    }
    let d = &app.telemetry;
    let done = match phase(app) {
        "starting" | "authenticating" => 0,
        "allocating" => 1,
        "connecting" | "teleporting" => 2,
        "connected" if d["luau_ready"] == true => 5,
        "connected" => 3 + usize::from(d["load_stage"].as_str().is_some_and(|s| s == "runtime" || s == "local_player")),
        _ => return None,
    };
    Some((0..5).map(|i| if i < done { t.green } else if i == done { t.amber } else { t.line_hi }).collect())
}
fn join_stage(app: &App) -> String {
    let d = &app.telemetry;
    match (phase(app), &app.target) {
        (_, Some(Target::Sandbox)) => "sandbox".into(),
        ("starting" | "authenticating", _) => "signing in".into(),
        ("allocating", _) => "finding a server".into(),
        ("connecting", _) => "connecting".into(),
        ("teleporting", _) => "teleporting".into(),
        ("connected", _) if d["luau_ready"] == true => "in game".into(),
        ("connected", _) => match d["load_progress"]["world_nodes"].as_u64() {
            Some(n) => format!("loading world {}", kit::grouped(n)),
            None => format!("loading {}", d["load_stage"].as_str().unwrap_or("world")),
        },
        ("error", _) => "stopped".into(),
        ("ended", _) => "ended".into(),
        _ => "worker".into(),
    }
}
struct Channel {
    label: &'static str,
    short: &'static str,
    sub: &'static str,
    /// The figure, for segment digits.
    figure: Option<String>,
    unit: &'static str,
    /// The exact readout with its unit.
    exact: Option<String>,
    meter: Meter,
    caption: Vec<Span<'static>>,
}
fn channel_count(r: Rect) -> usize {
    if r.width >= 150 {
        5
    } else {
        4
    }
}
fn channel_rects(r: Rect, n: usize) -> Vec<Rect> {
    let n = n.max(1) as u16;
    let width = r.width.saturating_sub(3 * (n - 1)) / n;
    (0..n)
        .map(|i| {
            let x = r.x + i * (width + 3);
            let w = if i == n - 1 { r.right().saturating_sub(x) } else { width };
            Rect::new(x, r.y, w, r.height)
        })
        .collect()
}
pub(super) fn channel_dividers(r: Rect, _app: &App) -> Vec<u16> {
    let rects = channel_rects(r, channel_count(r));
    rects.iter().take(rects.len().saturating_sub(1)).map(|c| c.right() + 1).collect()
}
fn rtt_history(app: &App, n: usize) -> Vec<Option<f64>> {
    let mut values: Vec<Option<f64>> = app.samples.iter().rev().take(n).map(|s| s.rtt_ms).collect();
    values.reverse();
    values
}
fn channels(app: &App, t: Theme, n: usize, width: u16) -> Vec<Channel> {
    let d = &app.telemetry;
    let budget = d["ram_budget_bytes"].as_u64().unwrap_or(app.ram_budget.limit_bytes());
    let rss = d["rss_bytes"].as_u64();
    let peak = d["peak_sampled_rss_bytes"].as_u64();
    let total = d["total_rss_bytes"].as_u64().or(rss);
    let rtt = d["rtt_ms"].as_f64().filter(|v| v.is_finite());
    let history = rtt_history(app, width as usize);
    let low = history.iter().flatten().copied().reduce(f64::min);
    let high = history.iter().flatten().copied().reduce(f64::max);
    let latency = Channel {
        label: "LATENCY",
        short: "RTT",
        sub: "transport",
        figure: rtt.map(|v| format!("{v:.0}")),
        unit: "ms",
        exact: rtt.map(|v| format!("{v:.0} ms")),
        meter: Meter::Spark(history),
        caption: match (low, high) {
            (Some(lo), Some(hi)) => vec![span("range ", t.faint), span(format!("{lo:.0}–{hi:.0}"), t.body), span(" ms", t.faint)],
            _ => vec![span("no transport yet", t.faint)],
        },
    };
    let mut list = if app.view == View::Network {
        let requests = d["ping_requests"].as_u64();
        let replies = d["ping_replies"].as_u64();
        let pending_pings = d["ping_pending"].as_u64();
        vec![
            latency,
            Channel {
                label: "PINGS",
                short: "PINGS",
                sub: "received",
                figure: requests.map(|v| v.to_string()),
                unit: "",
                exact: requests.map(kit::grouped),
                meter: Meter::State(vec![span("from the server", t.faint)]),
                caption: vec![span("requests", t.faint)],
            },
            Channel {
                label: "REPLIES",
                short: "REPLIES",
                sub: "sent",
                figure: replies.map(|v| v.to_string()),
                unit: "",
                exact: replies.map(kit::grouped),
                meter: Meter::Gauge(
                    match (replies, requests) {
                        (Some(a), Some(b)) if b > 0 => a as f64 / b as f64,
                        _ => 0.,
                    },
                    match (replies, requests) {
                        (Some(a), Some(b)) if b > 0 => format!("{:.0}%", a as f64 / b as f64 * 100.),
                        _ => "—".into(),
                    },
                ),
                caption: vec![span("answered", t.faint)],
            },
            Channel {
                label: "PENDING",
                short: "PENDING",
                sub: "awaiting",
                figure: pending_pings.map(|v| v.to_string()),
                unit: "",
                exact: pending_pings.map(kit::grouped),
                meter: Meter::State(match pending_pings {
                    Some(0) => vec![span("● ", t.green), span("all answered", t.muted)],
                    Some(_) => vec![span("● ", t.amber), span("awaiting reply", t.muted)],
                    None => vec![span("○ ", t.faint), span("no pings yet", t.faint)],
                }),
                caption: vec![span("in flight", t.faint)],
            },
        ]
    } else {
        let gauge_note = |v: Option<u64>| v.map(|v| format!("{:.0}%", v as f64 / budget.max(1) as f64 * 100.)).unwrap_or("—".into());
        let ratio = |v: Option<u64>| v.map_or(0., |v| v as f64 / budget.max(1) as f64);
        let time = clock(app);
        vec![
            Channel {
                label: "MEMORY",
                short: "RSS",
                sub: "client",
                figure: rss.map(|v| format!("{:.1}", mb(v))),
                unit: "MB",
                exact: rss.map(|v| format!("{:.1} MB", mb(v))),
                meter: Meter::Gauge(ratio(total), gauge_note(total)),
                caption: match total {
                    Some(v) => vec![span("total ", t.faint), span(format!("{:.0}", mb(v)), t.body), span(format!(" / {:.0}", mb(budget)), t.faint)],
                    None => vec![span(format!("budget {:.0} MB", mb(budget)), t.faint)],
                },
            },
            Channel {
                label: "PEAK",
                short: "PEAK",
                sub: "sampled",
                figure: peak.map(|v| format!("{:.1}", mb(v))),
                unit: "MB",
                exact: peak.map(|v| format!("{:.1} MB", mb(v))),
                meter: Meter::Gauge(ratio(peak), gauge_note(peak)),
                caption: vec![span("highest so far", t.faint)],
            },
            latency,
            Channel {
                label: if d["connected_seconds"].is_number() { "CONNECTED" } else { "WORKER TIME" },
                short: "TIME",
                sub: "",
                figure: time.map(|n| {
                    let n = n.max(0.) as u64;
                    if n >= 3600 {
                        format!("{}:{:02}", n / 3600, n / 60 % 60)
                    } else {
                        format!("{:02}:{:02}", n / 60, n % 60)
                    }
                }),
                unit: if time.is_some_and(|n| n >= 3600.) { "h" } else { "" },
                exact: time.map(duration),
                meter: match join_steps(app, t) {
                    Some(steps) => Meter::Steps(steps),
                    None => Meter::State(status_spans(app, t)),
                },
                caption: vec![span(join_stage(app), t.faint)],
            },
        ]
    };
    if n >= 5 {
        list.push(if app.view == View::Network {
            let messages = d["messages_received"].as_u64();
            Channel {
                label: "MESSAGES",
                short: "MSGS",
                sub: "received",
                figure: messages.map(compact),
                unit: "",
                exact: messages.map(kit::grouped),
                meter: Meter::State(match d["last_packet_age_seconds"].as_f64() {
                    Some(age) => vec![span("last packet ", t.faint), span(format!("{age:.2}s"), t.body), span(" ago", t.faint)],
                    None => vec![span("no packets yet", t.faint)],
                }),
                caption: vec![span("application messages", t.faint)],
            }
        } else {
            let jobs = d["active_jobs"].as_u64();
            Channel {
                label: "LUAU",
                short: "LUAU",
                sub: "jobs",
                figure: jobs.map(|v| v.to_string()),
                unit: "",
                exact: jobs.map(|v| format!("{v} active")),
                meter: Meter::State(if d["luau_ready"] == true {
                    vec![span("● ", t.green), span("ready", t.muted)]
                } else {
                    vec![span("○ ", t.faint), span("waiting", t.faint)]
                }),
                caption: vec![
                    span(count(&d["vm_requests"]), t.body),
                    span(" calls  ", t.faint),
                    span(count(&d["pending_tasks"]), t.body),
                    span(" tasks", t.faint),
                ],
            }
        });
    }
    list.truncate(n);
    list
}
fn meter(frame: &mut Frame, r: Rect, m: &Meter, t: Theme) {
    match m {
        Meter::Gauge(ratio, note) => {
            let note_w = note.chars().count() as u16 + 1;
            let gauge_w = r.width.saturating_sub(note_w);
            let mut spans = kit::gauge(*ratio, gauge_w, t.accent, t.line_hi);
            spans.push(span(format!("{note:>w$}", w = note_w as usize), t.body));
            put(frame, r, Line::from(spans));
        }
        Meter::Spark(values) => {
            let width = r.width as usize;
            let tail: Vec<Option<f64>> = values.iter().rev().take(width).rev().copied().collect();
            let pad = width.saturating_sub(tail.len());
            if tail.iter().all(Option::is_none) {
                put(frame, r, Line::from(span("─".repeat(width), t.line_hi)));
            } else {
                let (low, high) = kit::spark_range(&tail);
                let line = kit::sparkline(&tail, low, high);
                put(frame, Rect::new(r.x + pad as u16, r.y, r.width.saturating_sub(pad as u16), 1), Line::from(span(line, t.accent)));
            }
        }
        Meter::State(spans) => put(frame, r, Line::from(kit::clip(spans.clone(), r.width as usize))),
        Meter::Steps(colors) => {
            let n = colors.len().max(1) as u16;
            let seg = (r.width.saturating_sub(n - 1) / n).max(1);
            let mut spans = Vec::new();
            for (i, color) in colors.iter().enumerate() {
                if i > 0 {
                    spans.push(Span::raw(" "));
                }
                let w = if i + 1 == colors.len() { r.width.saturating_sub((seg + 1) * (n - 1)) } else { seg };
                spans.push(span("━".repeat(w as usize), *color));
            }
            put(frame, r, Line::from(spans));
        }
    }
}
pub(super) fn metrics(frame: &mut Frame, app: &App, r: Rect, t: Theme) {
    let n = channel_count(r);
    let rects = channel_rects(r, n);
    let width = rects.first().map_or(0, |c| c.width);
    for (c, ch) in rects.iter().zip(channels(app, t, n, width)) {
        let label = if c.width < 18 { ch.short } else { ch.label };
        let exact = ch.exact.clone();
        let exact_spans = |emphasis: bool| -> Vec<Span<'static>> {
            match &exact {
                Some(text) => {
                    let (number, unit) = text.split_once(' ').unwrap_or((text.as_str(), ""));
                    let mut s = vec![if emphasis { bold(number.to_owned(), t.text) } else { span(number.to_owned(), t.text) }];
                    if !unit.is_empty() {
                        s.push(span(format!(" {unit}"), t.muted));
                    }
                    s
                }
                None => vec![span("—", t.faint)],
            }
        };
        if c.height >= 6 {
            put(frame, row(*c, 0), Line::from(span(label, t.muted)));
            if !ch.sub.is_empty() {
                put_right(frame, row(*c, 0), Line::from(span(ch.sub, t.faint)));
            }
            let figure = ch.figure.clone().unwrap_or("--".into());
            let unit_w = if ch.unit.is_empty() { 0 } else { ch.unit.len() as u16 + 1 };
            if kit::segment_width(&figure) + unit_w <= c.width {
                let color = if ch.figure.is_some() { t.text } else { t.line_hi };
                kit::segments(frame, c.x, c.y + 1, &figure, color);
                if !ch.unit.is_empty() {
                    put(
                        frame,
                        Rect::new(c.x + kit::segment_width(&figure) + 1, c.y + 3, unit_w, 1),
                        Line::from(span(ch.unit, t.muted)),
                    );
                }
            } else {
                put(frame, row(*c, 2), Line::from(exact_spans(true)));
            }
            meter(frame, row(*c, 4), &ch.meter, t);
            let mut caption = exact_spans(false);
            caption.push(span("  ", t.faint));
            caption.extend(ch.caption.clone());
            put(frame, row(*c, 5), Line::from(kit::clip(caption, c.width as usize)));
        } else if c.height == 1 {
            let value = Line::from(exact_spans(true));
            let room = (c.width as usize).saturating_sub(value.width() + 1);
            let label = [ch.label, ch.short].into_iter().find(|l| l.len() <= room).unwrap_or("");
            put(frame, row(*c, 0), Line::from(span(label, t.muted)));
            put_right(frame, row(*c, 0), value);
        } else if c.height >= 3 {
            put(frame, row(*c, 0), Line::from(span(label, t.muted)));
            if !ch.sub.is_empty() && c.width >= 22 {
                put_right(frame, row(*c, 0), Line::from(span(ch.sub, t.faint)));
            }
            put(frame, row(*c, 1), Line::from(exact_spans(true)));
            meter(frame, row(*c, 2), &ch.meter, t);
        } else {
            let value = Line::from(exact_spans(true));
            let room = (c.width as usize).saturating_sub(value.width() + 1);
            let label = [ch.label, ch.short].into_iter().find(|l| l.len() <= room).unwrap_or("");
            put(frame, row(*c, 0), Line::from(span(label, t.muted)));
            put_right(frame, row(*c, 0), value);
            meter(frame, row(*c, 1), &ch.meter, t);
        }
    }
}

pub(super) fn welcome_area(body: Rect) -> Rect {
    inner(body)
}
fn welcome_layout(area: Rect) -> (Option<Rect>, Rect) {
    if area.width >= 90 && area.height >= 14 {
        let mark_w = 28.min(area.width / 3);
        let mark_h = (mark_w / 2).min(area.height);
        let mark = Rect::new(area.x + 2, area.y + area.height.saturating_sub(mark_h) / 2, mark_w, mark_h);
        let x = mark.right() + 6;
        (Some(mark), Rect::new(x, area.y, area.right().saturating_sub(x), area.height))
    } else {
        (None, area)
    }
}
fn welcome_top(copy: Rect) -> u16 {
    copy.y + copy.height.saturating_sub(9) / 2
}
pub(super) fn welcome_actions(area: Rect) -> [(Rect, Action); 2] {
    let (_, copy) = welcome_layout(area);
    let width = 34.min(copy.width);
    let y = (welcome_top(copy) + 6).min(copy.bottom().saturating_sub(2));
    [
        (Rect::new(copy.x, y, width, 1), Action::Search),
        (Rect::new(copy.x, y + 1, width, 1), Action::Sandbox),
    ]
}
pub(super) fn welcome(frame: &mut Frame, app: &App, body: Rect, t: Theme) {
    kit::title(frame, body.x + 1, body.y, body.width.saturating_sub(4), vec![bold("NO SESSION", t.text)]);
    let area = welcome_area(body);
    if area.height < 4 {
        return;
    }
    let (mark, copy) = welcome_layout(area);
    if let Some(mark) = mark {
        if !(workspace_visible(app) && draw_mark(frame, app, Slot::Welcome, mark, t)) {
            frame.render_widget(
                Paragraph::new(vec![Line::from(bold("rove", t.accent_text))]).alignment(Alignment::Center),
                Rect::new(mark.x, mark.y + mark.height / 2, mark.width, 1),
            );
        }
    }
    let y = welcome_top(copy);
    let text = Rect::new(copy.x, y, copy.width, 5.min(copy.bottom().saturating_sub(y)));
    frame.render_widget(
        Paragraph::new(vec![
            Line::from(span("READY", t.muted)),
            Line::from(""),
            Line::from(bold("Nothing is running yet.", t.text)),
            Line::from(span(
                "Join a game to measure memory, latency and scripts live, or try Luau in a local sandbox.",
                t.muted,
            )),
        ])
        .wrap(Wrap { trim: true }),
        text,
    );
    for (i, (r, _)) in welcome_actions(area).iter().enumerate() {
        let line = if i == 0 {
            Line::from(vec![span(" f2", t.bg), span("        find a game", t.bg), span(" → ", t.bg)])
        } else {
            Line::from(vec![span(" :sandbox", t.muted), span("  try local sandbox", t.text)])
        };
        frame.render_widget(
            Paragraph::new(line).style(if i == 0 {
                style(t.bg).bg(t.accent).add_modifier(Modifier::BOLD)
            } else {
                style(t.text).bg(t.raised)
            }),
            *r,
        );
    }
}

/// What is running: the game's cover and facts, or the sandbox's.
pub(super) fn session_card(frame: &mut Frame, app: &App, cell: Rect, t: Theme) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("SESSION", t.text)]);
    let inside = inner(cell);
    if inside.height < 2 {
        return;
    }
    let d = &app.telemetry;
    let mut facts: Vec<(&str, Vec<Span<'static>>)> = vec![("state", status_spans(app, t))];
    let mut y = inside.y;
    match app.target.as_ref() {
        Some(Target::Game(game)) => {
            let rows_needed = 7;
            if inside.height >= rows_needed + 6 && workspace_visible(app) {
                let cover_h = (inside.height - rows_needed).min(inside.width / 2 + 1);
                let cover = Rect::new(inside.x, y, inside.width, cover_h);
                let art = app.images.borrow().art.get(game.place_id).and_then(|a| a.pictures.first()).cloned();
                let drawn = match art {
                    Some(image) => picture(app, frame, Slot::Session, ImageKey::new(game.place_id, 0, app.theme, cover), cover, t, || Source::Picture(image)),
                    None => false,
                };
                if !drawn {
                    gallery::placeholder(frame, cover, t, if theme::pictures() { "loading artwork…" } else { "" });
                }
                y += cover_h + 1;
            }
            put(frame, Rect::new(inside.x, y, inside.width, 1), Line::from(bold(kit::fit(&kit::name(&game.name), inside.width as usize), t.text)));
            y += 1;
            if !game.creator.is_empty() {
                put(frame, Rect::new(inside.x, y, inside.width, 1), Line::from(span(kit::fit(&game.creator, inside.width as usize), t.muted)));
                y += 1;
            }
            facts.push(("place", vec![span(game.place_id.to_string(), t.body)]));
            if let Some(job) = d["job_id"].as_str() {
                facts.push(("server", vec![span(kit::fit(job, 13), t.body)]));
            }
            if let Some(account) = d["account"].as_str() {
                facts.push(("account", vec![span(kit::fit(account, 18), t.body)]));
            }
        }
        _ => {
            let name = app.target.as_ref().map(Target::name).unwrap_or("no session");
            put(frame, Rect::new(inside.x, y, inside.width, 1), Line::from(bold(name.to_owned(), t.text)));
            put(
                frame,
                Rect::new(inside.x, y + 1, inside.width, 1),
                Line::from(span(kit::fit("official VM · fixture world", inside.width as usize), t.muted)),
            );
            y += 2;
            facts.push(("luau", if d["luau_ready"] == true {
                vec![span("● ", t.green), span("ready", t.body)]
            } else {
                vec![span("○ ", t.faint), span("waiting", t.muted)]
            }));
            facts.push(("jobs", vec![span(count(&d["active_jobs"]), t.body)]));
            facts.push(("vm calls", vec![span(count(&d["vm_requests"]), t.body)]));
            facts.push(("tasks", vec![span(count(&d["pending_tasks"]), t.body)]));
        }
    }
    if let Some(stage) = d["load_stage"].as_str() {
        let nodes = d["load_progress"]["world_nodes"].as_u64().map(|n| format!(" · {} nodes", kit::grouped(n))).unwrap_or_default();
        facts.push(("stage", vec![span(format!("{stage}{nodes}"), if stage == "ready" { t.body } else { t.amber })]));
    }
    y += 1;
    for (key, value) in facts {
        if y >= inside.bottom() {
            break;
        }
        spec(frame, Rect::new(inside.x, y, inside.width, 1), key, value, t);
        y += 1;
    }
    if inside.bottom() > y + 1 {
        put(frame, row(inside, inside.height - 1), Line::from(vec![span("f2", t.body), span(" switch game", t.faint)]));
    }
}

/// Every transport counter the session reports, as a two-column table.
pub(super) fn network_details(frame: &mut Frame, app: &App, cell: Rect, t: Theme) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("TRAFFIC", t.text)]);
    let inside = inner(cell);
    let d = &app.telemetry;
    let ms = |v: &Value| v.as_f64().map(|n| format!("{n:.0} ms")).unwrap_or("—".into());
    let fields: Vec<(&str, String)> = vec![
        ("application messages", count(&d["messages_received"])),
        ("ping requests received", count(&d["ping_requests"])),
        ("ping replies sent", count(&d["ping_replies"])),
        ("pending replies", count(&d["ping_pending"])),
        ("physics frames sent", count(&d["physics_frames_sent"])),
        (
            "last packet",
            d["last_packet_age_seconds"].as_f64().map(|n| format!("{n:.2}s ago")).unwrap_or_else(|| "—".into()),
        ),
        ("unreliable packets", count(&d["unreliable_packets_received"])),
        ("datagram frames", count(&d["quic_datagram_frames_received"])),
        ("owned part records", count(&d["owned_part_records_sent"])),
        ("contact packets sent", count(&d["physics_contact_packets_sent"])),
        ("receive lag", ms(&d["receive_lag_ms"])),
        ("vm queue lag", ms(&d["vm_queue_lag_ms"])),
    ];
    let columns = if inside.width >= 84 { 2 } else { 1 };
    let per = (inside.height as usize).max(1);
    let col_w = if columns == 2 { (inside.width - 4) / 2 } else { inside.width.min(60) };
    for (i, (key, value)) in fields.into_iter().enumerate() {
        let (col, r) = (i / per, i % per);
        if col >= columns {
            break;
        }
        let x = inside.x + col as u16 * (col_w + 4);
        let rect = Rect::new(x, inside.y + r as u16, col_w, 1);
        spec(frame, rect, key, vec![span(value.clone(), if value == "—" { t.faint } else { t.text })], t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Options;
    #[test]
    fn join_progress_lights_the_stages_a_game_join_has_passed() {
        let t = THEMES[0];
        let mut app = App::new(Options::default(), None);
        assert!(join_steps(&app, t).is_none(), "no game, no join bar");
        app.target = Some(Target::Game(crate::search::direct("189707").unwrap()));
        for (telemetry, green, amber) in [
            (serde_json::json!({"phase":"authenticating"}), 0, Some(0)),
            (serde_json::json!({"phase":"allocating"}), 1, Some(1)),
            (serde_json::json!({"phase":"connecting"}), 2, Some(2)),
            (serde_json::json!({"phase":"connected","load_stage":"world","load_progress":{"world_nodes":1284}}), 3, Some(3)),
            (serde_json::json!({"phase":"connected","luau_ready":true,"load_stage":"ready"}), 5, None),
        ] {
            app.telemetry = telemetry;
            let steps = join_steps(&app, t).unwrap();
            assert_eq!(steps.iter().filter(|c| **c == t.green).count(), green);
            assert_eq!(steps.iter().position(|c| *c == t.amber), amber);
        }
        app.telemetry = serde_json::json!({"phase":"connected","load_stage":"world","load_progress":{"world_nodes":1284}});
        assert_eq!(join_stage(&app), "loading world 1,284");
        app.telemetry = serde_json::json!({"phase":"error"});
        assert!(join_steps(&app, t).is_none());
    }
}
