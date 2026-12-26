"""Scripted player control: keys, WASD movement, jumping, walking, turning, clicks and taps.

Every helper runs one short Luau script in the client through ``POST
/execute`` (so it needs the ``execute`` scope and takes one token of the
run bucket: 1 a second, bursts of 10) and returns what happened in the game::

    me = rove.client(3)
    me.move("forward", seconds=2)          # hold W for 2 s
    me.jump()
    me.walk_to((10, 3, -40))
    me.look_at((0, 5, 0))                  # camera and character face the point
    me.press_key("E")
    me.click_gui("ScreenGui.Menu.PlayButton")

They use ``VirtualInputManager`` the way a player's keyboard and mouse would,
so the game's own input code sees them. Rove's engine doesn't hit-test
synthetic mouse or touch input against GUI buttons, so the click helpers
also fire the button's ``MouseButton1Down/Up``, ``MouseButton1Click`` and
``Activated`` signals (only when the input itself didn't reach the button).
"""

from __future__ import annotations

import json
import math
import re
from dataclasses import dataclass, field
from typing import Any, Callable, Dict, Generic, List, NamedTuple, Optional, Sequence, Tuple, TypeVar, Union

from . import _luau
from .errors import InputError
from .models import ClientRun, Job

__all__ = [
    "Vector3",
    "KeyResult",
    "MoveResult",
    "JumpResult",
    "WalkResult",
    "LookResult",
    "ClickResult",
    "CharacterState",
    "key_name",
    "DIRECTIONS",
]


class Vector3(NamedTuple):
    x: float
    y: float
    z: float

    def distance_to(self, other: Sequence[float]) -> float:
        return math.dist(self, tuple(other))

    def flat_distance_to(self, other: Sequence[float]) -> float:
        """Distance ignoring height."""
        return math.hypot(self.x - other[0], self.z - other[2])


def _vec(value: Any) -> Optional[Vector3]:
    if isinstance(value, (list, tuple)) and len(value) == 3 and all(isinstance(v, (int, float)) for v in value):
        return Vector3(float(value[0]), float(value[1]), float(value[2]))
    return None


def _point(value: Any, name: str) -> Tuple[float, float, float]:
    """(x, y, z) from a sequence or an object with x/y/z (or X/Y/Z)."""
    if isinstance(value, (list, tuple)) and len(value) == 3:
        x, y, z = value
    else:
        x = getattr(value, "x", getattr(value, "X", None))
        y = getattr(value, "y", getattr(value, "Y", None))
        z = getattr(value, "z", getattr(value, "Z", None))
    out = []
    for v in (x, y, z):
        if isinstance(v, bool) or not isinstance(v, (int, float)) or not math.isfinite(v):
            raise ValueError(f"{name} is (x, y, z) with finite numbers")
        out.append(float(v))
    return out[0], out[1], out[2]


@dataclass(frozen=True)
class KeyResult:
    """``press_key`` / ``hold_key`` / ``release_key``: what was sent and the keys held afterwards."""

    action: str
    keys: List[str]
    held: List[str] = field(default_factory=list)


@dataclass(frozen=True)
class MoveResult:
    """``move``: where the character started and ended up while the keys were held."""

    keys: List[str]
    start: Vector3
    finish: Vector3
    distance: float
    horizontal: float
    move_direction: Vector3
    seconds: float
    died: bool
    state: str
    walk_speed: float = 16.0

    @property
    def moved(self) -> bool:
        return self.horizontal > 0.5


@dataclass(frozen=True)
class JumpResult:
    """``jump``: the Humanoid states seen (the first 100) and how high the root part rose."""

    jumped: bool
    states: List[str]
    start_y: float
    peak_y: float
    rise: float
    state: str


@dataclass(frozen=True)
class WalkResult:
    """``walk_to``: whether the character arrived (``distance`` is what's left, ignoring height)."""

    reached: bool
    stuck: bool
    died: bool
    timed_out: bool
    start: Vector3
    finish: Vector3
    target: Vector3
    distance: float
    seconds: float
    reissued: int = 0
    move_to_finished: Optional[bool] = None


@dataclass(frozen=True)
class LookResult:
    """``look_at`` / ``turn``: the new facing (flat direction, camera and character look vectors)."""

    direction: Vector3
    camera_look: Optional[Vector3]
    character_look: Vector3
    position: Vector3


