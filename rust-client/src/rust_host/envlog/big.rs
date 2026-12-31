//! envbig (31 Dec): a run's outputs read in pages, searched, and served from its spill
//! (crate::envlog::spill, doc). The worker's side of `envlog.lua_page`, `envlog.text_page`,
//! `envlog.search`, and the old offset reads, pages of events, `get` and the summary of a run
//! whose events are partly on disk.
use super::*;
use crate::envlog::doc::{self, Doc};
use crate::envlog::spill::{Spill, Stats};

/// The .lua options of a run with a spill: no statement or byte cut (the log is paged).
pub(super) fn spill_lua_options() -> crate::envlog::LuaOptions {
    spill_lua_options_with(true)
}

/// The same with or without the data trace (envtoggle's view option).
pub(super) fn spill_lua_options_with(data_trace: bool) -> crate::envlog::LuaOptions {
    crate::envlog::LuaOptions { max_statements: usize::MAX, max_bytes: usize::MAX, ..lua_options(data_trace) }
}

/// The run ended: its last files (head, foot, summary, `done`). A run that never filled its
/// first window is written whole, rendered as it always was (byte for byte, no .lua cut).
pub(super) fn finish_spill(sp: &mut Spill, log: &EnvLog, total: u64) -> Result<(), String> {
    sp.drain();
    let whole = sp.state.lock().unwrap().events == 0;
    let opts = spill_lua_options();
    // envtoggle: a log with a data trace also keeps its view without it. A spilled run's
    // windows have no data trace (it is all in the foot), so only the foot changes; a run
    // written whole gets a second .lua (at most one first window).
    let traced = log.crypto.is_some();
    let (head_lua, foot_lua, head_txt, foot_txt) = if whole {
        let out = crate::envlog::render(log, &opts);
        let text = crate::envlog::text_out::event_lines(&log.events);
        sp.write_whole((&out.text, &out.line_map), &text, &log.events)?;
        if traced {
            let plain = crate::envlog::render(log, &spill_lua_options_with(false));
            let seqs = (log.events.first().map_or(0, |e| e.seq), log.events.last().map_or(0, |e| e.seq));
            sp.write_whole_plain((&plain.text, &plain.line_map), seqs)?;
        }
        (String::new(), String::new(), crate::envlog::text_out::head_text(log, total), crate::envlog::text_out::foot_text(log))
    } else {
        let r_used = sp.state.lock().unwrap().r_used;
        (
            crate::envlog::lua_out::spill_head(log, &opts, total, r_used),
            crate::envlog::lua_out::spill_foot(log),
            crate::envlog::text_out::head_text(log, total),
            crate::envlog::text_out::foot_text(log),
        )
    };
    // The export around its events: the log as JSON with `"events":[]` split open.
    let mut shell = log.clone();
    shell.events.clear();
    let json = serde_json::to_string(&shell).map_err(|e| e.to_string())?;
    const KEY: &str = "\"events\":[";
    let at = json.find("\"events\":[]").ok_or("export: no events key")? + KEY.len();
    let st = sp.state.lock().unwrap();
    let stats = st.stats.clone();
    let meta = json!({"v": 1, "total": total, "events": st.events, "truncated": st.truncated || log.cut.is_some(),
        "lua_bytes": st.lua_bytes, "written": st.written, "sections": st.sections, "whole": whole, "error": st.error});
    drop(st);
    let summary = if whole { summary_of(log, None, total) } else { summary_of(log, Some(&stats), total) };
    let mut summary_plain = summary.clone();
    if let Some(o) = summary_plain.as_object_mut() {
        o.remove("crypto");
    }
    let summary = serde_json::to_vec(&summary).map_err(|e| e.to_string())?;
    let summary_plain = serde_json::to_vec(&summary_plain).map_err(|e| e.to_string())?;
    let meta = serde_json::to_vec(&meta).map_err(|e| e.to_string())?;
    if traced {
        let foot_lua_plain = if whole { String::new() } else { crate::envlog::lua_out::spill_foot_with(log, false) };
        let foot_txt_plain = crate::envlog::text_out::foot_text_with(log, false);
        for (name, bytes) in [("foot.plain.lua", foot_lua_plain.as_bytes()), ("foot.plain.txt", foot_txt_plain.as_bytes()), ("summary.plain.json", &summary_plain[..])] {
            std::fs::write(sp.dir.join(name), bytes).map_err(|e| format!("spill {name}: {e}"))?;
        }
    }
    sp.finish(&[
        ("head.lua", head_lua.as_bytes()),
        ("foot.lua", foot_lua.as_bytes()),
        ("head.txt", head_txt.as_bytes()),
        ("foot.txt", foot_txt.as_bytes()),
        ("head.ev", &json.as_bytes()[..at]),
        ("foot.ev", &json.as_bytes()[at..]),
        ("summary.json", &summary),
        ("meta.json", &meta),
    ])
}

