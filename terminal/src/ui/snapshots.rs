//! Snapshots of the main screens, drawn from offline fixtures with ratatui's
//! TestBackend: every cell's text and style. A change to the look shows up
//! here as a diff, so it can't happen by accident. To accept an intended
//! change, run the tests with ROVE_UPDATE_SNAPSHOTS=1 and review the files
//! in src/ui/snapshots/ like any other change.
use super::*;
use crate::{
    app::{Log, Sample},
    backend::Options,
    search::Game,
    theme::Depth,
};
use ratatui::{backend::TestBackend, buffer::Buffer};
use std::{collections::HashMap, path::PathBuf};

fn colour(c: Color) -> String {
    match c {
        Color::Rgb(r, g, b) => format!("#{r:02x}{g:02x}{b:02x}"),
        Color::Indexed(n) => format!("x{n}"),
        Color::Reset => "-".into(),
        other => format!("{other:?}").to_lowercase(),
    }
}
/// The frame as text, then the same grid with one letter per style, then
/// what each letter means.
fn encode(buffer: &Buffer, title: &str) -> String {
    const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789@#$%&*+=?!<>~^";
    let letters: Vec<char> = LETTERS.chars().collect();
    let area = buffer.area;
    let mut keys: HashMap<String, char> = HashMap::new();
    let mut legend = String::new();
    let (mut text, mut styles) = (String::new(), String::new());
    for y in 0..area.height {
        text.push('|');
        styles.push('|');
        for x in 0..area.width {
            let cell = &buffer[(x, y)];
            text.push_str(cell.symbol());
            let mut key = format!("fg {} bg {}", colour(cell.fg), colour(cell.bg));
            if !cell.modifier.is_empty() {
                key.push_str(&format!(" {:?}", cell.modifier).to_lowercase().replace(" | ", "+"));
            }
            let next = keys.len();
            let letter = *keys.entry(key.clone()).or_insert_with(|| {
                let l = letters.get(next).copied().unwrap_or('.');
                legend.push_str(&format!("{l} {key}\n"));
                l
            });
            styles.push(letter);
        }
        text.push_str("|\n");
        styles.push_str("|\n");
    }
    format!("# {title}\n-- text --\n{text}-- style --\n{styles}-- legend --\n{legend}")
}
fn shot(app: &App, w: u16, h: u16, depth: Depth) -> Buffer {
    theme::force(depth, false);
    let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
    terminal.draw(|f| draw(f, app)).unwrap();
    theme::force(Depth::True, false);
    terminal.backend().buffer().clone()
}

