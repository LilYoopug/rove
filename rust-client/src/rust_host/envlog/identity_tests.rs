//! Values the log reads right and keeps apart (owner's list, 30 Dec): a
//! TweenInfo's own values, one id per function even when the GC reuses an
//! address, and events past a site's budget kept where they happened.
use crate::envlog::model::*;
use crate::rust_host::session::Session;
use serde_json::{json, Value as Json};

fn command(session: &mut Session, request: Json) -> Json {
    serde_json::from_slice(&session.request(&serde_json::to_vec(&request).unwrap()).unwrap()).unwrap()
}

fn session() -> Session {
    let mut session = Session::new();
    command(&mut session, json!({"op":"init","memory_mb":64,"snapshot":{
        "version":1,"sequence":0,"offline_sandbox":true,"initial_replication_complete":true,"nodes":[
            {"id":"game","class_name":"DataModel","name":"game"},
            {"id":"ws","class_name":"Workspace","name":"Workspace","parent":"game"},
            {"id":"players","class_name":"Players","name":"Players","parent":"game"}
        ]}}));
    session
}

static NEXT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(1);

fn run_logged(source: &str, frames: usize, sleep_ms: u64) -> EnvLog {
    let mut s = session();
    let id = format!("ident{}", NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
    let options = json!({"run": id, "script_name": "test.lua", "mode": "sandbox", "idle_seconds": 600});
    let reply = command(&mut s, json!({"op":"execute","source":source,"timeout_ms":2000,"resume_across_frames":true,"envlog":options}));
    assert_eq!(reply["ok"], true, "{reply}");
    for _ in 0..frames {
        if sleep_ms > 0 {
            std::thread::sleep(std::time::Duration::from_millis(sleep_ms));
        }
        command(&mut s, json!({"op":"poll"}));
    }
    let lua = s.test_lua().expect("vm");
    super::stop(lua, "stopped");
    super::finished_log(&id).expect("finished log")
}

fn printed(e: &Event) -> Option<String> {
    match &e.kind {
        EventKind::Call { callee: Callee::Builtin { name }, args, .. } if name == "print" => {
            Some(args.iter().map(|a| match a { Value::Str { s, .. } => s.clone(), Value::Num { v } => v.to_string(), _ => "?".into() }).collect::<Vec<_>>().join(" "))
        }
        _ => None,
    }
}

#[test]
fn tweeninfo_values_are_its_own() {
    let log = run_logged(
        r#"
        local TweenService = game:GetService("TweenService")
        local part = Instance.new("Part")
        local info = TweenInfo.new(2.5, Enum.EasingStyle.Quad, Enum.EasingDirection.Out, 3, true, 0.25)
        TweenService:Create(part, info, {Transparency = 0.5})
        TweenService:Create(part, TweenInfo.new(0.75), {Transparency = 1})
        "#,
        2,
        0,
    );
    let infos: Vec<(Vec<f64>, Option<String>)> = log
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Call { callee: Callee::Method { method, .. }, args, .. } if method == "Create" => match args.get(1) {
                Some(Value::Dt { ty, nums, text, .. }) if ty == "TweenInfo" => Some((nums.clone(), text.clone())),
                _ => None,
            },
            _ => None,
        })
        .collect();
    assert_eq!(infos.len(), 2, "{}", serde_json::to_string_pretty(&log.events).unwrap());
    assert_eq!(infos[0], (vec![2.5, 3.0, 1.0, 0.25], Some("Quad.Out".into())));
    assert_eq!(infos[1], (vec![0.75, 0.0, 0.0, 0.0], Some("Quad.Out".into())));
}

#[test]
fn a_function_freed_and_replaced_at_its_address_gets_a_new_id() {
    // Each handler is dropped, the GC runs, a new one is made: no two
    // Connect events may share a function id (their bodies would merge).
    let log = run_logged(
        r#"
        for i = 1, 40 do
            local e = Instance.new("BindableEvent")
            local c = e.Event:Connect(function() print("handler", i) end)
            c:Disconnect()
            e:Destroy()
            local junk = {}
            for k = 1, 20000 do junk[k] = {k} end
            junk = nil
            task.wait()
        end
        "#,
        120,
        5,
    );
    let vids: Vec<Vid> = log
        .events
        .iter()
        .filter_map(|e| match &e.kind {
            EventKind::Connect { func: Value::Func { vid, .. }, .. } => Some(*vid),
            _ => None,
        })
        .collect();
    assert!(vids.len() >= 20, "{} connects", vids.len());
    let distinct: std::collections::HashSet<Vid> = vids.iter().copied().collect();
    assert_eq!(distinct.len(), vids.len(), "a function id was reused: {vids:?}");
}

#[test]
fn events_past_the_site_budget_land_in_place() {
    let log = run_logged(
        r#"
        local p = Instance.new("Part")
        for i = 1, 400 do
            p:SetAttribute("Step", i)
            if i % 100 == 0 then print("checkpoint", i) end
        end
        print("done")
        "#,
        2,
        0,
    );
    let ev = &log.events;
    let pos = |what: &str| ev.iter().position(|e| printed(e).as_deref() == Some(what)).unwrap_or_else(|| panic!("no print {what}"));
    let steps_before = |end: usize| -> u64 {
        ev[..end]
            .iter()
            .map(|e| match &e.kind {
                EventKind::Call { callee: Callee::Method { method, .. }, .. } if method == "SetAttribute" => 1,
                EventKind::Repeat { of, n, .. } if matches!(&**of, EventKind::Call { callee: Callee::Method { method, .. }, .. } if method == "SetAttribute") => *n,
                _ => 0,
            })
            .sum()
    };
    for k in [100u64, 200, 300, 400] {
        assert_eq!(steps_before(pos(&format!("checkpoint {k}"))), k, "{}", serde_json::to_string_pretty(ev).unwrap());
    }
    let done = pos("done");
    assert_eq!(steps_before(done), 400);
    assert!(ev[done + 1..].iter().all(|e| !matches!(e.kind, EventKind::Repeat { .. })), "a Repeat after the last print");
}
