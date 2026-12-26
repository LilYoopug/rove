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
fn stopped(app: &App) -> bool {
    matches!(phase(app), "error" | "failed" | "ended")
}

/// Where the top bar says you are.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Place {
    Workspace,
    Discover,
    Gallery,
}
/// The top bar: the wordmark, what is running or where you are, and on the
/// right the session state (once, as a dot and a word) and its clock.
pub(super) fn header(frame: &mut Frame, app: &App, r: Rect, t: Theme, place: Place) {
    if r.height == 0 {
        return;
    }
    let narrow = r.width < 68;
    let mut right = status_spans(app, t, narrow);
    if let Some(n) = clock(app) {
        right.push(span("  ", t.faint));
        right.push(span(duration(n), t.text));
    }
    let right_line = Line::from(right);
    let right_w = right_line.width() as u16 + 2;
    put_right(frame, r, right_line);
    let mut left = vec![bold("rove", t.accent_text), span(" / ", t.faint)];
    let room = r.width.saturating_sub(right_w + 7) as usize;
    let (context, subtitle): (String, Option<&str>) = match (place, &app.target) {
        (Place::Discover, _) => ("find a game".into(), None),
        (Place::Gallery, _) => ("gallery".into(), None),
        (Place::Workspace, Some(Target::Sandbox)) => ("local Luau sandbox".into(), Some("offline · fixture world")),
        (Place::Workspace, Some(Target::PrivateLink(_))) => ("private server".into(), Some("from a share link")),
        (Place::Workspace, Some(Target::Game(game))) => {
            let by_id = game.name == format!("place {}", game.place_id);
            (kit::name(&game.name), Some(if by_id { "joined by place ID" } else { "public server" }))
        }
        (Place::Workspace, None) => ("no session".into(), None),
    };
    let shown = kit::fit(&context, room);
    let used = shown.chars().count();
    left.push(bold(shown, t.text));
    if let Some(subtitle) = subtitle.filter(|s| used + s.chars().count() + 3 <= room) {
        left.push(span(format!("  {subtitle}"), t.muted));
    }
    put(frame, Rect::new(r.x, r.y, r.width.saturating_sub(right_w), 1), Line::from(left));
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
fn ready_spans(app: &App, t: Theme) -> Vec<Span<'static>> {
    if app.telemetry["luau_ready"] == true {
        vec![span("● ", t.green), span("ready", t.body)]
    } else {
        vec![span("○ ", t.faint), span("waiting", t.muted)]
    }
}
/// The session rail: where to go, the tools, how the session is doing (its
/// state is in the top bar) and what the next launch will use.
pub(super) fn sidebar(frame: &mut Frame, app: &App, side: Rect, cell: Rect, t: Theme) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("session", t.text)]);
    for (offset, label) in [(0, "navigate"), (6, "tools")] {
        put(frame, row(side, offset), Line::from(span(label, t.faint)));
    }
    let plain = theme::plain(&t);
    for (offset, action, key, label) in NAV {
        let r = row(side, offset);
        if r.height == 0 {
            continue;
        }
        let active = matches!(action, Action::View(v) if v == app.view);
        if active {
            fill(frame, Rect::new(cell.x + 1, r.y, cell.width.saturating_sub(2), 1), t.select);
            if !plain {
                if let Some(c) = frame.buffer_mut().cell_mut((cell.x + 1, r.y)) {
                    c.set_char('▎').set_fg(t.accent);
                }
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
    let mut rows: Vec<(&str, Vec<Span<'static>>)> = vec![
        ("luau", ready_spans(app, t)),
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
            vec![span(kit::fit(d["account"].as_str().unwrap_or(if sandbox { "none needed" } else { "—" }), 14), t.body)],
        ),
    ];
    if let Some(stage) = d["load_stage"].as_str().filter(|s| *s != "ready") {
        let nodes = d["load_progress"]["world_nodes"].as_u64().map(|n| format!(" {}", kit::grouped(n))).unwrap_or_default();
        rows.push(("loading", vec![span(kit::fit(&format!("{stage}{nodes}"), 14), t.amber)]));
    }
    if d["active_jobs"].is_number() {
        rows.push(("jobs", vec![span(count(&d["active_jobs"]), t.body)]));
    }
    let start = 12;
    if side.height > start + 1 {
        put(frame, row(side, start), Line::from(span("status", t.faint)));
        for (i, (key, value)) in rows.into_iter().enumerate() {
            let r = row(side, start + 1 + i as u16);
            if r.height > 0 && r.y + 9 < side.bottom() {
                spec(frame, r, key, value, t);
            }
        }
    }
    if side.height >= 30 {
        let base = side.height - 8;
        put(frame, row(side, base), Line::from(span("next launch", t.faint)));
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
        put(frame, row(side, side.height - 1), Line::from(vec![span("ctrl+k", t.text), span("  all actions", t.muted)]));
    }
}

enum Meter {
    /// A level against a full scale, with its note (a percentage).
    Gauge(f64, String),
    Spark(Vec<Option<f64>>),
    State(Vec<Span<'static>>),
    /// The five stages of a game join: done, current, pending.
    Steps(usize),
    None,
}
/// How far a game join has come: signing in, finding a server, connecting,
/// loading the world, starting Luau. None when there is no join under way.
fn join_done(app: &App) -> Option<usize> {
    if !matches!(app.target, Some(Target::Game(_) | Target::PrivateLink(_))) {
        return None;
    }
    let d = &app.telemetry;
    Some(match phase(app) {
        "starting" | "authenticating" => 0,
        "allocating" => 1,
        "connecting" | "teleporting" => 2,
        "connected" if d["luau_ready"] == true => return None,
        "connected" => 3 + usize::from(d["load_stage"].as_str().is_some_and(|s| s == "runtime" || s == "local_player")),
        _ => return None,
    })
}
fn join_stage(app: &App) -> String {
    let d = &app.telemetry;
    match phase(app) {
        "starting" | "authenticating" => "signing in…".into(),
        "allocating" => "finding a server…".into(),
        "connecting" => "connecting…".into(),
        "teleporting" => "teleporting…".into(),
        "connected" => match d["load_progress"]["world_nodes"].as_u64() {
            Some(n) => format!("loading world {}…", kit::grouped(n)),
            None => format!("loading {}…", d["load_stage"].as_str().unwrap_or("world")),
        },
        other => other.to_owned(),
    }
}
fn steps_spans(done: usize, width: u16, t: Theme) -> Vec<Span<'static>> {
    let n = 5u16;
    let seg = (width.saturating_sub(n - 1) / n).max(1);
    let mono = theme::mono();
    let mut spans = Vec::new();
    for i in 0..n as usize {
        if i > 0 {
            spans.push(Span::raw(" "));
        }
        let w = if i + 1 == n as usize { width.saturating_sub((seg + 1) * (n - 1)) } else { seg } as usize;
        spans.push(if i < done {
            Span::styled("━".repeat(w), style(t.green).add_modifier(if mono { Modifier::BOLD } else { Modifier::empty() }))
        } else if i == done {
            span((if mono { "╍" } else { "━" }).repeat(w), t.amber)
        } else {
            span("─".repeat(w), t.line)
        });
    }
    spans
}
struct Channel {
    label: &'static str,
    /// A shorter label for one-row bridges.
    short: &'static str,
    qualifier: &'static str,
    /// The figure for the numerals, and its unit.
    figure: Option<String>,
    unit: &'static str,
    /// The exact readout row (figure, unit and context).
    exact: Vec<Span<'static>>,
    /// The readout row for a channel too narrow for `exact`: the same
    /// figure with shorter context. Empty: `exact` is cut.
    brief: Vec<Span<'static>>,
    /// The value on a one-row bridge.
    value: Option<String>,
    /// Why there is no value.
    reason: &'static str,
    meter: Meter,
}
fn unit_spans(number: String, unit: &str, t: Theme) -> Vec<Span<'static>> {
    let mut s = vec![span(number, t.text)];
    if !unit.is_empty() {
        s.push(span(format!(" {unit}"), t.muted));
    }
    s
}
/// Five channels (with Luau or messages) when there is studio room.
fn channel_count(area: Rect) -> usize {
    if area.width >= 180 && area.height >= 40 {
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
/// The channels as laid out: one row of n channels, or two rows of two on
/// a narrow terminal.
fn layout(r: Rect, area: Rect) -> Vec<Rect> {
    if area.width < 68 && r.height >= 2 {
        let top = channel_rects(Rect::new(r.x, r.y, r.width, 1), 2);
        let bottom = channel_rects(Rect::new(r.x, r.y + 1, r.width, 1), 2);
        // memory, latency / peak, time
        vec![top[0], bottom[0], top[1], bottom[1]]
    } else if area.width < 68 {
        channel_rects(r, 2)
    } else {
        channel_rects(r, channel_count(area))
    }
}
pub(super) fn channel_dividers(r: Rect, area: Rect) -> Vec<u16> {
    let rects = if area.width < 68 { channel_rects(Rect::new(r.x, r.y, r.width, 1), 2) } else { channel_rects(r, channel_count(area)) };
    rects.iter().take(rects.len().saturating_sub(1)).map(|c| c.right() + 1).collect()
}
fn rtt_history(app: &App, n: usize) -> Vec<Option<f64>> {
    let mut values: Vec<Option<f64>> = app.samples.iter().rev().take(n).map(|s| s.rtt_ms).collect();
    values.reverse();
    values
}
fn seconds_label(n: u64) -> String {
    if n.is_multiple_of(3600) {
        format!("{}h", n / 3600)
    } else if n.is_multiple_of(60) {
        format!("{}m", n / 60)
    } else {
        format!("{n}s")
    }
}
fn channels(app: &App, t: Theme, n: usize, width: u16) -> Vec<Channel> {
    let d = &app.telemetry;
    let budget = d["ram_budget_bytes"].as_u64().unwrap_or(app.ram_budget.limit_bytes());
    let rss = d["rss_bytes"].as_u64();
    let peak = d["peak_sampled_rss_bytes"].as_u64();
    let total = d["total_rss_bytes"].as_u64();
    let rtt = d["rtt_ms"].as_f64().filter(|v| v.is_finite());
    let history = rtt_history(app, width as usize);
    let low = history.iter().flatten().copied().reduce(f64::min);
    let high = history.iter().flatten().copied().reduce(f64::max);
    let sandbox = matches!(app.target, Some(Target::Sandbox));
    let mut latency_exact = rtt.map(|v| unit_spans(format!("{v:.0}"), "ms", t)).unwrap_or_default();
    let mut latency_brief = vec![];
    if let (Some(lo), Some(hi)) = (low, high) {
        let range = if format!("{lo:.0}") == format!("{hi:.0}") { format!("{lo:.0}") } else { format!("{lo:.0}–{hi:.0}") };
        latency_brief = latency_exact.clone();
        latency_brief.extend([span("  range ", t.muted), span(range.clone(), t.text)]);
        latency_exact.extend([span("  range ", t.muted), span(range, t.text), span(" ms", t.muted)]);
    }
    let latency = Channel {
        label: "latency",
        short: "rtt",
        qualifier: "transport",
        figure: rtt.map(|v| format!("{v:.0}")),
        unit: "ms",
        exact: latency_exact,
        brief: latency_brief,
        value: rtt.map(|v| format!("{v:.0} ms")),
        reason: if sandbox { "offline sandbox" } else { "no transport yet" },
        meter: if rtt.is_some() { Meter::Spark(history) } else { Meter::None },
    };
    let mut list = if app.view == View::Network {
        let requests = d["ping_requests"].as_u64();
        let replies = d["ping_replies"].as_u64();
        let pending_pings = d["ping_pending"].as_u64();
        let share = match (replies, requests) {
            (Some(a), Some(b)) if b > 0 => Some(a as f64 / b as f64),
            _ => None,
        };
        vec![
            latency,
            Channel {
                label: "pings",
                short: "pings",
                qualifier: "from the server",
                figure: requests.map(|v| v.to_string()),
                unit: "",
                exact: requests.map(|v| vec![span(kit::grouped(v), t.text), span(" received", t.muted)]).unwrap_or_default(),
                brief: vec![],
                value: requests.map(kit::grouped),
                reason: "no pings yet",
                meter: Meter::None,
            },
            Channel {
                label: "replies",
                short: "replies",
                qualifier: "sent",
                figure: replies.map(|v| v.to_string()),
                unit: "",
                exact: replies.map(|v| vec![span(kit::grouped(v), t.text), span(" answered", t.muted)]).unwrap_or_default(),
                brief: vec![],
                value: replies.map(kit::grouped),
                reason: "no replies yet",
                meter: match share {
                    Some(s) => Meter::Gauge(s, format!("{:.0}%", s * 100.)),
                    None => Meter::None,
                },
            },
            Channel {
                label: "pending",
                short: "pending",
                qualifier: "replies",
                figure: pending_pings.map(|v| v.to_string()),
                unit: "",
                exact: pending_pings.map(|v| vec![span(kit::grouped(v), t.text), span(" in flight", t.muted)]).unwrap_or_default(),
                brief: vec![],
                value: pending_pings.map(kit::grouped),
                reason: "no pings yet",
                meter: match pending_pings {
                    Some(0) => Meter::State(vec![span("● ", t.green), span("all answered", t.muted)]),
                    Some(n) => Meter::State(vec![span("● ", t.amber), span(format!("{} in flight", kit::grouped(n)), t.muted)]),
                    None => Meter::None,
                },
            },
        ]
    } else {
        let percent = |v: u64| format!("{:.0}%", v as f64 / budget.max(1) as f64 * 100.);
        let ratio = |v: u64| v as f64 / budget.max(1) as f64;
        let time = clock(app);
        let mut memory_exact = rss.map(|v| unit_spans(format!("{:.1}", mb(v)), "MB", t)).unwrap_or_default();
        let mut memory_brief = memory_exact.clone();
        match total {
            Some(v) => {
                memory_exact.extend([span("  total ", t.muted), span(format!("{:.0}", mb(v)), t.text), span(format!(" / {:.0}", mb(budget)), t.muted)]);
                memory_brief.extend([span("  total ", t.muted), span(format!("{:.0}", mb(v)), t.text)]);
            }
            None if rss.is_some() => {
                memory_exact.push(span(format!("  budget {:.0} MB", mb(budget)), t.muted));
                memory_brief.push(span(format!("  budget {:.0}", mb(budget)), t.muted));
            }
            None => {}
        }
        let mut peak_exact = peak.map(|v| unit_spans(format!("{:.1}", mb(v)), "MB", t)).unwrap_or_default();
        let mut peak_brief = peak_exact.clone();
        if peak.is_some() {
            peak_exact.push(span("  highest so far", t.faint));
            peak_brief.push(span("  highest", t.faint));
        }
        let joining = join_done(app);
        let mut time_exact = time.map(|n| vec![span(duration(n), t.text)]).unwrap_or_default();
        let time_brief = time_exact.clone();
        if stopped(app) {
            time_exact.push(span("  stopped", t.red));
        } else if joining.is_some() {
            time_exact = vec![span(join_stage(app), t.muted)];
        } else if time.is_some() {
            time_exact.push(span(format!(" of {}", seconds_label(app.options.seconds)), t.muted));
        }
        let time_brief = if joining.is_some() || stopped(app) { vec![] } else { time_brief };
        vec![
            Channel {
                label: "memory",
                short: "mem",
                qualifier: "client",
                figure: rss.map(|v| format!("{:.1}", mb(v))),
                unit: "MB",
                exact: memory_exact,
                brief: memory_brief,
                value: rss.map(|v| format!("{:.1} MB", mb(v))),
                reason: "no sample yet",
                // The figure above it against the budget, as the peak's
                // gauge is: the total is on the readout row.
                meter: match rss {
                    Some(v) => Meter::Gauge(ratio(v), percent(v)),
                    None => Meter::None,
                },
            },
            Channel {
                label: "peak",
                short: "peak",
                qualifier: "sampled",
                figure: peak.map(|v| format!("{:.1}", mb(v))),
                unit: "MB",
                exact: peak_exact,
                brief: peak_brief,
                value: peak.map(|v| format!("{:.1} MB", mb(v))),
                reason: "no sample yet",
                meter: match peak {
                    Some(v) => Meter::Gauge(ratio(v), percent(v)),
                    None => Meter::None,
                },
            },
            latency,
            Channel {
                label: if d["connected_seconds"].is_number() { "connected" } else { "worker time" },
                short: "time",
                qualifier: "",
                figure: time.map(|n| {
                    let n = n.max(0.) as u64;
                    if n >= 3600 {
                        format!("{}:{:02}", n / 3600, n / 60 % 60)
                    } else {
                        format!("{:02}:{:02}", n / 60, n % 60)
                    }
                }),
                unit: if time.is_some_and(|n| n >= 3600.) { "h" } else { "" },
                exact: time_exact,
                brief: time_brief,
                value: time.map(duration),
                reason: "not started",
                meter: match (joining, time) {
                    (Some(done), _) => Meter::Steps(done),
                    (None, Some(n)) => Meter::Gauge(n / app.options.seconds.max(1) as f64, String::new()),
                    _ => Meter::None,
                },
            },
        ]
    };
    if n >= 5 {
        list.push(if app.view == View::Network {
            let messages = d["messages_received"].as_u64();
            Channel {
                label: "messages",
                short: "msgs",
                qualifier: "received",
                figure: messages.map(compact),
                unit: "",
                exact: match d["last_packet_age_seconds"].as_f64() {
                    Some(age) => vec![span("last packet ", t.muted), span(format!("{age:.2}s"), t.text), span(" ago", t.muted)],
                    None => vec![],
                },
                brief: match d["last_packet_age_seconds"].as_f64() {
                    Some(age) => vec![span(format!("{age:.2}s"), t.text), span(" ago", t.muted)],
                    None => vec![],
                },
                value: messages.map(kit::grouped),
                reason: "no packets yet",
                meter: Meter::None,
            }
        } else {
            let jobs = d["active_jobs"].as_u64();
            Channel {
                label: "luau",
                short: "luau",
                qualifier: "jobs",
                figure: jobs.map(|v| v.to_string()),
                unit: "",
                exact: jobs
                    .map(|v| {
                        vec![
                            span(v.to_string(), t.text),
                            span(" active · ", t.muted),
                            span(count(&d["vm_requests"]), t.text),
                            span(" calls · ", t.muted),
                            span(count(&d["pending_tasks"]), t.text),
                            span(" tasks", t.muted),
                        ]
                    })
                    .unwrap_or_default(),
                brief: jobs
                    .map(|_| vec![span(count(&d["vm_requests"]), t.text), span(" calls · ", t.muted), span(count(&d["pending_tasks"]), t.text), span(" tasks", t.muted)])
                    .unwrap_or_default(),
                value: jobs.map(|v| format!("{v} active")),
                reason: "no Luau yet",
                meter: Meter::State(ready_spans(app, t)),
            }
        });
    }
    list.truncate(n);
    list
}
fn meter(frame: &mut Frame, r: Rect, m: &Meter, t: Theme) {
    match m {
        Meter::Gauge(ratio, note) => {
            let note_w = if note.is_empty() { 0 } else { note.chars().count() as u16 + 1 };
            let mut spans = kit::gauge(*ratio, r.width.saturating_sub(note_w), t.accent, t.line);
            if !note.is_empty() {
                spans.push(span(format!("{note:>w$}", w = note_w as usize), t.text));
            }
            put(frame, r, Line::from(spans));
        }
        Meter::Spark(values) => {
            let width = r.width as usize;
            let tail: Vec<Option<f64>> = values.iter().rev().take(width).rev().copied().collect();
            let pad = width.saturating_sub(tail.len());
            if tail.iter().all(Option::is_none) {
                put(frame, r, Line::from(span("─".repeat(width), t.line)));
            } else {
                let (low, high) = kit::spark_range(&tail);
                let line = kit::sparkline(&tail, low, high);
                put(frame, Rect::new(r.x + pad as u16, r.y, r.width.saturating_sub(pad as u16), 1), Line::from(span(line, t.accent)));
            }
        }
        Meter::State(spans) => put(frame, r, Line::from(kit::clip(spans.clone(), r.width as usize))),
        Meter::Steps(done) => put(frame, r, Line::from(steps_spans(*done, r.width, t))),
        Meter::None => {}
    }
}
/// The bridge: a channel per measurement. Tall bridges show each figure in
/// numerals over a meter and an exact readout; short ones show one row.
pub(super) fn metrics(frame: &mut Frame, app: &App, r: Rect, area: Rect, t: Theme) {
    let n = if area.width < 68 { 4 } else { channel_count(area) };
    let rects = layout(r, area);
    let width = rects.first().map_or(0, |c| c.width);
    let list = channels(app, t, n, width);
    if area.width < 68 {
        // Narrow: memory | latency over peak | clock, no gauges; one row
        // keeps memory | latency.
        let picks: Vec<&Channel> = if r.height >= 2 { list.iter().collect() } else { list.iter().step_by(2).collect() };
        for (c, ch) in rects.iter().zip(picks) {
            let value = ch.value.clone().map(|v| {
                let (number, unit) = v.split_once(' ').unwrap_or((v.as_str(), ""));
                Line::from(unit_spans(number.to_owned(), unit, t))
            });
            let clock = ch.short == "time";
            if !clock {
                put(frame, *c, Line::from(span(ch.label, t.muted)));
            }
            match value {
                Some(line) if clock => put(frame, *c, line),
                Some(line) => put_right(frame, *c, line),
                None => put_right(frame, *c, Line::from(span("—", t.muted))),
            }
        }
        return;
    }
    if r.height >= 6 {
        // One size for the whole row: numerals only when every measured
        // figure fits, decimals dropped first.
        let plans: Vec<Option<String>> = rects
            .iter()
            .zip(&list)
            .map(|(c, ch)| ch.figure.as_deref().and_then(|f| kit::big_figure(f, ch.unit, c.width)))
            .collect();
        let big = list.iter().zip(&plans).all(|(ch, plan)| ch.figure.is_none() || plan.is_some());
        for ((c, ch), plan) in rects.iter().zip(&list).zip(&plans) {
            put(frame, row(*c, 0), Line::from(span(ch.label, t.muted)));
            if !ch.qualifier.is_empty() && c.width >= 20 {
                put_right(frame, row(*c, 0), Line::from(span(ch.qualifier, t.faint)));
            }
            match (&ch.figure, plan) {
                (Some(_), Some(text)) if big => {
                    kit::draw_numerals(frame, c.x, c.y + 1, text, t.text);
                    if !ch.unit.is_empty() {
                        let x = c.x + kit::numerals_width(text).unwrap_or(0) + 1;
                        put(frame, Rect::new(x, c.y + 3, c.right().saturating_sub(x), 1), Line::from(span(ch.unit, t.muted)));
                    }
                }
                (Some(figure), _) => {
                    let mut value = vec![bold(figure.clone(), t.text)];
                    if !ch.unit.is_empty() {
                        value.push(span(format!(" {}", ch.unit), t.muted));
                    }
                    put(frame, row(*c, 2), Line::from(value));
                }
                (None, _) => put(frame, row(*c, 2), Line::from(span("—", t.muted))),
            }
            meter(frame, row(*c, 4), &ch.meter, t);
            let exact = if ch.figure.is_none() && ch.exact.is_empty() {
                vec![span(ch.reason, t.faint)]
            } else if Line::from(ch.exact.clone()).width() > c.width as usize && !ch.brief.is_empty() {
                ch.brief.clone()
            } else {
                ch.exact.clone()
            };
            put(frame, row(*c, 5), Line::from(kit::clip(exact, c.width as usize)));
        }
        return;
    }
    // One row: the label and the value; a stopped session says so.
    for (c, ch) in rects.iter().zip(&list) {
        let value = match &ch.value {
            Some(_) if ch.short == "time" && stopped(app) => Line::from(span("stopped", t.red)),
            Some(v) => {
                let (number, unit) = v.split_once(' ').unwrap_or((v.as_str(), ""));
                Line::from(unit_spans(number.to_owned(), unit, t))
            }
            None => Line::from(span("—", t.muted)),
        };
        let room = (c.width as usize).saturating_sub(value.width() + 1);
        let label = [ch.label, ch.short].into_iter().find(|l| l.len() <= room).unwrap_or("");
        put(frame, *c, Line::from(span(label, t.muted)));
        put_right(frame, *c, value);
    }
}

/// The welcome, centred as one stack: the mark (when there is room and
/// colour for it), what is going on, and the two ways to start.
struct Welcome {
    mark: Option<Rect>,
    copy: Rect,
    actions: [Rect; 2],
    side_by_side: bool,
}
const PRIMARY: &str = " f2  find a game → ";
const SECONDARY: &str = " :sandbox  try local sandbox ";
/// Whether the welcome shows the R mark: 256 colours or more, pictures on,
/// and not on the terminal's own colours.
pub(super) fn mark_shown(app: &App, t: Theme) -> bool {
    theme::pictures() && !t.ansi && app.images.borrow().enabled()
}
fn welcome_layout(area: Rect, mark: bool) -> Welcome {
    let copy_w = area.width.min(60);
    let primary_w = PRIMARY.chars().count() as u16;
    let secondary_w = SECONDARY.chars().count() as u16;
    let side_by_side = area.width >= primary_w + secondary_w + 4;
    let lines = if area.width >= 60 { 3 } else { 4 };
    let actions_h = if side_by_side { 3 } else { 4 };
    let mark_h = if mark && area.height >= 14 + lines + actions_h { 8.min(area.height / 3) } else { 0 };
    let gap = |h: u16| if h > 0 { 2 } else { 0 };
    let total = mark_h + gap(mark_h) + lines + 1 + actions_h;
    let mut y = area.y + area.height.saturating_sub(total) / 2;
    let mark = (mark_h > 0).then(|| {
        let w = mark_h * 2;
        let r = Rect::new(area.x + area.width.saturating_sub(w) / 2, y, w.min(area.width), mark_h);
        y += mark_h + 2;
        r
    });
    let copy = Rect::new(area.x + area.width.saturating_sub(copy_w) / 2, y, copy_w, lines.min(area.bottom().saturating_sub(y)));
    y += lines + 1;
    let actions = if side_by_side {
        let x = area.x + area.width.saturating_sub(primary_w + secondary_w + 2) / 2;
        [Rect::new(x, y, primary_w, 3), Rect::new(x + primary_w + 2, y, secondary_w, 3)]
    } else {
        let w = secondary_w.min(area.width);
        let x = area.x + area.width.saturating_sub(w) / 2;
        [Rect::new(x, y, w, 1), Rect::new(x, y + 2, w, 1)]
    };
    let clip = |r: Rect| r.intersection(area);
    Welcome { mark, copy, actions: [clip(actions[0]), clip(actions[1])], side_by_side }
}
pub(super) fn welcome_area(body: Rect) -> Rect {
    inner(body)
}
/// The click targets: each button as drawn, all three rows of it side by
/// side, its one row when stacked.
pub(super) fn welcome_actions(area: Rect, mark: bool) -> [(Rect, Action); 2] {
    let w = welcome_layout(area, mark);
    [(w.actions[0], Action::Search), (w.actions[1], Action::Sandbox)]
}
/// The row with each button's label.
fn welcome_labels(w: &Welcome) -> [Rect; 2] {
    let label_row = |r: Rect| if w.side_by_side && r.height >= 3 { Rect::new(r.x, r.y + 1, r.width, 1) } else { Rect::new(r.x, r.y, r.width, 1.min(r.height)) };
    [label_row(w.actions[0]), label_row(w.actions[1])]
}
pub(super) fn welcome(frame: &mut Frame, app: &App, body: Rect, t: Theme) {
    let area = welcome_area(body);
    if area.height < 4 {
        return;
    }
    let shown = mark_shown(app, t);
    let w = welcome_layout(area, shown);
    if let Some(mark) = w.mark {
        if workspace_visible(app) {
            draw_mark(frame, app, Slot::Welcome, mark, t);
        }
    }
    let text = "Join a game to measure memory, latency and scripts live, or try Luau in a local sandbox.";
    let mut lines = vec![Line::from(bold("Nothing is running yet.", t.text))];
    lines.extend(kit::wrap(text, w.copy.width as usize, 3).into_iter().map(|l| Line::from(span(l, t.muted))));
    frame.render_widget(Paragraph::new(lines).alignment(Alignment::Center), w.copy);
    let [primary, secondary] = welcome_labels(&w);
    button(frame, w.actions[0], primary, PRIMARY.trim(), t, true);
    button(frame, w.actions[1], secondary, SECONDARY.trim(), t, false);
}
/// A button: the primary filled with the accent, the secondary outlined.
/// `label_row` is the row the label sits on (inside `r`).
pub(super) fn button(frame: &mut Frame, r: Rect, label_row: Rect, label: &str, t: Theme, primary: bool) {
    if r.is_empty() {
        return;
    }
    let plain = theme::plain(&t);
    if primary {
        if r.height >= 3 && !plain {
            // Half a row of the accent above and below the label.
            put(frame, Rect::new(r.x, r.y, r.width, 1), Line::from(span("▄".repeat(r.width as usize), t.accent)));
            put(frame, Rect::new(r.x, r.bottom() - 1, r.width, 1), Line::from(span("▀".repeat(r.width as usize), t.accent)));
        }
        frame.render_widget(
            Paragraph::new(label.to_owned()).alignment(Alignment::Center).style(style(t.bg).bg(t.accent).add_modifier(Modifier::BOLD)),
            label_row,
        );
    } else {
        if r.height >= 3 {
            let mut lines = Lines::new(r);
            lines.rect(r);
            lines.render(frame.buffer_mut(), t.line_hi);
        }
        let mut s = style(t.text);
        if plain {
            s = s.add_modifier(Modifier::BOLD);
        }
        let (key, rest) = label.split_once("  ").unwrap_or(("", label));
        let line = if key.is_empty() {
            Line::from(Span::styled(rest.to_owned(), s))
        } else {
            Line::from(vec![span(format!("{key}  "), t.muted), Span::styled(rest.to_owned(), s)])
        };
        frame.render_widget(Paragraph::new(line).alignment(Alignment::Center), label_row);
    }
}

/// What is running: the game's cover and facts, or the sandbox's. With the
/// rail on screen, the rows it already shows (luau, jobs) are left out here.
/// The facts come first; the cover takes the room that is left.
pub(super) fn session_card(frame: &mut Frame, app: &App, cell: Rect, t: Theme, rail: bool) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("session", t.text)]);
    let inside = inner(cell);
    if inside.height < 2 {
        return;
    }
    let d = &app.telemetry;
    let value_w = (inside.width as usize).saturating_sub(10).max(4);
    let mut facts: Vec<(&str, Vec<Span<'static>>)> = vec![];
    if let Some(Target::Game(game)) = &app.target {
        // A game joined by its place ID is already named by it.
        if game.name != format!("place {}", game.place_id) {
            facts.push(("place", vec![span(game.place_id.to_string(), t.text)]));
        }
    }
    if let Some(job) = d["job_id"].as_str() {
        facts.push(("server", vec![span(kit::fit(job, value_w.min(18)), t.text)]));
    }
    if let Some(account) = d["account"].as_str() {
        facts.push(("account", vec![span(kit::fit(account, value_w), t.text)]));
    }
    if !rail {
        facts.push(("luau", ready_spans(app, t)));
        if d["active_jobs"].is_number() {
            facts.push(("jobs", vec![span(count(&d["active_jobs"]), t.text)]));
        }
    }
    if d["vm_requests"].is_number() {
        facts.push(("vm calls", vec![span(count(&d["vm_requests"]), t.text)]));
    }
    if d["pending_tasks"].is_number() {
        facts.push(("tasks", vec![span(count(&d["pending_tasks"]), t.text)]));
    }
    if let Some(stage) = d["load_stage"].as_str().filter(|s| *s != "ready") {
        let nodes = d["load_progress"]["world_nodes"].as_u64().map(|n| format!(" · {} nodes", kit::grouped(n))).unwrap_or_default();
        facts.push(("stage", vec![span(kit::fit(&format!("{stage}{nodes}"), value_w), t.amber)]));
    }
    let (name, sub) = match &app.target {
        Some(Target::Game(game)) => (kit::name(&game.name), (!game.creator.is_empty()).then(|| game.creator.clone())),
        Some(Target::Sandbox) => ("local Luau sandbox".to_owned(), Some("official VM · fixture world".to_owned())),
        Some(other) => (other.name().to_owned(), None),
        None => ("no session".to_owned(), None),
    };
    let text_rows = 1 + u16::from(sub.is_some()) + 1 + facts.len() as u16 + 1;
    let mut y = inside.y;
    if let Some(Target::Game(game)) = &app.target {
        let room = inside.height.saturating_sub(text_rows + 1);
        if room >= 5 && workspace_visible(app) {
            let cover = gallery::cover(Rect::new(inside.x, y, inside.width, room));
            let art = app.images.borrow().art.get(game.place_id).and_then(|a| a.pictures.first()).cloned();
            let drawn = match art {
                Some(image) => picture(app, frame, Slot::Session, ImageKey::new(game.place_id, 0, app.theme, cover), cover, t, || Source::Picture(image)),
                None => false,
            };
            if !drawn {
                let loading = app.images.borrow().enabled();
                gallery::placeholder(frame, cover, t, if loading { "loading artwork…" } else { "" });
            }
            y += cover.height + 1;
        }
    }
    put(frame, Rect::new(inside.x, y, inside.width, 1), Line::from(bold(kit::fit(&name, inside.width as usize), t.text)));
    y += 1;
    if let Some(sub) = sub {
        put(frame, Rect::new(inside.x, y, inside.width, 1), Line::from(span(kit::fit(&sub, inside.width as usize), t.muted)));
        y += 1;
    }
    y += 1;
    for (key, value) in facts {
        if y + 1 >= inside.bottom() {
            break;
        }
        spec(frame, Rect::new(inside.x, y, inside.width, 1), key, value, t);
        y += 1;
    }
    if inside.bottom() > y {
        put(frame, row(inside, inside.height - 1), Line::from(vec![span("f2", t.text), span(" switch game", t.muted)]));
    }
}