fn game(place: u64, name: &str, creator: &str, players: u64, verified: bool, approval: f64, description: &str) -> Game {
    Game {
        place_id: place,
        universe_id: Some(place + 1000),
        name: name.into(),
        creator: creator.into(),
        players: Some(players),
        description: description.into(),
        verified,
        approval: Some(approval),
    }
}
fn results() -> Vec<Game> {
    vec![
        game(189707, "Natural Disaster Survival", "Stickmasterluke", 16511, true, 91., "Quickly, run around in circles! Your life depends on it!"),
        game(1033, "FD6 Skyview Natural Disaster Tower", "Roblox experience", 717, false, 84., "Climb the tower before the next disaster hits."),
        game(2201, "Be a Natural Disaster", "Roblox experience", 296, false, 77., "Pick a disaster and watch the island survive it."),
        game(4410, "The Floor Is LAVA!", "Roblox experience", 5657, false, 88., ""),
        game(5120, "Deadly Disasters", "Roblox experience", 92, false, 70., ""),
        game(6022, "Tsunami Disaster Island Survival", "Roblox experience", 100, false, 66., ""),
    ]
}
fn log(app: &mut App, at: f64, level: &'static str, text: &str) {
    app.logs.push_back(Log { at, level, text: text.into() });
}
fn idle() -> App {
    let mut app = App::new(Options::default(), None);
    app.picker = None;
    app.logs.clear();
    log(&mut app, 0., "info", "Ready. Find a game with F2, or type :sandbox to try Luau locally.");
    app
}
/// A local sandbox a minute in: memory samples, Luau output and an error.
/// The RAM budget as the app keeps it: it grows with what it observes.
fn budget(app: &mut App, total: u64) {
    app.ram_budget.observe(total);
    app.telemetry["ram_budget_bytes"] = serde_json::json!(app.ram_budget.limit_bytes());
}
fn sandbox() -> App {
    let mut app = idle();
    app.target = Some(Target::Sandbox);
    app.running = true;
    app.telemetry = serde_json::json!({
        "phase":"sandbox","rss_bytes":28_500_000,"peak_sampled_rss_bytes":48_000_000,"total_rss_bytes":43_100_000,
        "ram_budget_bytes":128_000_000,"elapsed_seconds":47.0,"luau_ready":true,"active_jobs":0,"vm_requests":2872,"pending_tasks":0
    });
    for i in 0..48u64 {
        let client = if i < 30 { 40_000_000 + (i % 7) * 600_000 } else { 24_000_000 + (i % 5) * 300_000 };
        app.samples.push_back(Sample { time: i as f64, client_bytes: client, ui_bytes: 14_800_000, rtt_ms: None });
    }
    log(&mut app, 1., "info", "Starting local Luau sandbox…");
    log(&mut app, 3., "info", "Luau VM ready · fixture world");
    log(&mut app, 14., "input", "> local players = game:GetService(\"Players\")");
    log(&mut app, 14., "print", "tick 1 0.5");
    log(&mut app, 14., "print", "tick 2 1");
    log(&mut app, 14., "result", "[0,\"Workspace\"]");
    log(&mut app, 18., "warn", "low fuel");
    log(&mut app, 21., "error", "runtime error: LocalScript:1: the bridge is out");
    log(&mut app, 21., "job", "#3 · failed");
    app.input.set("-- edit, then Enter\nlocal t = { 1, 2.5, \"three\", nil, true }\nfor k, v in pairs(t) do print(k, v) end".into());
    budget(&mut app, 62_800_000);
    app
}
/// A game session: Natural Disaster Survival, connected, with transport
/// counters and a latency history.
fn connected() -> App {
    let mut app = idle();
    app.target = Some(Target::Game(results()[0].clone()));
    app.running = true;
    app.telemetry = serde_json::json!({
        "phase":"connected","rss_bytes":144_500_000,"peak_sampled_rss_bytes":153_300_000,"total_rss_bytes":168_200_000,
        "ram_budget_bytes":188_000_000,"connected_seconds":58.0,"elapsed_seconds":61.0,"luau_ready":true,"rtt_ms":11.0,
        "active_jobs":0,"vm_requests":7118,"pending_tasks":8,"account":"Eas_TE73","job_id":"4f1c2a90-7d1e-4c55-9a3b-2b8c6e0d1f77",
        "load_stage":"ready","ping_requests":1204,"ping_replies":1204,"ping_pending":0,"messages_received":48211,
        "physics_frames_sent":3480,"last_packet_age_seconds":0.02,"unreliable_packets_received":15880,
        "quic_datagram_frames_received":15880,"owned_part_records_sent":0,"physics_contact_packets_sent":12,
        "receive_lag_ms":1.0,"vm_queue_lag_ms":0.0
    });
    for i in 0..60u64 {
        app.samples.push_back(Sample {
            time: i as f64,
            client_bytes: 132_000_000 + i * 200_000 + (i % 9) * 400_000,
            ui_bytes: 23_700_000,
            rtt_ms: Some(10. + ((i * 7) % 5) as f64 * 0.8),
        });
    }
    log(&mut app, 1., "info", "Starting Natural Disaster Survival…");
    log(&mut app, 4., "info", "Joined a public server · 17 players");
    log(&mut app, 30., "input", "> print(#game.Players:GetPlayers())");
    log(&mut app, 30., "print", "17");
    budget(&mut app, 178_000_000);
    app
}
fn picker_with(results: Vec<Game>, query: &str) -> App {
    let mut app = idle();
    let mut picker = crate::app::Picker::default();
    picker.input.set(query.into());
    picker.searched_for = query.into();
    picker.message = format!("{} games · ↑↓ select · Enter join", results.len());
    picker.results = results;
    app.picker = Some(picker);
    app
}