@dataclass(frozen=True)
class ClickResult:
    """``click`` / ``tap`` / ``click_gui``.

    ``target`` is the GUI object that got the click (full name) or None;
    ``via`` is ``"input"`` when the input itself reached it (or there was no
    button) and ``"signals"`` when the SDK fired the button's signals;
    ``fired`` lists the button signals seen."""

    x: float
    y: float
    target: Optional[str]
    class_name: Optional[str]
    via: str
    fired: List[str]
    visible: Optional[bool]


@dataclass(frozen=True)
class CharacterState:
    """``character()``: the local character right now."""

    name: str
    position: Vector3
    look: Vector3
    velocity: Vector3
    health: float
    max_health: float
    state: str
    walk_speed: float
    jump_power: float
    move_direction: Vector3
    sitting: bool
    camera_look: Optional[Vector3]


_KEY_ALIASES = {
    "space": "Space",
    "spacebar": "Space",
    "enter": "Return",
    "return": "Return",
    "esc": "Escape",
    "escape": "Escape",
    "tab": "Tab",
    "backspace": "Backspace",
    "delete": "Delete",
    "del": "Delete",
    "shift": "LeftShift",
    "lshift": "LeftShift",
    "rshift": "RightShift",
    "ctrl": "LeftControl",
    "control": "LeftControl",
    "lctrl": "LeftControl",
    "rctrl": "RightControl",
    "alt": "LeftAlt",
    "lalt": "LeftAlt",
    "ralt": "RightAlt",
    "up": "Up",
    "down": "Down",
    "left": "Left",
    "right": "Right",
    "capslock": "CapsLock",
    "home": "Home",
    "end": "End",
    "pageup": "PageUp",
    "pagedown": "PageDown",
    "insert": "Insert",
    "-": "Minus",
    "=": "Equals",
    ",": "Comma",
    ".": "Period",
    "/": "Slash",
    ";": "Semicolon",
    "'": "Quote",
    "[": "LeftBracket",
    "]": "RightBracket",
    "\\": "BackSlash",
    "`": "Backquote",
}
_DIGITS = ["Zero", "One", "Two", "Three", "Four", "Five", "Six", "Seven", "Eight", "Nine"]

#: Movement directions for :meth:`move` and the keys they hold.
DIRECTIONS: Dict[str, Tuple[str, ...]] = {
    "forward": ("W",),
    "back": ("S",),
    "backward": ("S",),
    "left": ("A",),
    "right": ("D",),
    "forward-left": ("W", "A"),
    "forward-right": ("W", "D"),
    "back-left": ("S", "A"),
    "back-right": ("S", "D"),
}


def key_name(key: Any) -> str:
    """An ``Enum.KeyCode`` name from ``"w"``, ``"W"``, ``"space"``, ``"1"``, ``"F5"``, ``"LeftShift"``...

    Also takes an object with a ``.name`` / ``.Name`` (an enum)."""
    if not isinstance(key, str):
        key = getattr(key, "name", None) or getattr(key, "Name", None)
    if not isinstance(key, str) or not key.strip():
        raise ValueError("a key is a KeyCode name like 'W', 'Space' or 'LeftShift'")
    text = key.strip()
    if text.startswith("Enum.KeyCode."):
        text = text[len("Enum.KeyCode.") :]
    alias = _KEY_ALIASES.get(text.lower()) if len(text) > 1 or not text.isalnum() else None
    if alias:
        return alias
    if len(text) == 1 and text.isalpha():
        return text.upper()
    if len(text) == 1 and text.isdigit():
        return _DIGITS[int(text)]
    if re.fullmatch(r"[fF]([1-9]|1[0-5])", text):
        return text.upper()
    if not re.fullmatch(r"[A-Za-z][A-Za-z0-9]*", text):
        raise ValueError(f"{key!r} isn't a KeyCode name")
    return text[0].upper() + text[1:]


def _keys(keys: Union[str, Sequence[Any]]) -> List[str]:
    if isinstance(keys, str) or not isinstance(keys, (list, tuple)):
        return [key_name(keys)]
    names = [key_name(k) for k in keys]
    if not names:
        raise ValueError("name at least one key")
    return names