/// What a request is about: `lua` or `txt`.
fn kind_of(args: &Json, verb: &str) -> &'static str {
    match (verb, args.get("kind").and_then(Json::as_str)) {
        ("text_page", _) | (_, Some("txt" | "text")) => "txt",
        _ => "lua",
    }
}

/// A finished spilled run's output from its files (`data_trace` false: the view without the
/// data trace, when the run kept one: `lua-plain.*` of a run written whole, `foot.plain.*`).
fn doc_from_dir(dir: &std::path::Path, kind: &str, truncated: bool, data_trace: bool) -> Doc {
    let plain = !data_trace && dir.join(format!("foot.plain.{kind}")).exists();
    let body = if plain && kind == "lua" && dir.join("lua-plain.ix").exists() { "lua-plain" } else { kind };
    let frames = doc::read_index(dir, body);
    let foot = if plain { format!("foot.plain.{kind}") } else { format!("foot.{kind}") };
    Doc {
        head: std::fs::read_to_string(dir.join(format!("head.{kind}"))).unwrap_or_default(),
        parts: doc::disk_parts(dir, body, &frames),
        foot: std::fs::read_to_string(dir.join(foot)).unwrap_or_default(),
        complete: !truncated,
        live: false,
        truncated,
    }
}

/// The run's output as one paged file: the classic render while it fits in its first window,
/// the spill (plus the window in memory while it runs) after.
pub(super) fn doc_of(id: &str, kind: &str, data_trace: bool) -> Option<Doc> {
    let live = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        let b = &run.builder;
        let log = b.snapshot();
        let Some(sp) = b.spill() else {
            // No spill (an older rove-web): the classic output, one piece.
            let text = if kind == "lua" { lua_output(id, data_trace)?.text.clone() } else { crate::envlog::text_out::render_with(log, data_trace) };
            return Some(Doc { head: String::new(), parts: doc::mem_parts(&text, &[]), foot: String::new(), complete: false, live: true, truncated: false });
        };
        let total = b.total_events();
        if b.spilled() == 0 {
            return Some(if kind == "lua" {
                let out = crate::envlog::render(log, &spill_lua_options_with(data_trace));
                Doc { head: String::new(), parts: doc::mem_parts(&out.text, &out.line_map), foot: String::new(), complete: false, live: true, truncated: false }
            } else {
                let t = crate::envlog::text_out::event_lines(&log.events);
                Doc { head: crate::envlog::text_out::head_text(log, total), parts: doc::mem_parts(&t, &[]), foot: crate::envlog::text_out::foot_text_with(log, data_trace), complete: false, live: true, truncated: false }
            });
        }
        let st = sp.state.lock().unwrap();
        let frames = if kind == "lua" { st.lua.clone() } else { st.txt.clone() };
        let (r_used, truncated) = (st.r_used, st.truncated || log.cut.is_some());
        drop(st);
        let mut parts = doc::disk_parts(&sp.dir, kind, &frames);
        let (head, foot) = if kind == "lua" {
            let sec = b.live_section();
            parts.extend(doc::mem_parts(&sec.text, &sec.line_map));
            (crate::envlog::lua_out::spill_head(log, &spill_lua_options(), total, r_used || sec.r_used), crate::envlog::lua_out::spill_foot_with(log, data_trace))
        } else {
            parts.extend(doc::mem_parts(&crate::envlog::text_out::event_lines(&log.events), &[]));
            (crate::envlog::text_out::head_text(log, total), crate::envlog::text_out::foot_text_with(log, data_trace))
        };
        Some(Doc { head, parts, foot, complete: false, live: true, truncated })
    });
    if live.is_some() {
        return live;
    }
    let spilled = FINISHED.with(|fin| {
        let fin = fin.borrow();
        let x = fin.iter().find(|x| x.log.run == id)?;
        let sp = x.spill.as_ref()?;
        Some((sp.dir.clone(), x.log.cut.is_some() || sp.truncated()))
    });
    if let Some((dir, truncated)) = spilled {
        return Some(doc_from_dir(&dir, kind, truncated, data_trace));
    }
    // A finished run without a spill: the classic outputs.
    let text = if kind == "lua" { lua_output(id, data_trace)?.text.clone() } else { find_log(id, |log, _| crate::envlog::text_out::render_with(log, data_trace))? };
    let map = if kind == "lua" { lua_output(id, data_trace).map(|o| o.line_map.clone()).unwrap_or_default() } else { Vec::new() };
    Some(Doc { head: String::new(), parts: doc::mem_parts(&text, &map), foot: String::new(), complete: true, live: false, truncated: false })
}

