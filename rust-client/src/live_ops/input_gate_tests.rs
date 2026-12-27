//! The live input gate: a press reaches the game for two of its frames, and
//! mouse movement and wheel steps reach it at most once a frame each (and
//! movement after the right button only once the camera locked the mouse).
use super::*;

fn mv(dx: f64, dy: f64) -> Value {
    json!({"input_type": "MouseMovement", "phase": "change", "position": [100, 100, 0], "delta": [dx, dy, 0], "mouse_location": [100, 136]})
}

fn button(n: u8, phase: &str) -> Value {
    json!({"input_type": format!("MouseButton{n}"), "phase": phase, "position": [100, 100, 0], "delta": [0, 0, 0]})
}

fn wheel(steps: f64) -> Value {
    json!({"input_type": "MouseWheel", "phase": "change", "position": [100, 100, steps], "delta": [0, 0, steps]})
}

fn key(code: &str, phase: &str) -> Value {
    json!({"input_type": "Keyboard", "phase": phase, "key_code": code})
}

#[test]
fn movements_side_by_side_add_up_and_others_keep_their_order() {
    let mut events = vec![mv(3., 1.), mv(4., -2.), key("W", "begin"), mv(1., 0.), mv(0., 0.)];
    merge_moves(&mut events);
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["delta"], json!([7., -1., 0]));
    assert_eq!(events[1]["key_code"], "W");
    assert_eq!(events[2]["delta"], json!([1., 0., 0]));
}

#[test]
fn one_movement_and_one_wheel_step_a_frame() {
    let now = Instant::now();
    let mut gate = Gate::default();
    let mut locked = || true;
    // A movement and a wheel step go together (CameraInput reads both a frame).
    let batch = vec![mv(5., 0.), wheel(1.), wheel(1.)];
    assert_eq!(gate.ready(&batch, Some(10), now, &mut locked), 2, "the second wheel step waits");
    gate.applied(&batch[..2], Some(10), now);
    // Still frame 10: the next movement waits; a key doesn't.
    assert_eq!(gate.ready(&[key("W", "begin"), mv(1., 0.)], Some(10), now, &mut locked), 1);
    assert_eq!(gate.ready(&[wheel(-1.)], Some(10), now, &mut locked), 0);
    // The next frame takes them.
    assert_eq!(gate.ready(&[mv(1., 0.), wheel(-1.)], Some(11), now, &mut locked), 2);
    // A free cursor's movement (no Delta) isn't read by the camera: no wait.
    gate.applied(&[mv(1., 0.)], Some(11), now);
    assert_eq!(gate.ready(&[mv(0., 0.)], Some(11), now, &mut locked), 1);
    // Without a frame count (no world) nothing waits.
    assert_eq!(gate.ready(&[mv(1., 0.), mv(1., 0.)], None, now, &mut locked), 2);
}

#[test]
fn movement_after_the_right_button_waits_for_the_mouse_lock() {
    let now = Instant::now();
    let mut gate = Gate::default();
    let mut free = || false;
    let mut locked = || true;
    // Pressed in the same batch: the camera can't have locked yet.
    let batch = vec![button(2, "begin"), mv(20., 0.)];
    assert_eq!(gate.ready(&batch, Some(5), now, &mut locked), 1);
    gate.applied(&batch[..1], Some(5), now);
    // Later frames: it waits while the mouse is free, goes once it's locked.
    assert_eq!(gate.ready(&batch[1..], Some(6), now, &mut free), 0);
    assert_eq!(gate.ready(&batch[1..], Some(6), now, &mut locked), 1);
    // A game that never locks (a custom camera) gets it after LOCK_WAIT.
    let later = now + LOCK_WAIT + Duration::from_millis(1);
    assert_eq!(gate.ready(&batch[1..], Some(7), later, &mut free), 1);
    // The left button doesn't turn the camera: no wait.
    let gate = Gate::default();
    let batch = vec![button(1, "begin"), mv(20., 0.)];
    assert_eq!(gate.ready(&batch, Some(5), now, &mut free), 2);
}

#[test]
fn queued_movement_merges_into_what_waits() {
    let mut gate = Gate::default();
    gate.pending.push_back(Pending::Events(vec![key("W", "end"), mv(2., 0.)]));
    gate.queue(Pending::Events(vec![mv(3., 1.), key("Space", "begin")]));
    assert_eq!(gate.pending.len(), 1);
    let Some(Pending::Events(events)) = gate.pending.front() else { panic!("events") };
    assert_eq!(events.len(), 3);
    assert_eq!(events[1]["delta"], json!([5., 1., 0]));
    assert_eq!(events[2]["key_code"], "Space");
}