def gui_path(path: Union[str, Sequence[str]]) -> List[str]:
    """``"ScreenGui.Menu.Play"`` -> ``["ScreenGui", "Menu", "Play"]``.

    Paths start at the LocalPlayer's PlayerGui unless they begin with
    ``game``, ``PlayerGui``, ``LocalPlayer``, ``Players`` or ``CoreGui``. Pass
    a list for names that contain dots."""
    if isinstance(path, str):
        parts = [p for p in path.strip().split(".")]
    else:
        parts = list(path)
    if not parts or any(not isinstance(p, str) or not p for p in parts):
        raise ValueError("a GUI path is names separated by dots, like 'ScreenGui.Menu.PlayButton'")
    return parts


def _duration(value: Any, name: str, low: float = 0.0, high: float = 600.0) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or not low <= value <= high:
        raise ValueError(f"{name} is {low:g} to {high:g} seconds")
    return float(value)


def _decode(run: Optional[ClientRun], client: int) -> Dict[str, Any]:
    if run is None:
        raise InputError(f"client {client} isn't in the job", client=client)
    if run.status == "error":
        raise InputError(f"client {client}: {run.error or 'the script failed'}", client=client, result=run)
    if run.status != "ok":
        raise InputError(f"client {client}: the input script didn't run ({run.status})", client=client, result=run)
    if not run.values or run.values[0].type != "string":
        raise InputError(f"client {client}: the input script returned nothing", client=client, result=run)
    try:
        value = json.loads(run.values[0].value)
    except ValueError:
        raise InputError(f"client {client}: the input script's answer isn't JSON", client=client, result=run) from None
    if not isinstance(value, dict):
        raise InputError(f"client {client}: unexpected answer from the input script", client=client, result=run)
    return value


def _f(value: Any, default: float = 0.0) -> float:
    return float(value) if isinstance(value, (int, float)) and not isinstance(value, bool) else default


def _strs(value: Any) -> List[str]:
    return [v for v in value if isinstance(v, str)] if isinstance(value, list) else []


def _v(value: Any) -> Vector3:
    return _vec(value) or Vector3(0.0, 0.0, 0.0)


def parse_key(d: Dict[str, Any]) -> KeyResult:
    return KeyResult(action=str(d.get("action") or ""), keys=_strs(d.get("keys")), held=_strs(d.get("held")))


def parse_release(d: Dict[str, Any]) -> KeyResult:
    return KeyResult(action="release_all", keys=_strs(d.get("released")), held=_strs(d.get("held")))


def parse_move(d: Dict[str, Any]) -> MoveResult:
    return MoveResult(
        keys=_strs(d.get("keys")),
        start=_v(d.get("start")),
        finish=_v(d.get("finish")),
        distance=_f(d.get("distance")),
        horizontal=_f(d.get("horizontal")),
        move_direction=_v(d.get("move_direction")),
        seconds=_f(d.get("seconds")),
        died=bool(d.get("died")),
        state=str(d.get("state") or ""),
        walk_speed=_f(d.get("walk_speed"), 16.0),
    )


def parse_jump(d: Dict[str, Any]) -> JumpResult:
    return JumpResult(
        jumped=bool(d.get("jumped")),
        states=_strs(d.get("states")),
        start_y=_f(d.get("start_y")),
        peak_y=_f(d.get("peak_y")),
        rise=_f(d.get("rise")),
        state=str(d.get("state") or ""),
    )


def parse_walk(d: Dict[str, Any]) -> WalkResult:
    event = d.get("move_to_finished")
    return WalkResult(
        reached=bool(d.get("reached")),
        stuck=bool(d.get("stuck")),
        died=bool(d.get("died")),
        timed_out=bool(d.get("timed_out")),
        start=_v(d.get("start")),
        finish=_v(d.get("finish")),
        target=_v(d.get("target")),
        distance=_f(d.get("distance")),
        seconds=_f(d.get("seconds")),
        reissued=int(_f(d.get("reissued"))),
        move_to_finished=event if isinstance(event, bool) else None,
    )


def parse_look(d: Dict[str, Any]) -> LookResult:
    return LookResult(direction=_v(d.get("direction")), camera_look=_vec(d.get("camera_look")), character_look=_v(d.get("character_look")), position=_v(d.get("position")))


