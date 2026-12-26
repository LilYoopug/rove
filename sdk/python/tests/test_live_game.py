"""Live input-helper tests in a real Roblox game.

Skipped unless ROVE_TEST_URL, ROVE_TEST_KEY, ROVE_TEST_ACCOUNT (an account in
that session: label, user name or user id) and ROVE_TEST_PLACE are set. Place
1818 (Crossroads) works well: a flat map where walking and jumping show in the
HumanoidRootPart and Humanoid states. Characters there can be killed by other
players, so movement checks get three tries. Walking happens in the client; when
the server doesn't take the client's word for where the character is (Roblox
network ownership), Rove puts the character back where the server has it, often
its spawn. Each check therefore measures the walk itself (start to finish while
the keys are held) from wherever the character is; if the character can't walk
at all, the movement tests rejoin (up to twice) and then skip.
ROVE_TEST_REJOIN=1 also checks a same-server rejoin. Every client made here is
stopped and removed at the end.
"""

import math
import os
import time

import pytest

from rove import Rove, Vector3

URL = os.environ.get("ROVE_TEST_URL")
KEY = os.environ.get("ROVE_TEST_KEY")
ACCOUNT = os.environ.get("ROVE_TEST_ACCOUNT")
PLACE = os.environ.get("ROVE_TEST_PLACE")
pytestmark = pytest.mark.skipif(not (URL and KEY and ACCOUNT and PLACE), reason="set ROVE_TEST_URL, ROVE_TEST_KEY, ROVE_TEST_ACCOUNT and ROVE_TEST_PLACE")


@pytest.fixture(scope="module")
def rove():
    client = Rove(KEY, base_url=URL, timeout=30)
    yield client
    client.close()


@pytest.fixture(scope="module")
def game(rove):
    account = int(ACCOUNT) if ACCOUNT.isdigit() else ACCOUNT
    started = time.time()
    launched = rove.clients.launch(int(PLACE), account=account, wait=True, wait_timeout=180, auto_rejoin=False)
    client = launched.clients[0]
    assert client.ready and client.status == "in game" and client.game.place_id == int(PLACE), client
    print(f"\njoined place {PLACE} as client {client.id} in {time.time() - started:.1f} s")
    handle = rove.client(client)
    handle.made = [client.id]
    yield handle
    for cid in handle.made:
        try:
            rove.clients.stop(cid)
        except Exception:
            pass
    for cid in handle.made:
        try:
            rove.clients.wait(cid, ("ended", "failed"), timeout=30)
            rove.clients.remove(cid)
        except Exception:
            pass


@pytest.fixture(scope="module")
def walking(rove, game):
    """The game client, once its character walks when its keys are held."""
    for attempt in range(3):
        if attempt:
            result = rove.clients.rejoin(game.id, same_server=False)
            assert result.client is not None, result
            game.made.append(result.client.id)
            game.id = rove.clients.wait_ready(result.client.id, timeout=180).id
            print(f"rejoined as client {game.id}")
        if can_walk(game):
            return game
        print(f"\nclient {game.id}: the character hardly moves (the server holds it where it has it)")
    pytest.skip("the server held this character in place through 3 joins: walking can't be checked now")


def can_walk(game):
    """A short walk toward open ground. It also says whether the walk was still there 1.5 s later: when the
    server doesn't take the client's word for the character's position, Rove puts it back where the server has it."""
    for _ in range(2):
        alive(game)
        d = unit(free_direction(game))
        state = alive(game)
        game.look_at((state.position.x + d[0] * 20, state.position.y, state.position.z + d[2] * 20))
        moved = game.move("forward", seconds=0.8)
        if moved.died:
            continue
        time.sleep(1.5)
        now = game.character().position
        print(f"\nprobe walk: {moved.horizontal:.1f} studs; 1.5 s later {now.flat_distance_to(moved.finish):.1f} studs from where it stopped")
        return moved.horizontal > 6  # a free walk covers about 12 studs in 0.8 s
    return False


def alive(game, tries=10):
    """Wait until the character exists and has health (it respawns after a death)."""
    for _ in range(tries):
        try:
            state = game.character()
            if state.health > 0:
                return state
        except Exception:
            pass
        time.sleep(1.5)
    raise AssertionError("the character didn't come back")


def free_direction(game):
    """A flat direction with nothing in the way for 25 studs (raycast from the root part)."""
    return game.eval('''
local c = game:GetService("Players").LocalPlayer.Character
local r = c.HumanoidRootPart
local params = RaycastParams.new()
params.FilterDescendantsInstances = { c }
params.FilterType = Enum.RaycastFilterType.Exclude
local best, far = 0, -1
for i = 0, 7 do
	local a = math.rad(i * 45)
	local d = Vector3.new(math.cos(a), 0, math.sin(a))
	local hit = workspace:Raycast(r.Position, d * 25, params)
	local down = workspace:Raycast(r.Position + d * 12, Vector3.new(0, -12, 0), params)
	local dist = if hit then (hit.Position - r.Position).Magnitude else 25
	if down and dist > far then best, far = i * 45, dist end
end
return best
''')