/// `envlog.lua_page` / `envlog.text_page {run, page?, line?}`: one page (about 4 MiB, zstd +
/// base64 on the wire) with its line map, and the whole file's page list.
pub(super) fn page_reply(id: &str, verb: &str, args: &Json) -> Result<Json, String> {
    let kind = kind_of(args, verb);
    let d = doc_of(id, kind, view_trace(args)).ok_or_else(|| format!("run not found: {id}"))?;
    let pages = d.pages();
    let n = match (args.get("page").and_then(Json::as_u64), args.get("line").and_then(Json::as_u64)) {
        (_, Some(line)) => d.page_of_line(line.max(1)),
        (Some(p), _) => (p as usize).min(pages.len().saturating_sub(1)),
        _ => 0,
    };
    let p = d.page(n)?;
    use base64::Engine as _;
    let z = zstd::bulk::compress(p.text.as_bytes(), 3).map_err(|e| e.to_string())?;
    Ok(json!({
        "kind": kind, "page": n, "pages": pages.iter().map(|x| [x.line, x.lines, x.offset, x.bytes]).collect::<Vec<_>>(),
        "line": p.ix.line, "lines": p.ix.lines, "offset": p.ix.offset, "bytes": p.ix.bytes,
        "total_bytes": d.total_bytes(), "total_lines": d.total_lines(),
        "complete": d.complete, "live": d.live, "truncated": d.truncated,
        "enc": "zstd+b64", "data": base64::engine::general_purpose::STANDARD.encode(z),
        "line_map": p.map,
    }))
}

/// `envlog.search {run, kind, q, from?, limit?}`: lines holding `q`, about 64 MiB looked at per call.
pub(super) fn search_reply(id: &str, args: &Json) -> Result<Json, String> {
    let kind = kind_of(args, "search");
    let q = args.get("q").and_then(Json::as_str).unwrap_or("");
    if q.len() > 200 {
        return Err("Search for at most 200 characters".into());
    }
    let from = args.get("from").and_then(Json::as_u64).unwrap_or(1);
    let limit = args.get("limit").and_then(Json::as_u64).unwrap_or(200).clamp(1, 1000) as usize;
    let d = doc_of(id, kind, view_trace(args)).ok_or_else(|| format!("run not found: {id}"))?;
    let r = d.search(q, from, limit, 64 << 20)?;
    Ok(json!({"hits": r.hits, "next": r.next, "scanned_bytes": r.scanned_bytes, "total_lines": d.total_lines(), "live": d.live}))
}

/// The old offset reads (`envlog.lua` / `text` / `json {offset}`) of a spilled run, so a
/// reader that pulls the whole file still gets it, in order.
pub(super) fn chunk_reply(id: &str, verb: &str, offset: u64, data_trace: bool) -> Option<Result<Json, String>> {
    let (dir, live) = spill_dir(id)?;
    if verb == "json" {
        if live {
            return Some(Err("The run is still going; its JSON export is made when it ends".into()));
        }
        let d = export_doc(&dir);
        let total = d.total_bytes();
        return Some(d.read_range(offset, CHUNK).map(|raw| {
            use base64::Engine as _;
            let end = offset + raw.len() as u64;
            let z = zstd::bulk::compress(&raw, 3).unwrap_or_default();
            json!({"enc":"zstd+b64","data":base64::engine::general_purpose::STANDARD.encode(z),"bytes":raw.len(),"offset":offset.min(total),"complete":end >= total,"total_bytes":total})
        }));
    }
    let d = doc_of(id, if verb == "text" { "txt" } else { "lua" }, data_trace)?;
    let total = d.total_bytes();
    Some(d.read_range(offset, CHUNK).map(|mut raw| {
        // Whole characters only.
        while !raw.is_empty() && std::str::from_utf8(&raw).is_err() {
            raw.pop();
        }
        let text = String::from_utf8(raw).unwrap_or_default();
        let end = offset + text.len() as u64;
        json!({"text":text,"bytes":text.len(),"offset":offset.min(total),"complete":end >= total,"total_bytes":total,"cut_at_seq":null})
    }))
}

