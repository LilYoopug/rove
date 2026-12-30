//! Identity and naming in the `.lua` (owner's list, 30 Dec): every object
//! its own variable whatever its path, names that are always defined, and
//! a binding its own statement's bodies use declared first.

use super::tests::*;
use crate::envlog::model::*;

fn nil_inst(iref: &str, class: &str, name: &str) -> Value {
    Value::Instance {
        iref: iref.into(),
        class: class.into(),
        name: name.into(),
        path: vec![seg(name, SegVia::NilParent, class)],
        in_datamodel: false,
        created_by_run: true,
    }
}

#[test]
fn two_instances_with_one_path_are_two_variables() {
    let mut b = B::new("ids.lua");
    let a = nil_inst("iref:local:1", "BindableEvent", "BindableEvent");
    let c = nil_inst("iref:local:2", "BindableEvent", "BindableEvent");
    b.ev(1, 1, call(builtin("Instance.new"), None, vec![s("BindableEvent")], Some(vec![a.clone()])));
    b.ev(1, 2, call(builtin("Instance.new"), None, vec![s("BindableEvent")], Some(vec![c.clone()])));
    b.ev(1, 3, call(method("BindableEvent", "Fire"), Some(a.clone()), vec![n(1.0)], Some(vec![])));
    b.ev(1, 4, call(method("BindableEvent", "Fire"), Some(c.clone()), vec![n(2.0)], Some(vec![])));
    // A clone next to its original: same path, different objects.
    let ws = svc("Workspace");
    let f = child(&ws, "iref:local:3", "Cfg", "Folder", SegVia::Index);
    let g = child(&ws, "iref:local:4", "Cfg", "Folder", SegVia::Index);
    b.ev(1, 5, call(builtin("Instance.new"), None, vec![s("Folder")], Some(vec![f.clone()])));
    b.ev(1, 6, call(method("Folder", "Clone"), Some(f.clone()), vec![], Some(vec![g.clone()])));
    b.ev(1, 7, call(method("Folder", "SetAttribute"), Some(g.clone()), vec![s("Copy"), Value::Bool { v: true }], Some(vec![])));
    b.ev(1, 8, call(method("Folder", "SetAttribute"), Some(f.clone()), vec![s("Copy"), Value::Bool { v: false }], Some(vec![])));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("local bindableEvent = Instance.new(\"BindableEvent\")"), "{t}");
    assert!(t.contains("local bindableEvent_2 = Instance.new(\"BindableEvent\")"), "{t}");
    assert!(t.contains("bindableEvent:Fire(1)") && t.contains("bindableEvent_2:Fire(2)"), "{t}");
    assert!(t.contains("local folder = Instance.new(\"Folder\")"), "{t}");
    assert!(t.contains(" = folder:Clone()"), "{t}");
    assert!(t.contains("clone:SetAttribute(\"Copy\", true)") && t.contains("folder:SetAttribute(\"Copy\", false)"), "{t}");
}

#[test]
fn buttons_made_in_a_loop_keep_their_own_variables() {
    let mut b = B::new("buttons.lua");
    let gui = nil_inst("iref:local:10", "ScreenGui", "ScreenGui");
    b.ev(1, 1, call(builtin("Instance.new"), None, vec![s("ScreenGui")], Some(vec![gui.clone()])));
    let mut btns = Vec::new();
    for i in 0..3 {
        let btn = child(&gui, &format!("iref:local:{}", 11 + i), "TextButton", "TextButton", SegVia::Index);
        b.ev(1, 3, call(builtin("Instance.new"), None, vec![s("TextButton")], Some(vec![btn.clone()])));
        b.ev(1, 4, EventKind::NewIndex { target: btn.clone(), key: "Text".into(), value: s(&format!("B{}", i + 1)), old: None });
        btns.push(btn);
    }
    for btn in &btns {
        b.ev(1, 8, EventKind::NewIndex { target: btn.clone(), key: "Visible".into(), value: Value::Bool { v: false }, old: None });
    }
    let out = render_ok(&b.log);
    let t = &out.text;
    for (i, n) in ["textButton", "textButton_2", "textButton_3"].iter().enumerate() {
        assert!(t.contains(&format!("local {n} = Instance.new(\"TextButton\")")), "{t}");
        assert!(t.contains(&format!("{n}.Text = \"B{}\"", i + 1)), "{t}");
        assert!(t.contains(&format!("{n}.Visible = false")), "{t}");
    }
    assert!(!t.contains("R."), "{t}");
}