def parse_click(d: Dict[str, Any]) -> ClickResult:
    target = d.get("target")
    visible = d.get("visible")
    return ClickResult(
        x=_f(d.get("x")),
        y=_f(d.get("y")),
        target=target if isinstance(target, str) else None,
        class_name=d.get("class") if isinstance(d.get("class"), str) else None,
        via=str(d.get("via") or "input"),
        fired=_strs(d.get("fired")),
        visible=visible if isinstance(visible, bool) else None,
    )


def parse_character(d: Dict[str, Any]) -> CharacterState:
    return CharacterState(
        name=str(d.get("name") or ""),
        position=_v(d.get("position")),
        look=_v(d.get("look")),
        velocity=_v(d.get("velocity")),
        health=_f(d.get("health")),
        max_health=_f(d.get("max_health")),
        state=str(d.get("state") or ""),
        walk_speed=_f(d.get("walk_speed")),
        jump_power=_f(d.get("jump_power")),
        move_direction=_v(d.get("move_direction")),
        sitting=bool(d.get("sitting")),
        camera_look=_vec(d.get("camera_look")),
    )


T = TypeVar("T")


class _Spec(Generic[T]):
    """One helper call: its script, how long it may take, and how to read the answer."""

    __slots__ = ("source", "seconds", "parse")

    def __init__(self, source: str, seconds: float, parse: Callable[[Dict[str, Any]], T]) -> None:
        self.source = source
        self.seconds = seconds
        self.parse = parse


def spec_press(keys: Any, duration: float) -> _Spec[KeyResult]:
    d = _duration(duration, "duration", 0.0, 60.0)
    return _Spec(_luau.keys_script("press", _keys(keys), d), d, parse_key)


def spec_hold(keys: Any) -> _Spec[KeyResult]:
    return _Spec(_luau.keys_script("hold", _keys(keys), 0.0), 0.0, parse_key)


def spec_release(keys: Any) -> _Spec[KeyResult]:
    return _Spec(_luau.keys_script("release", _keys(keys), 0.0), 0.0, parse_key)


def spec_release_all() -> _Spec[KeyResult]:
    return _Spec(_luau.release_all_script(), 0.0, parse_release)


def spec_move(direction: Any, seconds: float, keys: Any = None) -> _Spec[MoveResult]:
    s = _duration(seconds, "seconds", 0.0, 300.0)
    if keys is not None:
        names = _keys(keys)
    elif isinstance(direction, str) and direction.lower() in DIRECTIONS:
        names = list(DIRECTIONS[direction.lower()])
    elif isinstance(direction, str) and set(direction.upper()) <= set("WASD") and direction:
        names = sorted(set(direction.upper()), key="WASD".index)
    else:
        raise ValueError(f"direction is one of {', '.join(DIRECTIONS)} or letters of WASD (or pass keys=...)")
    return _Spec(_luau.move_script(names, s), s, parse_move)


def spec_jump(hold: float, observe: float, use_key: bool) -> _Spec[JumpResult]:
    h = _duration(hold, "hold", 0.0, 5.0)
    o = _duration(observe, "observe", 0.0, 30.0)
    return _Spec(_luau.jump_script(h, max(o, h), bool(use_key)), max(o, h), parse_jump)


def spec_walk_to(target: Any, timeout: float, tolerance: float, stuck_after: float) -> _Spec[WalkResult]:
    point = _point(target, "target")
    t = _duration(timeout, "timeout", 0.5, 600.0)
    tol = _duration(tolerance, "tolerance", 0.1, 100.0)
    stuck = _duration(stuck_after, "stuck_after", 0.5, 600.0)
    return _Spec(_luau.walk_to_script(point, t, tol, stuck), t, parse_walk)


def spec_look_at(target: Any, camera: bool, turn_character: bool) -> _Spec[LookResult]:
    return _Spec(_luau.look_script("at", _point(target, "target"), bool(camera), bool(turn_character)), 0.0, parse_look)


def spec_turn(degrees: float, camera: bool, turn_character: bool) -> _Spec[LookResult]:
    if isinstance(degrees, bool) or not isinstance(degrees, (int, float)) or not math.isfinite(degrees):
        raise ValueError("degrees is a number (positive turns right)")
    return _Spec(_luau.look_script("turn", [float(degrees)], bool(camera), bool(turn_character)), 0.0, parse_look)