/// Every snapshot: name, size, colour depth and fixture.
fn cases() -> Vec<(&'static str, u16, u16, Depth, App)> {
    let mut list = vec![
        ("welcome", 80, 24, Depth::True, idle()),
        ("welcome", 120, 40, Depth::True, idle()),
        ("overview-sandbox", 80, 24, Depth::True, sandbox()),
        ("overview-sandbox", 120, 40, Depth::True, sandbox()),
        ("overview-connected", 200, 60, Depth::True, connected()),
        ("overview-connected", 120, 40, Depth::True, connected()),
        ("overview-narrow", 50, 30, Depth::True, sandbox()),
        ("overview-256", 120, 40, Depth::Ansi256, sandbox()),
        ("overview-16", 120, 40, Depth::Ansi16, sandbox()),
        ("overview-no-color", 120, 40, Depth::Mono, sandbox()),
        ("too-small", 40, 12, Depth::True, sandbox()),
    ];
    let mut console = sandbox();
    console.view = View::Console;
    list.push(("console", 120, 40, Depth::True, console));
    let mut network = connected();
    network.view = View::Network;
    list.push(("network", 120, 40, Depth::True, network));
    let mut network = connected();
    network.view = View::Network;
    list.push(("network", 80, 24, Depth::True, network));
    let mut joining = connected();
    joining.telemetry = serde_json::json!({"phase":"connected","connected_seconds":4.0,"elapsed_seconds":6.0,"rss_bytes":98_200_000,
        "peak_sampled_rss_bytes":98_200_000,"total_rss_bytes":121_900_000,"ram_budget_bytes":128_000_000,"rtt_ms":12.0,
        "load_stage":"world","load_progress":{"world_nodes":1284}});
    joining.samples = (0..6u64)
        .map(|i| Sample { time: i as f64, client_bytes: 61_000_000 + i * 7_400_000, ui_bytes: 23_700_000, rtt_ms: (i > 2).then_some(12.) })
        .collect();
    budget(&mut joining, 121_900_000);
    list.push(("joining", 120, 40, Depth::True, joining));
    let mut stopped = sandbox();
    stopped.telemetry["phase"] = serde_json::json!("error");
    stopped.running = false;
    list.push(("stopped", 80, 24, Depth::True, stopped));
    let mut light = sandbox();
    light.theme = theme::LIGHT;
    list.push(("overview-light", 120, 40, Depth::True, light));
    let mut discover = idle();
    discover.picker = Some(crate::app::Picker::default());
    list.push(("discover-empty", 120, 40, Depth::True, discover));
    list.push(("discover-results", 120, 40, Depth::True, picker_with(results(), "natural disaster")));
    list.push(("discover-results", 80, 24, Depth::True, picker_with(results(), "natural disaster")));
    list.push(("discover-results-16", 120, 40, Depth::Ansi16, picker_with(results(), "natural disaster")));
    let mut filter = picker_with(results(), "natural disaster");
    let p = filter.picker.as_mut().unwrap();
    p.filtering = true;
    p.filter.set("surv".into());
    list.push(("discover-filter", 120, 40, Depth::True, filter));
    let mut none = picker_with(results(), "natural disaster");
    let p = none.picker.as_mut().unwrap();
    p.filtering = true;
    p.filter.set("qqqzz".into());
    list.push(("discover-no-match", 80, 24, Depth::True, none));
    let mut place = idle();
    let mut picker = crate::app::Picker::default();
    picker.input.set("189707".into());
    place.picker = Some(picker);
    list.push(("discover-place-id", 120, 40, Depth::True, place));
    let mut gallery = picker_with(results(), "natural disaster");
    gallery.picker.as_mut().unwrap().expanded_preview = true;
    list.push(("gallery", 80, 24, Depth::True, gallery));
    let mut palette = sandbox();
    palette.palette = Some(crate::actions::Palette::default());
    list.push(("palette", 120, 40, Depth::True, palette));
    let mut help = sandbox();
    help.help = true;
    list.push(("help", 80, 24, Depth::True, help));
    list
}
fn depth_name(depth: Depth) -> &'static str {
    match depth {
        Depth::True => "truecolor",
        Depth::Ansi256 => "256 colours",
        Depth::Ansi16 => "16 colours",
        Depth::Mono => "NO_COLOR",
    }
}