#[test]
fn called_values_the_log_never_bound_are_defined_stubs() {
    let mut b = B::new("stubs.lua");
    let game = inst("iref:game", "DataModel", vec![]);
    // A function read off a raw metatable and called: bound where it was read.
    let nc = Value::Func { vid: 40, kind: FuncKind::C, name: None, line: -1, params: vec![], vararg: true };
    b.ev(1, 2, EventKind::EnvRead { table: EnvTable::Metatable { of: Box::new(game.clone()) }, key: s("__namecall"), value: nc.clone() });
    b.ev(1, 3, call(Callee::Unknown { vid: 40 }, None, vec![game.clone(), s("Players")], Some(vec![svc("Players")])));
    // Nothing the log saw names these: stubs, defined once.
    b.ev(1, 4, call(Callee::Unknown { vid: 41 }, None, vec![n(1.0)], None));
    b.ev(1, 5, call(Callee::Unknown { vid: 41 }, None, vec![n(2.0)], None));
    b.ev(1, 6, call(Callee::GameFunc { name: None, script: Some("PlayerScripts.Main".into()), line: 9 }, None, vec![], None));
    b.ev(1, 7, call(Callee::ScriptFunc { vid: 42, name: Some("onHit".into()), line: 12 }, None, vec![], None));
    // A function that came in a result table: written as its field.
    let idx = Value::Func { vid: 44, kind: FuncKind::C, name: None, line: -1, params: vec![], vararg: true };
    b.ev(1, 8, call(exec("getrawmetatable"), None, vec![game.clone()], Some(vec![table(43, vec![], vec![("__index", idx)])])));
    b.ev(1, 9, call(Callee::Unknown { vid: 44 }, None, vec![game.clone(), s("PlaceId")], Some(vec![n(0.0)])));
    let out = render_ok(&b.log);
    let t = &out.text;
    assert!(t.contains("local namecall = getrawmetatable(game).__namecall"), "{t}");
    assert!(t.contains("namecall(game, \"Players\")"), "{t}");
    assert!(t.contains("local fn = function(...) --[[ a function the log did not see being made ]] end"), "{t}");
    assert!(t.contains("\nfn(1) -- L4") && t.contains("\nfn(2) -- L5"), "{t}");
    assert!(t.contains("local gameFunction = function(...) --[[ game function ? from PlayerScripts.Main:9 ]] end"), "{t}");
    assert!(t.contains("local onHit = function(...)") && t.contains("\nonHit() -- L7"), "{t}");
    assert!(t.contains("local mt = getrawmetatable(game)") && t.contains("mt.__index(game, \"PlaceId\")"), "{t}");
    assert!(!t.contains("R."), "{t}");
}

#[test]
fn a_connection_its_handler_disconnects_is_declared_first() {
    let mut b = B::new("conn.lua");
    let be = nil_inst("iref:local:1", "BindableEvent", "BindableEvent");
    b.ev(1, 1, call(builtin("Instance.new"), None, vec![s("BindableEvent")], Some(vec![be.clone()])));
    let sig = Value::Signal { owner: Box::new(be.clone()), event: "Event".into() };
    let handler = func(50, None, 3, &[]);
    let conn = Value::Conn { vid: 51 };
    b.ev(1, 3, call(method("RBXScriptSignal", "Connect"), Some(sig.clone()), vec![handler.clone()], Some(vec![conn.clone()])));
    b.ev(1, 3, EventKind::Connect { signal: sig.clone(), how: ConnectHow::Connect, func: handler.clone(), conn: conn.clone() });
    b.thread(2, 1, SpawnHow::Callback, handler.clone());
    b.ev(1, 7, call(method("BindableEvent", "Fire"), Some(be.clone()), vec![], Some(vec![])));
    b.ev(2, 4, call(builtin("print"), None, vec![s("once")], None));
    b.ev(2, 5, call(method("RBXScriptConnection", "Disconnect"), Some(conn.clone()), vec![], Some(vec![])));
    // A hook that calls its original.
    let target = Value::Func { vid: 60, kind: FuncKind::Executor, name: Some("request".into()), line: -1, params: vec![], vararg: true };
    let hook = func(61, None, 9, &["req"]);
    let orig = Value::Func { vid: 62, kind: FuncKind::C, name: None, line: -1, params: vec![], vararg: true };
    b.ev(1, 9, call(exec("hookfunction"), None, vec![target, hook.clone()], Some(vec![orig.clone()])));
    b.thread(3, 1, SpawnHow::Callback, hook.clone());
    b.ev(1, 12, call(exec("request"), None, vec![table(70, vec![], vec![("Url", s("https://example.com"))])], None));
    b.ev(3, 10, call(Callee::Unknown { vid: 62 }, None, vec![Value::Ref { vid: 70 }], None));
    // A connection nothing inside uses keeps the one-line form.
    let rs = svc("RunService");
    let hb = Value::Signal { owner: Box::new(rs), event: "Heartbeat".into() };
    let h2 = func(80, None, 14, &[]);
    let c2 = Value::Conn { vid: 81 };
    b.ev(1, 14, call(method("RBXScriptSignal", "Connect"), Some(hb.clone()), vec![h2.clone()], Some(vec![c2.clone()])));
    b.ev(1, 14, EventKind::Connect { signal: hb, how: ConnectHow::Connect, func: h2, conn: c2.clone() });
    b.ev(1, 15, call(method("RBXScriptConnection", "Disconnect"), Some(c2), vec![], Some(vec![])));
    let out = render_ok(&b.log);
    let t = &out.text;
    let decl = t.lines().find(|l| l.contains(":Connect(function()") && l.contains("Event")).unwrap_or_default();
    assert!(decl.starts_with("local conn; conn = ") || decl.starts_with("local eventConn; eventConn = "), "{t}");
    assert!(t.contains("local original; original = hookfunction(request, function(req)"), "{t}");
    assert!(t.contains("\toriginal("), "{t}");
    let hb_line = t.lines().find(|l| l.contains("Heartbeat:Connect(") || l.contains("heartbeat:Connect(")).unwrap_or_default();
    assert!(hb_line.starts_with("local ") && !hb_line.contains(';'), "{t}");
}