def _button(button: Any) -> int:
    names = {"left": 0, "right": 1, "middle": 2, 1: 0, 2: 1, 3: 2}
    if isinstance(button, str):
        button = button.lower()
    if button not in names or isinstance(button, bool):
        raise ValueError('button is "left", "right" or "middle" (or 1, 2, 3)')
    return names[button]


def _screen(value: Any, name: str) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or abs(value) > 100000:
        raise ValueError(f"{name} is a screen coordinate in pixels")
    return float(value)


def spec_click(x: float, y: float, button: Any, hold: float, gui: bool, touch: bool = False) -> _Spec[ClickResult]:
    h = _duration(hold, "hold", 0.0, 10.0)
    return _Spec(_luau.click_script(_screen(x, "x"), _screen(y, "y"), 0 if touch else _button(button), touch, h, bool(gui)), h, parse_click)


def spec_click_gui(path: Any, button: Any, hold: float, wait: float, touch: bool = False) -> _Spec[ClickResult]:
    h = _duration(hold, "hold", 0.0, 10.0)
    w = _duration(wait, "wait", 0.0, 30.0)
    return _Spec(_luau.click_gui_script(gui_path(path), 0 if touch else _button(button), touch, h, w), h + w, parse_click)


def spec_character() -> _Spec[CharacterState]:
    return _Spec(_luau.character_script(), 0.0, parse_character)


#: Seconds a helper's run may take beyond its own wait.
HELPER_SLACK = 20.0


def helper_timeout(spec: "_Spec[Any]") -> float:
    return spec.seconds + HELPER_SLACK


def finish(spec: "_Spec[T]", job: Job, client: int) -> T:
    return spec.parse(_decode(job.run_for(client), client))


class InputMixin:
    """The input helpers of a sync client handle (needs ``_run_input(spec)``)."""

    def _run_input(self, spec: "_Spec[T]") -> T:  # pragma: no cover - provided by the handle
        raise NotImplementedError

    def press_key(self, key: Union[str, Sequence[str]], duration: float = 0.1) -> KeyResult:
        """Press and release a key (or several together) after ``duration`` seconds."""
        return self._run_input(spec_press(key, duration))

    def hold_key(self, key: Union[str, Sequence[str]]) -> KeyResult:
        """Press a key and keep it down (until :meth:`release_key` / :meth:`release_all`)."""
        return self._run_input(spec_hold(key))

    def release_key(self, key: Union[str, Sequence[str]]) -> KeyResult:
        """Let go of a held key."""
        return self._run_input(spec_release(key))

    def release_all(self) -> KeyResult:
        """Let go of every held key and mouse button."""
        return self._run_input(spec_release_all())

    def move(self, direction: str = "forward", seconds: float = 1.0, *, keys: Optional[Union[str, Sequence[str]]] = None) -> MoveResult:
        """Walk with WASD for ``seconds``: ``forward`` (W), ``back`` (S), ``left`` (A), ``right`` (D),
        ``forward-left`` ... or letters (``"WD"``). Directions are relative to the camera, as for a player."""
        return self._run_input(spec_move(direction, seconds, keys))

    def jump(self, *, hold: float = 0.15, observe: float = 1.0, use_key: bool = True) -> JumpResult:
        """Jump by pressing Space (``use_key=False``: set ``Humanoid.Jump``) and watch for ``observe`` seconds."""
        return self._run_input(spec_jump(hold, observe, use_key))

    def walk_to(self, target: Any, *, timeout: float = 20.0, tolerance: float = 2.0, stuck_after: float = 4.0) -> WalkResult:
        """``Humanoid:MoveTo(target)``, waiting until it arrives (within ``tolerance`` studs, ignoring
        height), stops making progress for ``stuck_after`` seconds, or ``timeout`` passes."""
        return self._run_input(spec_walk_to(target, timeout, tolerance, stuck_after))

    def look_at(self, target: Any, *, camera: bool = True, turn_character: bool = True) -> LookResult:
        """Face a point: the camera (keeping its distance and pitch) and the character, so W walks toward it."""
        return self._run_input(spec_look_at(target, camera, turn_character))

    def turn(self, degrees: float, *, camera: bool = True, turn_character: bool = True) -> LookResult:
        """Turn by ``degrees`` (positive = right) from where the camera faces now."""
        return self._run_input(spec_turn(degrees, camera, turn_character))

    def click(self, x: float, y: float, *, button: Any = "left", hold: float = 0.05, gui: bool = True) -> ClickResult:
        """Click at a screen point (pixels, top bar included, like ``UserInputService:GetMouseLocation()``).
        With ``gui``, the topmost active GUI button there is clicked too."""
        return self._run_input(spec_click(x, y, button, hold, gui))

    def tap(self, x: float, y: float, *, hold: float = 0.05, gui: bool = True) -> ClickResult:
        """A touch tap at a screen point (and the GUI button there, with ``gui``)."""
        return self._run_input(spec_click(x, y, "left", hold, gui, touch=True))

    def click_gui(self, path: Union[str, Sequence[str]], *, button: Any = "left", hold: float = 0.05, wait: float = 0.0) -> ClickResult:
        """Click the center of a GUI object found by path (from the PlayerGui, or from ``game``, ``Players``...).
        ``wait`` seconds to wait for each part of the path to appear."""
        return self._run_input(spec_click_gui(path, button, hold, wait))

    def tap_gui(self, path: Union[str, Sequence[str]], *, hold: float = 0.05, wait: float = 0.0) -> ClickResult:
        """Like :meth:`click_gui` with a touch tap."""
        return self._run_input(spec_click_gui(path, "left", hold, wait, touch=True))

    def character(self) -> CharacterState:
        """The local character: position, facing, health, Humanoid state..."""
        return self._run_input(spec_character())