/// Every transport counter the session reports, as a table with dotted
/// leaders: two columns on wide terminals.
pub(super) fn network_details(frame: &mut Frame, app: &App, cell: Rect, t: Theme) {
    kit::title(frame, cell.x + 1, cell.y, cell.width.saturating_sub(4), vec![bold("traffic", t.text)]);
    let inside = inner(cell);
    let d = &app.telemetry;
    let ms = |v: &Value| v.as_f64().map(|n| format!("{n:.0} ms")).unwrap_or("—".into());
    let fields = traffic_fields(d, ms);
    let columns = if two_columns(inside.width, narrow(frame.area())) { 2 } else { 1 };
    let per = fields.len().div_ceil(columns).min(inside.height as usize).max(1);
    let col_w = if columns == 2 { (inside.width - 6) / 2 } else { inside.width.min(64) };
    for (i, (key, value)) in fields.into_iter().enumerate() {
        let (col, r) = (i / per, i % per);
        if col >= columns {
            break;
        }
        let x = inside.x + col as u16 * (col_w + 6);
        let rect = Rect::new(x, inside.y + r as u16, col_w, 1);
        let shown = if value == "—" { span(value, t.faint) } else { span(value, t.text) };
        put(frame, rect, kit::leaders(vec![span(key, t.muted)], vec![shown], col_w as usize, t.faint));
    }
}
fn traffic_fields(d: &Value, ms: impl Fn(&Value) -> String) -> Vec<(&'static str, String)> {
    vec![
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
    ]
}
/// Two columns of counters when both fit (never on a phone).
fn two_columns(inside_width: u16, narrow: bool) -> bool {
    !narrow && inside_width >= 70
}
/// Rows the traffic table needs in a module `width` cells wide.
pub(super) fn traffic_rows(width: u16, narrow: bool) -> u16 {
    if two_columns(inner(Rect::new(0, 0, width, 3)).width, narrow) {
        6
    } else {
        12
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::Options;
    #[test]
    fn join_progress_lights_the_stages_a_game_join_has_passed() {
        let mut app = App::new(Options::default(), None);
        assert!(join_done(&app).is_none(), "no game, no join bar");
        app.target = Some(Target::Game(crate::search::direct("189707").unwrap()));
        for (telemetry, done) in [
            (serde_json::json!({"phase":"authenticating"}), Some(0)),
            (serde_json::json!({"phase":"allocating"}), Some(1)),
            (serde_json::json!({"phase":"connecting"}), Some(2)),
            (serde_json::json!({"phase":"connected","load_stage":"world","load_progress":{"world_nodes":1284}}), Some(3)),
            (serde_json::json!({"phase":"connected","load_stage":"runtime"}), Some(4)),
            (serde_json::json!({"phase":"connected","luau_ready":true,"load_stage":"ready"}), None),
        ] {
            app.telemetry = telemetry;
            assert_eq!(join_done(&app), done);
        }
        app.telemetry = serde_json::json!({"phase":"connected","load_stage":"world","load_progress":{"world_nodes":1284}});
        assert_eq!(join_stage(&app), "loading world 1,284…");
        app.telemetry = serde_json::json!({"phase":"error"});
        assert!(join_done(&app).is_none());
        let t = THEMES[0];
        let spans = steps_spans(2, 24, t);
        let colours: Vec<Color> = spans.iter().filter(|s| !s.content.trim().is_empty()).map(|s| s.style.fg.unwrap()).collect();
        assert_eq!(colours, [t.green, t.green, t.amber, t.line, t.line]);
        assert_eq!(Line::from(spans).width(), 24);
    }
}