def unit(deg):
    a = math.radians(deg)
    return (math.cos(a), 0.0, math.sin(a))


def heading_of(v):
    """The flat heading (degrees, as unit() takes it) of a direction."""
    return math.degrees(math.atan2(v.z, v.x))


def facing(look, target):
    """Whether look_at turned toward ``target`` from where the character stood at that moment."""
    dx, dz = target[0] - look.position.x, target[2] - look.position.z
    n = math.hypot(dx, dz)
    return abs(look.direction.x - dx / n) < 0.05 and abs(look.direction.z - dz / n) < 0.05


def test_character_and_keys_reach_the_game(game):
    state = alive(game)
    assert state.name and state.health > 0 and state.walk_speed > 0
    held = game.hold_key("W")
    assert "W" in held.held
    assert game.eval("return game:GetService('UserInputService'):IsKeyDown(Enum.KeyCode.W)") is True
    assert "W" not in game.release_key("W").held
    assert game.press_key("E").keys == ["E"]
    assert game.release_all().held == []


def walked_along(moved, want):
    """Why a walk doesn't show ``want`` (a flat unit direction), or None when it does: it went more than 1.5
    studs, mostly that way, and Humanoid.MoveDirection (from the keys and the camera) pointed that way."""
    if moved.died:
        return "died"
    dx, dz = moved.finish.x - moved.start.x, moved.finish.z - moved.start.z
    if moved.horizontal <= 1.5:
        return f"only {moved.horizontal:.1f} studs"
    if (dx * want[0] + dz * want[2]) / math.hypot(dx, dz) <= 0.7:
        return f"went ({dx:.1f}, {dz:.1f}), not along {want}"
    if abs(moved.move_direction.x - want[0]) >= 0.2 or abs(moved.move_direction.z - want[2]) >= 0.2:
        return f"MoveDirection {moved.move_direction}, not {want}"
    return None


# Other players, ledges and the server's own position for the character (module docstring) can spoil one
# walk, so each movement check gets three tries and passes on the first clean one.

def test_move_with_wasd_changes_the_root_position(walking):
    game = walking
    problems = []
    for _ in range(3):
        alive(game)
        heading = free_direction(game)
        d = unit(heading)
        state = alive(game)
        target = (state.position.x + d[0] * 20, state.position.y, state.position.z + d[2] * 20)
        look = game.look_at(target)
        assert facing(look, target), look  # from wherever the character stands when look_at runs
        moved = game.move("forward", seconds=2.0)
        print(f"\nmove forward 2 s: {moved.start} -> {moved.finish}, {moved.horizontal:.1f} studs, MoveDirection {moved.move_direction}, died={moved.died}")
        want = unit(heading_of(look.direction))
        problem = walked_along(moved, want) or (None if moved.horizontal > 4 else f"only {moved.horizontal:.1f} studs in 2 s")
        if problem is None:
            return  # W walks where the camera looks
        problems.append(problem)
    pytest.fail(f"no clean walk forward in 3 tries: {problems}")


#: How far each direction turns from where the camera looks (degrees, right-handed: right is +90).
TURNS = {"right": 90, "back": 180, "left": -90}


@pytest.mark.parametrize("direction", ["right", "back", "left"])
def test_strafe_and_back(walking, direction):
    """A, S and D walk relative to the camera: face so that the direction points at open ground, then walk."""
    game = walking
    problems = []
    for _ in range(3):
        alive(game)
        free = free_direction(game)
        state = alive(game)
        d = unit(free - TURNS[direction])  # the camera's heading
        look = game.look_at((state.position.x + d[0] * 20, state.position.y, state.position.z + d[2] * 20))
        moved = game.move(direction, seconds=1.0)
        want = unit(heading_of(look.direction) + TURNS[direction])
        print(f"\nmove {direction} 1 s toward {tuple(round(v, 2) for v in want)}: {moved.horizontal:.1f} studs, MoveDirection {moved.move_direction}, died={moved.died}")
        problem = walked_along(moved, want)
        if problem is None:
            return
        problems.append(problem)
    pytest.fail(f"no clean walk {direction} in 3 tries: {problems}")


def test_jump_changes_humanoid_state(game):
    for _ in range(3):
        alive(game)
        jump = game.jump()
        print(f"\njump: states {jump.states}, rose {jump.rise:.2f} studs")
        if not jump.jumped and jump.state == "Dead":
            continue
        assert jump.jumped and ("Jumping" in jump.states or "Freefall" in jump.states), jump
        assert jump.rise > 1.0, jump
        return
    pytest.fail("the character kept dying")