class AsyncInputMixin:
    """The input helpers of an async client handle (needs ``async _run_input(spec)``)."""

    async def _run_input(self, spec: "_Spec[T]") -> T:  # pragma: no cover - provided by the handle
        raise NotImplementedError

    async def press_key(self, key: Union[str, Sequence[str]], duration: float = 0.1) -> KeyResult:
        return await self._run_input(spec_press(key, duration))

    async def hold_key(self, key: Union[str, Sequence[str]]) -> KeyResult:
        return await self._run_input(spec_hold(key))

    async def release_key(self, key: Union[str, Sequence[str]]) -> KeyResult:
        return await self._run_input(spec_release(key))

    async def release_all(self) -> KeyResult:
        return await self._run_input(spec_release_all())

    async def move(self, direction: str = "forward", seconds: float = 1.0, *, keys: Optional[Union[str, Sequence[str]]] = None) -> MoveResult:
        return await self._run_input(spec_move(direction, seconds, keys))

    async def jump(self, *, hold: float = 0.15, observe: float = 1.0, use_key: bool = True) -> JumpResult:
        return await self._run_input(spec_jump(hold, observe, use_key))

    async def walk_to(self, target: Any, *, timeout: float = 20.0, tolerance: float = 2.0, stuck_after: float = 4.0) -> WalkResult:
        return await self._run_input(spec_walk_to(target, timeout, tolerance, stuck_after))

    async def look_at(self, target: Any, *, camera: bool = True, turn_character: bool = True) -> LookResult:
        return await self._run_input(spec_look_at(target, camera, turn_character))

    async def turn(self, degrees: float, *, camera: bool = True, turn_character: bool = True) -> LookResult:
        return await self._run_input(spec_turn(degrees, camera, turn_character))

    async def click(self, x: float, y: float, *, button: Any = "left", hold: float = 0.05, gui: bool = True) -> ClickResult:
        return await self._run_input(spec_click(x, y, button, hold, gui))

    async def tap(self, x: float, y: float, *, hold: float = 0.05, gui: bool = True) -> ClickResult:
        return await self._run_input(spec_click(x, y, "left", hold, gui, touch=True))

    async def click_gui(self, path: Union[str, Sequence[str]], *, button: Any = "left", hold: float = 0.05, wait: float = 0.0) -> ClickResult:
        return await self._run_input(spec_click_gui(path, button, hold, wait))

    async def tap_gui(self, path: Union[str, Sequence[str]], *, hold: float = 0.05, wait: float = 0.0) -> ClickResult:
        return await self._run_input(spec_click_gui(path, "left", hold, wait, touch=True))

    async def character(self) -> CharacterState:
        return await self._run_input(spec_character())