#[test]
fn main_screens_match_their_snapshots() {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src/ui/snapshots");
    let update = std::env::var_os("ROVE_UPDATE_SNAPSHOTS").is_some();
    let mut failures = Vec::new();
    for (name, w, h, depth, app) in cases() {
        let title = format!("{name} {w}x{h} · {} theme · {}", THEMES[app.theme].name, depth_name(depth));
        let now = encode(&shot(&app, w, h, depth), &title);
        let path = dir.join(format!("{name}-{w}x{h}.snap"));
        if update {
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(&path, &now).unwrap();
            continue;
        }
        let Ok(saved) = std::fs::read_to_string(&path) else {
            failures.push(format!("{}: missing (run with ROVE_UPDATE_SNAPSHOTS=1 to record it)", path.display()));
            continue;
        };
        if saved != now {
            let first = saved.lines().zip(now.lines()).enumerate().find(|(_, (a, b))| a != b);
            let detail = match first {
                Some((n, (was, is))) => format!("line {}:\n  was {was}\n  now {is}", n + 1),
                None => "different length".into(),
            };
            failures.push(format!("{} changed at {detail}", path.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "{} snapshot(s) differ; if the change is intended, run with ROVE_UPDATE_SNAPSHOTS=1 and review the diff:\n{}",
        failures.len(),
        failures.join("\n")
    );
}
#[test]
fn snapshot_encoding_names_each_style_once() {
    let mut buffer = Buffer::empty(Rect::new(0, 0, 3, 1));
    buffer[(0, 0)].set_char('a').set_fg(Color::Rgb(1, 2, 3));
    buffer[(1, 0)].set_char('b').set_fg(Color::Rgb(1, 2, 3));
    buffer[(2, 0)].set_char('c').set_fg(Color::Indexed(99)).set_style(Style::default().add_modifier(Modifier::BOLD));
    let text = encode(&buffer, "t");
    assert!(text.contains("|abc|"));
    assert!(text.contains("|aab|"));
    assert!(text.contains("a fg #010203 bg -\n"));
    assert!(text.contains("b fg x99 bg - bold\n"));
}

/// The snapshots as ANSI text, for looking at them in a terminal emulator:
/// `ROVE_SNAPSHOT_ANSI=DIR cargo test ... export_snapshot_ansi -- --ignored`.
#[test]
#[ignore = "writes ANSI renders of the snapshot screens; requires ROVE_SNAPSHOT_ANSI"]
fn export_snapshot_ansi() {
    use unicode_width::UnicodeWidthStr;
    let dir = PathBuf::from(std::env::var_os("ROVE_SNAPSHOT_ANSI").expect("set ROVE_SNAPSHOT_ANSI"));
    std::fs::create_dir_all(&dir).unwrap();
    let sgr = |c: Color, fg: bool| -> String {
        let base = if fg { 30 } else { 40 };
        match c {
            Color::Reset => format!("{}", if fg { 39 } else { 49 }),
            Color::Rgb(r, g, b) => format!("{};2;{r};{g};{b}", if fg { 38 } else { 48 }),
            Color::Indexed(n) => format!("{};5;{n}", if fg { 38 } else { 48 }),
            Color::Black => format!("{base}"),
            Color::Red => format!("{}", base + 1),
            Color::Green => format!("{}", base + 2),
            Color::Yellow => format!("{}", base + 3),
            Color::Blue => format!("{}", base + 4),
            Color::Magenta => format!("{}", base + 5),
            Color::Cyan => format!("{}", base + 6),
            Color::Gray => format!("{}", base + 7),
            Color::DarkGray => format!("{}", base + 60),
            Color::LightRed => format!("{}", base + 61),
            Color::LightGreen => format!("{}", base + 62),
            Color::LightYellow => format!("{}", base + 63),
            Color::LightBlue => format!("{}", base + 64),
            Color::LightMagenta => format!("{}", base + 65),
            Color::LightCyan => format!("{}", base + 66),
            Color::White => format!("{}", base + 67),
        }
    };
    for (name, w, h, depth, app) in cases() {
        let buffer = shot(&app, w, h, depth);
        let mut out = String::new();
        for y in 0..h {
            let mut x = 0;
            while x < w {
                let cell = &buffer[(x, y)];
                let mut codes = vec!["0".to_owned(), sgr(cell.fg, true), sgr(cell.bg, false)];
                for (m, code) in [(Modifier::BOLD, "1"), (Modifier::DIM, "2"), (Modifier::ITALIC, "3"), (Modifier::UNDERLINED, "4"), (Modifier::REVERSED, "7")] {
                    if cell.modifier.contains(m) {
                        codes.push(code.into());
                    }
                }
                out.push_str(&format!("\x1b[{}m{}", codes.join(";"), cell.symbol()));
                x += cell.symbol().width().max(1) as u16;
            }
            out.push_str("\x1b[0m\n");
        }
        let file = format!("{name}-{w}x{h}");
        std::fs::write(dir.join(format!("{file}.ansi")), out).unwrap();
        std::fs::write(dir.join(format!("{file}.size")), format!("{w} {h}\n")).unwrap();
    }
}