/// The JSON export of a finished spilled run as a Doc (head, event frames, foot).
fn export_doc(dir: &std::path::Path) -> Doc {
    let frames = doc::read_index(dir, "ev");
    Doc {
        head: std::fs::read_to_string(dir.join("head.ev")).unwrap_or_default(),
        parts: doc::disk_parts(dir, "ev", &frames),
        foot: std::fs::read_to_string(dir.join("foot.ev")).unwrap_or_default(),
        complete: true,
        live: false,
        truncated: false,
    }
}

/// The spill directory of a run whose events went to disk (and whether it still runs).
fn spill_dir(id: &str) -> Option<(std::path::PathBuf, bool)> {
    let live = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        let sp = run.builder.spill()?;
        (run.builder.spilled() > 0).then(|| sp.dir.clone())
    });
    if let Some(d) = live {
        return Some((d, true));
    }
    FINISHED.with(|fin| {
        let fin = fin.borrow();
        let x = fin.iter().find(|x| x.log.run == id)?;
        let sp = x.spill.as_ref()?;
        // A run written whole is still all in memory: the classic path serves it.
        (x.total > x.log.events.len() as u64 + x.log.tail.len() as u64 || sp.state.lock().unwrap().sections > 0).then(|| (sp.dir.clone(), false))
    })
}

/// The events on disk of a spilled run: frames and where.
fn disk_events(id: &str) -> Option<(std::path::PathBuf, Vec<doc::FrameIx>)> {
    let (dir, _) = spill_dir(id)?;
    let frames = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        let ev = run.builder.spill()?.state.lock().unwrap().ev.clone();
        Some(ev)
    });
    let frames = frames.or_else(|| FINISHED.with(|f| f.borrow().iter().find(|x| x.log.run == id).and_then(|x| x.spill.as_ref()).map(|s| s.state.lock().unwrap().ev.clone())))?;
    Some((dir, frames))
}

fn matches(e: &Event, filter: &PageFilter, text: Option<&str>) -> bool {
    filter.cats.as_ref().is_none_or(|c| c.contains(&e.cat))
        && filter.kinds.as_ref().is_none_or(|k| k.iter().any(|k| k == e.kind.tag()))
        && filter.tid.is_none_or(|t| t == e.tid)
        && (!filter.flags_only || !e.flags.is_empty())
        && filter.caller.is_none_or(|c| c == e.caller.chunk)
        && text.is_none_or(|t| serde_json::to_string(e).is_ok_and(|s| s.to_lowercase().contains(t)))
}

/// `envlog.page` of a run with events on disk: from disk first, then from memory. About 64
/// frames are looked at per call (a filter that matches little moves on page by page).
pub(super) fn page_reply_spilled(id: &str, after: u64, limit: usize, filter: &PageFilter) -> Option<Json> {
    let (dir, frames) = disk_events(id)?;
    let text = filter.text.as_deref().map(str::to_lowercase);
    let mut events: Vec<Event> = Vec::new();
    let mut cursor = after;
    let disk_last = frames.last().map_or(0, |f| f.s1);
    let mut looked = 0usize;
    let mut stopped = false;
    if after < disk_last {
        let from = frames.partition_point(|f| f.s1 <= after);
        for ix in &frames[from..] {
            if looked >= 64 || events.len() >= limit {
                stopped = true;
                break;
            }
            looked += 1;
            let _ = doc::export_events(&dir.join("ev.z"), std::slice::from_ref(ix), after, |raw| {
                let Ok(e) = serde_json::from_str::<Event>(raw.get()) else { return true };
                if e.seq <= after {
                    return true;
                }
                if events.len() >= limit {
                    return false;
                }
                cursor = e.seq;
                if matches(&e, filter, text.as_deref()) {
                    events.push(e);
                }
                true
            });
            if events.len() < limit {
                cursor = cursor.max(ix.s1);
            }
        }
    }
    let (cut, state) = find_log(id, |log, _| (log.cut.clone(), log.state.clone()))?;
    if !stopped && events.len() < limit {
        let more = find_log(id, |log, _| {
            log.events.iter().chain(log.tail.iter()).filter(|e| e.seq > cursor && matches(e, filter, text.as_deref())).take(limit - events.len()).cloned().collect::<Vec<_>>()
        })?;
        if let Some(l) = more.last() {
            cursor = l.seq;
        }
        events.extend(more);
    }
    let seq = events.last().map_or(cursor, |e| e.seq).max(cursor);
    serde_json::to_value(Page { seq, events, cut, state, restart: false }).ok()
}

