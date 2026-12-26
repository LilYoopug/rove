"""Input helpers: key names, Luau literals, the scripts they build, and their answers (mocked execute)."""

import json

import pytest
from conftest import run

from rove import ClickResult, InputError, JumpResult, KeyResult, LookResult, MoveResult, Vector3, WalkResult
from rove._luau import lua
from rove.input import gui_path, key_name, spec_click, spec_click_gui, spec_jump, spec_move, spec_press, spec_walk_to


@pytest.mark.parametrize(
    "given, want",
    [
        ("w", "W"), ("W", "W"), ("space", "Space"), ("Space", "Space"), ("SPACE", "Space"), ("enter", "Return"),
        ("1", "One"), ("0", "Zero"), ("f5", "F5"), ("F12", "F12"), ("shift", "LeftShift"), ("LeftShift", "LeftShift"),
        ("leftShift", "LeftShift"), ("Enum.KeyCode.E", "E"), ("up", "Up"), ("-", "Minus"), ("/", "Slash"), ("esc", "Escape"),
        ("KeypadEight", "KeypadEight"),
    ],
)
def test_key_names(given, want):
    assert key_name(given) == want


def test_key_name_rejects_junk():
    for bad in ("", " ", "two words", "a.b", '"', None, 5):
        with pytest.raises(ValueError):
            key_name(bad)

    class FakeEnum:
        Name = "Q"

    assert key_name(FakeEnum()) == "Q"


def test_lua_literals_cannot_inject():
    assert lua(None) == "nil" and lua(True) == "true" and lua(3) == "3" and lua(1.5) == "1.5"
    evil = '"); game:Shutdown() --\n\\'
    text = lua(evil)
    assert text == '"\\"); game:Shutdown() --\\010\\\\"'
    assert lua("é") == '"\\195\\169"'
    assert lua(["W", 1]) == '{"W", 1}' and lua({"a": 1}) == '{["a"] = 1}'
    with pytest.raises(ValueError):
        lua(float("nan"))
    with pytest.raises(TypeError):
        lua(object())


def test_scripts_carry_their_values():
    s = spec_press(["w", "shift"], 0.25).source
    assert 'local names = {"W", "LeftShift"}' in s and "task.wait(0.25)" in s and 'local action = "press"' in s
    m = spec_move("forward-left", 2)
    assert m.seconds == 2.0 and 'local names = {"W", "A"}' in m.source
    assert 'local names = {"W", "D"}' in spec_move("wd", 1).source
    assert 'local names = {"Space"}' in spec_move("x", 1, keys="space").source
    w = spec_walk_to((1, 2.5, -3), 15, 2, 4)
    assert "Vector3.new(1.0, 2.5, -3.0)" in w.source and w.seconds == 15
    j = spec_jump(0.15, 1.0, True)
    assert "hold, observe, use_key = 0.15, 1.0, true" in j.source
    c = spec_click(100, 200, "right", 0.05, True)
    assert "local sx, sy = 100.0, 200.0" in c.source and "press(sx, sy, 1," in c.source
    g = spec_click_gui("ScreenGui.Menu.Play", "left", 0.05, 2)
    assert 'local path, wait_for = {"ScreenGui", "Menu", "Play"}, 2.0' in g.source
    assert gui_path(["A.B", "C"]) == ["A.B", "C"]


def test_spec_validation():
    with pytest.raises(ValueError):
        spec_move("sideways", 1)
    with pytest.raises(ValueError):
        spec_move("forward", -1)
    with pytest.raises(ValueError):
        spec_walk_to((1, 2), 10, 2, 4)
    with pytest.raises(ValueError):
        spec_walk_to((1, 2, float("inf")), 10, 2, 4)
    with pytest.raises(ValueError):
        spec_click(1, 2, "fourth", 0.05, True)
    with pytest.raises(ValueError):
        spec_click_gui("", "left", 0.05, 0)
    with pytest.raises(ValueError):
        spec_click_gui("A..B", "left", 0.05, 0)
    with pytest.raises(ValueError):
        spec_press("W", 61)


ANSWERS = {
    'local action = "press"': {"action": "press", "keys": ["W"], "held": []},
    'local action = "hold"': {"action": "hold", "keys": ["W"], "held": ["W"]},
    'local action = "release"': {"action": "release", "keys": ["W"], "held": []},
    "local released = {}": {"released": ["W", "MouseButton1"], "held": []},
    "local seconds = ": {"keys": ["W"], "start": [0, 3, 0], "finish": [0, 3, -16], "distance": 16, "horizontal": 16, "move_direction": [0, 0, -1], "seconds": 1.0, "died": False, "state": "Running", "walk_speed": 16},
    "hold, observe, use_key": {"jumped": True, "states": ["Jumping", "Freefall", "Landed", "Running"], "start_y": 3, "peak_y": 9.3, "rise": 6.3, "state": "Running"},
    "stuck_after": {"reached": True, "stuck": False, "died": False, "timed_out": False, "start": [0, 3, 0], "finish": [10, 3, 0], "target": [10, 3, 0], "distance": 0.2, "seconds": 0.8, "reissued": 0, "move_to_finished": None},
    'local mode, args = "at"': {"direction": [1, 0, 0], "camera_look": [0.97, -0.26, 0], "character_look": [1, 0, 0], "position": [0, 3, 0]},
    'local mode, args = "turn"': {"direction": [0, 0, 1], "camera_look": [0, -0.26, 0.97], "character_look": [0, 0, 1], "position": [0, 3, 0]},
    "local sx, sy = ": {"x": 400, "y": 408, "target": "Players.p.PlayerGui.S.B", "class": "TextButton", "via": "signals", "fired": ["Activated", "MouseButton1Click"], "visible": True},
    "local path, wait_for": {"x": 400, "y": 408, "target": "Players.p.PlayerGui.S.B", "class": "TextButton", "via": "signals", "fired": ["Activated", "MouseButton1Click"], "visible": True},
    "max_health = h.MaxHealth": {"name": "p", "position": [1, 2, 3], "look": [0, 0, -1], "velocity": [0, 0, 0], "health": 100, "max_health": 100, "state": "Running", "walk_speed": 16, "jump_power": 50, "move_direction": [0, 0, 0], "sitting": False, "camera_look": [0, 0, -1]},
}