def test_jump_with_humanoid_jump(game):
    alive(game)
    jump = game.jump(use_key=False)
    assert jump.jumped or jump.state == "Dead", jump


def test_walk_to(walking):
    game = walking
    problems = []
    for _ in range(3):
        start = alive(game)
        d = unit(free_direction(game))
        target = Vector3(start.position.x + d[0] * 12, start.position.y, start.position.z + d[2] * 12)
        walk = game.walk_to(target, timeout=15)
        print(f"\nwalk_to {target}: reached={walk.reached} left={walk.distance:.2f} in {walk.seconds:.1f} s (MoveToFinished: {walk.move_to_finished})")
        if walk.reached and walk.distance <= 2.0:
            return
        problems.append(walk)
        if walk.stuck and not can_walk(game):  # e.g. a respawned character the server holds at its spawn
            pytest.skip(f"the server holds the character in place now; MoveTo can't be checked ({problems})")
    pytest.fail(f"MoveTo didn't arrive in 3 tries: {problems}")


def test_turn(game):
    alive(game)
    first = game.look_at((0, 0, 0))
    turned = game.turn(90)
    # 90 degrees to the right of the old direction, when seen from above
    want = (-first.direction.z, 0, first.direction.x)
    assert abs(turned.direction.x - want[0]) < 0.05 and abs(turned.direction.z - want[2]) < 0.05, (first, turned)
    assert turned.camera_look is not None
    cam_flat = math.hypot(turned.camera_look.x, turned.camera_look.z)
    assert abs(turned.camera_look.x / cam_flat - want[0]) < 0.05 and abs(turned.camera_look.z / cam_flat - want[2]) < 0.05


def test_clicks_reach_gui_buttons(game):
    game.execute('''
local pg = game:GetService("Players").LocalPlayer:FindFirstChildOfClass("PlayerGui")
local old = pg:FindFirstChild("SdkLiveGame") if old then old:Destroy() end
local sg = Instance.new("ScreenGui") sg.Name = "SdkLiveGame" sg.ResetOnSpawn = false
local b = Instance.new("TextButton") b.Name = "Go" b.Size = UDim2.fromOffset(220, 90) b.Position = UDim2.fromOffset(600, 300) b.Parent = sg
sg.Parent = pg
getgenv().SDK_GAME_CLICKS = {}
b.Activated:Connect(function(io) table.insert(getgenv().SDK_GAME_CLICKS, "activated:" .. io.UserInputType.Name) end)
b.InputBegan:Connect(function(io) table.insert(getgenv().SDK_GAME_CLICKS, "began:" .. io.UserInputState.Name) end)
b.InputEnded:Connect(function(io) table.insert(getgenv().SDK_GAME_CLICKS, "ended:" .. io.UserInputState.Name) end)
''', raise_on_error=True)
    by_path = game.click_gui("SdkLiveGame.Go")
    assert by_path.target.endswith("PlayerGui.SdkLiveGame.Go") and by_path.visible
    assert {"Activated", "InputBegan", "InputEnded", "MouseButton1Click"} <= set(by_path.fired), by_path
    at = game.click(by_path.x, by_path.y)
    assert at.target == by_path.target
    tap = game.tap(by_path.x, by_path.y)
    assert tap.target == by_path.target
    seen = game.eval("return table.concat(getgenv().SDK_GAME_CLICKS, ' ')").split()
    assert seen == ["began:Begin", "ended:End", "activated:MouseButton1"] * 2 + ["began:Begin", "ended:End", "activated:Touch"], seen
    game.execute('game:GetService("Players").LocalPlayer.PlayerGui.SdkLiveGame:Destroy()')


def test_click_a_game_gui_button_by_path(game):
    """Crossroads draws a hotbar; its slot reacts to InputBegan with the press's InputObject."""
    path = "ClassicHotbar.Root.Container.Slots.Slot1"
    exists = game.eval("return game:GetService('Players').LocalPlayer.PlayerGui:FindFirstChild('ClassicHotbar') ~= nil")
    if not exists:
        pytest.skip("this game has no ClassicHotbar")
    result = game.click_gui(path)
    assert result.class_name == "TextButton" and "InputBegan" in result.fired and "InputEnded" in result.fired, result


@pytest.mark.skipif(os.environ.get("ROVE_TEST_REJOIN") != "1", reason="set ROVE_TEST_REJOIN=1 to also rejoin")
def test_rejoin_same_server(rove, game):
    before = rove.clients.get(game.id)
    result = rove.clients.rejoin(game.id, same_server=True)
    assert result.replaces == game.id and result.same_server and result.client is not None
    game.made.append(result.client.id)
    back = rove.clients.wait_ready(result.client.id, timeout=180)
    assert back.game.job_id == before.game.job_id and back.status == "in game"
    assert rove.clients.get(game.id).state == "ended"
    game.id = back.id  # later tests use the new client
    assert alive(game).health > 0