/// `envlog.get {seq}` of an event on disk.
pub(super) fn get_spilled(id: &str, seq: u64) -> Option<Event> {
    let (dir, frames) = disk_events(id)?;
    let i = frames.partition_point(|f| f.s1 < seq);
    let ix = frames.get(i).filter(|f| f.s0 <= seq)?;
    let mut found = None;
    let _ = doc::export_events(&dir.join("ev.z"), std::slice::from_ref(ix), seq - 1, |raw| {
        if let Ok(e) = serde_json::from_str::<Event>(raw.get()) {
            if e.seq == seq {
                found = Some(e);
                return false;
            }
        }
        true
    });
    found
}

/// The summary of a run with events on disk: what was counted as they went, and the window in memory.
pub(super) fn summary_spilled(id: &str, data_trace: bool) -> Option<Json> {
    let live = RUN.with(|r| {
        let r = r.try_borrow().ok()?;
        let run = r.as_ref().filter(|run| run.opts.run == id)?;
        let sp = run.builder.spill()?;
        if run.builder.spilled() == 0 {
            return None;
        }
        let stats = sp.state.lock().unwrap().stats.clone();
        let mut s = summary_of(run.builder.snapshot(), Some(&stats), run.builder.total_events());
        s["insights"] = serde_json::to_value(run.builder.insights_now()).unwrap_or(Json::Null);
        if !data_trace {
            if let Some(o) = s.as_object_mut() {
                o.remove("crypto");
            }
        }
        Some(s)
    });
    if live.is_some() {
        return live;
    }
    let (dir, _) = spill_dir(id)?;
    let plain = dir.join("summary.plain.json");
    let raw = std::fs::read(if !data_trace && plain.exists() { plain } else { dir.join("summary.json") }).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// The summary (the page's Summary card reads it; keep its shape): counted from `stats` (the
/// events on disk) and the events in memory.
pub(super) fn summary_of(log: &EnvLog, stats: Option<&Stats>, total: u64) -> Json {
    let mut s = stats.cloned().unwrap_or_default();
    for e in log.events.iter().chain(log.tail.iter()) {
        s.add(e);
    }
    let spilled = stats.is_some();
    let mut out = json!({
        "state": log.state,
        "events": if spilled { s.events } else { log.events.len() as u64 },
        "total": total.max(s.events),
        "threads": log.threads.len(),
        "flags": log.flags,
        "counts": s.counts,
        "files": s.files,
        "requests": s.requests,
        "duration_us": log.duration_us,
        "cut": log.cut,
        "repeats_top": log.counters.repeats.iter().take(10).map(|(site, n)| {
            let mut o = json!({"site": site, "n": n});
            if let Some((seq, display)) = s.repeats.get(&(site.chunk, site.line)) {
                o["seq"] = json!(seq);
                if let Some(d) = display {
                    o["display"] = json!(d);
                }
            }
            o
        }).collect::<Vec<_>>(),
    });
    if s.files_more > 0 {
        out["files_more"] = json!(s.files_more);
    }
    if s.requests_more > 0 {
        out["requests_more"] = json!(s.requests_more);
    }
    if spilled {
        out["spilled"] = json!(true);
    }
    // Optional (envcrypto), as in the classic summary.
    if let Some(c) = log.crypto.as_deref() {
        out["crypto"] = super::crypto::summary(c);
    }
    // Optional (envmore): set on the finished log.
    if let Some(i) = log.insights.as_deref() {
        out["insights"] = serde_json::to_value(i).unwrap_or(Json::Null);
    }
    out
}