def answer(source, cid):
    for marker, value in ANSWERS.items():
        if marker in source:
            return {"values": [{"type": "string", "value": json.dumps(value)}]}
    raise AssertionError("unknown helper script")


def test_helpers_through_a_handle(rove, mock):
    rove.clients.launch(sandbox=True)
    mock.state.on_execute = answer
    me = rove.client(1)
    assert me.press_key("w") == KeyResult(action="press", keys=["W"], held=[])
    assert me.hold_key("W").held == ["W"]
    assert me.release_key("W").held == []
    assert me.release_all().keys == ["W", "MouseButton1"]
    move = me.move("forward", 1)
    assert isinstance(move, MoveResult) and move.moved and move.finish == Vector3(0, 3, -16) and move.finish.distance_to(move.start) == 16
    jump = me.jump()
    assert isinstance(jump, JumpResult) and jump.jumped and jump.rise == 6.3
    walk = me.walk_to(Vector3(10, 3, 0))
    assert isinstance(walk, WalkResult) and walk.reached and walk.target == Vector3(10, 3, 0)
    look = me.look_at((5, 3, 0))
    assert isinstance(look, LookResult) and look.direction == Vector3(1, 0, 0)
    assert me.turn(90).direction == Vector3(0, 0, 1)
    click = me.click(400, 408)
    assert isinstance(click, ClickResult) and click.via == "signals" and click.class_name == "TextButton"
    assert me.tap(400, 408).target.endswith(".B")
    assert me.click_gui("S.B").fired == ["Activated", "MouseButton1Click"]
    assert me.tap_gui(["S", "B"]).visible
    state = me.character()
    assert state.position == Vector3(1, 2, 3) and state.health == 100
    runs = [r for r in mock.state.requests if r["path"] == "/api/v1/execute"]
    assert all(json.loads(r["body"])["clients"] == [1] for r in runs)
    assert json.loads(runs[4]["body"])["timeout"] == 21.0  # move: 1 s + the helpers' slack


def test_helper_errors(rove, mock):
    rove.clients.launch(sandbox=True)
    me = rove.client(1)
    mock.state.on_execute = lambda s, c: {"status": "error", "error": "no character: this client has no LocalPlayer.Character (is it in a game, and alive?)"}
    with pytest.raises(InputError, match="no character") as info:
        me.jump()
    assert info.value.client == 1
    mock.state.on_execute = lambda s, c: {"status": "not_running"}
    with pytest.raises(InputError, match="not_running"):
        me.press_key("E")
    mock.state.on_execute = lambda s, c: {"values": [{"type": "nil", "value": "nil"}]}
    with pytest.raises(InputError, match="returned nothing"):
        me.press_key("E")
    mock.state.on_execute = lambda s, c: {"values": [{"type": "string", "value": "not json"}]}
    with pytest.raises(InputError, match="isn't JSON"):
        me.press_key("E")


def test_async_helpers(arove_factory, mock):
    async def main():
        rove = arove_factory()
        await rove.clients.launch(sandbox=True)
        mock.state.on_execute = answer
        me = rove.client(1)
        assert (await me.press_key("w")).keys == ["W"]
        assert (await me.hold_key("w")).held == ["W"]
        assert (await me.release_key("w")).held == []
        assert (await me.release_all()).action == "release_all"
        assert (await me.move("back", 1)).moved
        assert (await me.jump()).jumped
        assert (await me.walk_to((10, 3, 0))).reached
        assert (await me.look_at((5, 3, 0))).direction.x == 1
        assert (await me.turn(-90)).direction.z == 1
        assert (await me.click(1, 2)).via == "signals"
        assert (await me.tap(1, 2)).via == "signals"
        assert (await me.click_gui("S.B")).target
        assert (await me.tap_gui("S.B")).target
        assert (await me.character()).name == "p"
        await rove.close()

    run(main())


def test_every_helper_script_ends_by_returning_json():
    from rove import input as inp

    for spec in (
        inp.spec_press("w", 0.1), inp.spec_hold("w"), inp.spec_release("w"), inp.spec_release_all(), inp.spec_move("forward", 1),
        inp.spec_jump(0.1, 1, True), inp.spec_walk_to((0, 0, 0), 5, 2, 4), inp.spec_look_at((1, 0, 0), True, True),
        inp.spec_turn(45, True, True), inp.spec_click(1, 2, "left", 0.05, True), inp.spec_click_gui("A.B", "left", 0.05, 0),
        inp.spec_character(),
    ):
        # (the live tests compile and run each of them in a real client)
        tail = spec.source.rstrip().splitlines()
        assert any(line.lstrip().startswith("return encode(") for line in tail[-25:]), spec.source[-200:]
        assert spec.source.count("(") == spec.source.count(")") and spec.source.count("{") == spec.source.count("}")
